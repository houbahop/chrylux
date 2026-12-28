// SPDX-License-Identifier: GPL-3.0-or-later

//! The battery of a device, HID++ feature `0x1001`.
//!
//! The device reports the voltage of its battery and whether it is being
//! charged. It does not report how full the battery is. That figure is
//! estimated here from the voltage, along a general curve of a lithium
//! cell. How the voltage falls as a battery empties differs from one
//! device to the next, so the estimate is a rough one, and it is not made
//! while the battery is being charged, when the voltage is above what the
//! charge alone would give.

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

/// How full a lithium cell is at a voltage, as millivolts and percent: a
/// general curve of such a cell that is drained slowly, from the voltage
/// of a full cell down to one at which devices switch off. Between two
/// points the curve is taken as a straight line.
const CURVE: [(u16, u8); 12] = [
    (3500, 0),
    (3610, 5),
    (3690, 10),
    (3730, 20),
    (3770, 30),
    (3800, 40),
    (3840, 50),
    (3870, 60),
    (3950, 70),
    (4020, 80),
    (4110, 90),
    (4200, 100),
];

/// How full a cell with this voltage is along [`CURVE`], in percent.
fn percent_at(millivolts: u16) -> u8 {
    let mut points = CURVE.iter().copied();
    let Some((mut low, mut from)) = points.next() else {
        return 0;
    };
    if millivolts <= low {
        return from;
    }
    for (high, to) in points {
        if millivolts <= high {
            let span = u32::from(high - low);
            let gained = u32::from(millivolts - low) * u32::from(to - from);
            // Rounded to the nearest percent.
            let step = u8::try_from((gained + span / 2) / span).unwrap_or(to - from);
            return from + step;
        }
        (low, from) = (high, to);
    }
    from
}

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

impl Battery {
    /// An estimate of how full the battery is, in percent.
    ///
    /// On battery it is read off a general curve of a lithium cell at the
    /// voltage the device reports. A battery that the device calls full
    /// is at 100. There is no estimate while the device has power from
    /// outside otherwise: the voltage of a battery that is being charged
    /// says little about its charge.
    #[must_use]
    pub fn estimated_percent(&self) -> Option<u8> {
        match self.supply {
            Supply::Battery => Some(percent_at(self.millivolts)),
            Supply::Full => Some(100),
            _ => None,
        }
    }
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
    fn curve_rises_from_empty_to_full() {
        assert_eq!(CURVE.first(), Some(&(3500, 0)));
        assert_eq!(CURVE.last(), Some(&(4200, 100)));
        for pair in CURVE.windows(2) {
            assert!(pair[0].0 < pair[1].0 && pair[0].1 < pair[1].1, "{pair:?}");
        }
    }

    #[test]
    fn percent_follows_the_curve() {
        for (millivolts, percent) in CURVE {
            assert_eq!(percent_at(millivolts), percent);
        }
        // Outside the curve the figure stays at its ends.
        assert_eq!(percent_at(1), 0);
        assert_eq!(percent_at(3499), 0);
        assert_eq!(percent_at(4201), 100);
        assert_eq!(percent_at(u16::MAX), 100);
        // Between two points, rounded to the nearest percent.
        assert_eq!(percent_at(3785), 35);
        assert_eq!(percent_at(3501), 0);
        assert_eq!(percent_at(3599), 5);
        assert_eq!(percent_at(4155), 95);
        // A higher voltage never gives a lower figure.
        let mut last = 0;
        for millivolts in 0..=u16::MAX {
            let percent = percent_at(millivolts);
            assert!(percent >= last && percent <= 100, "{millivolts}");
            last = percent;
        }
    }

    #[test]
    fn estimate_is_made_on_battery_and_for_a_full_battery_only() {
        let battery = |millivolts, supply| Battery { millivolts, supply };
        assert_eq!(battery(3785, Supply::Battery).estimated_percent(), Some(35));
        // The device says that the battery is full, whatever the voltage.
        assert_eq!(battery(4100, Supply::Full).estimated_percent(), Some(100));
        assert_eq!(battery(4100, Supply::Charging).estimated_percent(), None);
        assert_eq!(battery(4100, Supply::NotCharging).estimated_percent(), None);
        assert_eq!(battery(4100, Supply::Unknown).estimated_percent(), None);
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
