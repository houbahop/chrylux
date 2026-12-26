// SPDX-License-Identifier: GPL-3.0-or-later

//! Finding devices and holding the session with one of them.

use std::marker::PhantomData;
use std::time::Duration;

use chrylux_device::{Device, DeviceError};
use chrylux_hidpp::{DEVICE_INDEX_DIRECT, ReportKind};
use chrylux_lighting::{brightness, effects};
use chrylux_transport::Transport;
use chrylux_transport::hid::{HidEnumerator, HidInterface, HidTransport};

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
#[derive(Debug, Default)]
pub struct Controller {
    found: Vec<Found>,
    next_id: u32,
    open: Option<(DeviceId, Session<HidTransport>)>,
    /// Keeps the controller from being sent to another thread.
    one_thread: PhantomData<*const ()>,
}

impl Controller {
    /// A controller without devices. Nothing is opened until the first scan.
    pub fn new() -> Self {
        Self::default()
    }

    /// Looks for connected devices with lighting.
    ///
    /// An open session is closed first, which hands the lighting back to
    /// its device: a scan talks to every device, and its replies must not
    /// meet a session that waits for replies of its own. The IDs of earlier
    /// scans stop being valid.
    pub fn scan(&mut self) -> Result<Vec<DeviceSummary>, ControlError> {
        // Dropping the session hands the lighting back. A device that no
        // longer answers must not keep the scan from running.
        self.open = None;
        self.found.clear();

        let enumerator = HidEnumerator::new()?;
        for attempt in 0..SCAN_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(SCAN_PAUSE);
            }
            for interface in enumerator.interfaces() {
                self.scan_interface(&enumerator, &interface);
            }
            if !self.found.is_empty() {
                break;
            }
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

        for (device_index, name) in lighting_devices(&mut transport) {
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
    pub fn open(&mut self, id: DeviceId) -> Result<&mut Session<HidTransport>, ControlError> {
        let Some(found) = self.found.iter().find(|found| found.id == id) else {
            return Err(ControlError::UnknownDevice);
        };
        self.open = None;

        let enumerator = HidEnumerator::new()?;
        let Some(transport) = enumerator.open(&found.interface)? else {
            return Err(ControlError::DeviceGone);
        };
        let device = Device::new(transport, found.device_index, ReportKind::Long);
        let session = Session::open(device)?;
        let (_, session) = self.open.insert((id, session));
        Ok(session)
    }

    /// The ID of the device the open session belongs to.
    pub fn open_device(&self) -> Option<DeviceId> {
        self.open.as_ref().map(|(id, _)| *id)
    }

    /// The open session.
    pub fn session(&mut self) -> Result<&mut Session<HidTransport>, ControlError> {
        match self.open.as_mut() {
            Some((_, session)) => Ok(session),
            None => Err(ControlError::NoDeviceOpen),
        }
    }

    /// Hands the lighting back to the device of the open session and closes
    /// the session.
    ///
    /// The session is closed also if handing back fails, and the error is
    /// returned.
    pub fn close(&mut self) -> Result<(), ControlError> {
        match self.open.take() {
            Some((_, mut session)) => session.hand_back(),
            None => Ok(()),
        }
    }
}

/// What one device index answered during a scan.
enum Probe {
    /// A HID++ 2.0 device with lighting, and its name.
    Lighting(String),
    /// A HID++ 2.0 device without lighting.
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
fn lighting_devices<T: Transport>(transport: &mut T) -> Vec<(u8, String)> {
    match probe(transport, DEVICE_INDEX_DIRECT) {
        Probe::Lighting(name) => return vec![(DEVICE_INDEX_DIRECT, name)],
        Probe::NoLighting => return Vec::new(),
        Probe::Hidpp10 | Probe::Silent => {}
    }
    RECEIVER_SLOTS
        .filter_map(|device_index| match probe(transport, device_index) {
            Probe::Lighting(name) => Some((device_index, name)),
            _ => None,
        })
        .collect()
}

fn probe<T: Transport>(transport: &mut T, device_index: u8) -> Probe {
    let mut device =
        Device::new(transport, device_index, ReportKind::Long).with_timeout(SCAN_TIMEOUT);
    match device.protocol_version() {
        Ok(_) => {}
        Err(DeviceError::Hidpp10(_)) => return Probe::Hidpp10,
        Err(_) => return Probe::Silent,
    }
    let has_lighting = [effects::FEATURE, brightness::FEATURE]
        .into_iter()
        .any(|feature| device.supports(feature).unwrap_or(false));
    if !has_lighting {
        return Probe::NoLighting;
    }
    match device.name() {
        Ok(name) if !name.trim().is_empty() => Probe::Lighting(name),
        _ => Probe::Lighting(UNNAMED.to_owned()),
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

    fn reply(device_index: u8, feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
        Frame::request(
            ReportKind::Long,
            device_index,
            feature_index,
            function,
            SOFTWARE_ID,
            params,
        )
        .unwrap()
        .to_bytes()
    }

    /// What a keyboard with effects and the name "Kb" answers to a probe.
    fn queue_keyboard(transport: &mut MockTransport, device_index: u8) {
        transport.queue_report(reply(device_index, 0, 1, &[4, 2, 1]));
        transport.queue_report(reply(device_index, 0, 0, &[EFFECTS]));
        transport.queue_report(reply(device_index, 0, 0, &[NAME]));
        transport.queue_report(reply(device_index, NAME, 0, &[2]));
        transport.queue_report(reply(device_index, NAME, 1, b"Kb"));
    }

    fn queue_no_answer(transport: &mut MockTransport) {
        transport.queue_read_error(TransportError::Io("no answer".to_owned()));
    }

    #[test]
    fn device_at_the_direct_index_ends_the_search() {
        let mut transport = MockTransport::new();
        queue_keyboard(&mut transport, DEVICE_INDEX_DIRECT);

        assert_eq!(
            lighting_devices(&mut transport),
            vec![(DEVICE_INDEX_DIRECT, "Kb".to_owned())]
        );
        assert_eq!(transport.written().len(), 5);
    }

    #[test]
    fn slots_are_looked_at_when_the_direct_index_gives_no_answer() {
        let mut transport = MockTransport::new();
        queue_no_answer(&mut transport);
        queue_no_answer(&mut transport); // slot 1
        queue_keyboard(&mut transport, 2);
        for _ in 3..=6 {
            queue_no_answer(&mut transport);
        }

        assert_eq!(lighting_devices(&mut transport), vec![(2, "Kb".to_owned())]);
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
        assert_eq!(controller.close(), Ok(()));
    }
}
