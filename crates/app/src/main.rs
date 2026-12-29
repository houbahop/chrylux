// SPDX-License-Identifier: GPL-3.0-or-later

//! Chrylux desktop application.
//!
//! The window shows a user interface that is compiled into the binary. The
//! user interface is the least trusted part of the application, so it gets
//! exactly twelve commands, ten about lighting, one that reads the battery
//! and the firmware of a device and one that ends the application, and no
//! other way to reach the device, the file system, the network or other
//! programs:
//!
//! - The commands are declared in `build.rs`, and the single capability in
//!   `capabilities/main.json` allows them for the main window and allows
//!   nothing else.
//! - Each command takes typed values, see [`dto`], and passes them to
//!   `chrylux-control`, where they are checked against what the device
//!   reported.
//! - The window cannot leave the pages of the application, see
//!   [`is_app_url`], and the content security policy in `tauri.conf.json`
//!   allows scripts and styles from those pages only.
//!
//! Closing the window hides it where it can be brought back, and the
//! application keeps running behind its icon in the system tray, see
//! [`tray`]. The lighting goes back to the device when the application
//! quits.
//!
//! The application runs once per user, see [`instance`]. Starting it again
//! brings the window of the running application back and opens no device.
//!
//! What the user chose for a device is kept in a file of the user and shown
//! again when the device is opened, see [`kept`]. So are the profiles of a
//! device. The user interface names a profile and nothing else of that
//! file: the lighting in it is what a device confirmed.
//!
//! A release build has no developer tools, and it shows its window only
//! in an environment that does not switch on the debugging interface of
//! the web view, see [`environment`].

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic
    )
)]

mod commands;
mod dto;
mod environment;
mod instance;
mod kept;
mod tray;

use std::process::ExitCode;

use tauri::{Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder};

use commands::AppState;
use instance::Start;

/// Label of the only window. The capability names it.
const MAIN_WINDOW: &str = "main";

fn main() -> ExitCode {
    // First of all: the process that shows the window is one that the
    // environment has no say in.
    match environment::start() {
        environment::Start::Here => {}
        environment::Start::Elsewhere => return ExitCode::SUCCESS,
        environment::Start::Failed(reason) => {
            eprintln!(
                "chrylux: not started, because variables for the web view are set \
                 and a start without them failed: {reason}"
            );
            return ExitCode::FAILURE;
        }
    }

    // Before the device thread: a second start must not open a device.
    let instance = match instance::start() {
        Start::First(instance) => Some(instance),
        Start::AlreadyRunning(asked) => {
            return match asked {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!(
                        "chrylux: already running, but its window could not be asked for: {error}"
                    );
                    ExitCode::FAILURE
                }
            };
        }
        Start::Unknown(reason) => {
            eprintln!("chrylux: cannot tell whether Chrylux is already running: {reason}");
            None
        }
    };

    let state = match AppState::start() {
        Ok(state) => state,
        Err(error) => {
            eprintln!("chrylux: the device thread could not be started: {error}");
            return ExitCode::FAILURE;
        }
    };

    let app = tauri::Builder::default()
        .manage(state)
        .manage(tray::Tray::default())
        .on_window_event(tray::on_window_event)
        .invoke_handler(tauri::generate_handler![
            commands::scan_devices,
            commands::scan_is_due,
            commands::known_devices,
            commands::forget_device,
            commands::open_device,
            commands::device_state,
            commands::device_about,
            commands::set_brightness,
            commands::show_effect,
            commands::show_key_colors,
            commands::hand_back,
            commands::save_profile,
            commands::show_profile,
            commands::delete_profile,
            commands::quit,
        ])
        .setup(|app| {
            let second_start_returns = instance.is_some_and(|instance| {
                let handle = app.handle().clone();
                match instance.watch(move || tray::show_window(&handle)) {
                    Ok(()) => true,
                    Err(error) => {
                        eprintln!("chrylux: a second start cannot bring the window back: {error}");
                        false
                    }
                }
            });
            // Before the window, which says what closing it does.
            tray::install(app, second_start_returns);
            let page = page(app.state::<tray::Tray>().on_close(), second_start_returns);
            WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::App(page.into()))
                .title("Chrylux")
                // The window is dark whatever the system is set to, so its
                // frame is asked to be dark as well.
                .theme(Some(tauri::Theme::Dark))
                .inner_size(1180.0, 720.0)
                .min_inner_size(640.0, 480.0)
                .on_navigation(is_app_url)
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!());

    let app = match app {
        Ok(app) => app,
        Err(error) => {
            eprintln!("chrylux: {error}");
            return ExitCode::FAILURE;
        }
    };

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            // The lighting goes back to the device before the process ends.
            handle.state::<AppState>().shut_down();
        }
    });
    ExitCode::SUCCESS
}

/// The page the window loads. Its address tells the user interface what
/// closing the window does and what brings a hidden window back, so that
/// it can say so. That is all the address carries, and the user interface
/// can do nothing with it but show a text.
fn page(on_close: tray::OnClose, second_start_returns: bool) -> &'static str {
    match (on_close, second_start_returns) {
        (tray::OnClose::Hide, true) => "index.html",
        // A second start would be an application of its own.
        (tray::OnClose::Hide, false) => "index.html?close=tray",
        (tray::OnClose::Quit, _) => "index.html?close=quit",
    }
}

/// Whether `url` is a page of the application itself.
///
/// The window is only allowed to load these. A link or a script that tries
/// to send the window anywhere else is stopped, so the commands are never
/// within reach of a page that was not compiled into the binary.
fn is_app_url(url: &Url) -> bool {
    let host = url.host_str();
    let default_port = url.port().is_none();
    let plain = url.username().is_empty() && url.password().is_none();
    let known = match url.scheme() {
        // Linux serves the application from its own scheme.
        "tauri" => host == Some("localhost"),
        // Windows serves it from a host name that the web view maps to the
        // application and that is never looked up on the network.
        "http" | "https" => host == Some("tauri.localhost"),
        _ => false,
    };
    known && default_port && plain
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(url: &str) -> bool {
        is_app_url(&Url::parse(url).unwrap())
    }

    #[test]
    fn page_says_what_closing_the_window_does() {
        assert_eq!(page(tray::OnClose::Hide, true), "index.html");
        // Only the tray icon brings the window back.
        assert_eq!(page(tray::OnClose::Hide, false), "index.html?close=tray");
        assert_eq!(page(tray::OnClose::Quit, false), "index.html?close=quit");
        assert_eq!(page(tray::OnClose::Quit, true), "index.html?close=quit");
        // All are pages of the application.
        for close in ["quit", "tray"] {
            assert!(allowed(&format!(
                "tauri://localhost/index.html?close={close}"
            )));
            assert!(allowed(&format!(
                "http://tauri.localhost/index.html?close={close}"
            )));
        }
    }

    #[test]
    fn pages_of_the_application_are_allowed() {
        assert!(allowed("tauri://localhost"));
        assert!(allowed("tauri://localhost/index.html"));
        assert!(allowed("http://tauri.localhost/"));
        assert!(allowed("https://tauri.localhost/index.html#top"));
    }

    #[test]
    fn everything_else_is_stopped() {
        for url in [
            "https://example.com/",
            "http://localhost/",
            "http://localhost:4200/",
            "http://127.0.0.1/",
            "http://tauri.localhost:8080/",
            "http://tauri.localhost.example.com/",
            "http://user@tauri.localhost/",
            "http://example.com/?tauri.localhost",
            "tauri://example.com/",
            "tauri://localhost:1/",
            "file:///C:/Windows/win.ini",
            "data:text/html,<p>x</p>",
            "javascript:alert(1)",
            "about:blank",
            "ipc://localhost/",
            "ms-settings:privacy",
        ] {
            assert!(!allowed(url), "{url}");
        }
    }
}
