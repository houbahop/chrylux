// SPDX-License-Identifier: GPL-3.0-or-later

//! Overall brightness of the lighting, HID++ feature `0x8040`.

use chrylux_device::Device;
use chrylux_policy::FeatureId;
use chrylux_transport::Transport;

use crate::LightingError;

/// The HID++ feature behind this module.
pub const FEATURE: FeatureId = FeatureId(0x8040);

const GET_INFO: u8 = 0;
const GET_BRIGHTNESS: u8 = 1;
const SET_BRIGHTNESS: u8 = 2;

/// The brightness values a device accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrightnessRange {
    /// Lowest brightness.
    pub min: u16,
    /// Highest brightness.
    pub max: u16,
    /// Number of steps the device divides the range into, or 0 if it does
    /// not report any.
    pub steps: u8,
}

impl BrightnessRange {
    /// Whether `value` lies in the range.
    pub const fn contains(&self, value: u16) -> bool {
        self.min <= value && value <= self.max
    }

    /// The values the device tells apart, lowest first, or nothing if it
    /// reports no steps.
    ///
    /// The device reports how many levels it has, not which. A keyboard
    /// that reports 5 steps up to 100 was seen to keep 0, 12, 25, 50 and
    /// 100: each level is half the one above it, and the lowest value of
    /// the range is a level of its own. A value between two levels is taken
    /// as the lower one, so the halves are rounded up here. Such a keyboard
    /// keeps the 13 it is sent as 12.
    pub fn levels(&self) -> Vec<u16> {
        if self.steps < 2 {
            return Vec::new();
        }
        let mut levels = vec![self.min];
        for halvings in (0..u32::from(self.steps) - 1).rev() {
            let level = self.max.div_ceil(1 << halvings);
            if levels.last().is_some_and(|below| level > *below) {
                levels.push(level);
            }
        }
        levels
    }
}

/// Reads the range of brightness values the device accepts.
pub fn range<T: Transport>(device: &mut Device<T>) -> Result<BrightnessRange, LightingError> {
    let reply = device.call(FEATURE, GET_INFO, &[])?;
    let [
        max_high,
        max_low,
        steps,
        _capabilities,
        min_high,
        min_low,
        ..,
    ] = reply.params()
    else {
        return Err(LightingError::MalformedReply);
    };
    let range = BrightnessRange {
        min: u16::from_be_bytes([*min_high, *min_low]),
        max: u16::from_be_bytes([*max_high, *max_low]),
        steps: steps & 0x0F,
    };
    if range.min > range.max {
        return Err(LightingError::MalformedReply);
    }
    Ok(range)
}

/// Reads the current brightness.
pub fn get<T: Transport>(device: &mut Device<T>) -> Result<u16, LightingError> {
    let reply = device.call(FEATURE, GET_BRIGHTNESS, &[])?;
    let [high, low, ..] = reply.params() else {
        return Err(LightingError::MalformedReply);
    };
    Ok(u16::from_be_bytes([*high, *low]))
}

/// Sets the brightness.
///
/// The range is read from the device first. A value outside of it is
/// refused without being sent.
pub fn set<T: Transport>(device: &mut Device<T>, value: u16) -> Result<(), LightingError> {
    let range = range(device)?;
    if !range.contains(value) {
        return Err(LightingError::OutOfRange {
            value,
            min: range.min,
            max: range.max,
        });
    }
    device.call(FEATURE, SET_BRIGHTNESS, &value.to_be_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{device, long, lookup_reply, requests};
    use chrylux_transport::mock::MockTransport;

    const INDEX: u8 = 0x14;

    #[test]
    fn range_is_read_from_the_device() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport.queue_report(long(INDEX, GET_INFO, &[0x00, 0x64, 0x25, 0x03, 0x00, 0x0A]));

        assert_eq!(
            range(&mut device(&mut transport)),
            Ok(BrightnessRange {
                min: 10,
                max: 100,
                steps: 5
            })
        );
    }

    #[test]
    fn levels_halve_from_the_highest_down() {
        let range = |min, max, steps| BrightnessRange { min, max, steps };

        assert_eq!(range(0, 100, 5).levels(), [0, 13, 25, 50, 100]);
        assert_eq!(range(0, 255, 3).levels(), [0, 128, 255]);
        // A half at or below the lowest value is not a level of its own.
        assert_eq!(range(30, 100, 5).levels(), [30, 50, 100]);
        assert_eq!(range(0, 2, 15).levels(), [0, 1, 2]);
        assert_eq!(range(0, 100, 0).levels(), []);
        assert_eq!(range(0, 100, 1).levels(), []);
    }

    #[test]
    fn range_with_minimum_above_maximum_is_rejected() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport.queue_report(long(INDEX, GET_INFO, &[0x00, 0x10, 0x00, 0x00, 0x00, 0x20]));

        assert_eq!(
            range(&mut device(&mut transport)),
            Err(LightingError::MalformedReply)
        );
    }

    #[test]
    fn brightness_is_read() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport.queue_report(long(INDEX, GET_BRIGHTNESS, &[0x01, 0x2C]));

        assert_eq!(get(&mut device(&mut transport)), Ok(300));
    }

    #[test]
    fn brightness_in_range_is_sent() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport.queue_report(long(INDEX, GET_INFO, &[0x00, 0x64, 0x05, 0x03, 0x00, 0x00]));
        transport.queue_report(long(INDEX, SET_BRIGHTNESS, &[]));

        assert_eq!(set(&mut device(&mut transport), 75), Ok(()));
        assert_eq!(
            requests(&transport),
            vec![
                long(INDEX, GET_INFO, &[]),
                long(INDEX, SET_BRIGHTNESS, &[0x00, 0x4B]),
            ]
        );
    }

    #[test]
    fn brightness_out_of_range_is_not_sent() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport.queue_report(long(INDEX, GET_INFO, &[0x00, 0x64, 0x05, 0x03, 0x00, 0x0A]));

        assert_eq!(
            set(&mut device(&mut transport), 101),
            Err(LightingError::OutOfRange {
                value: 101,
                min: 10,
                max: 100
            })
        );
        assert_eq!(requests(&transport), vec![long(INDEX, GET_INFO, &[])]);
    }
}
