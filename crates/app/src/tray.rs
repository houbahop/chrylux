// SPDX-License-Identifier: GPL-3.0-or-later

//! The icon in the system tray.
//!
//! Closing the window hides it and leaves the application running, so the
//! lighting stays as it was set. The tray icon brings the window back, and
//! so does a second start of the application, see [`crate::instance`].
//! The menu of the icon is one way to quit, the window has another.
//! Quitting hands the lighting back to the device.
//!
//! A window is hidden only where it can be brought back. Not every Linux
//! desktop shows tray icons, and the application cannot tell, so on Linux
//! the icon alone does not count for that: a second start has to be able
//! to reach the running application.
//!
//! The tray and its menu belong to the application core. The user interface
//! in the window has no command for them.

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{Menu, MenuEvent, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Window, WindowEvent};

use crate::MAIN_WINDOW;

const SHOW: &str = "show";
const QUIT: &str = "quit";

/// Whether a hidden window can be brought back.
///
/// The window is only hidden on close while this is set.
#[derive(Debug, Default)]
pub struct Tray {
    hides_window: AtomicBool,
}

/// What closing the window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnClose {
    /// The window is hidden and the application keeps running.
    Hide,
    /// The window closes, which ends the application.
    Quit,
}

impl Tray {
    /// What closing the window does at this moment.
    pub fn on_close(&self) -> OnClose {
        if self.hides_window.load(Ordering::Relaxed) {
            OnClose::Hide
        } else {
            OnClose::Quit
        }
    }
}

/// Puts the icon into the system tray, and decides what closing the
/// window does. `second_start_returns` says whether a second start of the
/// application brings the window back.
///
/// If the icon cannot be created, the application runs without it.
///
/// On Linux the icon is drawn through the library `libayatana-appindicator3`
/// or `libappindicator3`, which is loaded at run time. Loading it panics
/// if neither is installed, and that is taken as an icon that cannot be
/// created.
pub fn install(app: &App, second_start_returns: bool) {
    let built = match panic::catch_unwind(AssertUnwindSafe(|| build(app))) {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            eprintln!("chrylux: no tray icon: {error}");
            false
        }
        Err(_) => {
            eprintln!("chrylux: no tray icon: the library that draws it could not be used");
            false
        }
    };
    let hides = hides_window(cfg!(windows), built, second_start_returns);
    if !hides {
        eprintln!("chrylux: closing the window quits the application");
    }
    app.state::<Tray>()
        .hides_window
        .store(hides, Ordering::Relaxed);
}

/// Whether a window that was hidden can be brought back: by a second
/// start, or by the tray icon where the desktop is known to show it.
fn hides_window(desktop_shows_icons: bool, icon_built: bool, second_start_returns: bool) -> bool {
    second_start_returns || (desktop_shows_icons && icon_built)
}

fn build(app: &App) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, SHOW, "Show Chrylux", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "Quit Chrylux", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;

    let mut tray = TrayIconBuilder::with_id("chrylux")
        .tooltip("Chrylux")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(on_menu_event)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn on_menu_event(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        SHOW => show_window(app),
        // Ends the event loop. The lighting is handed back on the way out.
        QUIT => app.exit(0),
        _ => {}
    }
}

/// Brings the window back to the front.
pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        // Each step is tried on its own: a window that is not minimized
        // still has to be shown and focused.
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Hides the window instead of closing it, where it can be brought back.
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if let WindowEvent::CloseRequested { api, .. } = event
        && window.state::<Tray>().on_close() == OnClose::Hide
    {
        api.prevent_close();
        if window.hide().is_err() {
            // A window that cannot be hidden is closed after all.
            window.app_handle().exit(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_is_only_hidden_where_it_can_be_brought_back() {
        let tray = Tray::default();
        assert_eq!(tray.on_close(), OnClose::Quit);

        tray.hides_window.store(true, Ordering::Relaxed);
        assert_eq!(tray.on_close(), OnClose::Hide);
    }

    #[test]
    fn icon_alone_brings_the_window_back_only_where_the_desktop_shows_it() {
        // A second start is enough everywhere, with or without an icon.
        for desktop_shows_icons in [true, false] {
            for icon_built in [true, false] {
                assert!(hides_window(desktop_shows_icons, icon_built, true));
            }
        }
        // Without it, the icon has to be one that is certain to be seen.
        assert!(hides_window(true, true, false));
        assert!(!hides_window(false, true, false));
        assert!(!hides_window(true, false, false));
        assert!(!hides_window(false, false, false));
    }
}
