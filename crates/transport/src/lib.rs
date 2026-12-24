// SPDX-License-Identifier: GPL-3.0-or-later

//! Device I/O abstraction.
//!
//! Protocol code talks to a [`Transport`] and never to an operating system
//! API, so it can be tested against [`mock::MockTransport`] without hardware.

use std::fmt;
use std::time::Duration;

pub mod mock;

/// Sends and receives whole HID reports on one opened device.
pub trait Transport {
    /// Sends one report, report ID byte included.
    fn write_report(&mut self, report: &[u8]) -> Result<(), TransportError>;

    /// Waits up to `timeout` for one report. `Ok(None)` means nothing arrived in time.
    fn read_report(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, TransportError>;
}

/// Why a report could not be sent or received.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransportError {
    /// The device was unplugged or switched off.
    Disconnected,
    /// The operating system reported an error.
    Io(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected => f.write_str("device disconnected"),
            Self::Io(message) => write!(f, "device I/O failed: {message}"),
        }
    }
}

impl std::error::Error for TransportError {}
