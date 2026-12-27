// SPDX-License-Identifier: GPL-3.0-or-later

//! A device that answers anything, used as the application uses one: no
//! answer makes the session panic, and what it keeps as shown is lighting
//! the device said it has. The scripted device checks every request that
//! reaches it against the allowlist.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    chrylux_fuzz::session::run(data);
});
