// SPDX-License-Identifier: GPL-3.0-or-later

//! Real devices through `hidapi`.
//!
//! Only devices with the Logitech vendor ID are considered, and only their
//! vendor-defined collections are opened. Keyboard and mouse collections,
//! which carry what the user types, are never opened.
//!
//! Windows exposes every top-level collection of a USB interface as its own
//! device, each accepting only its own report IDs. Linux exposes the whole
//! interface as one device node. [`HidTransport`] hides that difference: it
//! opens every collection of an interface, writes a report to the collection
//! that declares its report ID, and reads from all of them.
//!
//! Because a Linux device node delivers every report of its interface, a
//! node that carries a vendor collection next to a keyboard, mouse or any
//! other non-vendor collection is not opened at all.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fmt;
use std::time::{Duration, Instant};

use chrylux_hidpp::ReportKind;
use hidapi::{HidApi, HidDevice, HidError, MAX_REPORT_DESCRIPTOR_SIZE};

use crate::descriptor::report_ids;
use crate::{Transport, TransportError};

/// USB vendor ID of Logitech.
pub const LOGITECH_VENDOR_ID: u16 = 0x046D;

/// First vendor-defined HID usage page.
const VENDOR_USAGE_PAGE_START: u16 = 0xFF00;

/// Longest time one collection is polled before the next one gets its turn.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Large enough for the longest HID++ report.
const READ_BUFFER_LEN: usize = 64;

fn io_error(error: HidError) -> TransportError {
    TransportError::Io(error.to_string())
}

/// One interface of a connected Logitech device that has vendor-defined collections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidInterface {
    /// USB product ID.
    pub product_id: u16,
    /// Product name reported by the operating system, if any.
    pub product: Option<String>,
    /// USB interface number, or -1 if the operating system does not report one.
    pub interface_number: i32,
    /// A vendor collection was left out because its device node also carries
    /// non-vendor collections, such as a keyboard or a mouse.
    pub shares_input_node: bool,
    paths: Vec<CString>,
}

/// One top-level collection as the operating system lists it.
#[derive(Debug, Clone)]
struct Entry {
    product_id: u16,
    interface_number: i32,
    product: Option<String>,
    usage_page: u16,
    path: CString,
}

/// Finds and opens Logitech HID interfaces.
pub struct HidEnumerator {
    api: HidApi,
}

impl HidEnumerator {
    /// Takes a snapshot of the connected HID devices.
    ///
    /// The operating system lists all HID devices here. Only those with the
    /// Logitech vendor ID are looked at afterwards. This call opens no device.
    pub fn new() -> Result<Self, TransportError> {
        let api = HidApi::new().map_err(io_error)?;
        Ok(Self { api })
    }

    /// Lists the interfaces that have at least one vendor-defined collection.
    pub fn interfaces(&self) -> Vec<HidInterface> {
        let entries: Vec<Entry> = self
            .api
            .device_list()
            .filter(|info| info.vendor_id() == LOGITECH_VENDOR_ID)
            .map(|info| Entry {
                product_id: info.product_id(),
                interface_number: info.interface_number(),
                product: info.product_string().map(str::to_owned),
                usage_page: info.usage_page(),
                path: info.path().to_owned(),
            })
            .collect();
        group_interfaces(&entries)
    }

    /// Opens the collections of `interface` that declare a HID++ report ID.
    ///
    /// Returns `Ok(None)` if the interface does not carry HID++ at all, or if
    /// none of its collections may be opened.
    pub fn open(&self, interface: &HidInterface) -> Result<Option<HidTransport>, TransportError> {
        let mut collections = Vec::new();

        for path in &interface.paths {
            let device = self.api.open_path(path).map_err(io_error)?;
            let mut descriptor = vec![0u8; MAX_REPORT_DESCRIPTOR_SIZE];
            let len = device
                .get_report_descriptor(&mut descriptor)
                .map_err(io_error)?;
            let hidpp_ids: Vec<u8> = report_ids(descriptor.get(..len).unwrap_or(&[]))
                .into_iter()
                .filter(|id| ReportKind::from_report_id(*id).is_some())
                .collect();
            if !hidpp_ids.is_empty() {
                collections.push(Collection {
                    device,
                    report_ids: hidpp_ids,
                });
            }
        }

        if collections.is_empty() {
            Ok(None)
        } else {
            Ok(Some(HidTransport {
                collections,
                next: 0,
            }))
        }
    }
}

/// Groups collections into interfaces of one physical device each.
///
/// A device node that carries both vendor and non-vendor collections is left
/// out, and the interface is marked with `shares_input_node`.
fn group_interfaces(entries: &[Entry]) -> Vec<HidInterface> {
    let shared_nodes: BTreeSet<&CString> = entries
        .iter()
        .filter(|entry| entry.usage_page < VENDOR_USAGE_PAGE_START)
        .map(|entry| &entry.path)
        .collect();

    let mut groups: BTreeMap<(u16, i32, String), HidInterface> = BTreeMap::new();
    for entry in entries {
        if entry.usage_page < VENDOR_USAGE_PAGE_START {
            continue;
        }
        let key = (
            entry.product_id,
            entry.interface_number,
            physical_interface_key(&entry.path.to_string_lossy()),
        );
        let interface = groups.entry(key).or_insert_with(|| HidInterface {
            product_id: entry.product_id,
            product: entry.product.clone(),
            interface_number: entry.interface_number,
            shares_input_node: false,
            paths: Vec::new(),
        });
        if shared_nodes.contains(&entry.path) {
            interface.shares_input_node = true;
        } else if !interface.paths.contains(&entry.path) {
            interface.paths.push(entry.path.clone());
        }
    }

    groups.into_values().collect()
}

/// Reduces a device path to the part that all collections of one interface
/// of one physical device share.
///
/// A Windows collection path looks like
/// `\\?\hid#vid_046d&pid_c541&mi_02&col01#8&2ac4b5d8&0&0000#{...}`. Sibling
/// collections differ in the `&colNN` suffix and in the last number of the
/// instance ID, so both are removed. A path without that structure, such as a
/// Linux device node, already names one interface and is returned unchanged.
fn physical_interface_key(path: &str) -> String {
    let lowercase = path.to_ascii_lowercase();
    let mut parts = lowercase.split('#');
    let (Some(_prefix), Some(hardware), Some(instance)) =
        (parts.next(), parts.next(), parts.next())
    else {
        return lowercase;
    };
    let Some((interface, _collection)) = hardware.split_once("&col") else {
        return lowercase;
    };
    let parent = instance
        .rsplit_once('&')
        .map_or(instance, |(parent, _collection_index)| parent);
    format!("{interface}#{parent}")
}

struct Collection {
    device: HidDevice,
    report_ids: Vec<u8>,
}

/// The HID++ collections of one opened interface.
pub struct HidTransport {
    collections: Vec<Collection>,
    /// Collection that is polled first by the next read.
    next: usize,
}

impl HidTransport {
    /// Whether the interface declares the report ID of `kind`.
    pub fn supports(&self, kind: ReportKind) -> bool {
        self.collections
            .iter()
            .any(|collection| collection.report_ids.contains(&kind.report_id()))
    }
}

impl fmt::Debug for HidTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ids: Vec<&[u8]> = self
            .collections
            .iter()
            .map(|collection| collection.report_ids.as_slice())
            .collect();
        f.debug_struct("HidTransport")
            .field("report_ids", &ids)
            .finish()
    }
}

impl Transport for HidTransport {
    fn write_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        let Some(id) = report.first() else {
            return Err(TransportError::Io("empty report".to_owned()));
        };
        let collection = self
            .collections
            .iter()
            .find(|collection| collection.report_ids.contains(id))
            .ok_or(TransportError::UnsupportedReportId(*id))?;
        collection.device.write(report).map_err(io_error)?;
        Ok(())
    }

    /// Polls the collections in turn until one has a report or `timeout` runs out.
    ///
    /// Each read starts with the collection after the one that delivered the
    /// previous report, so a busy collection cannot starve the others. A
    /// single poll never waits longer than the time that is left. With a zero
    /// timeout every collection is checked once without waiting.
    fn read_report(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, TransportError> {
        let deadline = Instant::now() + timeout;
        let count = self.collections.len();

        loop {
            for _ in 0..count {
                let index = self.next % count;
                self.next = index + 1;
                let Some(collection) = self.collections.get(index) else {
                    continue;
                };

                let remaining = deadline.saturating_duration_since(Instant::now());
                let wait = remaining.min(POLL_INTERVAL);
                let wait_ms = i32::try_from(wait.as_millis()).unwrap_or(0);

                let mut buffer = [0u8; READ_BUFFER_LEN];
                let len = collection
                    .device
                    .read_timeout(&mut buffer, wait_ms)
                    .map_err(io_error)?;
                if let Some(report) = buffer.get(..len)
                    && !report.is_empty()
                {
                    return Ok(Some(normalize(report).to_vec()));
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }
}

/// Brings a report into the form the device sent it in.
///
/// Windows returns every report padded with zeros to the longest report of
/// its collection, so a 20 byte report can arrive as 64 bytes. Other systems
/// deliver the exact length, and there the report is passed on untouched so
/// that an oversized report is rejected by the frame parser.
fn normalize(report: &[u8]) -> &[u8] {
    if cfg!(windows) {
        strip_zero_padding(report)
    } else {
        report
    }
}

/// Cuts a HID++ report back to the length its report ID implies, but only if
/// everything after that length is zero.
fn strip_zero_padding(report: &[u8]) -> &[u8] {
    let Some(len) = report
        .first()
        .and_then(|id| ReportKind::from_report_id(*id))
        .map(ReportKind::report_len)
    else {
        return report;
    };
    match report.split_at_checked(len) {
        Some((frame, padding)) if padding.iter().all(|byte| *byte == 0) => frame,
        _ => report,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(product_id: u16, interface_number: i32, usage_page: u16, path: &str) -> Entry {
        Entry {
            product_id,
            interface_number,
            product: Some("Example".to_owned()),
            usage_page,
            path: CString::new(path).unwrap(),
        }
    }

    fn paths(interface: &HidInterface) -> Vec<&str> {
        interface
            .paths
            .iter()
            .map(|path| path.to_str().unwrap())
            .collect()
    }

    const WIN_A_COL1: &str = r"\\?\HID#VID_046D&PID_C541&MI_02&Col01#8&11111111&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    const WIN_A_COL2: &str = r"\\?\HID#VID_046D&PID_C541&MI_02&Col02#8&11111111&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    const WIN_B_COL1: &str = r"\\?\HID#VID_046D&PID_C541&MI_02&Col01#8&22222222&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    const WIN_B_COL2: &str = r"\\?\HID#VID_046D&PID_C541&MI_02&Col02#8&22222222&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    const WIN_A_KEYBOARD: &str =
        r"\\?\HID#VID_046D&PID_C541&MI_00#8&33333333&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";

    #[test]
    fn windows_collections_of_one_interface_form_one_group() {
        let interfaces = group_interfaces(&[
            entry(0xC541, 0, 0x0001, WIN_A_KEYBOARD),
            entry(0xC541, 2, 0xFF00, WIN_A_COL1),
            entry(0xC541, 2, 0xFF00, WIN_A_COL2),
        ]);

        assert_eq!(interfaces.len(), 1);
        assert_eq!(paths(&interfaces[0]), vec![WIN_A_COL1, WIN_A_COL2]);
        assert!(!interfaces[0].shares_input_node);
    }

    #[test]
    fn identical_devices_stay_separate() {
        let interfaces = group_interfaces(&[
            entry(0xC541, 2, 0xFF00, WIN_A_COL1),
            entry(0xC541, 2, 0xFF00, WIN_B_COL1),
            entry(0xC541, 2, 0xFF00, WIN_A_COL2),
            entry(0xC541, 2, 0xFF00, WIN_B_COL2),
        ]);

        assert_eq!(interfaces.len(), 2);
        assert_eq!(paths(&interfaces[0]), vec![WIN_A_COL1, WIN_A_COL2]);
        assert_eq!(paths(&interfaces[1]), vec![WIN_B_COL1, WIN_B_COL2]);

        let linux = group_interfaces(&[
            entry(0xC541, 2, 0xFF00, "/dev/hidraw4"),
            entry(0xC541, 2, 0xFF00, "/dev/hidraw7"),
        ]);
        assert_eq!(linux.len(), 2);
    }

    #[test]
    fn linux_node_with_several_vendor_collections_is_opened_once() {
        let interfaces = group_interfaces(&[
            entry(0xC541, 2, 0xFF00, "/dev/hidraw4"),
            entry(0xC541, 2, 0xFF00, "/dev/hidraw4"),
        ]);

        assert_eq!(interfaces.len(), 1);
        assert_eq!(paths(&interfaces[0]), vec!["/dev/hidraw4"]);
        assert!(!interfaces[0].shares_input_node);
    }

    #[test]
    fn node_shared_with_input_collections_is_not_opened() {
        // One Linux node lists a keyboard, a consumer control and a vendor collection.
        let interfaces = group_interfaces(&[
            entry(0xC33E, 1, 0x0001, "/dev/hidraw2"),
            entry(0xC33E, 1, 0x000C, "/dev/hidraw2"),
            entry(0xC33E, 1, 0xFF43, "/dev/hidraw2"),
        ]);

        assert_eq!(interfaces.len(), 1);
        assert!(interfaces[0].shares_input_node);
        assert!(interfaces[0].paths.is_empty());
    }

    #[test]
    fn node_with_unknown_usage_is_treated_as_shared() {
        // Usage page 0 is what the enumeration reports when it cannot read the descriptor.
        let interfaces = group_interfaces(&[
            entry(0xC33E, 1, 0x0000, "/dev/hidraw2"),
            entry(0xC33E, 1, 0xFF43, "/dev/hidraw2"),
        ]);

        assert!(interfaces[0].shares_input_node);
        assert!(interfaces[0].paths.is_empty());
    }

    #[test]
    fn interfaces_without_vendor_collections_are_not_listed() {
        let interfaces = group_interfaces(&[
            entry(0xC541, 0, 0x0001, WIN_A_KEYBOARD),
            entry(0xC541, 1, 0x000C, "/dev/hidraw1"),
        ]);

        assert!(interfaces.is_empty());
    }

    #[test]
    fn physical_key_ignores_collection_and_case() {
        assert_eq!(
            physical_interface_key(WIN_A_COL1),
            physical_interface_key(&WIN_A_COL2.to_ascii_uppercase())
        );
        assert_ne!(
            physical_interface_key(WIN_A_COL1),
            physical_interface_key(WIN_B_COL1)
        );
        assert_eq!(physical_interface_key("/dev/hidraw4"), "/dev/hidraw4");
        assert_eq!(
            physical_interface_key(WIN_A_KEYBOARD),
            WIN_A_KEYBOARD.to_ascii_lowercase()
        );
    }

    #[test]
    fn zero_padding_is_stripped() {
        let mut padded = vec![0x11u8, 0xFF, 0x00, 0x1D];
        padded.resize(64, 0);
        assert_eq!(strip_zero_padding(&padded).len(), 20);

        let mut short = vec![0x10u8, 0xFF, 0x8F];
        short.resize(20, 0);
        assert_eq!(strip_zero_padding(&short).len(), 7);
    }

    #[test]
    fn oversized_report_with_data_after_its_length_is_left_alone() {
        let mut oversized = vec![0x10u8, 0xFF, 0x00, 0x1D, 0, 0, 0];
        oversized.resize(20, 0);
        oversized[12] = 0x42;

        assert_eq!(strip_zero_padding(&oversized).len(), 20);
    }

    #[test]
    fn exact_truncated_and_foreign_reports_are_left_alone() {
        let exact = [0x10u8, 0xFF, 0x00, 0x1D, 0, 0, 0];
        assert_eq!(strip_zero_padding(&exact), &exact);

        let truncated = [0x11u8, 0xFF, 0x00];
        assert_eq!(strip_zero_padding(&truncated), &truncated);

        let foreign = [0x01u8; 9];
        assert_eq!(strip_zero_padding(&foreign), &foreign);

        assert_eq!(strip_zero_padding(&[]), &[] as &[u8]);
    }

    #[test]
    fn padding_is_only_stripped_on_windows() {
        let mut padded = vec![0x10u8, 0xFF, 0x00, 0x1D, 0, 0, 0];
        padded.resize(20, 0);

        let expected = if cfg!(windows) { 7 } else { 20 };
        assert_eq!(normalize(&padded).len(), expected);
    }
}
