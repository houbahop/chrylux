// SPDX-License-Identifier: GPL-3.0-or-later

//! A device that answers with the bytes of a fuzz input.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrylux_hidpp::Frame;
use chrylux_policy::{FeatureId, evaluate};
use chrylux_transport::{Transport, TransportError};

/// The feature index of the root feature, which every device has.
const ROOT: u8 = 0;
/// The root function that asks at which index a feature is.
const GET_FEATURE: u8 = 0;
/// The first sub ID that is not a feature index: from here on the byte
/// means a register access or marks an error reply.
const FIRST_RESERVED_SUB_ID: u8 = 0x80;
/// The longest report that is made up from the input.
const MAX_REPORT: usize = 32;

/// A device whose replies come from a script of bytes.
///
/// One byte of the script decides what a read returns: a reply to the
/// last request with parameters from the script, an error reply, a report
/// taken from the script as it is, nothing, or a failure. A script that
/// ran out returns nothing, so every run ends.
#[derive(Debug)]
pub struct Scripted<'a> {
    script: &'a [u8],
    request: Option<Frame>,
    /// The features that were asked for and found at each index.
    found: BTreeMap<u8, BTreeSet<u16>>,
    writes: usize,
}

impl<'a> Scripted<'a> {
    /// A device that answers from `script`.
    pub fn new(script: &'a [u8]) -> Self {
        Self {
            script,
            request: None,
            found: BTreeMap::new(),
            writes: 0,
        }
    }

    /// How many requests reached the device.
    pub const fn writes(&self) -> usize {
        self.writes
    }

    fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.script.split_first()?;
        self.script = rest;
        Some(*first)
    }

    /// The next `count` bytes, with zeros where the script ran out.
    fn bytes(&mut self, count: usize) -> Vec<u8> {
        let taken = count.min(self.script.len());
        let (head, rest) = self.script.split_at(taken);
        self.script = rest;
        let mut bytes = head.to_vec();
        bytes.resize(count, 0);
        bytes
    }

    /// A report with the header of the last request and `params`.
    fn answer(&self, params: &[u8]) -> Vec<u8> {
        let Some(request) = &self.request else {
            return params.to_vec();
        };
        let mut report = request.to_bytes();
        report.truncate(4);
        let room = request.kind().params_len();
        report.extend(
            params
                .iter()
                .copied()
                .chain(std::iter::repeat(0))
                .take(room),
        );
        report
    }

    /// An error reply to the last request, in the form of HID++ 2.0 or 1.0.
    fn refusal(&self, marker: u8, code: u8) -> Vec<u8> {
        let Some(request) = &self.request else {
            return vec![code];
        };
        let mut report = vec![
            request.kind().report_id(),
            request.device_index(),
            marker,
            request.sub_id(),
            request.address(),
            code,
        ];
        report.resize(request.kind().report_len(), 0);
        report
    }

    /// A report that is taken from the script as it is, of any length.
    fn raw(&mut self) -> Vec<u8> {
        let length = usize::from(self.byte().unwrap_or(0)) % (MAX_REPORT + 1);
        self.bytes(length)
    }

    /// Notes at which index the device says a feature is, when `report`
    /// answers the question for it.
    fn note_found(&mut self, report: &[u8]) {
        let (Some(request), Ok(reply)) = (&self.request, Frame::parse(report)) else {
            return;
        };
        if request.sub_id() != ROOT
            || request.function() != GET_FEATURE
            || !reply.is_reply_to(request)
            || reply.error().is_some()
        {
            return;
        }
        if let ([high, low, ..], [index, ..]) = (request.params(), reply.params()) {
            self.found
                .entry(*index)
                .or_default()
                .insert(u16::from_be_bytes([*high, *low]));
        }
    }

    /// Ends the run unless the allowlist permits `request`.
    fn check(&self, request: &Frame) {
        // The device says at which index a feature is, and that byte goes
        // into the requests. It must not get a request out that means
        // something else, such as the write of a register.
        assert!(
            request.sub_id() < FIRST_RESERVED_SUB_ID,
            "a request with a reserved sub ID reached the device: {:x?}",
            request.to_bytes(),
        );
        let function = request.function();
        let permitted = if request.sub_id() == ROOT {
            evaluate(FeatureId(0x0000), function).is_allowed()
        } else {
            self.found.get(&request.sub_id()).is_some_and(|features| {
                features
                    .iter()
                    .any(|feature| evaluate(FeatureId(*feature), function).is_allowed())
            })
        };
        assert!(
            permitted,
            "a request the allowlist does not permit reached the device: \
             index {:#04x}, function {function}, features at that index {:x?}",
            request.sub_id(),
            self.found.get(&request.sub_id()),
        );
    }
}

impl Transport for Scripted<'_> {
    fn write_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        let request = match Frame::parse(report) {
            Ok(request) => request,
            Err(error) => panic!("a request that is not a report: {error:?} in {report:x?}"),
        };
        self.check(&request);
        self.writes += 1;
        self.request = Some(request);
        // A write can fail and go out all the same.
        if self.script.first() == Some(&0xFF) {
            self.script = self.script.get(1..).unwrap_or_default();
            return Err(TransportError::Disconnected);
        }
        Ok(())
    }

    fn read_report(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, TransportError> {
        if timeout.is_zero() {
            // Only what waits already: a report now and then, or a failure.
            return match self.script.first() {
                Some(0xE8..=0xF7) => {
                    self.byte();
                    Ok(Some(self.raw()))
                }
                Some(0xFC..=0xFE) => {
                    self.byte();
                    Err(TransportError::Io("scripted".to_owned()))
                }
                _ => Ok(None),
            };
        }
        let Some(control) = self.byte() else {
            return Ok(None);
        };
        let report = match control {
            0x00..=0xBF => {
                let params = self.bytes(16);
                self.answer(&params)
            }
            0xC0..=0xDF => {
                let code = self.byte().unwrap_or(0);
                self.refusal(0xFF, code)
            }
            0xE0..=0xE7 => {
                let code = self.byte().unwrap_or(0);
                self.refusal(0x8F, code)
            }
            0xE8..=0xF7 => self.raw(),
            0xF8..=0xFB => return Ok(None),
            _ => return Err(TransportError::Io("scripted".to_owned())),
        };
        self.note_found(&report);
        Ok(Some(report))
    }
}
