// SPDX-License-Identifier: GPL-3.0-or-later

//! A device that answers anything, used as the application uses one. What
//! must hold is said at `chrylux_fuzz::session::run`.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    chrylux_fuzz::session::run(data);
});
