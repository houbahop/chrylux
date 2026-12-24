// SPDX-License-Identifier: GPL-3.0-or-later

//! HID++ 2.0 requests to one device.
//!
//! [`Device`] is the only place in Chrylux that turns a request into bytes
//! for a transport. Every request names its feature by ID and passes the
//! allowlist in `chrylux-policy` before anything is written, so a refused
//! request never reaches the device.

#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic
    )
)]

use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

use chrylux_hidpp::{ErrorReply, Frame, FrameError, Hidpp20Error, ReportKind};
use chrylux_policy::{DenyReason, FeatureId, Verdict, evaluate};
use chrylux_transport::{Transport, TransportError};

/// Software ID Chrylux puts into its requests to recognize its own replies.
pub const SOFTWARE_ID: u8 = 0x0D;

/// How long a device gets to answer one request.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1);

const ROOT: FeatureId = FeatureId(0x0000);
const FEATURE_SET: FeatureId = FeatureId(0x0001);
const DEVICE_NAME: FeatureId = FeatureId(0x0005);

const ROOT_GET_FEATURE: u8 = 0;
const ROOT_PING: u8 = 1;
const FEATURE_SET_GET_COUNT: u8 = 0;
const FEATURE_SET_GET_FEATURE_ID: u8 = 1;
const DEVICE_NAME_GET_COUNT: u8 = 0;
const DEVICE_NAME_GET_NAME: u8 = 1;

/// HID++ protocol version a device reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolVersion {
    /// Major version. 2 or higher means the device has a feature set.
    pub major: u8,
    /// Minor version.
    pub minor: u8,
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Flags a device attaches to a feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureFlags(pub u8);

impl FeatureFlags {
    /// The feature is obsolete.
    pub const fn obsolete(self) -> bool {
        self.0 & 0x80 != 0
    }

    /// The feature is hidden from end-user software.
    pub const fn hidden(self) -> bool {
        self.0 & 0x40 != 0
    }

    /// The feature is for engineering use.
    pub const fn engineering(self) -> bool {
        self.0 & 0x20 != 0
    }
}

/// One row of a device's feature table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureEntry {
    /// Index the device assigned to the feature.
    pub index: u8,
    /// Feature ID.
    pub id: FeatureId,
    /// Flags reported for the feature.
    pub flags: FeatureFlags,
    /// Version of the feature.
    pub version: u8,
}

/// Why a request did not produce a result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeviceError {
    /// The allowlist refused the request. Nothing was sent.
    Denied {
        /// Feature the request named.
        feature: FeatureId,
        /// Function the request named.
        function: u8,
        /// Reason given by the policy.
        reason: DenyReason,
    },
    /// The device does not have this feature.
    FeatureNotSupported(FeatureId),
    /// The request could not be encoded.
    Frame(FrameError),
    /// The transport failed.
    Transport(TransportError),
    /// No reply arrived in time.
    Timeout,
    /// The device refused the request with a HID++ 2.0 error.
    Hidpp20(Hidpp20Error),
    /// The device refused the request with a HID++ 1.0 error code.
    Hidpp10(u8),
    /// The reply did not have the expected content.
    MalformedReply,
}

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied {
                feature,
                function,
                reason,
            } => write!(
                f,
                "request to feature {feature} function {function} refused: {reason}"
            ),
            Self::FeatureNotSupported(feature) => {
                write!(f, "device does not support feature {feature}")
            }
            Self::Frame(error) => write!(f, "invalid request: {error}"),
            Self::Transport(error) => write!(f, "{error}"),
            Self::Timeout => f.write_str("device did not answer in time"),
            Self::Hidpp20(code) => write!(f, "device refused the request: {code:?}"),
            Self::Hidpp10(code) => {
                write!(f, "device refused the request: HID++ 1.0 error {code:#04x}")
            }
            Self::MalformedReply => f.write_str("device sent an unexpected reply"),
        }
    }
}

impl std::error::Error for DeviceError {}

impl From<FrameError> for DeviceError {
    fn from(error: FrameError) -> Self {
        Self::Frame(error)
    }
}

impl From<TransportError> for DeviceError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

/// One HID++ device behind a transport.
#[derive(Debug)]
pub struct Device<T> {
    transport: T,
    device_index: u8,
    kind: ReportKind,
    timeout: Duration,
    ping_data: u8,
    /// Feature index per feature ID, as resolved through the root feature.
    indexes: BTreeMap<FeatureId, u8>,
}

impl<T: Transport> Device<T> {
    /// Addresses the device at `device_index`, sending requests as `kind` reports.
    pub fn new(transport: T, device_index: u8, kind: ReportKind) -> Self {
        Self {
            transport,
            device_index,
            kind,
            timeout: DEFAULT_TIMEOUT,
            ping_data: 0,
            indexes: BTreeMap::new(),
        }
    }

    /// Sets how long the device gets to answer one request.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Device index this handle addresses.
    pub const fn device_index(&self) -> u8 {
        self.device_index
    }

    /// The transport, for inspection.
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// Sends one request and returns the device's reply.
    ///
    /// The request is checked against the allowlist first. A refused request
    /// returns [`DeviceError::Denied`] without touching the transport.
    pub fn call(
        &mut self,
        feature: FeatureId,
        function: u8,
        params: &[u8],
    ) -> Result<Frame, DeviceError> {
        check(feature, function)?;
        let index = self.feature_index(feature)?;
        self.exchange(index, function, params)
    }

    /// Asks the device for its HID++ protocol version.
    pub fn protocol_version(&mut self) -> Result<ProtocolVersion, DeviceError> {
        self.ping_data = self.ping_data.wrapping_add(1);
        let ping_data = self.ping_data;
        let reply = self.call(ROOT, ROOT_PING, &[0, 0, ping_data])?;
        match reply.params() {
            [major, minor, echo, ..] if *echo == ping_data => Ok(ProtocolVersion {
                major: *major,
                minor: *minor,
            }),
            _ => Err(DeviceError::MalformedReply),
        }
    }

    /// Reads the device's feature table, root feature included.
    pub fn features(&mut self) -> Result<Vec<FeatureEntry>, DeviceError> {
        let reply = self.call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])?;
        let Some(count) = reply.params().first().copied() else {
            return Err(DeviceError::MalformedReply);
        };

        // The count excludes the root feature at index 0.
        let mut entries = Vec::with_capacity(usize::from(count) + 1);
        for index in 0..=count {
            let reply = self.call(FEATURE_SET, FEATURE_SET_GET_FEATURE_ID, &[index])?;
            // A short reply has room for the ID and the flags only.
            let [high, low, flags, rest @ ..] = reply.params() else {
                return Err(DeviceError::MalformedReply);
            };
            entries.push(FeatureEntry {
                index,
                id: FeatureId(u16::from_be_bytes([*high, *low])),
                flags: FeatureFlags(*flags),
                version: rest.first().copied().unwrap_or(0),
            });
        }
        Ok(entries)
    }

    /// Reads the device's marketing name.
    ///
    /// The name comes from the device and may be shown to the user, so
    /// control characters are dropped.
    pub fn name(&mut self) -> Result<String, DeviceError> {
        let reply = self.call(DEVICE_NAME, DEVICE_NAME_GET_COUNT, &[])?;
        let Some(length) = reply.params().first().copied() else {
            return Err(DeviceError::MalformedReply);
        };
        let length = usize::from(length);

        let mut bytes: Vec<u8> = Vec::with_capacity(length);
        while bytes.len() < length {
            let offset = u8::try_from(bytes.len()).map_err(|_| DeviceError::MalformedReply)?;
            let reply = self.call(DEVICE_NAME, DEVICE_NAME_GET_NAME, &[offset])?;
            let missing = length - bytes.len();
            let chunk = reply.params();
            let chunk = chunk.get(..missing).unwrap_or(chunk);
            if chunk.is_empty() {
                return Err(DeviceError::MalformedReply);
            }
            bytes.extend_from_slice(chunk);
        }

        Ok(String::from_utf8_lossy(&bytes)
            .chars()
            .filter(|c| !c.is_control())
            .collect())
    }

    /// Resolves the index the device assigned to `feature`.
    ///
    /// Only called for features that already passed the allowlist.
    fn feature_index(&mut self, feature: FeatureId) -> Result<u8, DeviceError> {
        if feature == ROOT {
            return Ok(0);
        }
        if let Some(index) = self.indexes.get(&feature) {
            return Ok(*index);
        }

        check(ROOT, ROOT_GET_FEATURE)?;
        let reply = self.exchange(0, ROOT_GET_FEATURE, &feature.0.to_be_bytes())?;
        match reply.params().first().copied() {
            Some(0) => Err(DeviceError::FeatureNotSupported(feature)),
            Some(index) => {
                self.indexes.insert(feature, index);
                Ok(index)
            }
            None => Err(DeviceError::MalformedReply),
        }
    }

    /// Writes one request and waits for the reply that belongs to it.
    ///
    /// Reports that do not parse, events, and replies meant for other
    /// software on the same device are skipped until the timeout runs out.
    fn exchange(
        &mut self,
        feature_index: u8,
        function: u8,
        params: &[u8],
    ) -> Result<Frame, DeviceError> {
        let request = Frame::request(
            self.kind,
            self.device_index,
            feature_index,
            function,
            SOFTWARE_ID,
            params,
        )?;
        self.transport.write_report(&request.to_bytes())?;

        let deadline = Instant::now() + self.timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(DeviceError::Timeout);
            }
            let Some(bytes) = self.transport.read_report(remaining)? else {
                return Err(DeviceError::Timeout);
            };
            let Ok(frame) = Frame::parse(&bytes) else {
                continue;
            };
            if !frame.is_reply_to(&request) {
                continue;
            }
            return match frame.error() {
                Some(ErrorReply::Hidpp20 { code, .. }) => Err(DeviceError::Hidpp20(code)),
                Some(ErrorReply::Hidpp10 { code, .. }) => Err(DeviceError::Hidpp10(code)),
                None => Ok(frame),
            };
        }
    }
}

fn check(feature: FeatureId, function: u8) -> Result<(), DeviceError> {
    match evaluate(feature, function) {
        Verdict::Allowed => Ok(()),
        Verdict::Denied(reason) => Err(DeviceError::Denied {
            feature,
            function,
            reason,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrylux_transport::mock::MockTransport;

    const DEVICE_INDEX: u8 = 0x01;

    fn device(transport: &mut MockTransport) -> Device<&mut MockTransport> {
        Device::new(transport, DEVICE_INDEX, ReportKind::Long)
    }

    /// A long reply from the device under test, as Chrylux's software ID expects it.
    fn reply(feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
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

    fn request(feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
        reply(feature_index, function, params)
    }

    #[test]
    fn protocol_version_pings_the_root_feature() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));

        let version = device(&mut transport).protocol_version().unwrap();

        assert_eq!(version, ProtocolVersion { major: 4, minor: 2 });
        assert_eq!(transport.written(), &[request(0, ROOT_PING, &[0, 0, 1])]);
    }

    #[test]
    fn ping_with_a_wrong_echo_is_rejected() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 0x77]));

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::MalformedReply)
        );
    }

    #[test]
    fn hidpp10_device_answers_ping_with_an_error() {
        let mut transport = MockTransport::new();
        // Short HID++ 1.0 error: invalid sub ID, for sub ID 0x00 and address 0x1D.
        transport.queue_report([0x10, DEVICE_INDEX, 0x8F, 0x00, 0x1D, 0x01, 0x00]);

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::Hidpp10(0x01))
        );
    }

    #[test]
    fn denied_request_sends_nothing() {
        let mut transport = MockTransport::new();
        // A reply is queued so that a request, if one were sent, would succeed.
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x0E, 0, 0]));

        for feature in [0x00C2, 0x00D0, 0x1814, 0x1B04, 0x1C00, 0x1E00, 0x8100] {
            let result = device(&mut transport).call(FeatureId(feature), 0, &[]);
            assert!(
                matches!(result, Err(DeviceError::Denied { .. })),
                "feature {feature:#06x} was not denied"
            );
        }

        assert!(transport.written().is_empty());
    }

    #[test]
    fn call_resolves_the_feature_index_once() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x0C, 0, 2]));
        transport.queue_report(reply(0x0C, 0, &[0xAA]));
        transport.queue_report(reply(0x0C, 1, &[0xBB]));

        let mut device = device(&mut transport);
        let first = device.call(FeatureId(0x8081), 0, &[]).unwrap();
        let second = device.call(FeatureId(0x8081), 1, &[0x05]).unwrap();

        assert_eq!(first.params().first(), Some(&0xAA));
        assert_eq!(second.params().first(), Some(&0xBB));
        assert_eq!(
            transport.written(),
            &[
                request(0, ROOT_GET_FEATURE, &[0x80, 0x81]),
                request(0x0C, 0, &[]),
                request(0x0C, 1, &[0x05]),
            ]
        );
    }

    #[test]
    fn feature_missing_on_the_device_is_reported() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0, 0, 0]));

        assert_eq!(
            device(&mut transport).call(FeatureId(0x8081), 0, &[]),
            Err(DeviceError::FeatureNotSupported(FeatureId(0x8081)))
        );
        assert_eq!(transport.written().len(), 1);
    }

    #[test]
    fn hidpp20_error_reply_is_returned_as_an_error() {
        let mut transport = MockTransport::new();
        let mut error = vec![0x11, DEVICE_INDEX, 0xFF, 0x00, 0x10 | SOFTWARE_ID, 0x02];
        error.resize(20, 0);
        transport.queue_report(error);

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::Hidpp20(Hidpp20Error::InvalidArgument))
        );
    }

    #[test]
    fn unrelated_reports_are_skipped() {
        let mut transport = MockTransport::new();
        // Not HID++ at all.
        transport.queue_report([0x01u8, 0x02, 0x03]);
        // An event: software ID 0.
        let mut event = vec![0x11, DEVICE_INDEX, 0x00, 0x10, 9, 9, 9];
        event.resize(20, 0);
        transport.queue_report(event);
        // A reply to other software on the same device.
        let mut foreign = vec![0x11, DEVICE_INDEX, 0x00, 0x15, 9, 9, 9];
        foreign.resize(20, 0);
        transport.queue_report(foreign);
        // A reply from another device on the same receiver.
        let mut other_device = vec![0x11, 0x02, 0x00, 0x10 | SOFTWARE_ID, 9, 9, 1];
        other_device.resize(20, 0);
        transport.queue_report(other_device);
        transport.queue_report(reply(0, ROOT_PING, &[4, 5, 1]));

        assert_eq!(
            device(&mut transport).protocol_version(),
            Ok(ProtocolVersion { major: 4, minor: 5 })
        );
    }

    #[test]
    fn silence_is_a_timeout() {
        let mut transport = MockTransport::new();

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::Timeout)
        );
    }

    #[test]
    fn transport_failure_is_passed_on() {
        let mut transport = MockTransport::new();
        transport.disconnect();

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::Transport(TransportError::Disconnected))
        );
    }

    #[test]
    fn features_lists_the_whole_table() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x01, 0, 2]));
        transport.queue_report(reply(0x01, FEATURE_SET_GET_COUNT, &[2]));
        transport.queue_report(reply(0x01, FEATURE_SET_GET_FEATURE_ID, &[0x00, 0x00, 0, 2]));
        transport.queue_report(reply(0x01, FEATURE_SET_GET_FEATURE_ID, &[0x00, 0x01, 0, 2]));
        transport.queue_report(reply(
            0x01,
            FEATURE_SET_GET_FEATURE_ID,
            &[0x00, 0xC2, 0x40, 0],
        ));

        let entries = device(&mut transport).features().unwrap();

        assert_eq!(
            entries,
            vec![
                FeatureEntry {
                    index: 0,
                    id: FeatureId(0x0000),
                    flags: FeatureFlags(0),
                    version: 2
                },
                FeatureEntry {
                    index: 1,
                    id: FeatureId(0x0001),
                    flags: FeatureFlags(0),
                    version: 2
                },
                FeatureEntry {
                    index: 2,
                    id: FeatureId(0x00C2),
                    flags: FeatureFlags(0x40),
                    version: 0
                },
            ]
        );
        assert!(entries.last().unwrap().flags.hidden());
    }

    #[test]
    fn features_accepts_short_replies_without_a_version() {
        let short = |feature_index: u8, function: u8, params: &[u8]| {
            Frame::request(
                ReportKind::Short,
                DEVICE_INDEX,
                feature_index,
                function,
                SOFTWARE_ID,
                params,
            )
            .unwrap()
            .to_bytes()
        };
        let mut transport = MockTransport::new();
        transport.queue_report(short(0, ROOT_GET_FEATURE, &[0x01, 0, 0]));
        transport.queue_report(short(0x01, FEATURE_SET_GET_COUNT, &[1]));
        transport.queue_report(short(0x01, FEATURE_SET_GET_FEATURE_ID, &[0x00, 0x00, 0]));
        transport.queue_report(short(0x01, FEATURE_SET_GET_FEATURE_ID, &[0x80, 0x81, 0x40]));

        let entries = Device::new(&mut transport, DEVICE_INDEX, ReportKind::Short)
            .features()
            .unwrap();

        assert_eq!(
            entries,
            vec![
                FeatureEntry {
                    index: 0,
                    id: FeatureId(0x0000),
                    flags: FeatureFlags(0),
                    version: 0
                },
                FeatureEntry {
                    index: 1,
                    id: FeatureId(0x8081),
                    flags: FeatureFlags(0x40),
                    version: 0
                },
            ]
        );
    }

    #[test]
    fn name_is_read_in_chunks_and_sanitized() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x03, 0, 0]));
        transport.queue_report(reply(0x03, DEVICE_NAME_GET_COUNT, &[20]));
        // 16 bytes per long reply. An escape character is embedded in the name.
        transport.queue_report(reply(0x03, DEVICE_NAME_GET_NAME, b"G915 KEY\x1bBOARD X"));
        transport.queue_report(reply(0x03, DEVICE_NAME_GET_NAME, b"YZ!!trailing"));

        let name = device(&mut transport).name().unwrap();

        assert_eq!(name, "G915 KEYBOARD XYZ!!");
        assert_eq!(
            transport.written().last(),
            Some(&request(0x03, DEVICE_NAME_GET_NAME, &[16]))
        );
    }

    #[test]
    fn empty_name_needs_no_chunk_requests() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x03, 0, 0]));
        transport.queue_report(reply(0x03, DEVICE_NAME_GET_COUNT, &[0]));

        assert_eq!(device(&mut transport).name().unwrap(), "");
        assert_eq!(transport.written().len(), 2);
    }
}
