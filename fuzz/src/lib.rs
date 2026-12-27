// SPDX-License-Identifier: GPL-3.0-or-later

//! What the fuzz targets of Chrylux run, as functions that tests can call
//! as well, and the device they talk to.
//!
//! [`Scripted`] is a device that answers with the bytes of a fuzz input.
//! Every request that reaches it is checked: it has to be a well-formed
//! report to a feature index, and the allowlist has to permit its function
//! for a feature that the device was asked for at that index. A request
//! that fails the check ends the run with a panic, which the fuzzer
//! reports.

pub mod device;
mod scripted;
#[cfg(test)]
mod seeds;
pub mod session;

pub use scripted::Scripted;
