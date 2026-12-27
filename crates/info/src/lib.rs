// SPDX-License-Identifier: GPL-3.0-or-later

//! What one HID++ device reports about itself besides its lighting: the
//! state of its battery and the versions of its firmware.
//!
//! This crate only reads. Every request goes through
//! [`chrylux_device::Device`], which checks it against the allowlist before
//! anything is written, and the allowlist opens exactly the functions used
//! here. The function that reads the serial number of a device is not one
//! of them.
//!
//! Replies are read without trusting their content. Text from the device
//! is kept only if it is made of letters and digits.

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

use chrylux_device::DeviceError;

pub mod battery;
pub mod firmware;
#[cfg(test)]
mod testing;

/// Why a request did not produce a result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InfoError {
    /// The request failed in the device layer, as the inner error says.
    Device(DeviceError),
    /// The reply did not have the expected content.
    MalformedReply,
}

impl fmt::Display for InfoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device(error) => write!(f, "{error}"),
            Self::MalformedReply => f.write_str("device sent an unexpected reply"),
        }
    }
}

impl std::error::Error for InfoError {}

impl From<DeviceError> for InfoError {
    fn from(error: DeviceError) -> Self {
        Self::Device(error)
    }
}
