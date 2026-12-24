// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal HID report descriptor reading.
//!
//! A descriptor is a sequence of items. Chrylux only needs to know which
//! report IDs an interface declares, to tell whether it carries HID++ and
//! which report sizes it accepts. The descriptor comes from the device, so it
//! is untrusted: a truncated or nonsensical descriptor ends the scan early and
//! never panics.

const LONG_ITEM_PREFIX: u8 = 0xFE;
/// Global item, tag "Report ID". The two low bits hold the data size.
const REPORT_ID_PREFIX: u8 = 0x84;

/// Returns the report IDs a descriptor declares, in order of first appearance.
pub fn report_ids(descriptor: &[u8]) -> Vec<u8> {
    let mut ids = Vec::new();
    let mut rest = descriptor;

    while let [prefix, tail @ ..] = rest {
        if *prefix == LONG_ITEM_PREFIX {
            // Long item: data size, tag, then the data.
            let [size, _tag, data @ ..] = tail else {
                break;
            };
            let Some(after) = data.get(usize::from(*size)..) else {
                break;
            };
            rest = after;
            continue;
        }

        let size = match prefix & 0x03 {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 4,
        };
        let Some(data) = tail.get(..size) else {
            break;
        };
        if prefix & 0xFC == REPORT_ID_PREFIX
            && let Some(id) = data.first()
            && !ids.contains(id)
        {
            ids.push(*id);
        }
        rest = tail.get(size..).unwrap_or(&[]);
    }

    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vendor collection with one 20 byte report, ID 0x11, in and out.
    const LONG_ONLY: &[u8] = &[
        0x06, 0x43, 0xFF, // Usage Page (vendor 0xFF43)
        0x0A, 0x02, 0x02, // Usage (0x0202)
        0xA1, 0x01, // Collection (Application)
        0x85, 0x11, //   Report ID (0x11)
        0x75, 0x08, //   Report Size (8)
        0x95, 0x13, //   Report Count (19)
        0x15, 0x00, //   Logical Minimum (0)
        0x26, 0xFF, 0x00, //   Logical Maximum (255)
        0x09, 0x02, //   Usage (2)
        0x81, 0x00, //   Input
        0x09, 0x02, //   Usage (2)
        0x91, 0x00, //   Output
        0xC0, // End Collection
    ];

    #[test]
    fn finds_the_report_id_of_a_vendor_collection() {
        assert_eq!(report_ids(LONG_ONLY), vec![0x11]);
    }

    #[test]
    fn lists_each_id_once_in_order() {
        let descriptor = [
            0x85, 0x10, 0x81, 0x00, 0x85, 0x11, 0x81, 0x00, 0x85, 0x10, 0x91, 0x00,
        ];
        assert_eq!(report_ids(&descriptor), vec![0x10, 0x11]);
    }

    #[test]
    fn descriptor_without_report_ids_yields_nothing() {
        assert_eq!(report_ids(&[]), Vec::<u8>::new());
        assert_eq!(
            report_ids(&[0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0]),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn data_bytes_that_look_like_a_report_id_item_are_skipped() {
        // Logical Maximum with the two data bytes 0x85 0x12, then a real Report ID 0x11.
        assert_eq!(report_ids(&[0x26, 0x85, 0x12, 0x85, 0x11]), vec![0x11]);
        // A four byte item (size code 3) hides 0x85 0x10 as well.
        assert_eq!(
            report_ids(&[0x27, 0x85, 0x10, 0x85, 0x10, 0x85, 0x12]),
            vec![0x12]
        );
    }

    #[test]
    fn long_items_are_skipped() {
        assert_eq!(
            report_ids(&[0xFE, 0x03, 0x00, 0x85, 0x10, 0x00, 0x85, 0x11]),
            vec![0x11]
        );
    }

    #[test]
    fn truncated_descriptors_end_the_scan() {
        assert_eq!(report_ids(&[0x85]), Vec::<u8>::new());
        assert_eq!(report_ids(&[0x85, 0x10, 0x26, 0xFF]), vec![0x10]);
        assert_eq!(report_ids(&[0x85, 0x10, 0xFE]), vec![0x10]);
        assert_eq!(
            report_ids(&[0x85, 0x10, 0xFE, 0x09, 0x00, 0x01]),
            vec![0x10]
        );
    }

    #[test]
    fn never_panics_on_arbitrary_input() {
        for a in 0..=u8::MAX {
            for b in 0..=u8::MAX {
                let _ = report_ids(&[a, b]);
                let _ = report_ids(&[a, b, a]);
                let _ = report_ids(&[0xFE, a, b, a, b]);
            }
        }
    }
}
