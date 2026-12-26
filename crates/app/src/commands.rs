// SPDX-License-Identifier: GPL-3.0-or-later

//! The commands the user interface can call.
//!
//! All work on a device is done by one thread, the worker, which owns the
//! controller for as long as the application runs. A command sends its work
//! there and waits for the result without blocking the window. Commands are
//! therefore handled one after the other, in the order they arrive.

use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use chrylux_control::{ControlError, Controller, DeviceId};
use tauri::State;

use crate::dto::{CommandError, DeviceEntry, DeviceView, EffectInput, StateView};

/// One piece of work for the worker.
type Job = Box<dyn FnOnce(&mut Controller) + Send>;

/// The way to the worker, and the worker itself.
#[derive(Debug)]
struct Worker {
    jobs: Sender<Job>,
    thread: JoinHandle<()>,
}

/// The state of the application: the worker that owns the controller.
#[derive(Debug)]
pub struct AppState {
    /// `None` once the application is ending.
    worker: Mutex<Option<Worker>>,
}

impl AppState {
    /// Starts the worker. Nothing is opened until the first command.
    pub fn start() -> std::io::Result<Self> {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let thread = thread::Builder::new()
            .name("chrylux-device".to_owned())
            .spawn(move || {
                // The controller is created here and never leaves this thread.
                let mut controller = Controller::new();
                for job in inbox {
                    job(&mut controller);
                }
                // Every sender is gone: the application is ending.
                if let Err(error) = controller.close() {
                    eprintln!("chrylux: the lighting could not be handed back: {error}");
                }
            })?;
        Ok(Self {
            worker: Mutex::new(Some(Worker { jobs, thread })),
        })
    }

    /// Ends the worker and waits for it.
    ///
    /// The worker finishes the work it already has, hands the lighting of
    /// the open device back and closes the device. Called when the
    /// application ends, so that the process does not exit before that.
    pub fn shut_down(&self) {
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(Worker { jobs, thread }) = worker {
            drop(jobs);
            if thread.join().is_err() {
                eprintln!("chrylux: the device thread ended with an error");
            }
        }
    }

    /// Runs `work` with the controller on the worker and returns its result.
    async fn run<R, W>(&self, work: W) -> Result<R, CommandError>
    where
        R: Send + 'static,
        W: FnOnce(&mut Controller) -> Result<R, ControlError> + Send + 'static,
    {
        let (reply, mut result) = tauri::async_runtime::channel(1);
        let job: Job = Box::new(move |controller| {
            // The command may have given up waiting. Its result is dropped then.
            let _ = reply.blocking_send(work(controller));
        });

        let sent = match &*self.worker.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(worker) => worker.jobs.send(job).is_ok(),
            None => false,
        };
        if !sent {
            return Err(stopped());
        }
        match result.recv().await {
            Some(result) => result.map_err(CommandError::from),
            None => Err(stopped()),
        }
    }
}

/// The error of a command that arrives while the application is ending.
fn stopped() -> CommandError {
    CommandError {
        code: "stopped",
        message: "the application is closing".to_owned(),
    }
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
