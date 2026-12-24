// SPDX-License-Identifier: GPL-3.0-or-later

//! Device I/O abstraction.
//!
//! Protocol code talks to a [`Transport`] and never to an operating system
//! API, so it can be tested against [`mock::MockTransport`] without hardware.
//! [`hid`] is the backend for real devices on Windows and Linux.

#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic
    )
)]

use std::fmt;
use std::time::Duration;

pub mod descriptor;
pub mod hid;
pub mod mock;

/// Sends and receives whole HID reports on one opened device.
pub trait Transport {
    /// Sends one report, report ID byte included.
    fn write_report(&mut self, report: &[u8]) -> Result<(), TransportError>;

    /// Waits up to `timeout` for one report. `Ok(None)` means nothing arrived in time.
    fn read_report(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, TransportError>;
}

impl<T: Transport + ?Sized> Transport for &mut T {
    fn write_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        (**self).write_report(report)
    }

    fn read_report(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, TransportError> {
        (**self).read_report(timeout)
    }
}

/// Why a report could not be sent or received.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransportError {
    /// The device was unplugged or switched off.
    Disconnected,
    /// The device has no collection that carries this report ID.
    UnsupportedReportId(u8),
    /// The operating system reported an error.
    Io(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected => f.write_str("device disconnected"),
            Self::UnsupportedReportId(id) => {
                write!(f, "device does not accept report ID {id:#04x}")
            }
            Self::Io(message) => write!(f, "device I/O failed: {message}"),
        }
    }
}

impl std::error::Error for TransportError {}
