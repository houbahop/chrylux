// SPDX-License-Identifier: GPL-3.0-or-later

//! The icon in the system tray.
//!
//! Closing the window hides it and leaves the application running, so the
//! lighting stays as it was set. The tray icon brings the window back, and
//! its menu is the way to quit. Quitting hands the lighting back to the
//! device.
//!
//! The tray and its menu belong to the application core. The user interface
//! in the window has no command for them.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{Menu, MenuEvent, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Window, WindowEvent};

use crate::MAIN_WINDOW;

const SHOW: &str = "show";
const QUIT: &str = "quit";

/// Whether the tray icon exists.
///
/// Without it a hidden window could not be brought back, so the window is
/// only hidden on close while this is set.
#[derive(Debug, Default)]
pub struct Tray {
    available: AtomicBool,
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
        if self.available.load(Ordering::Relaxed) {
            OnClose::Hide
        } else {
            OnClose::Quit
        }
    }
}

/// Puts the icon into the system tray.
///
/// If the icon cannot be created, the application runs without it, and
/// closing the window quits it.
///
/// On Linux the icon is drawn through the library `libayatana-appindicator3`
/// or `libappindicator3`, which is loaded at run time. The application does
/// not start without one of them.
pub fn install(app: &App) {
    match build(app) {
        Ok(()) => app.state::<Tray>().available.store(true, Ordering::Relaxed),
        Err(error) => {
            eprintln!("chrylux: no tray icon, closing the window quits the application: {error}")
        }
    }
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

/// Hides the window instead of closing it, while the tray icon exists.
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
    fn window_is_only_hidden_while_the_tray_icon_exists() {
        let tray = Tray::default();
        assert_eq!(tray.on_close(), OnClose::Quit);

        tray.available.store(true, Ordering::Relaxed);
        assert_eq!(tray.on_close(), OnClose::Hide);
    }
}
