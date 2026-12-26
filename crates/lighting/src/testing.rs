// SPDX-License-Identifier: GPL-3.0-or-later

//! Helpers for tests with a scripted transport.

use chrylux_device::{Device, SOFTWARE_ID};
use chrylux_hidpp::{Frame, ReportKind};
use chrylux_transport::mock::MockTransport;

/// Device index used in tests.
pub const DEVICE_INDEX: u8 = 0x01;

/// A long report with the given feature index, function and parameters.
///
/// Requests and replies have the same layout, so this builds both.
pub fn long(feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
    Frame::request(
        ReportKind::Long,
        DEVICE_INDEX,
        feature_index,
        function,
        SOFTWARE_ID,
        params,
    )
    .unwrap()
    .to_bytes()
}

/// The reply of the root feature that places a feature at `feature_index`.
pub fn lookup_reply(feature_index: u8) -> Vec<u8> {
    long(0, 0, &[feature_index, 0, 0])
}

/// A HID++ 2.0 error reply to a request with the given feature index and function.
pub fn error_reply(feature_index: u8, function: u8, code: u8) -> Vec<u8> {
    let mut report = vec![
        0x11,
        DEVICE_INDEX,
        0xFF,
        feature_index,
        (function << 4) | SOFTWARE_ID,
        code,
    ];
    report.resize(20, 0);
    report
}

/// A device handle that sends long reports to `transport`.
pub fn device(transport: &mut MockTransport) -> Device<&mut MockTransport> {
    Device::new(transport, DEVICE_INDEX, ReportKind::Long)
}

/// The requests written so far, without the feature lookups.
pub fn requests(transport: &MockTransport) -> Vec<Vec<u8>> {
    transport
        .written()
        .iter()
        .filter(|report| report[2] != 0)
        .cloned()
        .collect()
}
