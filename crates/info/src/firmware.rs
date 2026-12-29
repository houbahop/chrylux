// SPDX-License-Identifier: GPL-3.0-or-later

//! The firmware of a device, HID++ feature `0x0003`.
//!
//! A device has several parts with a version of their own, such as its
//! main firmware and its bootloader. This module reads how many there are
//! and the version of each.
//!
//! The reply that carries the number of parts also carries a number that
//! is unique to the device. Only the number of parts is taken from it. The
//! function that reads the serial number is not used, and the allowlist
//! refuses it.

use std::fmt;

use chrylux_device::Device;
use chrylux_policy::FeatureId;
use chrylux_transport::Transport;

use crate::InfoError;

/// The HID++ feature behind this module.
pub const FEATURE: FeatureId = FeatureId(0x0003);

const GET_DEVICE_INFO: u8 = 0;
const GET_FIRMWARE_INFO: u8 = 1;

/// How many parts are read at most, whatever number the device reports.
pub const MAX_PARTS: u8 = 16;

/// What a part of a device is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The main firmware.
    Application,
    /// The bootloader.
    Bootloader,
    /// The hardware.
    Hardware,
    /// Another part, with the number the device gives its kind.
    Other(u8),
}

impl Kind {
    const fn from_number(number: u8) -> Self {
        match number {
            0 => Self::Application,
            1 => Self::Bootloader,
            2 => Self::Hardware,
            other => Self::Other(other),
        }
    }
}

/// One part of a device and its version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// What the part is.
    pub kind: Kind,
    /// The short name of the firmware, up to three letters or digits, or
    /// nothing if the device gave none.
    pub name: String,
    /// The first number of the version, as the device sent it.
    pub number: u8,
    /// The second number of the version, as the device sent it.
    pub revision: u8,
    /// The build number of the firmware.
    pub build: u16,
    /// Whether this is the firmware the device runs at the moment.
    pub active: bool,
}

impl Part {
    /// The version, such as `09.04`. Each of its two numbers is sent with
    /// one decimal digit in every four bits, so it is written as the
    /// device sent it.
    pub fn version(&self) -> String {
        format!("{:02x}.{:02x}", self.number, self.revision)
    }

    /// The build, such as `0042`, written as the device sent it.
    pub fn build_text(&self) -> String {
        format!("{:04x}", self.build)
    }

    /// Whether the device reported nothing about this part but its kind.
    pub fn is_blank(&self) -> bool {
        self.name.is_empty() && self.number == 0 && self.revision == 0 && self.build == 0
    }
}

/// Writes the part as `MPK 09.04, build 0042`. A part without a name and
/// without a version is written as its build alone.
impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.name.is_empty() {
            write!(f, "{} ", self.name)?;
        }
        if !self.name.is_empty() || self.number != 0 || self.revision != 0 {
            write!(f, "{}, ", self.version())?;
        }
        write!(f, "build {}", self.build_text())
    }
}

/// Reads the parts of the device, in the order the device has them. At
/// most [`MAX_PARTS`] are read.
pub fn parts<T: Transport>(device: &mut Device<T>) -> Result<Vec<Part>, InfoError> {
    let reply = device.call(FEATURE, GET_DEVICE_INFO, &[])?;
    // What follows the count names this one device, and is not looked at.
    let Some(count) = reply.params().first().copied() else {
        return Err(InfoError::MalformedReply);
    };

    let count = count.min(MAX_PARTS);
    let mut parts = Vec::with_capacity(usize::from(count));
    for index in 0..count {
        let reply = device.call(FEATURE, GET_FIRMWARE_INFO, &[index])?;
        let [
            kind,
            first,
            second,
            third,
            number,
            revision,
            build_high,
            build_low,
            flags,
            ..,
        ] = reply.params()
        else {
            return Err(InfoError::MalformedReply);
        };
        parts.push(Part {
            kind: Kind::from_number(kind & 0x0F),
            name: name([*first, *second, *third]),
            number: *number,
            revision: *revision,
            build: u16::from_be_bytes([*build_high, *build_low]),
            active: flags & 0x01 != 0,
        });
    }
    Ok(parts)
}

/// The short name in `bytes`, or nothing unless all of it is letters and
/// digits. Bytes of zero after the name are left out.
fn name(bytes: [u8; 3]) -> String {
    let length = bytes
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |last| last + 1);
    let used = bytes.get(..length).unwrap_or(&[]);
    if used.iter().all(u8::is_ascii_alphanumeric) {
        used.iter().map(|byte| char::from(*byte)).collect()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{device, long, lookup_reply, requests};
    use chrylux_transport::mock::MockTransport;

    const INDEX: u8 = 0x02;

    /// The reply with the number of parts. The rest stands for what names
    /// one device.
    fn count_reply(count: u8) -> Vec<u8> {
        long(
            INDEX,
            GET_DEVICE_INFO,
            &[count, 0xAA, 0xBB, 0xCC, 0xDD, 0x00, 0x0E],
        )
    }

    #[test]
    fn parts_are_read_in_the_order_of_the_device() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport.queue_report(count_reply(3));
        // As a keyboard reported them.
        transport.queue_report(long(
            INDEX,
            GET_FIRMWARE_INFO,
            &[0x01, b'B', b'O', b'T', 0x77, 0x02, 0x00, 0x39, 0x00],
        ));
        transport.queue_report(long(
            INDEX,
            GET_FIRMWARE_INFO,
            &[0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA9, 0x00],
        ));
        transport.queue_report(long(
            INDEX,
            GET_FIRMWARE_INFO,
            &[0x00, b'M', b'P', b'K', 0x09, 0x04, 0x00, 0x42, 0x01],
        ));

        let parts = parts(&mut device(&mut transport)).unwrap();
        assert_eq!(
            parts,
            vec![
                Part {
                    kind: Kind::Bootloader,
                    name: "BOT".to_owned(),
                    number: 0x77,
                    revision: 0x02,
                    build: 0x0039,
                    active: false,
                },
                Part {
                    kind: Kind::Other(5),
                    name: String::new(),
                    number: 0,
                    revision: 0,
                    build: 0x00A9,
                    active: false,
                },
                Part {
                    kind: Kind::Application,
                    name: "MPK".to_owned(),
                    number: 0x09,
                    revision: 0x04,
                    build: 0x0042,
                    active: true,
                },
            ]
        );
        assert_eq!(parts[0].to_string(), "BOT 77.02, build 0039");
        assert_eq!(parts[1].to_string(), "build 00a9");
        assert_eq!(parts[2].to_string(), "MPK 09.04, build 0042");
        assert_eq!(
            requests(&transport),
            vec![
                long(INDEX, GET_DEVICE_INFO, &[]),
                long(INDEX, GET_FIRMWARE_INFO, &[0]),
                long(INDEX, GET_FIRMWARE_INFO, &[1]),
                long(INDEX, GET_FIRMWARE_INFO, &[2]),
            ]
        );
    }

    #[test]
    fn no_more_parts_are_read_than_the_limit() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport.queue_report(count_reply(200));
        for _ in 0..MAX_PARTS {
            transport.queue_report(long(INDEX, GET_FIRMWARE_INFO, &[0x08]));
        }
        let parts = parts(&mut device(&mut transport)).unwrap();
        assert_eq!(parts.len(), usize::from(MAX_PARTS));
        assert!(parts.iter().all(Part::is_blank));
        // The count and one request for each part.
        assert_eq!(requests(&transport).len(), usize::from(MAX_PARTS) + 1);
    }

    #[test]
    fn name_is_kept_only_if_it_is_letters_and_digits() {
        assert_eq!(name(*b"MPK"), "MPK");
        assert_eq!(name(*b"U1\0"), "U1");
        assert_eq!(name([0, 0, 0]), "");
        assert_eq!(name(*b"<b>"), "");
        assert_eq!(name(*b"A B"), "");
        assert_eq!(name([b'A', 0, b'B']), "");
        assert_eq!(name([0xC3, 0xA4, b'x']), "");
        assert_eq!(name([0x1B, b'[', b'm']), "");
    }

    #[test]
    fn part_with_nothing_but_its_kind_is_blank() {
        let mut part = Part {
            kind: Kind::Other(8),
            name: String::new(),
            number: 0,
            revision: 0,
            build: 0,
            active: false,
        };
        assert!(part.is_blank());
        part.build = 1;
        assert!(!part.is_blank());
    }
}
