// SPDX-License-Identifier: GPL-3.0-or-later

//! Any bytes as one report: parsing does not panic, and a report that
//! parses is written back as it was.

#![no_main]

use chrylux_hidpp::Frame;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(frame) = Frame::parse(data) else {
        return;
    };
    assert_eq!(frame.to_bytes(), data);
    assert!(frame.function() <= 0x0F);
    assert!(frame.software_id() <= 0x0F);
    assert!(frame.params().len() <= data.len());
    // An error reply is told by its sub ID, and by nothing else.
    assert_eq!(
        frame.error().is_some(),
        matches!(frame.sub_id(), 0x8F | 0xFF)
    );
    let _ = frame.is_reply_to(&frame);
});
