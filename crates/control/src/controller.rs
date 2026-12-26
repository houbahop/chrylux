// SPDX-License-Identifier: GPL-3.0-or-later

//! Finding devices and holding the session with one of them.

use std::marker::PhantomData;
use std::time::Duration;

use chrylux_device::{Device, DeviceError};
use chrylux_hidpp::{DEVICE_INDEX_DIRECT, ReportKind};
use chrylux_lighting::{brightness, effects};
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

        // A device answers at the direct index itself. A receiver answers
        // there with a HID++ 1.0 error and has its devices in the slots.
        let indexes: Vec<u8> = match probe(&mut transport, DEVICE_INDEX_DIRECT) {
            Probe::Lighting(name) => {
                self.add(name, interface, DEVICE_INDEX_DIRECT);
                return;
            }
            Probe::NoLighting => return,
            Probe::Hidpp10 => RECEIVER_SLOTS.collect(),
            Probe::Silent => return,
        };
        for device_index in indexes {
            if let Probe::Lighting(name) = probe(&mut transport, device_index) {
                self.add(name, interface, device_index);
            }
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

fn probe(transport: &mut HidTransport, device_index: u8) -> Probe {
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
