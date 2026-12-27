// SPDX-License-Identifier: GPL-3.0-or-later

//! Any bytes as the file that keeps the lighting: reading does not panic,
//! and what was read is written and read again as the same.

#![no_main]

use chrylux_store::SavedLighting;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(saved) = SavedLighting::from_json(data) else {
        return;
    };
    let written = match saved.to_json() {
        Ok(written) => written,
        Err(error) => panic!("what was read cannot be written: {error}"),
    };
    match SavedLighting::from_json(&written) {
        Ok(again) => assert_eq!(again, saved),
        Err(error) => panic!("what was written cannot be read: {error:?}"),
    }
});
