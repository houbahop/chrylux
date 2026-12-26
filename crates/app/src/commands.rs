// SPDX-License-Identifier: GPL-3.0-or-later

//! The commands the user interface can call.
//!
//! All work on a device is done by one thread, the worker, which owns the
//! controller for as long as the application runs. A command sends its work
//! there and waits for the result without blocking the window. Commands are
//! therefore handled one after the other, in the order they arrive.
//!
//! While a device shows lighting of the host, the worker also looks a few
//! times a second whether the device sent an event, and shows the lighting
//! again if the device took it back. No command is needed for that, so it
//! also happens while the window is closed.
//!
//! Only a few commands can wait for the worker. The user interface sends
//! one at a time, so more than that is not its normal use, and a command
//! that finds the queue full is refused at once. When the application ends,
//! commands that have not started are dropped, so that nothing the user
//! interface sent can keep the lighting from being handed back.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver as Inbox, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrylux_control::{ControlError, Controller, DeviceId};
use tauri::State;
use tauri::async_runtime::Receiver;

use crate::dto::{
    CommandError, DeviceEntry, DeviceView, EffectInput, KeyColorInput, ShownView, StateView,
    key_colors,
};

/// How many commands can wait while the worker is busy with another one.
const QUEUE: usize = 16;

/// How long the worker waits for a command before it looks for events of
/// a device that shows lighting of the host.
const ATTEND_EVERY: Duration = Duration::from_millis(250);

/// One piece of work for the worker.
type Job = Box<dyn FnOnce(&mut Controller) + Send>;

/// The way to the worker, and the worker itself.
#[derive(Debug)]
struct Worker {
    jobs: SyncSender<Job>,
    /// Set when the application ends: work that has not started is dropped.
    stopping: Arc<AtomicBool>,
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
        let (jobs, inbox) = mpsc::sync_channel::<Job>(QUEUE);
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        let thread = thread::Builder::new()
            .name("chrylux-device".to_owned())
            .spawn(move || {
                // The controller is created here and never leaves this thread.
                let mut controller = Controller::new();
                // Leaving the loop drops the work that still waits.
                while let Some(job) = next_job(&inbox, controller.wants_attention()) {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    // Before a command, so that it meets the lighting the
                    // device was asked to show.
                    if let Err(error) = controller.attend(Instant::now) {
                        eprintln!("chrylux: the lighting could not be shown again: {error}");
                    }
                    // That can have taken a while, and the application may
                    // be ending by now.
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(job) = job {
                        job(&mut controller);
                    }
                }
                // The application is ending.
                if let Err(error) = controller.close() {
                    eprintln!("chrylux: the lighting could not be handed back: {error}");
                }
            })?;
        Ok(Self {
            worker: Mutex::new(Some(Worker {
                jobs,
                stopping,
                thread,
            })),
        })
    }

    /// Ends the worker and waits for it.
    ///
    /// The worker finishes the command it is busy with, drops the ones that
    /// wait, hands the lighting of the open device back and closes the
    /// device. Called when the application ends, so that the process does
    /// not exit before that.
    pub fn shut_down(&self) {
        if let Some(thread) = self.begin_shut_down()
            && thread.join().is_err()
        {
            eprintln!("chrylux: the device thread ended with an error");
        }
    }

    /// Tells the worker to end. Returns its thread, unless that was done
    /// before.
    fn begin_shut_down(&self) -> Option<JoinHandle<()>> {
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        worker.stopping.store(true, Ordering::Release);
        // Without a sender the worker also wakes up from an empty queue.
        drop(worker.jobs);
        Some(worker.thread)
    }

    /// Runs `work` with the controller on the worker and returns its result.
    async fn run<R, W>(&self, work: W) -> Result<R, CommandError>
    where
        R: Send + 'static,
        W: FnOnce(&mut Controller) -> Result<R, ControlError> + Send + 'static,
    {
        let mut result = self.submit(work)?;
        match result.recv().await {
            Some(result) => result.map_err(CommandError::from),
            // The work was dropped before it started.
            None => Err(stopped()),
        }
    }

    /// Puts `work` into the queue of the worker, without waiting.
    ///
    /// The result arrives through what is returned. Nothing arrives if the
    /// work is dropped because the application ends.
    fn submit<R, W>(&self, work: W) -> Result<Receiver<Result<R, ControlError>>, CommandError>
    where
        R: Send + 'static,
        W: FnOnce(&mut Controller) -> Result<R, ControlError> + Send + 'static,
    {
        let (reply, result) = tauri::async_runtime::channel(1);
        let job: Job = Box::new(move |controller| {
            // The command may have given up waiting. Its result is dropped then.
            let _ = reply.blocking_send(work(controller));
        });

        match &*self.worker.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(worker) => match worker.jobs.try_send(job) {
                Ok(()) => Ok(result),
                Err(TrySendError::Full(_)) => Err(CommandError {
                    code: "busy",
                    message: "too many commands are waiting for the device".to_owned(),
                }),
                Err(TrySendError::Disconnected(_)) => Err(stopped()),
            },
            None => Err(stopped()),
        }
    }
}

/// Waits for the next piece of work. `None` means that the application is
/// ending.
///
/// With `attentive`, the wait ends after a short time also without work,
/// which is `Some(None)`.
fn next_job(inbox: &Inbox<Job>, attentive: bool) -> Option<Option<Job>> {
    if !attentive {
        return inbox.recv().ok().map(Some);
    }
    match inbox.recv_timeout(ATTEND_EVERY) {
        Ok(job) => Some(Some(job)),
        Err(RecvTimeoutError::Timeout) => Some(None),
        Err(RecvTimeoutError::Disconnected) => None,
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
) -> Result<ShownView, CommandError> {
    let effect = effect.into_effect()?;
    state
        .run(move |controller| controller.session()?.show_effect(cluster, effect))
        .await
        .map(ShownView::from)
}

/// Shows colors on single keys of the open device.
#[tauri::command]
pub async fn show_key_colors(
    state: State<'_, AppState>,
    keys: Vec<KeyColorInput>,
) -> Result<ShownView, CommandError> {
    let colors = key_colors(keys)?;
    state
        .run(move |controller| controller.session()?.show_key_colors(&colors))
        .await
        .map(ShownView::from)
}

/// Hands the lighting of the open device back to the device.
#[tauri::command]
pub async fn hand_back(state: State<'_, AppState>) -> Result<(), CommandError> {
    state
        .run(|controller| controller.session()?.hand_back())
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_that_is_attentive_does_not_wait_for_work_without_end() {
        let (jobs, inbox) = mpsc::sync_channel::<Job>(1);

        assert!(matches!(next_job(&inbox, true), Some(None)));
        jobs.send(Box::new(|_| {})).unwrap();
        assert!(matches!(next_job(&inbox, true), Some(Some(_))));
        jobs.send(Box::new(|_| {})).unwrap();
        assert!(matches!(next_job(&inbox, false), Some(Some(_))));
        drop(jobs);
        assert!(next_job(&inbox, true).is_none());
        assert!(next_job(&inbox, false).is_none());
    }

    #[test]
    fn full_queue_refuses_work_and_ending_drops_what_has_not_started() {
        let state = AppState::start().unwrap();

        // The worker is kept busy with the first piece of work.
        let (release, gate) = mpsc::channel::<()>();
        let (started, running) = mpsc::channel::<()>();
        let mut first = state
            .submit(move |_| {
                let _ = started.send(());
                let _ = gate.recv();
                Ok(1)
            })
            .unwrap();
        running.recv().unwrap();

        let mut waiting: Vec<_> = (0..QUEUE)
            .map(|_| state.submit(|_| Ok(2)).unwrap())
            .collect();
        assert_eq!(state.submit(|_| Ok(3)).unwrap_err().code, "busy");

        let thread = state.begin_shut_down().unwrap();
        release.send(()).unwrap();
        thread.join().unwrap();

        // What had started was finished, and nothing else was run.
        assert_eq!(first.blocking_recv(), Some(Ok(1)));
        for reply in &mut waiting {
            assert_eq!(reply.blocking_recv(), None);
        }
        assert_eq!(state.submit(|_| Ok(4)).unwrap_err().code, "stopped");
        assert!(state.begin_shut_down().is_none());
    }
}
