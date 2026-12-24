// SPDX-License-Identifier: GPL-3.0-or-later

//! HID++ wire format: building and parsing reports.
//!
//! This crate does no I/O. Everything it parses comes from a device and is
//! treated as untrusted input, so the non-test code must not be able to panic:
//! indexing, `unwrap`, `expect` and `panic!` are compile errors here.

#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic
    )
)]

mod frame;

pub use frame::{
    DEVICE_INDEX_DIRECT, ErrorReply, Frame, FrameError, HEADER_LEN, Hidpp20Error, MAX_PARAMS,
    ReportKind,
};
