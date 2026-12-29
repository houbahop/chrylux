// SPDX-License-Identifier: GPL-3.0-or-later

//! Build script: lets Tauri generate the application context and declares
//! the commands of the application.

/// The commands the user interface may be allowed to call.
///
/// Declaring them here makes each one subject to a permission. A command
/// is callable only if a capability in `capabilities/` lists its
/// `allow-...` permission, and a command that is not declared here cannot
/// be called at all.
const COMMANDS: &[&str] = &[
    "scan_devices",
    "scan_is_due",
    "known_devices",
    "forget_device",
    "open_device",
    "device_state",
    "device_about",
    "set_brightness",
    "show_effect",
    "show_key_colors",
    "hand_back",
    "save_profile",
    "show_profile",
    "delete_profile",
    "quit",
];

fn main() {
    let attributes = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS));
    if let Err(error) = tauri_build::try_build(attributes) {
        panic!("tauri-build failed: {error:#}");
    }
}
