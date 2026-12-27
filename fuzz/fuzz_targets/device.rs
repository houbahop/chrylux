// SPDX-License-Identifier: GPL-3.0-or-later

//! A device that answers anything, asked through one handle: no answer
//! makes the handle panic, and a request the allowlist refuses is not
//! sent. The scripted device checks every request that reaches it.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    chrylux_fuzz::device::run(data);
});
