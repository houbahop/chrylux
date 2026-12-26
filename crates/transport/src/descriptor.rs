// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal HID report descriptor reading.
//!
//! A descriptor is a sequence of items. Chrylux reads two things from it:
//! which report IDs an interface declares for input and for output, and which
//! usage pages its top-level collections belong to. The descriptor comes from
//! the device, so it is untrusted and nothing here can panic.

const LONG_ITEM_PREFIX: u8 = 0xFE;

// Item prefixes without the two size bits.
const INPUT: u8 = 0x80;
const OUTPUT: u8 = 0x90;
const COLLECTION: u8 = 0xA0;
const END_COLLECTION: u8 = 0xC0;
const USAGE_PAGE: u8 = 0x04;
const REPORT_ID: u8 = 0x84;
const PUSH: u8 = 0xA4;
const POP: u8 = 0xB4;
const USAGE: u8 = 0x08;
const USAGE_MINIMUM: u8 = 0x18;
const USAGE_MAXIMUM: u8 = 0x28;
const DELIMITER: u8 = 0xA8;

/// Bits of an item prefix that hold the item type. Zero means a main item.
const TYPE_MASK: u8 = 0x0C;

/// First vendor-defined usage page.
const VENDOR_USAGE_PAGE_START: u16 = 0xFF00;

/// One descriptor item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    /// A short item: its prefix without the size bits, and its data.
    Short { kind: u8, data: &'a [u8] },
    /// A long item. The HID specification reserves these.
    Long,
}

/// Where the usage page of a usage comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageSource {
    /// A four byte usage names its usage page itself.
    Own(u16),
    /// A shorter usage takes the global usage page. This is the page that
    /// was in effect when the usage was declared.
    Global(Option<u16>),
}

/// The descriptor ends in the middle of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Truncated;

/// Walks the items of a descriptor. Stops after the first truncated item.
struct Items<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for Items<'a> {
    type Item = Result<Token<'a>, Truncated>;

    fn next(&mut self) -> Option<Self::Item> {
        let [prefix, tail @ ..] = self.rest else {
            return None;
        };

        if *prefix == LONG_ITEM_PREFIX {
            // Long item: data size, tag, then the data.
            let after = match tail {
                [size, _tag, data @ ..] => data.get(usize::from(*size)..),
                _ => None,
            };
            return Some(match after {
                Some(after) => {
                    self.rest = after;
                    Ok(Token::Long)
                }
                None => {
                    self.rest = &[];
                    Err(Truncated)
                }
            });
        }

        let size = match prefix & 0x03 {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 4,
        };
        Some(match tail.split_at_checked(size) {
            Some((data, after)) => {
                self.rest = after;
                Ok(Token::Short {
                    kind: prefix & 0xFC,
                    data,
                })
            }
            None => {
                self.rest = &[];
                Err(Truncated)
            }
        })
    }
}

/// Reads item data as an unsigned little-endian number.
fn value(data: &[u8]) -> u32 {
    data.iter()
        .rev()
        .fold(0u32, |acc, byte| (acc << 8) | u32::from(*byte))
}

/// Report IDs a descriptor declares, by direction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportIds {
    /// IDs of reports the device sends.
    pub input: Vec<u8>,
    /// IDs of reports the device accepts.
    pub output: Vec<u8>,
}

/// Returns the report IDs a descriptor declares for input and output
/// reports, each in order of first appearance.
///
/// A truncated descriptor ends the scan: what was found up to there is
/// returned.
pub fn report_ids(descriptor: &[u8]) -> ReportIds {
    let mut ids = ReportIds::default();
    let mut current: Option<u8> = None;
    let mut stack: Vec<Option<u8>> = Vec::new();

    for token in (Items { rest: descriptor }) {
        let (kind, data) = match token {
            Ok(Token::Short { kind, data }) => (kind, data),
            Ok(Token::Long) => continue,
            Err(Truncated) => break,
        };
        match kind {
            REPORT_ID => current = data.first().copied().filter(|id| *id != 0),
            PUSH => stack.push(current),
            POP => current = stack.pop().unwrap_or(current),
            INPUT => remember(&mut ids.input, current),
            OUTPUT => remember(&mut ids.output, current),
            _ => {}
        }
    }

    ids
}

fn remember(ids: &mut Vec<u8>, id: Option<u8>) {
    if let Some(id) = id
        && !ids.contains(&id)
    {
        ids.push(id);
    }
}

/// Returns the usage page of every top-level collection, in order.
///
/// Returns `None` whenever the descriptor does not allow a certain answer:
/// it is truncated, unbalanced, uses long items, or a top-level collection
/// is not preceded by exactly one plain usage. Global state saved with Push
/// and restored with Pop is followed.
///
/// The HID specification joins a usage with the usage page that is in effect
/// at the following main item. Some parsers use the page that was in effect
/// at the usage instead. A top-level collection where the two differ is not
/// classified.
pub fn top_level_usage_pages(descriptor: &[u8]) -> Option<Vec<u16>> {
    let mut pages = Vec::new();
    let mut depth: usize = 0;

    // Global state.
    let mut page: Option<u16> = None;
    let mut stack: Vec<Option<u16>> = Vec::new();

    // Local state, valid until the next main item.
    let mut usages: usize = 0;
    let mut source: Option<UsageSource> = None;
    let mut ambiguous = false;

    for token in (Items { rest: descriptor }) {
        let Ok(Token::Short { kind, data }) = token else {
            return None;
        };

        match kind {
            USAGE_PAGE => {
                if data.is_empty() {
                    return None;
                }
                page = Some(u16::try_from(value(data)).ok()?);
            }
            PUSH => stack.push(page),
            POP => page = stack.pop()?,
            USAGE => {
                if data.is_empty() {
                    return None;
                }
                usages += 1;
                // A four byte usage carries its own usage page in the high half.
                source = Some(if data.len() == 4 {
                    UsageSource::Own(u16::try_from(value(data) >> 16).ok()?)
                } else {
                    UsageSource::Global(page)
                });
            }
            USAGE_MINIMUM | USAGE_MAXIMUM | DELIMITER => ambiguous = true,
            COLLECTION => {
                if depth == 0 {
                    if ambiguous || usages != 1 {
                        return None;
                    }
                    pages.push(match source? {
                        UsageSource::Own(own) => own,
                        UsageSource::Global(at_usage) if at_usage == page => page?,
                        UsageSource::Global(_) => return None,
                    });
                }
                depth += 1;
            }
            END_COLLECTION => depth = depth.checked_sub(1)?,
            _ => {}
        }

        if kind & TYPE_MASK == 0 {
            // Main items consume the local state.
            usages = 0;
            source = None;
            ambiguous = false;
        }
    }

    (depth == 0).then_some(pages)
}

/// Whether every top-level collection of a descriptor is vendor-defined.
///
/// False if the descriptor has no top-level collection or cannot be
/// classified with certainty.
pub fn is_vendor_only(descriptor: &[u8]) -> bool {
    top_level_usage_pages(descriptor).is_some_and(|pages| {
        !pages.is_empty() && pages.iter().all(|page| *page >= VENDOR_USAGE_PAGE_START)
    })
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

    /// A keyboard collection followed by a vendor collection.
    const KEYBOARD_AND_VENDOR: &[u8] = &[
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x06, // Usage (Keyboard)
        0xA1, 0x01, // Collection (Application)
        0x85, 0x01, //   Report ID (1)
        0x81, 0x00, //   Input
        0xC0, // End Collection
        0x06, 0x43, 0xFF, // Usage Page (vendor 0xFF43)
        0x09, 0x02, // Usage (2)
        0xA1, 0x01, // Collection (Application)
        0x85, 0x11, //   Report ID (0x11)
        0x81, 0x00, //   Input
        0x91, 0x00, //   Output
        0xC0, // End Collection
    ];

    /// The vendor page is pushed aside and restored: the second collection is a keyboard.
    const PUSH_POP_KEYBOARD: &[u8] = &[
        0x05, 0x01, // Usage Page (Generic Desktop)
        0xA4, // Push
        0x06, 0x43, 0xFF, // Usage Page (vendor 0xFF43)
        0x09, 0x02, // Usage (2)
        0xA1, 0x01, // Collection (Application)
        0x85, 0x11, //   Report ID (0x11)
        0x81, 0x00, //   Input
        0x91, 0x00, //   Output
        0xC0, // End Collection
        0xB4, // Pop: Generic Desktop again
        0x09, 0x06, // Usage (Keyboard)
        0xA1, 0x01, // Collection (Application)
        0x81, 0x00, //   Input
        0xC0, // End Collection
    ];

    /// The short report collection of a Logitech receiver, in the form
    /// Windows hands out the descriptor of a single collection.
    const WINDOWS_SHORT: &[u8] = &[
        0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x10, 0x09, 0x01, 0x15, 0x00, 0x26, 0xFF,
        0x00, 0x75, 0x08, 0x95, 0x06, 0x81, 0x00, 0x09, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75,
        0x08, 0x95, 0x06, 0x91, 0x00, 0xC0,
    ];

    /// The long report collection of the same receiver.
    const WINDOWS_LONG: &[u8] = &[
        0x06, 0x00, 0xFF, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x11, 0x09, 0x02, 0x15, 0x00, 0x26, 0xFF,
        0x00, 0x75, 0x08, 0x95, 0x13, 0x81, 0x00, 0x09, 0x02, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75,
        0x08, 0x95, 0x13, 0x91, 0x00, 0xC0,
    ];

    fn ids(input: &[u8], output: &[u8]) -> ReportIds {
        ReportIds {
            input: input.to_vec(),
            output: output.to_vec(),
        }
    }

    #[test]
    fn finds_input_and_output_report_ids() {
        assert_eq!(report_ids(LONG_ONLY), ids(&[0x11], &[0x11]));
        assert_eq!(report_ids(KEYBOARD_AND_VENDOR), ids(&[0x01, 0x11], &[0x11]));
    }

    #[test]
    fn receiver_collections_as_windows_describes_them_are_accepted() {
        assert!(is_vendor_only(WINDOWS_SHORT));
        assert_eq!(report_ids(WINDOWS_SHORT), ids(&[0x10], &[0x10]));
        assert!(is_vendor_only(WINDOWS_LONG));
        assert_eq!(report_ids(WINDOWS_LONG), ids(&[0x11], &[0x11]));
    }

    #[test]
    fn input_only_report_is_not_listed_as_output() {
        let descriptor = [
            0x85, 0x10, 0x81, 0x00, 0x91, 0x00, // ID 0x10: input and output
            0x85, 0x11, 0x81, 0x00, // ID 0x11: input only
            0x85, 0x12, 0x91, 0x00, // ID 0x12: output only
            0x85, 0x10, 0x81, 0x00, // ID 0x10 again
        ];
        assert_eq!(report_ids(&descriptor), ids(&[0x10, 0x11], &[0x10, 0x12]));
    }

    #[test]
    fn report_id_follows_push_and_pop() {
        let descriptor = [
            0x85, 0x10, // Report ID (0x10)
            0xA4, // Push
            0x85, 0x11, // Report ID (0x11)
            0x81, 0x00, // Input, ID 0x11
            0xB4, // Pop
            0x91, 0x00, // Output, ID 0x10 again
        ];
        assert_eq!(report_ids(&descriptor), ids(&[0x11], &[0x10]));
    }

    #[test]
    fn reports_without_an_id_are_not_listed() {
        assert_eq!(report_ids(&[]), ReportIds::default());
        assert_eq!(
            report_ids(&[0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x81, 0x00, 0xC0]),
            ReportIds::default()
        );
        // Report ID 0 is not a valid ID.
        assert_eq!(report_ids(&[0x85, 0x00, 0x81, 0x00]), ReportIds::default());
    }

    #[test]
    fn data_bytes_that_look_like_items_are_skipped() {
        // Logical Maximum with the data bytes 0x85 0x12, then Report ID 0x11 and an Input.
        assert_eq!(
            report_ids(&[0x26, 0x85, 0x12, 0x85, 0x11, 0x81, 0x00]),
            ids(&[0x11], &[])
        );
        // A four byte item (size code 3) hides 0x85 0x10 0x81 0x00.
        assert_eq!(
            report_ids(&[0x27, 0x85, 0x10, 0x81, 0x00, 0x85, 0x12, 0x91, 0x00]),
            ids(&[], &[0x12])
        );
        // A long item hides its three data bytes.
        assert_eq!(
            report_ids(&[0xFE, 0x03, 0x00, 0x85, 0x10, 0x81, 0x85, 0x11, 0x81, 0x00]),
            ids(&[0x11], &[])
        );
    }

    #[test]
    fn truncated_descriptors_end_the_report_id_scan() {
        assert_eq!(report_ids(&[0x85]), ReportIds::default());
        assert_eq!(
            report_ids(&[0x85, 0x10, 0x81, 0x00, 0x26, 0xFF]),
            ids(&[0x10], &[])
        );
        assert_eq!(
            report_ids(&[0x85, 0x10, 0x81, 0x00, 0xFE, 0x09, 0x00, 0x01]),
            ids(&[0x10], &[])
        );
    }

    #[test]
    fn usage_pages_of_top_level_collections_are_found() {
        assert_eq!(top_level_usage_pages(LONG_ONLY), Some(vec![0xFF43]));
        assert_eq!(
            top_level_usage_pages(KEYBOARD_AND_VENDOR),
            Some(vec![0x0001, 0xFF43])
        );
        assert_eq!(top_level_usage_pages(&[]), Some(vec![]));
    }

    #[test]
    fn nested_collections_do_not_count() {
        let descriptor = [
            0x06, 0x00, 0xFF, // Usage Page (vendor 0xFF00)
            0x09, 0x01, // Usage (1)
            0xA1, 0x01, // Collection (Application)
            0x05, 0x01, //   Usage Page (Generic Desktop)
            0x09, 0x06, //   Usage (Keyboard)
            0xA1, 0x00, //   Collection (Physical)
            0xC0, //   End Collection
            0xC0, // End Collection
        ];
        assert_eq!(top_level_usage_pages(&descriptor), Some(vec![0xFF00]));
    }

    #[test]
    fn usage_page_follows_push_and_pop() {
        assert_eq!(
            top_level_usage_pages(PUSH_POP_KEYBOARD),
            Some(vec![0xFF43, 0x0001])
        );
        assert!(!is_vendor_only(PUSH_POP_KEYBOARD));
    }

    #[test]
    fn usage_page_changed_between_usage_and_collection_is_not_classified() {
        // Keyboard usage, then a vendor usage page, then the collection.
        let keyboard_first = [0x05, 0x01, 0x09, 0x06, 0x06, 0x00, 0xFF, 0xA1, 0x01, 0xC0];
        assert_eq!(top_level_usage_pages(&keyboard_first), None);
        assert!(!is_vendor_only(&keyboard_first));

        // Vendor usage, then the Generic Desktop page, then the collection.
        let vendor_first = [0x06, 0x00, 0xFF, 0x09, 0x06, 0x05, 0x01, 0xA1, 0x01, 0xC0];
        assert_eq!(top_level_usage_pages(&vendor_first), None);

        // The page is restored by Pop between the usage and the collection.
        let popped = [
            0x05, 0x01, 0xA4, 0x06, 0x00, 0xFF, 0x09, 0x06, 0xB4, 0xA1, 0x01, 0xC0,
        ];
        assert_eq!(top_level_usage_pages(&popped), None);

        // Declaring the same page again changes nothing.
        let repeated = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0x06, 0x00, 0xFF, 0xA1, 0x01, 0xC0,
        ];
        assert_eq!(top_level_usage_pages(&repeated), Some(vec![0xFF00]));
    }

    #[test]
    fn four_byte_usage_carries_its_own_page() {
        let descriptor = [
            0x06, 0x43, 0xFF, // Usage Page (vendor 0xFF43)
            0x0B, 0x06, 0x00, 0x01, 0x00, // Usage (Generic Desktop : Keyboard)
            0xA1, 0x01, // Collection (Application)
            0xC0, // End Collection
        ];
        assert_eq!(top_level_usage_pages(&descriptor), Some(vec![0x0001]));
    }

    #[test]
    fn uncertain_descriptors_are_not_classified() {
        // Truncated item.
        assert_eq!(top_level_usage_pages(&[0x06, 0x43]), None);
        // Collection that is never closed.
        assert_eq!(
            top_level_usage_pages(&[0x06, 0x43, 0xFF, 0x09, 0x02, 0xA1, 0x01]),
            None
        );
        // End Collection without a collection.
        assert_eq!(top_level_usage_pages(&[0xC0]), None);
        // Pop without a Push.
        assert_eq!(top_level_usage_pages(&[0xB4]), None);
        // Long item.
        assert_eq!(top_level_usage_pages(&[0xFE, 0x00, 0x00]), None);
        // Top-level collection without a usage.
        assert_eq!(
            top_level_usage_pages(&[0x06, 0x43, 0xFF, 0xA1, 0x01, 0xC0]),
            None
        );
        // Top-level collection without a usage page.
        assert_eq!(top_level_usage_pages(&[0x09, 0x02, 0xA1, 0x01, 0xC0]), None);
        // Two usages before one top-level collection.
        assert_eq!(
            top_level_usage_pages(&[0x06, 0x43, 0xFF, 0x09, 0x01, 0x09, 0x02, 0xA1, 0x01, 0xC0]),
            None
        );
        // A usage range before a top-level collection.
        assert_eq!(
            top_level_usage_pages(&[
                0x06, 0x43, 0xFF, 0x09, 0x01, 0x19, 0x01, 0x29, 0x02, 0xA1, 0x01, 0xC0
            ]),
            None
        );
        // A usage page that does not fit in 16 bits.
        assert_eq!(
            top_level_usage_pages(&[0x07, 0x43, 0xFF, 0x01, 0x00, 0x09, 0x02, 0xA1, 0x01, 0xC0]),
            None
        );
    }

    #[test]
    fn only_descriptors_with_vendor_collections_alone_are_vendor_only() {
        assert!(is_vendor_only(LONG_ONLY));
        assert!(!is_vendor_only(KEYBOARD_AND_VENDOR));
        assert!(!is_vendor_only(&[]));
        assert!(!is_vendor_only(&[0x06, 0x43]));
    }

    #[test]
    fn never_panics_on_arbitrary_input() {
        for a in 0..=u8::MAX {
            for b in 0..=u8::MAX {
                for input in [
                    vec![a, b],
                    vec![a, b, a],
                    vec![0xFE, a, b, a, b],
                    vec![a, 0xA1, 0x01, b, 0xC0],
                ] {
                    let _ = report_ids(&input);
                    let _ = top_level_usage_pages(&input);
                    let _ = is_vendor_only(&input);
                }
            }
        }
    }
}
