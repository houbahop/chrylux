// SPDX-License-Identifier: GPL-3.0-or-later

//! The battery of a device, HID++ feature `0x1001`.
//!
//! The device reports the voltage of its battery and whether it is being
//! charged. It does not report how full the battery is, and no such figure
//! is worked out here: how the voltage falls as a battery empties differs
//! from one device to the next.

use chrylux_device::Device;
use chrylux_policy::FeatureId;
use chrylux_transport::Transport;

use crate::InfoError;

/// The HID++ feature behind this module.
pub const FEATURE: FeatureId = FeatureId(0x1001);

const GET_VOLTAGE: u8 = 0;

/// Set in the status byte while the device has power from outside.
const EXTERNAL_POWER: u8 = 0x80;

/// The part of the status byte that says what the charger does.
const CHARGE_STATE: u8 = 0x07;

/// Where a device takes its power from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Supply {
    /// From its battery.
    Battery,
    /// From outside, and the battery is being charged.
    Charging,
    /// From outside, and the battery is full.
    Full,
    /// From outside, and the battery is not being charged.
    NotCharging,
    /// From outside, in a state this crate does not know.
    Unknown,
}

impl Supply {
    /// Reads the status byte of the device.
    ///
    /// Of these states, only the one on battery was seen on a device, a
    /// keyboard that reported `0x00` there. The others follow what is
    /// publicly known about the feature.
    const fn from_status(status: u8) -> Self {
        if status & EXTERNAL_POWER == 0 {
            return Self::Battery;
        }
        match status & CHARGE_STATE {
            0 => Self::Charging,
            1 => Self::Full,
            2 => Self::NotCharging,
            _ => Self::Unknown,
        }
    }
}

/// What a device reports about its battery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    /// The voltage of the battery in millivolts.
    pub millivolts: u16,
    /// Where the device takes its power from.
    pub supply: Supply,
}

/// Reads the battery of the device.
///
/// A voltage of zero is not one a battery has, and is taken as a reply
/// without content.
pub fn read<T: Transport>(device: &mut Device<T>) -> Result<Battery, InfoError> {
    let reply = device.call(FEATURE, GET_VOLTAGE, &[])?;
    let [high, low, status, ..] = reply.params() else {
        return Err(InfoError::MalformedReply);
    };
    let millivolts = u16::from_be_bytes([*high, *low]);
    if millivolts == 0 {
        return Err(InfoError::MalformedReply);
    }
    Ok(Battery {
        millivolts,
        supply: Supply::from_status(*status),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{device, long, lookup_reply, requests};
    use chrylux_device::DeviceError;
    use chrylux_transport::mock::MockTransport;

    const INDEX: u8 = 0x06;

    #[test]
    fn voltage_and_supply_are_read() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        // As a keyboard on battery reported it.
        transport.queue_report(long(INDEX, GET_VOLTAGE, &[0x0E, 0xC9, 0x00]));
        assert_eq!(
            read(&mut device(&mut transport)),
            Ok(Battery {
                millivolts: 3785,
                supply: Supply::Battery
            })
        );
        assert_eq!(requests(&transport), vec![long(INDEX, GET_VOLTAGE, &[])]);
    }

    #[test]
    fn supply_follows_the_status_byte() {
        assert_eq!(Supply::from_status(0x00), Supply::Battery);
        // Without power from outside the rest says nothing.
        assert_eq!(Supply::from_status(0x01), Supply::Battery);
        assert_eq!(Supply::from_status(0x80), Supply::Charging);
        assert_eq!(Supply::from_status(0x81), Supply::Full);
        assert_eq!(Supply::from_status(0x82), Supply::NotCharging);
        assert_eq!(Supply::from_status(0x87), Supply::Unknown);
        // Bits outside the two parts do not change the reading.
        assert_eq!(Supply::from_status(0x98), Supply::Charging);
    }

    #[test]
    fn voltage_of_zero_is_rejected() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport.queue_report(long(INDEX, GET_VOLTAGE, &[0x00, 0x00, 0x80]));
        assert_eq!(
            read(&mut device(&mut transport)),
            Err(InfoError::MalformedReply)
        );
    }

    #[test]
    fn device_without_the_feature_is_told_apart() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(0));
        assert_eq!(
            read(&mut device(&mut transport)),
            Err(InfoError::Device(DeviceError::FeatureNotSupported(FEATURE)))
        );
    }
}
