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
//! The worker also keeps what the user chose for each device, see
//! [`crate::kept`], and writes it to its file when no command waits.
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

use chrylux_control::{Controller, DeviceId};
use chrylux_store::LightingFile;
use tauri::State;
use tauri::async_runtime::Receiver;

use crate::dto::{
    CommandError, DeviceEntry, DeviceView, EffectSettings, KeyColorInput, LightingView, ShownView,
    StateView, key_colors,
};
use crate::kept::Kept;

/// How many commands can wait while the worker is busy with another one.
const QUEUE: usize = 16;

/// How long the worker waits for a command before it looks for events of
/// a device that shows lighting of the host.
const ATTEND_EVERY: Duration = Duration::from_millis(250);

/// What the worker owns: the devices, and what is kept of their lighting.
#[derive(Debug)]
struct Core {
    controller: Controller,
    kept: Kept,
}

/// One piece of work for the worker.
type Job = Box<dyn FnOnce(&mut Core) + Send>;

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
    /// Starts the worker with the file of the user for the lighting of
    /// each device. No device is opened until the first command.
    pub fn start() -> std::io::Result<Self> {
        let file = LightingFile::of_user();
        if file.is_none() {
            eprintln!(
                "chrylux: the lighting is not kept for the next start: \
                 the user has no directory for it"
            );
        }
        Self::start_with(file)
    }

    /// Starts the worker. The lighting of each device is kept in `file`,
    /// or until the application ends without one.
    fn start_with(file: Option<LightingFile>) -> std::io::Result<Self> {
        let (jobs, inbox) = mpsc::sync_channel::<Job>(QUEUE);
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        let thread = thread::Builder::new()
            .name("chrylux-device".to_owned())
            .spawn(move || {
                // The controller is created here and never leaves this thread.
                let mut core = Core {
                    controller: Controller::new(),
                    kept: Kept::load(file),
                };
                // Leaving the loop drops the work that still waits.
                while let Some(job) = next_job(&inbox, core.wait(Instant::now())) {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    // Before a command, so that it meets the lighting the
                    // device was asked to show.
                    if let Err(error) = core.controller.attend(Instant::now) {
                        eprintln!("chrylux: the lighting could not be shown again: {error}");
                    }
                    // That can have taken a while, and the application may
                    // be ending by now.
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(job) = job {
                        job(&mut core);
                    }
                    core.kept.save_if_due(Instant::now());
                }
                // The application is ending. The file comes first: handing
                // back can take as long as a device takes to answer.
                core.kept.save();
                if let Err(error) = core.controller.close() {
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

    /// Runs `work` on the worker, with what the worker owns, and returns
    /// its result.
    async fn run<R, W>(&self, work: W) -> Result<R, CommandError>
    where
        R: Send + 'static,
        W: FnOnce(&mut Core) -> Result<R, CommandError> + Send + 'static,
    {
        let mut result = self.submit(work)?;
        match result.recv().await {
            Some(result) => result,
            // The work was dropped before it started.
            None => Err(stopped()),
        }
    }

    /// Puts `work` into the queue of the worker, without waiting.
    ///
    /// The result arrives through what is returned. Nothing arrives if the
    /// work is dropped because the application ends.
    fn submit<R, W>(&self, work: W) -> Result<Receiver<Result<R, CommandError>>, CommandError>
    where
        R: Send + 'static,
        W: FnOnce(&mut Core) -> Result<R, CommandError> + Send + 'static,
    {
        let (reply, result) = tauri::async_runtime::channel(1);
        let job: Job = Box::new(move |core| {
            // The command may have given up waiting. Its result is dropped then.
            let _ = reply.blocking_send(work(core));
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

impl Core {
    /// How long the worker waits for a command at most, if it has
    /// something to do without one: looking for events of a device that
    /// shows lighting of the host, and writing what is kept.
    fn wait(&self, now: Instant) -> Option<Duration> {
        let attend = self.controller.wants_attention().then_some(ATTEND_EVERY);
        match (attend, self.kept.due_in(now)) {
            (Some(attend), Some(save)) => Some(attend.min(save)),
            (attend, save) => attend.or(save),
        }
    }

    /// Keeps what the open device shows as what the user chose for it.
    /// Called after a command of the user that changed it.
    fn keep_shown(&mut self) {
        if let Ok(session) = self.controller.session() {
            self.kept
                .note(session.reported_name(), session.lighting(), Instant::now());
        }
    }
}

/// Waits for the next piece of work. `None` means that the application is
/// ending.
///
/// With `wait`, the wait ends after that time also without work, which is
/// `Some(None)`.
fn next_job(inbox: &Inbox<Job>, wait: Option<Duration>) -> Option<Option<Job>> {
    let Some(wait) = wait else {
        return inbox.recv().ok().map(Some);
    };
    match inbox.recv_timeout(wait) {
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
        .run(|core| {
            let found = core.controller.scan()?;
            Ok(found.into_iter().map(DeviceEntry::from).collect())
        })
        .await
}

/// Opens a device of the last scan and returns what it can do and what it
/// shows.
///
/// The device shows again what the user chose for it last, if that was
/// kept. If it cannot be shown, the device is open all the same.
#[tauri::command]
pub async fn open_device(state: State<'_, AppState>, id: u32) -> Result<DeviceView, CommandError> {
    state
        .run(move |core| {
            let session = core.controller.open(DeviceId(id))?;
            let kept = session.reported_name().and_then(|name| core.kept.of(name));
            if let Some(lighting) = kept {
                match session.show_lighting(lighting) {
                    Ok(true) => {}
                    Ok(false) => eprintln!(
                        "chrylux: the device took the lighting back while the kept one was shown"
                    ),
                    Err(error) => {
                        eprintln!("chrylux: the kept lighting could not be shown: {error}");
                    }
                }
            }
            let current = session.state()?;
            let profiles = session.reported_name().map(|name| core.kept.profiles(name));
            Ok(DeviceView::new(
                session.capabilities(),
                current,
                session.lighting(),
                profiles,
            ))
        })
        .await
}

/// Reads the state of the open device.
#[tauri::command]
pub async fn device_state(state: State<'_, AppState>) -> Result<StateView, CommandError> {
    state
        .run(|core| Ok(core.controller.session()?.state()?.into()))
        .await
}

/// Sets the brightness of the open device.
#[tauri::command]
pub async fn set_brightness(state: State<'_, AppState>, value: u16) -> Result<(), CommandError> {
    state
        .run(move |core| Ok(core.controller.session()?.set_brightness(value)?))
        .await
}

/// Shows an effect on one cluster of the open device, and keeps it as
/// what the user chose for the device.
#[tauri::command]
pub async fn show_effect(
    state: State<'_, AppState>,
    cluster: u8,
    effect: EffectSettings,
) -> Result<ShownView, CommandError> {
    let effect = effect.into_effect()?;
    state
        .run(move |core| {
            let shown = core.controller.session()?.show_effect(cluster, effect)?;
            core.keep_shown();
            Ok(shown)
        })
        .await
        .map(ShownView::from)
}

/// Shows colors on single keys of the open device, and keeps them as what
/// the user chose for the device.
#[tauri::command]
pub async fn show_key_colors(
    state: State<'_, AppState>,
    keys: Vec<KeyColorInput>,
) -> Result<ShownView, CommandError> {
    let colors = key_colors(keys)?;
    state
        .run(move |core| {
            let shown = core.controller.session()?.show_key_colors(&colors)?;
            core.keep_shown();
            Ok(shown)
        })
        .await
        .map(ShownView::from)
}

/// Hands the lighting of the open device back to the device. Nothing is
/// kept to be shown again on it from then on.
#[tauri::command]
pub async fn hand_back(state: State<'_, AppState>) -> Result<(), CommandError> {
    state
        .run(|core| {
            core.controller.session()?.hand_back()?;
            core.keep_shown();
            Ok(())
        })
        .await
}

/// Keeps what the open device shows as a profile of that device, under
/// `name` and in place of a profile of that name. Returns the names of the
/// profiles the device has then.
///
/// The lighting of the profile is what the device confirmed and not
/// something the user interface sends.
#[tauri::command]
pub async fn save_profile(
    state: State<'_, AppState>,
    name: String,
) -> Result<Vec<String>, CommandError> {
    state
        .run(move |core| {
            let session = core.controller.session()?;
            // A device that took its lighting back shows nothing to keep.
            session.state()?;
            let device = session
                .reported_name()
                .ok_or_else(CommandError::no_profiles)?;
            core.kept
                .save_profile(device, &name, session.lighting(), Instant::now())?;
            Ok(core.kept.profiles(device))
        })
        .await
}

/// Shows the profile `name` of the open device and returns what the
/// device shows then. That is also what is kept as chosen for the device.
#[tauri::command]
pub async fn show_profile(
    state: State<'_, AppState>,
    name: String,
) -> Result<LightingView, CommandError> {
    state
        .run(move |core| {
            let session = core.controller.session()?;
            let lighting = session
                .reported_name()
                .ok_or_else(CommandError::no_profiles)
                .and_then(|device| {
                    core.kept
                        .profile(device, &name)
                        .ok_or_else(CommandError::unknown_profile)
                })?;
            if !session.show_lighting(lighting)? {
                eprintln!("chrylux: the device took the lighting back while a profile was shown");
            }
            let shown = LightingView::from(session.lighting());
            core.keep_shown();
            Ok(shown)
        })
        .await
}

/// Gives up the profile `name` of the open device. Returns the names of
/// the profiles the device has then.
#[tauri::command]
pub async fn delete_profile(
    state: State<'_, AppState>,
    name: String,
) -> Result<Vec<String>, CommandError> {
    state
        .run(move |core| {
            let session = core.controller.session()?;
            let device = session
                .reported_name()
                .ok_or_else(CommandError::no_profiles)?;
            core.kept.delete_profile(device, &name, Instant::now());
            Ok(core.kept.profiles(device))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kept::tests::{RED, TestDirectory, lighting};

    #[test]
    fn worker_with_something_to_do_does_not_wait_for_work_without_end() {
        let (jobs, inbox) = mpsc::sync_channel::<Job>(1);

        let short = Some(Duration::from_millis(1));
        assert!(matches!(next_job(&inbox, short), Some(None)));
        assert!(matches!(next_job(&inbox, Some(Duration::ZERO)), Some(None)));
        jobs.send(Box::new(|_| {})).unwrap();
        assert!(matches!(next_job(&inbox, short), Some(Some(_))));
        jobs.send(Box::new(|_| {})).unwrap();
        assert!(matches!(next_job(&inbox, None), Some(Some(_))));
        drop(jobs);
        assert!(next_job(&inbox, short).is_none());
        assert!(next_job(&inbox, None).is_none());
    }

    #[test]
    fn worker_writes_what_is_kept_while_no_command_comes() {
        let directory = TestDirectory::new("worker-idle");
        let state = AppState::start_with(Some(directory.file())).unwrap();

        let mut noted = state
            .submit(|core| {
                core.kept.note(Some("Kb"), &lighting(RED), Instant::now());
                Ok(())
            })
            .unwrap();
        assert_eq!(noted.blocking_recv(), Some(Ok(())));

        // No further command is sent. The worker wakes up for the file.
        let patience = Instant::now() + Duration::from_secs(30);
        while !directory.file().path().exists() {
            assert!(Instant::now() < patience, "the file was not written");
            thread::sleep(Duration::from_millis(20));
        }
        let read = Kept::load(Some(directory.file()));
        assert_eq!(read.of("Kb"), Some(&lighting(RED)));

        // And it waits for commands without end again afterwards.
        let mut asked = state
            .submit(|core| Ok(core.wait(Instant::now()).is_none()))
            .unwrap();
        assert_eq!(asked.blocking_recv(), Some(Ok(true)));
        state.shut_down();
    }

    #[test]
    fn ending_writes_what_is_kept_without_waiting_for_its_moment() {
        let directory = TestDirectory::new("worker-end");
        let state = AppState::start_with(Some(directory.file())).unwrap();

        // The change is made when the application is already ending, so
        // its moment has not come when the worker stops.
        let (release, gate) = mpsc::channel::<()>();
        let (started, running) = mpsc::channel::<()>();
        let mut noted = state
            .submit(move |core| {
                let _ = started.send(());
                let _ = gate.recv();
                core.kept.note(Some("Kb"), &lighting(RED), Instant::now());
                Ok(core
                    .kept
                    .due_in(Instant::now())
                    .is_some_and(|due| !due.is_zero()))
            })
            .unwrap();
        running.recv().unwrap();
        let thread = state.begin_shut_down().unwrap();
        release.send(()).unwrap();
        thread.join().unwrap();

        // It was not due, and it is in the file.
        assert_eq!(noted.blocking_recv(), Some(Ok(true)));
        let read = Kept::load(Some(directory.file()));
        assert_eq!(read.of("Kb"), Some(&lighting(RED)));
    }

    #[test]
    fn full_queue_refuses_work_and_ending_drops_what_has_not_started() {
        let state = AppState::start_with(None).unwrap();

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
