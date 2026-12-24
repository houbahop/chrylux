// SPDX-License-Identifier: GPL-3.0-or-later

//! Real devices through `hidapi`.
//!
//! Only devices with the Logitech vendor ID are considered, and only their
//! vendor-defined collections are opened. Keyboard and mouse collections,
//! which carry what the user types, are never opened.
//!
//! Windows exposes every top-level collection of a USB interface as its own
//! device, each accepting only its own report IDs. Linux exposes the whole
//! interface as one device. [`HidTransport`] hides that difference: it opens
//! every collection of an interface, writes a report to the collection that
//! declares its report ID, and reads from all of them.

use std::collections::BTreeMap;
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

/// How long one collection is polled before the next one gets its turn.
const POLL_INTERVAL_MS: i32 = 10;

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
    paths: Vec<CString>,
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
    ///
    /// Collections are grouped by product ID, interface number and serial
    /// number. Two identical devices without a serial number therefore end up
    /// in one group.
    pub fn interfaces(&self) -> Vec<HidInterface> {
        let mut groups: BTreeMap<(u16, i32, String), HidInterface> = BTreeMap::new();

        for info in self.api.device_list() {
            if info.vendor_id() != LOGITECH_VENDOR_ID || info.usage_page() < VENDOR_USAGE_PAGE_START
            {
                continue;
            }
            let key = (
                info.product_id(),
                info.interface_number(),
                info.serial_number().unwrap_or_default().to_owned(),
            );
            let interface = groups.entry(key).or_insert_with(|| HidInterface {
                product_id: info.product_id(),
                product: info.product_string().map(str::to_owned),
                interface_number: info.interface_number(),
                paths: Vec::new(),
            });
            let path = info.path().to_owned();
            if !interface.paths.contains(&path) {
                interface.paths.push(path);
            }
        }

        groups.into_values().collect()
    }

    /// Opens the collections of `interface` that declare a HID++ report ID.
    ///
    /// Returns `Ok(None)` if the interface does not carry HID++ at all.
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
            Ok(Some(HidTransport { collections }))
        }
    }
}

struct Collection {
    device: HidDevice,
    report_ids: Vec<u8>,
}

/// The HID++ collections of one opened interface.
pub struct HidTransport {
    collections: Vec<Collection>,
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

    fn read_report(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, TransportError> {
        let deadline = Instant::now() + timeout;
        loop {
            for collection in &self.collections {
                let mut buffer = [0u8; READ_BUFFER_LEN];
                let len = collection
                    .device
                    .read_timeout(&mut buffer, POLL_INTERVAL_MS)
                    .map_err(io_error)?;
                if let Some(report) = buffer.get(..len)
                    && !report.is_empty()
                {
                    return Ok(Some(trim_padding(report).to_vec()));
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }
}

/// Cuts a HID++ report back to the length its report ID implies.
///
/// Windows returns every report padded to the longest report of its
/// collection, so a 20 byte report can arrive as 64 bytes.
fn trim_padding(report: &[u8]) -> &[u8] {
    let expected = report
        .first()
        .and_then(|id| ReportKind::from_report_id(*id))
        .map(ReportKind::report_len);
    match expected {
        Some(len) => report.get(..len).unwrap_or(report),
        None => report,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_hidpp_reports_are_trimmed() {
        let mut padded = vec![0x11u8, 0xFF, 0x00, 0x1D];
        padded.resize(64, 0);
        assert_eq!(trim_padding(&padded).len(), 20);

        let mut short = vec![0x10u8, 0xFF, 0x8F];
        short.resize(20, 0);
        assert_eq!(trim_padding(&short).len(), 7);
    }

    #[test]
    fn exact_short_and_foreign_reports_are_left_alone() {
        let exact = [0x10u8, 0xFF, 0x00, 0x1D, 0, 0, 0];
        assert_eq!(trim_padding(&exact), &exact);

        let truncated = [0x11u8, 0xFF, 0x00];
        assert_eq!(trim_padding(&truncated), &truncated);

        let foreign = [0x01u8; 9];
        assert_eq!(trim_padding(&foreign), &foreign);

        assert_eq!(trim_padding(&[]), &[] as &[u8]);
    }
}
