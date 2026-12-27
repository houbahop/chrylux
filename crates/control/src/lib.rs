// SPDX-License-Identifier: GPL-3.0-or-later

//! The typed lighting commands a user interface may use.
//!
//! A user interface is the least trusted part of Chrylux. It does not get a
//! device handle, a device path or a way to name a HID++ feature. It gets
//! what this crate offers and nothing else:
//!
//! - [`Controller::scan`] lists the connected devices that have lighting,
//!   each under an ID that means something only to the controller.
//! - [`Controller::open`] starts a [`Session`] with one of them.
//! - The session shows an effect, sets the brightness and hands the
//!   lighting back to the device. It also tells what it shows as a
//!   [`Lighting`], and shows one that was kept from an earlier session.
//! - The session reads what the device reports about its battery and its
//!   firmware, as an [`About`].
//!
//! Every value is checked against what the device reported when the session
//! was opened, and every request still passes the allowlist in the device
//! layer.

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

use chrylux_info::InfoError;
use chrylux_lighting::LightingError;
use chrylux_transport::TransportError;

mod controller;
mod session;

pub use controller::{Controller, DeviceId, DeviceSummary};
pub use session::{About, Capabilities, Lighting, Session, Shown, State};

/// Why a command did not produce a result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ControlError {
    /// The operating system could not list or open a device.
    Transport(TransportError),
    /// A lighting request failed. The inner error says whether anything
    /// was sent.
    Lighting(LightingError),
    /// Reading the battery or the firmware of the device failed. Nothing
    /// on the device was changed.
    Info(InfoError),
    /// The ID does not name a device of the last scan. Nothing was sent.
    UnknownDevice,
    /// The device was there during the scan and can no longer be opened.
    DeviceGone,
    /// No device is open. Nothing was sent.
    NoDeviceOpen,
    /// The device has neither effects nor a brightness to set.
    NoLighting,
    /// The device has no brightness to read or set. Nothing was sent.
    NoBrightness,
    /// The device has no cluster with this index. Nothing was sent.
    UnknownCluster(u8),
    /// The device has no keys with a color of their own. Nothing was sent.
    NoKeyColors,
    /// A zone was given more than one color. Nothing was sent.
    ZoneNamedTwice(u8),
    /// Another device answers where the open one was. Nothing was shown on
    /// it.
    DeviceChanged,
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(f, "{error}"),
            Self::Lighting(error) => write!(f, "{error}"),
            Self::Info(error) => write!(f, "{error}"),
            Self::UnknownDevice => f.write_str("this device is not in the list of the last scan"),
            Self::DeviceGone => f.write_str("the device can no longer be opened"),
            Self::NoDeviceOpen => f.write_str("no device is open"),
            Self::NoLighting => f.write_str("the device has no lighting that can be set"),
            Self::NoBrightness => f.write_str("the device has no brightness that can be set"),
            Self::UnknownCluster(index) => write!(f, "the device has no cluster {index}"),
            Self::NoKeyColors => f.write_str("the device has no key colors that can be set"),
            Self::ZoneNamedTwice(zone) => write!(f, "zone {zone} is named more than once"),
            Self::DeviceChanged => f.write_str("another device answers in place of the open one"),
        }
    }
}

impl std::error::Error for ControlError {}

impl From<TransportError> for ControlError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

impl From<LightingError> for ControlError {
    fn from(error: LightingError) -> Self {
        Self::Lighting(error)
    }
}

impl From<InfoError> for ControlError {
    fn from(error: InfoError) -> Self {
        Self::Info(error)
    }
}

impl From<chrylux_device::DeviceError> for ControlError {
    fn from(error: chrylux_device::DeviceError) -> Self {
        Self::Lighting(error.into())
    }
}
