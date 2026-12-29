// SPDX-License-Identifier: GPL-3.0-or-later

//! Finding devices and holding the session with one of them.

use std::marker::PhantomData;
use std::time::{Duration, Instant};

use chrylux_device::{Device, DeviceError, SoftwareIds};
use chrylux_hidpp::{DEVICE_INDEX_DIRECT, ReportKind};
use chrylux_lighting::{brightness, effects};
use chrylux_transport::hid::{Connection, HidEnumerator, HidInterface, HidTransport};
use chrylux_transport::{Transport, TransportError};

use crate::{ControlError, Session};

/// How long each device index gets to answer during a scan.
const SCAN_TIMEOUT: Duration = Duration::from_millis(500);

/// How often the devices are looked at before a scan gives up. A wireless
/// device that is asleep can miss the first requests.
const SCAN_ATTEMPTS: usize = 2;

/// Pause before the devices are looked at again.
const SCAN_PAUSE: Duration = Duration::from_millis(500);

/// Device indexes a receiver assigns to paired devices.
const RECEIVER_SLOTS: std::ops::RangeInclusive<u8> = 1..=6;

/// How many further looks ask an interface again that had just come and
/// gave no certain answer.
const LOOKS_AGAIN: u8 = 3;

/// The report ID of a short HID++ report, and the sub ID with which a
/// receiver says that a device linked to it or left.
const SHORT_REPORT: u8 = 0x10;
const DEVICE_CONNECTION: u8 = 0x41;

/// Set in that report if the link is not there: the device left.
const LINK_NOT_ESTABLISHED: u8 = 0x40;

/// How many reports are read from one interface at a time while it is
/// listened to. More than that wait for the next time.
const HEARD_AT_ONCE: usize = 32;

/// Shown for a device that does not report a name.
const UNNAMED: &str = "Logitech device";

/// Stands for one device of the last scan.
///
/// The number means something only to the controller that handed it out.
/// It carries no path and no address, and a number that was not handed out
/// names nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceId(pub u32);

/// One device with lighting that a scan found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSummary {
    /// The ID to open the device with.
    pub id: DeviceId,
    /// Name of the device, with control characters removed.
    pub name: String,
}

/// Where a device of the last scan is reached.
#[derive(Debug)]
struct Found {
    id: DeviceId,
    name: String,
    interface: HidInterface,
    device_index: u8,
}

/// Finds devices with lighting and holds the session with one of them.
///
/// A controller stays on the thread that created it, and the compiler
/// enforces that. On Windows, a read that timed out stays pending in the
/// operating system, and the operating system cancels it when the thread
/// that started it ends. A controller that moved between threads would
/// therefore see reads fail for no reason of the device. An application
/// gives the controller a thread of its own and sends the work there.
#[derive(Debug)]
pub struct Controller {
    found: Vec<Found>,
    next_id: u32,
    open: Option<(DeviceId, Session<HidTransport>)>,
    /// Where the interfaces were connected at the last scan or, if one was
    /// taken since, at the last look. `None` before the first scan.
    connected: Option<Vec<Connection>>,
    /// Lists the interfaces for the looks between the scans.
    watcher: Option<HidEnumerator>,
    /// The interfaces that came and gave no certain answer yet, each with
    /// the number of looks that asked it again. They are left out of
    /// `connected`, so that the next look takes them as having just come.
    asked_again: Vec<(Connection, u8)>,
    /// The interfaces that are listened to, after a scan that found no
    /// device: a receiver says on its own when a device links to it.
    /// Nothing is sent to them.
    listening: Vec<HidTransport>,
    /// The software IDs of the requests of every scan and session.
    software_ids: SoftwareIds,
    /// Keeps the controller from being sent to another thread.
    one_thread: PhantomData<*const ()>,
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl Controller {
    /// A controller without devices. Nothing is opened until the first scan.
    pub fn new() -> Self {
        Self {
            found: Vec::new(),
            next_id: 0,
            open: None,
            connected: None,
            watcher: None,
            asked_again: Vec::new(),
            listening: Vec::new(),
            software_ids: SoftwareIds::of_this_process(),
            one_thread: PhantomData,
        }
    }

    /// Looks for connected devices with lighting.
    ///
    /// An open session is closed first, which hands the lighting back to
    /// its device: a scan talks to every device, and its replies must not
    /// meet a session that waits for replies of its own. The IDs of earlier
    /// scans stop being valid.
    pub fn scan(&mut self) -> Result<Vec<DeviceSummary>, ControlError> {
        // A device that no longer answers must not keep the scan from
        // running.
        let _ = self.close();
        self.found.clear();
        // Their reports would be missing in what the scan reads.
        self.listening.clear();

        let enumerator = match HidEnumerator::new() {
            Ok(enumerator) => enumerator,
            Err(error) => {
                // Nothing is known about what is connected now, and the
                // session is closed. Whatever the next look finds counts
                // as a change, so that a scan follows it.
                self.connected = Some(Vec::new());
                self.asked_again.clear();
                return Err(error.into());
            }
        };
        let interfaces = enumerator.interfaces();
        for attempt in 0..SCAN_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(SCAN_PAUSE);
            }
            for interface in &interfaces {
                self.scan_interface(&enumerator, interface);
            }
            if !self.found.is_empty() {
                break;
            }
        }

        // What a look is compared with from now on.
        self.connected = Some(interfaces.iter().map(HidInterface::connection).collect());
        self.asked_again.clear();

        // Without a device, the interfaces are listened to: a wireless
        // device that wakes up changes nothing in what is connected, and
        // its receiver says that it linked.
        if self.found.is_empty() {
            self.listening = interfaces
                .iter()
                .filter_map(|interface| enumerator.open(interface).ok().flatten())
                .collect();
        }

        Ok(self
            .found
            .iter()
            .map(|found| DeviceSummary {
                id: found.id,
                name: found.name.clone(),
            })
            .collect())
    }

    /// Whether interfaces are listened to: after a scan that found no
    /// device, until the next scan.
    pub fn listens(&self) -> bool {
        !self.listening.is_empty()
    }

    /// Whether a receiver said that a device linked to it, since this was
    /// asked last. A scan may find the device now.
    ///
    /// Reads what the interfaces sent on their own and sends nothing. Every
    /// other report is dropped unread. An interface that cannot be read any
    /// more, as one that was unplugged, is no longer listened to.
    pub fn heard_a_device(&mut self) -> bool {
        let mut heard = false;
        self.listening
            .retain_mut(|listener| match heard_a_link(listener) {
                Ok(linked) => {
                    heard |= linked;
                    true
                }
                Err(_) => false,
            });
        heard
    }

    /// Whether there was a scan, so that [`Controller::scan_is_due`] has
    /// something to compare with and calling it from time to time is of
    /// use.
    pub const fn watches(&self) -> bool {
        self.connected.is_some()
    }

    /// Looks at which Logitech interfaces are connected, and says whether
    /// that changed since the last scan or look in a way that a scan is
    /// for. Before the first scan the answer is no.
    ///
    /// The list comes from the operating system, and nothing is sent to a
    /// device to get it. A scan is due
    ///
    /// - without an open session, whenever the list changed,
    /// - if the interface of the open session is no longer listed, and
    /// - if an interface came on which a device with lighting answers by
    ///   itself, as it does on a cable, under the name of the device of
    ///   the open session: that is likely the same device, connected
    ///   another way.
    ///
    /// Only for the last of these something is sent, and only to the
    /// interfaces that came: the questions of a scan, which change
    /// nothing. The open session is not asked anything, and it is left
    /// alone whatever else was connected.
    ///
    /// A change is reported once. An interface that came and gives no
    /// answer yet, or not to every question, is asked again by the next
    /// looks, a few times. Each interface has its own count for that,
    /// which starts again when the interface went and came.
    ///
    /// After a scan that could not list the devices, the first look that
    /// can says that a scan is due if anything is connected.
    pub fn scan_is_due(&mut self) -> Result<bool, ControlError> {
        let Some(before) = self.connected.as_ref() else {
            return Ok(false);
        };
        let enumerator = match self.watcher.take() {
            Some(mut enumerator) => {
                enumerator.look_again()?;
                enumerator
            }
            None => HidEnumerator::new()?,
        };
        let interfaces = enumerator.interfaces();
        let mut now: Vec<Connection> = interfaces.iter().map(HidInterface::connection).collect();
        // An interface that went is not waited for any longer.
        self.asked_again
            .retain(|(connection, _)| now.contains(connection));
        let open = self.open.as_ref().and_then(|(id, _)| {
            self.found
                .iter()
                .find(|found| found.id == *id)
                .map(|found| found.interface.connection())
        });

        let due = match change(before, &now, open.as_ref()) {
            Change::None => false,
            Change::Scan => true,
            Change::Came(came) => {
                let name = self
                    .open
                    .as_ref()
                    .and_then(|(_, session)| session.reported_name());
                let mut same_device = false;
                let mut unsure = Vec::new();
                for interface in &interfaces {
                    let connection = interface.connection();
                    if !came.contains(&connection) {
                        continue;
                    }
                    match self.probe_direct(&enumerator, interface) {
                        (Probe::Silent, _) | (_, false) => unsure.push(connection),
                        (Probe::Lighting(found), true) => {
                            same_device |= name.is_some_and(|name| name == found);
                        }
                        (Probe::NoLighting | Probe::Hidpp10, true) => {}
                    }
                }
                if same_device {
                    // The scan asks every interface itself.
                    self.asked_again.clear();
                } else {
                    self.asked_again = ask_again(&self.asked_again, &unsure);
                    // Left out of what was seen, so that they come again.
                    now.retain(|connection| {
                        !self
                            .asked_again
                            .iter()
                            .any(|(again, _)| again == connection)
                    });
                }
                same_device
            }
        };
        self.connected = Some(now);
        self.watcher = Some(enumerator);
        Ok(due)
    }

    /// What answers at the direct index of `interface`, and whether that
    /// is certain, see [`probe`]. An interface that cannot be opened counts
    /// as silent, and one that is not for HID++ requests as without
    /// lighting.
    fn probe_direct(&self, enumerator: &HidEnumerator, interface: &HidInterface) -> (Probe, bool) {
        match enumerator.open(interface) {
            Ok(Some(mut transport)) if transport.supports(ReportKind::Long) => {
                probe(&mut transport, DEVICE_INDEX_DIRECT, &self.software_ids)
            }
            Ok(_) => (Probe::NoLighting, true),
            Err(_) => (Probe::Silent, true),
        }
    }

    /// Adds the devices with lighting behind one interface to the list.
    ///
    /// An interface that cannot be opened or does not answer is left out.
    fn scan_interface(&mut self, enumerator: &HidEnumerator, interface: &HidInterface) {
        let Ok(Some(mut transport)) = enumerator.open(interface) else {
            return;
        };
        if !transport.supports(ReportKind::Long) {
            return;
        }

        for (device_index, name) in lighting_devices(&mut transport, &self.software_ids) {
            self.add(name, interface, device_index);
        }
    }

    fn add(&mut self, name: String, interface: &HidInterface, device_index: u8) {
        let id = DeviceId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        self.found.push(Found {
            id,
            name,
            interface: interface.clone(),
            device_index,
        });
    }

    /// Starts a session with a device of the last scan.
    ///
    /// An open session is closed first, which hands the lighting back to
    /// its device. Opening only reads from the new device.
    ///
    /// If the open session finds another device in place of its own while
    /// it is closed, the ID of its device stops being valid, also for this
    /// call.
    pub fn open(&mut self, id: DeviceId) -> Result<&mut Session<HidTransport>, ControlError> {
        // An ID that is not valid leaves the open session as it is.
        if !self.found.iter().any(|found| found.id == id) {
            return Err(ControlError::UnknownDevice);
        }
        // The ID is looked up again afterwards: closing can end its
        // validity. That handing back failed says nothing about the device
        // to open.
        let _ = self.close();
        // An ID that was valid a moment ago and is not any more: it was
        // the one of the session that was just closed, and another device
        // answers in its place. No session is open now.
        let Some(found) = self.found.iter().find(|found| found.id == id) else {
            return Err(ControlError::DeviceChanged);
        };
        // A session reads its interface alone.
        self.listening.clear();

        let enumerator = HidEnumerator::new()?;
        let Some(transport) = enumerator.open(&found.interface)? else {
            return Err(ControlError::DeviceGone);
        };
        let device = Device::new(transport, found.device_index, ReportKind::Long)
            .with_software_ids(&self.software_ids);
        let session = Session::open(device)?;
        let (_, session) = self.open.insert((id, session));
        Ok(session)
    }

    /// The ID of the device the open session belongs to.
    pub fn open_device(&self) -> Option<DeviceId> {
        self.open.as_ref().map(|(id, _)| *id)
    }

    /// The open session.
    ///
    /// A session that found another device in place of its own is closed,
    /// and its device is taken off the list of the last scan.
    pub fn session(&mut self) -> Result<&mut Session<HidTransport>, ControlError> {
        self.close_if_gone();
        match self.open.as_mut() {
            Some((_, session)) => Ok(session),
            None => Err(ControlError::NoDeviceOpen),
        }
    }

    /// Whether the open session has something to show again, so that
    /// calling [`Controller::attend`] from time to time is of use.
    pub fn wants_attention(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|(_, session)| session.wants_attention())
    }

    /// Shows the lighting of the open session again if its device took it
    /// back and said that something changed. Returns whether it was shown
    /// again. `now` is the clock. See [`Session::attend`].
    pub fn attend(&mut self, now: impl Fn() -> Instant) -> Result<bool, ControlError> {
        let shown = match self.open.as_mut() {
            Some((_, session)) => session.attend(now),
            None => Ok(false),
        };
        self.close_if_gone();
        shown
    }

    /// Closes a session that found another device in place of its own.
    ///
    /// The ID of the device stops being valid, so that nothing reaches
    /// what answers there now until a scan has looked at it.
    fn close_if_gone(&mut self) {
        if let Some((id, _)) = self.open.take_if(|(_, session)| session.is_gone()) {
            self.found.retain(|found| found.id != id);
        }
    }

    /// Hands the lighting back to the device of the open session and closes
    /// the session.
    ///
    /// The session is closed also if handing back fails, and the error is
    /// returned. If the session finds another device in place of its own,
    /// the ID of its device stops being valid.
    pub fn close(&mut self) -> Result<(), ControlError> {
        let Some((id, mut session)) = self.open.take() else {
            return Ok(());
        };
        // The last time anything is sent, so that what the session knows
        // about its device afterwards is final.
        let handed_back = session.close();
        if session.is_gone() {
            self.found.retain(|found| found.id != id);
        }
        handed_back
    }
}

/// Reads what waits on an interface, without waiting for more. Returns
/// whether a report among it says that a device linked.
fn heard_a_link<T: Transport>(listener: &mut T) -> Result<bool, TransportError> {
    let mut heard = false;
    for _ in 0..HEARD_AT_ONCE {
        match listener.read_report(Duration::ZERO)? {
            Some(report) => heard |= says_a_device_linked(&report),
            None => break,
        }
    }
    Ok(heard)
}

/// Whether `report` is the one with which a receiver says that the device
/// in one of its slots linked to it. The same report with the link not
/// established says that the device left.
fn says_a_device_linked(report: &[u8]) -> bool {
    matches!(
        report,
        [SHORT_REPORT, slot, DEVICE_CONNECTION, _, info, ..]
            if RECEIVER_SLOTS.contains(slot) && info & LINK_NOT_ESTABLISHED == 0
    )
}

/// What a look at the connected interfaces found.
#[derive(Debug, PartialEq, Eq)]
enum Change<I> {
    /// Nothing a scan is for.
    None,
    /// A scan is due.
    Scan,
    /// These interfaces came, and the one of the open session is still
    /// listed.
    Came(Vec<I>),
}

/// Compares the interfaces of the last scan or look with the ones that
/// are connected now. `open` is the interface of the open session.
fn change<I: PartialEq + Clone>(before: &[I], now: &[I], open: Option<&I>) -> Change<I> {
    if before == now {
        return Change::None;
    }
    if !open.is_some_and(|open| now.contains(open)) {
        return Change::Scan;
    }
    let came: Vec<I> = now
        .iter()
        .filter(|interface| !before.contains(interface))
        .cloned()
        .collect();
    if came.is_empty() {
        Change::None
    } else {
        Change::Came(came)
    }
}

/// Which of the interfaces that gave no certain answer the next look asks
/// again: each one that was asked again fewer than [`LOOKS_AGAIN`] times.
/// `asked` holds the ones that an earlier look had, with their count.
fn ask_again<I: PartialEq + Clone>(asked: &[(I, u8)], unsure: &[I]) -> Vec<(I, u8)> {
    unsure
        .iter()
        .filter_map(|interface| {
            let times = asked
                .iter()
                .find(|(earlier, _)| earlier == interface)
                .map_or(0, |(_, times)| *times);
            (times < LOOKS_AGAIN).then(|| (interface.clone(), times + 1))
        })
        .collect()
}

/// What one device index answered during a scan.
#[derive(Debug, PartialEq, Eq)]
enum Probe {
    /// A HID++ 2.0 device with lighting, and its name.
    Lighting(String),
    /// A HID++ 2.0 device without lighting, or nothing to ask.
    NoLighting,
    /// A HID++ 1.0 error: a receiver, or a slot it cannot reach.
    Hidpp10,
    /// No usable answer.
    Silent,
}

/// The devices with lighting behind one interface: device index and name.
///
/// A device answers at the direct index itself. A receiver answers there
/// with a HID++ 1.0 error and has its devices in the slots. The slots are
/// also looked at if nothing usable comes from the direct index, because a
/// receiver that stays silent there can still pass on what its devices say.
fn lighting_devices<T: Transport>(transport: &mut T, ids: &SoftwareIds) -> Vec<(u8, String)> {
    match probe(transport, DEVICE_INDEX_DIRECT, ids).0 {
        Probe::Lighting(name) => return vec![(DEVICE_INDEX_DIRECT, name)],
        Probe::NoLighting => return Vec::new(),
        Probe::Hidpp10 | Probe::Silent => {}
    }
    RECEIVER_SLOTS
        .filter_map(|device_index| match probe(transport, device_index, ids).0 {
            Probe::Lighting(name) => Some((device_index, name)),
            _ => None,
        })
        .collect()
}

/// Asks one device index what a scan wants to know. Returns what it
/// answered, and whether that is certain.
///
/// It is not certain if a question after the first one failed: the device
/// then counts as without the feature that was asked for, or as without a
/// name. A scan lists it like that. A look at an interface that just came
/// asks again instead, because a device can fail a question in its first
/// moments on a connection.
fn probe<T: Transport>(transport: &mut T, device_index: u8, ids: &SoftwareIds) -> (Probe, bool) {
    let mut device = Device::new(transport, device_index, ReportKind::Long)
        .with_timeout(SCAN_TIMEOUT)
        .with_software_ids(ids);
    match device.protocol_version() {
        Ok(_) => {}
        Err(DeviceError::Hidpp10(_)) => return (Probe::Hidpp10, true),
        Err(_) => return (Probe::Silent, true),
    }
    let mut certain = true;
    let has_lighting = [effects::FEATURE, brightness::FEATURE]
        .into_iter()
        .any(|feature| {
            device.supports(feature).unwrap_or_else(|_| {
                certain = false;
                false
            })
        });
    if !has_lighting {
        return (Probe::NoLighting, certain);
    }
    match device.name() {
        Ok(name) if !name.trim().is_empty() => (Probe::Lighting(name), certain),
        // The device says that it has no name.
        Ok(_) | Err(DeviceError::FeatureNotSupported(_)) => {
            (Probe::Lighting(UNNAMED.to_owned()), certain)
        }
        Err(_) => (Probe::Lighting(UNNAMED.to_owned()), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrylux_device::SOFTWARE_ID;
    use chrylux_hidpp::Frame;
    use chrylux_transport::TransportError;
    use chrylux_transport::mock::MockTransport;

    const EFFECTS: u8 = 0x0A;
    const NAME: u8 = 0x03;

    #[test]
    fn report_of_a_receiver_that_a_device_linked_is_told_from_the_others() {
        // What a receiver sent when its keyboard woke up.
        assert!(says_a_device_linked(&[
            0x10, 1, 0x41, 0x04, 0xA2, 0x5E, 0x40
        ]));
        assert!(says_a_device_linked(&[
            0x10, 6, 0x41, 0x11, 0xA1, 0x7C, 0x40
        ]));
        // The same report for a device that left.
        assert!(!says_a_device_linked(&[
            0x10, 1, 0x41, 0x04, 0xE2, 0x5E, 0x40
        ]));
        // Not from a slot, another sub ID, a long report, and too short.
        assert!(!says_a_device_linked(&[
            0x10, 0xFF, 0x41, 0x04, 0xA2, 0x5E, 0x40
        ]));
        assert!(!says_a_device_linked(&[
            0x10, 0, 0x41, 0x04, 0xA2, 0x5E, 0x40
        ]));
        assert!(!says_a_device_linked(&[
            0x10, 1, 0x40, 0x04, 0xA2, 0x5E, 0x40
        ]));
        let mut long = vec![0x11, 1, 0x41, 0x04, 0xA2];
        long.resize(20, 0);
        assert!(!says_a_device_linked(&long));
        assert!(!says_a_device_linked(&[0x10, 1, 0x41, 0x04]));
        assert!(!says_a_device_linked(&[]));
    }

    #[test]
    fn listening_reads_what_waits_and_sends_nothing() {
        let mut transport = MockTransport::new();
        // Nothing waits.
        assert_eq!(heard_a_link(&mut transport), Ok(false));

        // An event of a device, then the report of the receiver.
        let mut event = vec![0x11, 1, 0x04, 0x00, 0x01, 0x01, 0x01];
        event.resize(20, 0);
        transport.queue_waiting_report(event);
        transport.queue_waiting_report([0x10, 1, 0x41, 0x04, 0xA2, 0x5E, 0x40]);
        assert_eq!(heard_a_link(&mut transport), Ok(true));
        // It is heard once.
        assert_eq!(heard_a_link(&mut transport), Ok(false));

        // A device that left is not one that linked.
        transport.queue_waiting_report([0x10, 1, 0x41, 0x04, 0xE2, 0x5E, 0x40]);
        assert_eq!(heard_a_link(&mut transport), Ok(false));

        // More than is read at a time waits for the next time.
        for _ in 0..HEARD_AT_ONCE {
            transport.queue_waiting_report([0x10, 1, 0x40, 0, 0, 0, 0]);
        }
        transport.queue_waiting_report([0x10, 1, 0x41, 0x04, 0xA2, 0x5E, 0x40]);
        assert_eq!(heard_a_link(&mut transport), Ok(false));
        assert_eq!(heard_a_link(&mut transport), Ok(true));

        // An interface that is gone says so.
        transport.disconnect();
        assert_eq!(
            heard_a_link(&mut transport),
            Err(TransportError::Disconnected)
        );
        assert!(transport.written().is_empty());
    }

    /// What a keyboard with effects and the name "Kb" answers to a probe
    /// that comes after `unanswered` requests without a reply.
    fn queue_keyboard(transport: &mut MockTransport, device_index: u8, unanswered: u8) {
        let software_id = SOFTWARE_ID + unanswered;
        let mut queue = |feature_index: u8, function: u8, params: &[u8]| {
            let reply = Frame::request(
                ReportKind::Long,
                device_index,
                feature_index,
                function,
                software_id,
                params,
            );
            transport.queue_report(reply.unwrap().to_bytes());
        };
        queue(0, 1, &[4, 2, unanswered + 1]);
        queue(0, 0, &[EFFECTS]);
        queue(0, 0, &[NAME]);
        queue(NAME, 0, &[2]);
        queue(NAME, 1, b"Kb");
    }

    fn software_ids() -> SoftwareIds {
        SoftwareIds::starting_at(SOFTWARE_ID)
    }

    fn queue_no_answer(transport: &mut MockTransport) {
        transport.queue_read_error(TransportError::Io("no answer".to_owned()));
    }

    #[test]
    fn device_at_the_direct_index_ends_the_search() {
        let mut transport = MockTransport::new();
        queue_keyboard(&mut transport, DEVICE_INDEX_DIRECT, 0);

        assert_eq!(
            lighting_devices(&mut transport, &software_ids()),
            vec![(DEVICE_INDEX_DIRECT, "Kb".to_owned())]
        );
        assert_eq!(transport.written().len(), 5);
    }

    #[test]
    fn slots_are_looked_at_when_the_direct_index_gives_no_answer() {
        let mut transport = MockTransport::new();
        queue_no_answer(&mut transport);
        queue_no_answer(&mut transport); // slot 1
        // Each request without an answer moved the software ID on by one,
        // and so did the byte the next ping carries.
        queue_keyboard(&mut transport, 2, 2);
        for _ in 3..=6 {
            queue_no_answer(&mut transport);
        }

        let ids = software_ids();
        assert_eq!(
            lighting_devices(&mut transport, &ids),
            vec![(2, "Kb".to_owned())]
        );

        // A handle that is opened next starts with an ID that none of the
        // unanswered requests carried.
        let used: Vec<u8> = transport
            .written()
            .iter()
            .map(|request| request[3] & 0x0F)
            .collect();
        let mut next = MockTransport::new();
        let mut device = Device::new(&mut next, 1, ReportKind::Long).with_software_ids(&ids);
        assert!(device.protocol_version().is_err());
        let first = next.written()[0][3] & 0x0F;
        assert!(!used.contains(&first), "{first:#04x} in {used:02x?}");
    }

    /// The reply of the device at the direct index to a request that
    /// comes after no unanswered one.
    fn queue_reply(transport: &mut MockTransport, feature_index: u8, function: u8, params: &[u8]) {
        let reply = Frame::request(
            ReportKind::Long,
            DEVICE_INDEX_DIRECT,
            feature_index,
            function,
            SOFTWARE_ID,
            params,
        );
        transport.queue_report(reply.unwrap().to_bytes());
    }

    #[test]
    fn probe_of_a_device_that_answers_everything_is_certain() {
        let mut transport = MockTransport::new();
        queue_keyboard(&mut transport, DEVICE_INDEX_DIRECT, 0);

        assert_eq!(
            probe(&mut transport, DEVICE_INDEX_DIRECT, &software_ids()),
            (Probe::Lighting("Kb".to_owned()), true)
        );
    }

    #[test]
    fn device_that_says_it_has_no_name_is_certain() {
        let mut transport = MockTransport::new();
        queue_reply(&mut transport, 0, 1, &[4, 2, 1]);
        queue_reply(&mut transport, 0, 0, &[EFFECTS]);
        // Index 0 for the name: the device does not have that feature.
        queue_reply(&mut transport, 0, 0, &[0]);

        assert_eq!(
            probe(&mut transport, DEVICE_INDEX_DIRECT, &software_ids()),
            (Probe::Lighting(UNNAMED.to_owned()), true)
        );
    }

    #[test]
    fn name_that_could_not_be_read_is_not_certain() {
        let mut transport = MockTransport::new();
        queue_reply(&mut transport, 0, 1, &[4, 2, 1]);
        queue_reply(&mut transport, 0, 0, &[EFFECTS]);
        queue_no_answer(&mut transport);

        assert_eq!(
            probe(&mut transport, DEVICE_INDEX_DIRECT, &software_ids()),
            (Probe::Lighting(UNNAMED.to_owned()), false)
        );
    }

    #[test]
    fn lighting_that_could_not_be_asked_for_is_not_certain() {
        let mut transport = MockTransport::new();
        queue_reply(&mut transport, 0, 1, &[4, 2, 1]);
        queue_no_answer(&mut transport);

        assert_eq!(
            probe(&mut transport, DEVICE_INDEX_DIRECT, &software_ids()),
            (Probe::NoLighting, false)
        );
    }

    #[test]
    fn silence_and_a_receiver_are_certain() {
        let mut transport = MockTransport::new();
        queue_no_answer(&mut transport);

        assert_eq!(
            probe(&mut transport, DEVICE_INDEX_DIRECT, &software_ids()),
            (Probe::Silent, true)
        );
    }

    #[test]
    fn commands_without_a_scan_are_refused() {
        let mut controller = Controller::new();

        assert_eq!(controller.open_device(), None);
        assert_eq!(
            controller.open(DeviceId(0)).map(|_| ()),
            Err(ControlError::UnknownDevice)
        );
        assert_eq!(
            controller.session().map(|_| ()),
            Err(ControlError::NoDeviceOpen)
        );
        assert!(!controller.wants_attention());
        assert_eq!(controller.attend(Instant::now), Ok(false));
        assert_eq!(controller.close(), Ok(()));
        // Nothing was scanned, so there is nothing to compare a look with.
        assert_eq!(controller.scan_is_due(), Ok(false));
    }

    #[test]
    fn same_interfaces_are_no_change() {
        assert_eq!(change(&[1, 2], &[1, 2], None), Change::None);
        assert_eq!(change(&[1, 2], &[1, 2], Some(&1)), Change::None);
        assert_eq!(change::<u8>(&[], &[], None), Change::None);
    }

    #[test]
    fn any_change_is_for_a_scan_without_an_open_session() {
        assert_eq!(change(&[1], &[1, 2], None), Change::Scan);
        assert_eq!(change(&[1, 2], &[1], None), Change::Scan);
        assert_eq!(change(&[], &[1], None), Change::Scan);
    }

    #[test]
    fn interface_of_the_open_session_that_went_is_for_a_scan() {
        assert_eq!(change(&[1, 2], &[2], Some(&1)), Change::Scan);
        // Also if another one came at the same time.
        assert_eq!(change(&[1], &[2], Some(&1)), Change::Scan);
    }

    #[test]
    fn interfaces_that_came_are_named_while_the_open_one_stays() {
        assert_eq!(change(&[1], &[1, 2, 3], Some(&1)), Change::Came(vec![2, 3]));
        assert_eq!(change(&[1, 4], &[1, 2], Some(&1)), Change::Came(vec![2]));
    }

    #[test]
    fn interface_without_a_certain_answer_is_asked_again_three_times() {
        let first = ask_again(&[], &[7]);
        assert_eq!(first, vec![(7, 1)]);
        let second = ask_again(&first, &[7]);
        let third = ask_again(&second, &[7]);
        assert_eq!(third, vec![(7, LOOKS_AGAIN)]);
        assert_eq!(ask_again(&third, &[7]), vec![]);
    }

    #[test]
    fn each_interface_is_asked_again_as_often_whenever_it_came() {
        // One was asked again as often as it is, and another one came.
        assert_eq!(ask_again(&[(7, LOOKS_AGAIN)], &[7, 8]), vec![(8, 1)]);
        assert_eq!(ask_again(&[(7, 2)], &[7, 8]), vec![(7, 3), (8, 1)]);
    }

    #[test]
    fn interface_that_answered_is_no_longer_asked_again() {
        assert_eq!(ask_again(&[(7, 1), (8, 1)], &[8]), vec![(8, 2)]);
        assert_eq!(ask_again(&[(7, 1)], &[]), Vec::<(u8, u8)>::new());
    }

    #[test]
    fn interface_that_went_leaves_the_open_session_alone() {
        assert_eq!(change(&[1, 2], &[1], Some(&1)), Change::None);
    }
}
