// SPDX-License-Identifier: GPL-3.0-or-later

//! HID++ report framing.
//!
//! Every HID++ report starts with four header bytes followed by parameters:
//!
//! | byte | meaning                                                        |
//! |------|----------------------------------------------------------------|
//! | 0    | report ID, which fixes the report length                       |
//! | 1    | device index                                                   |
//! | 2    | feature index (HID++ 2.0) or sub ID (HID++ 1.0)                |
//! | 3    | function and software ID nibbles (2.0) or register (1.0)       |
//! | 4..  | parameters, zero padded                                        |

use core::fmt;

/// Number of header bytes before the parameters.
pub const HEADER_LEN: usize = 4;

/// Size of the largest parameter block (very long report).
pub const MAX_PARAMS: usize = 60;

/// Device index of a directly connected device, and of a receiver itself.
pub const DEVICE_INDEX_DIRECT: u8 = 0xFF;

const SUB_ID_ERROR_HIDPP10: u8 = 0x8F;
const SUB_ID_ERROR_HIDPP20: u8 = 0xFF;

/// Size class of a HID++ report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReportKind {
    /// Report ID `0x10`, 7 bytes.
    Short,
    /// Report ID `0x11`, 20 bytes.
    Long,
    /// Report ID `0x12`, 64 bytes.
    VeryLong,
}

impl ReportKind {
    /// HID report ID for this kind.
    pub const fn report_id(self) -> u8 {
        match self {
            Self::Short => 0x10,
            Self::Long => 0x11,
            Self::VeryLong => 0x12,
        }
    }

    /// Total report length in bytes, including the report ID.
    pub const fn report_len(self) -> usize {
        match self {
            Self::Short => 7,
            Self::Long => 20,
            Self::VeryLong => 64,
        }
    }

    /// Number of parameter bytes after the header.
    pub const fn params_len(self) -> usize {
        self.report_len() - HEADER_LEN
    }

    /// Maps a report ID to its kind, or `None` if it is not a HID++ report.
    pub const fn from_report_id(id: u8) -> Option<Self> {
        match id {
            0x10 => Some(Self::Short),
            0x11 => Some(Self::Long),
            0x12 => Some(Self::VeryLong),
            _ => None,
        }
    }
}

/// Why a frame could not be built or parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// Fewer bytes than a HID++ header.
    TooShort {
        /// Number of bytes received.
        actual: usize,
    },
    /// The first byte is not a HID++ report ID.
    UnknownReportId(u8),
    /// The byte count does not match the length the report ID implies.
    LengthMismatch {
        /// Length implied by the report ID.
        expected: usize,
        /// Number of bytes received.
        actual: usize,
    },
    /// More parameters than the report kind can carry.
    ParamsTooLong {
        /// Capacity of the report kind.
        max: usize,
        /// Number of parameter bytes supplied.
        actual: usize,
    },
    /// Function IDs are four bits wide.
    FunctionOutOfRange(u8),
    /// Software IDs are four bits wide.
    SoftwareIdOutOfRange(u8),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::TooShort { actual } => {
                write!(f, "report has {actual} bytes, shorter than a HID++ header")
            }
            Self::UnknownReportId(id) => write!(f, "report ID {id:#04x} is not HID++"),
            Self::LengthMismatch { expected, actual } => {
                write!(f, "report has {actual} bytes, expected {expected}")
            }
            Self::ParamsTooLong { max, actual } => {
                write!(f, "{actual} parameter bytes do not fit in {max}")
            }
            Self::FunctionOutOfRange(function) => {
                write!(f, "function ID {function:#04x} does not fit in four bits")
            }
            Self::SoftwareIdOutOfRange(id) => {
                write!(f, "software ID {id:#04x} does not fit in four bits")
            }
        }
    }
}

impl std::error::Error for FrameError {}

/// Error code of a HID++ 2.0 error reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Hidpp20Error {
    /// Code 0. Not expected in an error reply.
    NoError,
    /// Code 1.
    Unknown,
    /// Code 2.
    InvalidArgument,
    /// Code 3.
    OutOfRange,
    /// Code 4.
    HardwareError,
    /// Code 5.
    LogitechInternal,
    /// Code 6.
    InvalidFeatureIndex,
    /// Code 7.
    InvalidFunctionId,
    /// Code 8.
    Busy,
    /// Code 9.
    Unsupported,
    /// Any code this crate does not know.
    Other(u8),
}

impl From<u8> for Hidpp20Error {
    fn from(code: u8) -> Self {
        match code {
            0 => Self::NoError,
            1 => Self::Unknown,
            2 => Self::InvalidArgument,
            3 => Self::OutOfRange,
            4 => Self::HardwareError,
            5 => Self::LogitechInternal,
            6 => Self::InvalidFeatureIndex,
            7 => Self::InvalidFunctionId,
            8 => Self::Busy,
            9 => Self::Unsupported,
            other => Self::Other(other),
        }
    }
}

/// A device's refusal of an earlier request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorReply {
    /// HID++ 2.0 error (sub ID `0xFF`).
    Hidpp20 {
        /// Feature index of the refused request.
        feature_index: u8,
        /// Function ID of the refused request.
        function: u8,
        /// Software ID of the refused request.
        software_id: u8,
        /// Reason given by the device.
        code: Hidpp20Error,
    },
    /// HID++ 1.0 error (sub ID `0x8F`).
    Hidpp10 {
        /// Sub ID of the refused request.
        sub_id: u8,
        /// Register address of the refused request.
        address: u8,
        /// Raw HID++ 1.0 error code.
        code: u8,
    },
}

/// One HID++ report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    kind: ReportKind,
    device_index: u8,
    sub_id: u8,
    address: u8,
    /// Zero padded. Only the first `kind.params_len()` bytes are on the wire.
    params: [u8; MAX_PARAMS],
}

impl Frame {
    /// Builds a frame from raw header fields. Missing parameters are zero padded.
    pub fn new(
        kind: ReportKind,
        device_index: u8,
        sub_id: u8,
        address: u8,
        params: &[u8],
    ) -> Result<Self, FrameError> {
        let max = kind.params_len();
        if params.len() > max {
            return Err(FrameError::ParamsTooLong {
                max,
                actual: params.len(),
            });
        }
        let mut padded = [0u8; MAX_PARAMS];
        for (dst, src) in padded.iter_mut().zip(params) {
            *dst = *src;
        }
        Ok(Self {
            kind,
            device_index,
            sub_id,
            address,
            params: padded,
        })
    }

    /// Builds a HID++ 2.0 request.
    pub fn request(
        kind: ReportKind,
        device_index: u8,
        feature_index: u8,
        function: u8,
        software_id: u8,
        params: &[u8],
    ) -> Result<Self, FrameError> {
        if function > 0x0F {
            return Err(FrameError::FunctionOutOfRange(function));
        }
        if software_id > 0x0F {
            return Err(FrameError::SoftwareIdOutOfRange(software_id));
        }
        Self::new(
            kind,
            device_index,
            feature_index,
            (function << 4) | software_id,
            params,
        )
    }

    /// Parses one report as read from the device, report ID included.
    ///
    /// The length must match the report ID exactly. Truncated and oversized
    /// reports are rejected instead of being padded or cut.
    pub fn parse(bytes: &[u8]) -> Result<Self, FrameError> {
        let [report_id, device_index, sub_id, address, params @ ..] = bytes else {
            return Err(FrameError::TooShort {
                actual: bytes.len(),
            });
        };
        let kind = ReportKind::from_report_id(*report_id)
            .ok_or(FrameError::UnknownReportId(*report_id))?;
        if bytes.len() != kind.report_len() {
            return Err(FrameError::LengthMismatch {
                expected: kind.report_len(),
                actual: bytes.len(),
            });
        }
        Self::new(kind, *device_index, *sub_id, *address, params)
    }

    /// Serializes the frame to the bytes that go on the wire.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.kind.report_len());
        out.extend_from_slice(&[
            self.kind.report_id(),
            self.device_index,
            self.sub_id,
            self.address,
        ]);
        out.extend_from_slice(self.params());
        out
    }

    /// Size class of the report.
    pub const fn kind(&self) -> ReportKind {
        self.kind
    }

    /// Device index (byte 1).
    pub const fn device_index(&self) -> u8 {
        self.device_index
    }

    /// Feature index for HID++ 2.0, sub ID for HID++ 1.0 (byte 2).
    pub const fn sub_id(&self) -> u8 {
        self.sub_id
    }

    /// Function and software ID for HID++ 2.0, register for HID++ 1.0 (byte 3).
    pub const fn address(&self) -> u8 {
        self.address
    }

    /// HID++ 2.0 function ID (high nibble of byte 3).
    pub const fn function(&self) -> u8 {
        self.address >> 4
    }

    /// HID++ 2.0 software ID (low nibble of byte 3). Zero marks a device event.
    pub const fn software_id(&self) -> u8 {
        self.address & 0x0F
    }

    /// Parameter bytes carried by this report kind, padding included.
    pub fn params(&self) -> &[u8] {
        self.params
            .get(..self.kind.params_len())
            .unwrap_or(self.params.as_slice())
    }

    /// Decodes the frame as an error reply, if it is one.
    pub fn error(&self) -> Option<ErrorReply> {
        let [first, second, ..] = self.params;
        match self.sub_id {
            SUB_ID_ERROR_HIDPP20 => Some(ErrorReply::Hidpp20 {
                feature_index: self.address,
                function: first >> 4,
                software_id: first & 0x0F,
                code: Hidpp20Error::from(second),
            }),
            SUB_ID_ERROR_HIDPP10 => Some(ErrorReply::Hidpp10 {
                sub_id: self.address,
                address: first,
                code: second,
            }),
            _ => None,
        }
    }

    /// Whether this frame answers `request`, as a result or as an error.
    ///
    /// Events and replies meant for other software on the same device do not
    /// match, because their software ID differs.
    pub fn is_reply_to(&self, request: &Frame) -> bool {
        if self.device_index != request.device_index {
            return false;
        }
        match self.error() {
            Some(ErrorReply::Hidpp20 {
                feature_index,
                function,
                software_id,
                ..
            }) => {
                feature_index == request.sub_id
                    && function == request.function()
                    && software_id == request.software_id()
            }
            Some(ErrorReply::Hidpp10 {
                sub_id, address, ..
            }) => sub_id == request.sub_id && address == request.address,
            None => self.sub_id == request.sub_id && self.address == request.address,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOFTWARE_ID: u8 = 0x0A;

    /// Root feature (index 0), function 0: look up feature ID 0x8081.
    fn root_get_feature_request() -> Frame {
        Frame::request(
            ReportKind::Long,
            DEVICE_INDEX_DIRECT,
            0x00,
            0x0,
            SOFTWARE_ID,
            &[0x80, 0x81],
        )
        .unwrap()
    }

    #[test]
    fn request_serializes_to_the_wire_layout() {
        let bytes = root_get_feature_request().to_bytes();
        let mut expected = vec![0x11, 0xFF, 0x00, 0x0A, 0x80, 0x81];
        expected.resize(20, 0);
        assert_eq!(bytes, expected);
    }

    #[test]
    fn every_kind_round_trips() {
        for kind in [ReportKind::Short, ReportKind::Long, ReportKind::VeryLong] {
            let params: Vec<u8> = (1..=kind.params_len()).map(|n| n as u8).collect();
            let frame = Frame::request(kind, 0x01, 0x07, 0x3, SOFTWARE_ID, &params).unwrap();
            let bytes = frame.to_bytes();
            assert_eq!(bytes.len(), kind.report_len());
            let parsed = Frame::parse(&bytes).unwrap();
            assert_eq!(parsed, frame);
            assert_eq!(parsed.kind(), kind);
            assert_eq!(parsed.device_index(), 0x01);
            assert_eq!(parsed.sub_id(), 0x07);
            assert_eq!(parsed.function(), 0x3);
            assert_eq!(parsed.software_id(), SOFTWARE_ID);
            assert_eq!(parsed.params(), params.as_slice());
        }
    }

    #[test]
    fn missing_params_are_zero_padded() {
        let frame =
            Frame::request(ReportKind::Short, 0xFF, 0x00, 0x1, SOFTWARE_ID, &[0x42]).unwrap();
        assert_eq!(frame.params(), &[0x42, 0x00, 0x00]);
    }

    #[test]
    fn request_rejects_out_of_range_fields() {
        let kind = ReportKind::Short;
        assert_eq!(
            Frame::request(kind, 0xFF, 0x00, 0x10, SOFTWARE_ID, &[]),
            Err(FrameError::FunctionOutOfRange(0x10))
        );
        assert_eq!(
            Frame::request(kind, 0xFF, 0x00, 0x0, 0x10, &[]),
            Err(FrameError::SoftwareIdOutOfRange(0x10))
        );
        assert_eq!(
            Frame::request(kind, 0xFF, 0x00, 0x0, SOFTWARE_ID, &[0; 4]),
            Err(FrameError::ParamsTooLong { max: 3, actual: 4 })
        );
    }

    #[test]
    fn parse_rejects_malformed_reports() {
        assert_eq!(Frame::parse(&[]), Err(FrameError::TooShort { actual: 0 }));
        assert_eq!(
            Frame::parse(&[0x10, 0xFF, 0x00]),
            Err(FrameError::TooShort { actual: 3 })
        );
        assert_eq!(
            Frame::parse(&[0x01, 0, 0, 0, 0, 0, 0]),
            Err(FrameError::UnknownReportId(0x01))
        );
        assert_eq!(
            Frame::parse(&[0x10, 0xFF, 0x00, 0x0A, 0, 0]),
            Err(FrameError::LengthMismatch {
                expected: 7,
                actual: 6
            })
        );
        assert_eq!(
            Frame::parse(&[0x10; 8]),
            Err(FrameError::LengthMismatch {
                expected: 7,
                actual: 8
            })
        );
    }

    #[test]
    fn parse_never_panics_on_arbitrary_lengths_and_ids() {
        for len in 0..=70usize {
            for id in 0..=u8::MAX {
                let mut bytes = vec![0xA5u8; len];
                if let Some(first) = bytes.first_mut() {
                    *first = id;
                }
                let parsed = Frame::parse(&bytes);
                let valid = ReportKind::from_report_id(id).is_some_and(|k| k.report_len() == len);
                assert_eq!(parsed.is_ok(), valid, "len {len}, id {id:#04x}");
            }
        }
    }

    #[test]
    fn result_reply_matches_its_request() {
        let request = root_get_feature_request();
        let mut bytes = vec![0x11, 0xFF, 0x00, 0x0A, 0x09, 0x00, 0x02];
        bytes.resize(20, 0);
        let reply = Frame::parse(&bytes).unwrap();
        assert_eq!(reply.error(), None);
        assert!(reply.is_reply_to(&request));
    }

    #[test]
    fn reply_for_other_software_or_device_does_not_match() {
        let request = root_get_feature_request();

        let mut other_software = vec![0x11, 0xFF, 0x00, 0x05, 0x09];
        other_software.resize(20, 0);
        assert!(!Frame::parse(&other_software).unwrap().is_reply_to(&request));

        let mut event = vec![0x11, 0xFF, 0x00, 0x00, 0x09];
        event.resize(20, 0);
        assert!(!Frame::parse(&event).unwrap().is_reply_to(&request));

        let mut other_device = vec![0x11, 0x02, 0x00, 0x0A, 0x09];
        other_device.resize(20, 0);
        assert!(!Frame::parse(&other_device).unwrap().is_reply_to(&request));
    }

    #[test]
    fn hidpp20_error_is_decoded_and_matched() {
        let request =
            Frame::request(ReportKind::Long, 0x01, 0x05, 0x1, SOFTWARE_ID, &[0x00]).unwrap();
        let mut bytes = vec![0x11, 0x01, 0xFF, 0x05, 0x1A, 0x02];
        bytes.resize(20, 0);
        let reply = Frame::parse(&bytes).unwrap();
        assert_eq!(
            reply.error(),
            Some(ErrorReply::Hidpp20 {
                feature_index: 0x05,
                function: 0x1,
                software_id: SOFTWARE_ID,
                code: Hidpp20Error::InvalidArgument,
            })
        );
        assert!(reply.is_reply_to(&request));
        assert!(!reply.is_reply_to(&root_get_feature_request()));
    }

    #[test]
    fn hidpp10_error_is_decoded_and_matched() {
        let request = Frame::new(ReportKind::Short, 0xFF, 0x81, 0xB5, &[0x20]).unwrap();
        let reply = Frame::parse(&[0x10, 0xFF, 0x8F, 0x81, 0xB5, 0x01, 0x00]).unwrap();
        assert_eq!(
            reply.error(),
            Some(ErrorReply::Hidpp10 {
                sub_id: 0x81,
                address: 0xB5,
                code: 0x01,
            })
        );
        assert!(reply.is_reply_to(&request));
    }

    #[test]
    fn unknown_error_codes_are_preserved() {
        assert_eq!(Hidpp20Error::from(9), Hidpp20Error::Unsupported);
        assert_eq!(Hidpp20Error::from(0x7E), Hidpp20Error::Other(0x7E));
    }
}
