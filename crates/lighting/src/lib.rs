// SPDX-License-Identifier: GPL-3.0-or-later

//! Lighting of one HID++ device: brightness, effects and per-key colors.
//!
//! Every request goes through [`chrylux_device::Device`], which checks it
//! against the allowlist before anything is written. This crate adds the
//! meaning of the lighting features. It builds the parameter bytes from typed
//! values, checks those values against what the device reported about
//! itself, and reads replies without trusting their content.
//!
//! Effects are sent with the request not to store them in the device, and
//! key colors are shown only while the host is in control of the lighting.
//! The functions that change the lighting stored in the device are not used
//! and are refused by the allowlist.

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

pub mod brightness;
pub mod color;
pub mod effects;
pub mod per_key;

#[cfg(test)]
mod testing;

pub use color::Rgb;

/// Why a lighting request did not produce a result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LightingError {
    /// The request failed in the device layer. Nothing was changed, or the
    /// outcome is unknown, as the inner error says.
    Device(DeviceError),
    /// The reply did not have the expected content.
    MalformedReply,
    /// A value is outside the range that is valid for the device. Nothing was sent.
    OutOfRange {
        /// The value that was asked for.
        value: u16,
        /// Lowest valid value.
        min: u16,
        /// Highest valid value.
        max: u16,
    },
    /// The cluster does not have this effect. Nothing was sent.
    UnsupportedEffect {
        /// Index of the cluster.
        cluster: u8,
        /// ID of the effect.
        effect: u16,
    },
    /// The device did not report this zone. Nothing was sent.
    UnknownZone(u8),
    /// Taking control of the lighting failed, and so did writing back the
    /// control state the device was in. The device may be under host control.
    ControlNotRestored {
        /// Why control could not be taken.
        taking: Box<LightingError>,
        /// Why the previous state could not be written back.
        restoring: Box<LightingError>,
    },
}

impl fmt::Display for LightingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device(error) => write!(f, "{error}"),
            Self::MalformedReply => f.write_str("device sent an unexpected reply"),
            Self::OutOfRange { value, min, max } => {
                write!(f, "{value} is outside the valid range {min} to {max}")
            }
            Self::UnsupportedEffect { cluster, effect } => {
                write!(f, "cluster {cluster} does not have effect {effect:#06x}")
            }
            Self::UnknownZone(zone) => write!(f, "device does not have zone {zone}"),
            Self::ControlNotRestored { taking, restoring } => write!(
                f,
                "{taking}. In addition, the previous lighting control state \
                 could not be written back: {restoring}"
            ),
        }
    }
}

impl std::error::Error for LightingError {}

impl From<DeviceError> for LightingError {
    fn from(error: DeviceError) -> Self {
        Self::Device(error)
    }
}
