// SPDX-License-Identifier: GPL-3.0-or-later

//! The commands the user interface can call.
//!
//! Each command locks the one controller of the application, so commands
//! run one after the other. Talking to a device blocks, so the work is done
//! on a thread for blocking work and the window stays responsive.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrylux_control::{ControlError, Controller, DeviceId};
use tauri::State;

use crate::dto::{CommandError, DeviceEntry, DeviceView, EffectInput, StateView};

/// The state of the application: one controller behind a lock.
#[derive(Debug, Default)]
pub struct AppState {
    controller: Arc<Mutex<Controller>>,
}

impl AppState {
    /// Hands the lighting back to the open device and closes it.
    ///
    /// Called when the application ends. There is nobody left to show an
    /// error to, so a failure is written to the error output.
    pub fn close(&self) {
        if let Err(error) = lock(&self.controller).close() {
            eprintln!("chrylux: the lighting could not be handed back: {error}");
        }
    }

    /// Runs `work` with the controller on a thread for blocking work.
    async fn run<R, W>(&self, work: W) -> Result<R, CommandError>
    where
        R: Send + 'static,
        W: FnOnce(&mut Controller) -> Result<R, ControlError> + Send + 'static,
    {
        let controller = Arc::clone(&self.controller);
        let joined =
            tauri::async_runtime::spawn_blocking(move || work(&mut lock(&controller))).await;
        match joined {
            Ok(result) => result.map_err(CommandError::from),
            Err(_) => Err(CommandError {
                code: "internal",
                message: "the command did not run to its end".to_owned(),
            }),
        }
    }
}

/// Locks the controller. A lock that a panicking command left behind is
/// taken over: the controller holds no state that a half-run command could
/// have left inconsistent in a harmful way, and the application must still
/// be able to hand the lighting back.
fn lock(controller: &Mutex<Controller>) -> MutexGuard<'_, Controller> {
    controller.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Looks for connected devices with lighting.
///
/// An open device is closed first, which hands its lighting back.
#[tauri::command]
pub async fn scan_devices(state: State<'_, AppState>) -> Result<Vec<DeviceEntry>, CommandError> {
    state
        .run(|controller| {
            let found = controller.scan()?;
            Ok(found.into_iter().map(DeviceEntry::from).collect())
        })
        .await
}

/// Opens a device of the last scan and returns what it can do.
#[tauri::command]
pub async fn open_device(state: State<'_, AppState>, id: u32) -> Result<DeviceView, CommandError> {
    state
        .run(move |controller| {
            let session = controller.open(DeviceId(id))?;
            let current = session.state()?;
            Ok(DeviceView::new(session.capabilities(), current))
        })
        .await
}

/// Reads the state of the open device.
#[tauri::command]
pub async fn device_state(state: State<'_, AppState>) -> Result<StateView, CommandError> {
    state
        .run(|controller| Ok(controller.session()?.state()?.into()))
        .await
}

/// Sets the brightness of the open device.
#[tauri::command]
pub async fn set_brightness(state: State<'_, AppState>, value: u16) -> Result<(), CommandError> {
    state
        .run(move |controller| controller.session()?.set_brightness(value))
        .await
}

/// Shows an effect on one cluster of the open device.
#[tauri::command]
pub async fn show_effect(
    state: State<'_, AppState>,
    cluster: u8,
    effect: EffectInput,
) -> Result<(), CommandError> {
    let effect = effect.into_effect()?;
    state
        .run(move |controller| controller.session()?.show_effect(cluster, effect))
        .await
}

/// Hands the lighting of the open device back to the device.
#[tauri::command]
pub async fn hand_back(state: State<'_, AppState>) -> Result<(), CommandError> {
    state
        .run(|controller| controller.session()?.hand_back())
        .await
}
