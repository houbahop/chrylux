// SPDX-License-Identifier: GPL-3.0-or-later

//! A device that answers anything, asked through one handle. What must
//! hold is said at `chrylux_fuzz::device::run`.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    chrylux_fuzz::device::run(data);
});
