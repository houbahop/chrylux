// SPDX-License-Identifier: GPL-3.0-or-later

//! The commands the user interface can call.
//!
//! All work on a device is done by one thread, the worker, which owns the
//! controller for as long as the application runs. A command sends its work
//! there and waits for the result without blocking the window. Commands are
//! therefore handled one after the other, in the order they arrive.
//!
//! Between commands the worker does by itself what needs no command, so
//! that it also happens while the window is closed:
//!
//! - While a device shows lighting of the host, it looks a few times a
//!   second whether the device sent an event, and shows the lighting again
//!   if the device took it back.
//! - Every few seconds it looks at which interfaces are connected, see
//!   [`Controller::scan_is_due`]. If the connection of the open device
//!   went, or the device came on another one, it notes that a scan is due,
//!   and the user interface asks for that note. A device that goes from
//!   its receiver to a cable is found again that way.
//! - After a scan that found no device it listens to the interfaces,
//!   without sending anything. A wireless device that wakes up changes
//!   nothing in the connected interfaces, but its receiver says on its own
//!   when a device links to it. The worker then looks for devices, and
//!   notes that a scan is due if it finds one. It also looks a few times
//!   without having heard anything, for a device that linked while a scan
//!   was reading.
//! - It writes what the user chose for each device to its file, see
//!   [`crate::kept`].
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

use chrylux_control::{ControlError, Controller, DeviceId, DeviceSummary, Session};
use chrylux_store::LightingFile;
use chrylux_transport::Transport;
use tauri::State;
use tauri::async_runtime::Receiver;

use crate::dto::{
    AboutView, CommandError, DeviceEntry, DeviceView, EffectSettings, KeyColorInput,
    KnownDeviceView, LightingView, ProfileMarks, ProfileShownView, ShownView, StateView,
    key_colors,
};
use crate::kept::Kept;

/// How many commands can wait while the worker is busy with another one.
const QUEUE: usize = 16;

/// How long the worker waits for a command before it looks for events of
/// a device that shows lighting of the host.
const ATTEND_EVERY: Duration = Duration::from_millis(250);

/// How long the worker waits before it looks again at which interfaces are
/// connected.
const LOOK_EVERY: Duration = Duration::from_secs(3);

/// How long the worker waits for a command before it reads what the
/// interfaces sent that it listens to.
const LISTEN_EVERY: Duration = Duration::from_millis(500);

/// How long after a scan that found no device the worker looks for
/// devices again by itself. Before each further time it waits twice as
/// long as before the last.
const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// How many times the worker looks for devices again by itself after a
/// scan that found none: after 1, 3, 7, 15 and 31 seconds.
const LOOKS_AGAIN: u8 = 5;

/// How many times it looks at least after a receiver said that a device
/// linked to it: after 1 and 3 seconds.
const LOOKS_AFTER_LINK: u8 = 2;

/// When the worker looks for devices again by itself, if it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Again(Option<NextLook>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NextLook {
    at: Instant,
    /// How long the wait for this look is.
    wait: Duration,
    /// How many looks are left, this one among them.
    left: u8,
}

impl Again {
    /// After a scan that found no device.
    fn begin(now: Instant) -> Self {
        Self(Some(NextLook {
            at: now + LOOK_AGAIN_AFTER,
            wait: LOOK_AGAIN_AFTER,
            left: LOOKS_AGAIN,
        }))
    }

    /// How long until the next look, if there is one.
    fn due_in(self, now: Instant) -> Option<Duration> {
        self.0.map(|next| next.at.saturating_duration_since(now))
    }

    fn is_due(self, now: Instant) -> bool {
        self.due_in(now) == Some(Duration::ZERO)
    }

    /// After a receiver said that a device linked to it: the waits start
    /// anew, and there are at least the looks for that.
    fn hurry(self, now: Instant) -> Self {
        let left = self.0.map_or(0, |next| next.left);
        Self(Some(NextLook {
            at: now + LOOK_AGAIN_AFTER,
            wait: LOOK_AGAIN_AFTER,
            left: left.max(LOOKS_AFTER_LINK),
        }))
    }

    /// After a look that found no device either: the next one comes after
    /// twice the wait, unless this was the last.
    fn later(self, now: Instant) -> Self {
        Self(self.0.filter(|next| next.left > 1).map(|next| NextLook {
            at: now + next.wait * 2,
            wait: next.wait * 2,
            left: next.left - 1,
        }))
    }
}

/// What the worker owns: the devices, and what is kept of their lighting.
#[derive(Debug)]
struct Core {
    controller: Controller,
    kept: Kept,
    /// The name of the profile of the open device that was shown or saved
    /// last, for as long as the device shows lighting of the host. It is
    /// not kept for the next start.
    last_profile: Option<String>,
    /// When the connected interfaces are looked at next.
    look_at: Instant,
    /// Set when a look found that a scan is due, until the next scan.
    scan_due: Arc<AtomicBool>,
    connected: Connected,
    again: Again,
}

/// The names of the devices that the last scan found.
///
/// A scan that could not read the name of a device lists it under a
/// general one, and what is kept for a device goes by the name it reported
/// when it was opened. Both names count for a device, until the next scan.
#[derive(Debug, Default)]
struct Connected(Vec<ConnectedDevice>);

#[derive(Debug)]
struct ConnectedDevice {
    id: DeviceId,
    /// The name the scan listed the device with.
    listed: String,
    /// The name the device reported when it was opened last, if it was
    /// opened and reported one.
    reported: Option<String>,
}

impl Connected {
    fn of(found: &[DeviceSummary]) -> Self {
        Self(
            found
                .iter()
                .map(|device| ConnectedDevice {
                    id: device.id,
                    listed: device.name.clone(),
                    reported: None,
                })
                .collect(),
        )
    }

    /// Notes the name that the device `id` of the scan reported when it
    /// was opened.
    fn opened(&mut self, id: DeviceId, reported: Option<&str>) {
        let device = self.0.iter_mut().find(|device| device.id == id);
        if let (Some(device), Some(name)) = (device, reported) {
            device.reported = Some(name.to_owned());
        }
    }

    /// Whether a device of the scan has the name `name`.
    fn has(&self, name: &str) -> bool {
        self.0
            .iter()
            .any(|device| device.listed == name || device.reported.as_deref() == Some(name))
    }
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
    /// Set by the worker when a scan is due, until the next scan.
    scan_due: Arc<AtomicBool>,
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
        let scan_due = Arc::new(AtomicBool::new(false));
        let due = Arc::clone(&scan_due);
        let thread = thread::Builder::new()
            .name("chrylux-device".to_owned())
            .spawn(move || {
                // The controller is created here and never leaves this thread.
                let mut core = Core {
                    controller: Controller::new(),
                    kept: Kept::load(file),
                    last_profile: None,
                    look_at: Instant::now(),
                    scan_due: due,
                    connected: Connected::default(),
                    again: Again::default(),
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
                    core.look(Instant::now());
                    core.listen(Instant::now());
                    core.look_again(Instant::now());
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
            scan_due,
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
    /// How long the worker waits for a command at most. `None` if it has
    /// nothing to do without one.
    fn wait(&self, now: Instant) -> Option<Duration> {
        let attend = self.controller.wants_attention().then_some(ATTEND_EVERY);
        let listen = self.controller.listens().then_some(LISTEN_EVERY);
        let look = self
            .controller
            .watches()
            .then(|| self.look_at.saturating_duration_since(now));
        [
            attend,
            listen,
            self.kept.due_in(now),
            look,
            self.again.due_in(now),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Looks at which interfaces are connected if it is time for that, and
    /// notes if a scan is due. Not before the first scan: there is nothing
    /// to compare with then.
    fn look(&mut self, now: Instant) {
        if !self.controller.watches() || now < self.look_at {
            return;
        }
        self.look_at = now + LOOK_EVERY;
        match self.controller.scan_is_due() {
            Ok(true) => self.scan_due.store(true, Ordering::Release),
            Ok(false) => {}
            Err(error) => {
                eprintln!("chrylux: the connected devices could not be looked at: {error}");
            }
        }
    }

    /// Reads what the interfaces sent that are listened to. If a receiver
    /// said that a device linked to it, the worker looks for devices in a
    /// moment: the device may need that long to answer.
    fn listen(&mut self, now: Instant) {
        if self.controller.heard_a_device() {
            self.again = self.again.hurry(now);
        }
    }

    /// Looks for devices again if a scan found none and it is time for
    /// that, and notes that a scan is due if there is one now: the user
    /// interface scans then, and opens the device.
    ///
    /// Only while no device is open, because a scan closes the open one.
    /// Not while a scan is due anyway: that one starts this anew if it
    /// finds no device.
    fn look_again(&mut self, now: Instant) {
        if !self.again.is_due(now) {
            return;
        }
        if self.controller.open_device().is_some() || self.scan_due.load(Ordering::Acquire) {
            self.again = Again::default();
            return;
        }
        match self.find() {
            Ok(found) if !found.is_empty() => {
                self.again = Again::default();
                self.scan_due.store(true, Ordering::Release);
            }
            // Nothing yet, or the devices could not be listed this time.
            Ok(_) | Err(_) => self.again = self.again.later(Instant::now()),
        }
    }

    /// Looks for connected devices with lighting, which closes the open
    /// one, and keeps their names.
    fn find(&mut self) -> Result<Vec<DeviceSummary>, ControlError> {
        // A scan that fails found no device.
        self.connected = Connected::default();
        let found = self.controller.scan();
        // The scan took its own look at what is connected.
        self.look_at = Instant::now() + LOOK_EVERY;
        let found = found?;
        self.connected = Connected::of(&found);
        Ok(found)
    }

    /// The scan of a command, see [`Core::find`]. A scan that was due is
    /// this one. If it finds no device, the worker looks again by itself
    /// a few times.
    fn scan(&mut self) -> Result<Vec<DeviceEntry>, CommandError> {
        self.last_profile = None;
        self.scan_due.store(false, Ordering::Release);
        self.again = Again::default();
        let found = self.find()?;
        if found.is_empty() {
            self.again = Again::begin(Instant::now());
        }
        Ok(found.into_iter().map(DeviceEntry::from).collect())
    }

    /// Keeps what the open device shows as what the user chose for it.
    /// Called after a command of the user that changed it.
    fn keep_shown(&mut self) {
        if let Ok(session) = self.controller.session() {
            self.kept
                .note(session.reported_name(), session.lighting(), Instant::now());
        }
    }

    /// Reads the state of the open device, and says which of its profiles
    /// to mark.
    fn state(&mut self) -> Result<StateView, CommandError> {
        let session = self.controller.session()?;
        let state = session.state()?;
        if session.lighting().is_empty() {
            // The device shows nothing of the host, so there is no profile
            // that it showed last and that was changed since.
            self.last_profile = None;
        }
        let marks = profile_marks(session, &self.kept, self.last_profile.as_deref());
        Ok(StateView::new(state, marks))
    }
}

/// Which profiles of the device of `session` to mark. `last` is the name
/// of the profile that was shown or saved last.
///
/// A profile is active if the device shows all of it, see
/// [`Session::shows`]. More than one profile can be: the one that was
/// shown or saved last comes first, then one that names everything the
/// device shows, then the first in the order of the profiles. None is
/// while a part of the lighting waits to be shown again: the session
/// holds all of it then, and the device shows less.
///
/// Without an active profile, the one that was shown or saved last counts
/// as changed. Nothing is marked while the device shows no lighting of
/// the host, and nothing is asked of the device.
fn profile_marks<T: Transport>(
    session: &Session<T>,
    kept: &Kept,
    last: Option<&str>,
) -> ProfileMarks {
    let Some(device) = session.reported_name() else {
        return ProfileMarks::default();
    };
    let shown = session.lighting();
    if shown.is_empty() {
        return ProfileMarks::default();
    }
    let last = last.filter(|name| kept.profile(device, name).is_some());
    let names = kept.profiles(device);
    let is_shown = |name: &&str| {
        kept.profile(device, name)
            .is_some_and(|profile| session.shows(profile))
    };
    let names = || names.iter().map(String::as_str);
    let active = last
        .filter(is_shown)
        .or_else(|| {
            names().find(|name| is_shown(name) && kept.profile(device, name) == Some(shown))
        })
        .or_else(|| names().find(is_shown));
    ProfileMarks {
        active: active.map(str::to_owned),
        changed: last.filter(|_| active.is_none()).map(str::to_owned),
    }
}

/// The devices that lighting or profiles are kept for, in the order of
/// their names.
fn known_views(kept: &Kept) -> Vec<KnownDeviceView> {
    let mut known: Vec<_> = kept.devices().map(KnownDeviceView::from).collect();
    known.sort_by(|a, b| a.name.cmp(&b.name));
    known
}

/// Gives up everything that is kept for the device with the name `name`,
/// and returns the devices something is kept for then. A name nothing is
/// kept for changes nothing.
///
/// A device of the last scan is refused, by the names in `connected`: it
/// may be the open one, which shows what is kept for it, and its next
/// change would keep that again. Its lighting is given up by handing it
/// back, and its profiles one by one.
fn forget_known_device(
    kept: &mut Kept,
    connected: &Connected,
    name: &str,
    now: Instant,
) -> Result<Vec<KnownDeviceView>, CommandError> {
    if connected.has(name) {
        return Err(CommandError::device_connected());
    }
    kept.forget(name, now);
    Ok(known_views(kept))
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
    state.run(Core::scan).await
}

/// Whether the devices should be scanned again: the connection of the open
/// device went, a device that is likely the open one came on another
/// connection, or what is connected changed while no device was open.
///
/// The worker finds that out by itself, see [`Controller::scan_is_due`],
/// and this command only reads its note. Nothing is sent to a device.
#[tauri::command]
pub fn scan_is_due(state: State<'_, AppState>) -> bool {
    state.scan_due.load(Ordering::Acquire)
}

/// The devices that lighting or profiles are kept for, connected or not.
/// Nothing is sent to a device.
#[tauri::command]
pub async fn known_devices(
    state: State<'_, AppState>,
) -> Result<Vec<KnownDeviceView>, CommandError> {
    state.run(|core| Ok(known_views(&core.kept))).await
}

/// Gives up the lighting and the profiles that are kept for the device
/// with the name `name`, which the last scan did not find. Returns the
/// devices something is kept for then. Nothing is sent to a device.
///
/// The name is compared with the names that are kept and used for nothing
/// else.
#[tauri::command]
pub async fn forget_device(
    state: State<'_, AppState>,
    name: String,
) -> Result<Vec<KnownDeviceView>, CommandError> {
    state
        .run(move |core| {
            forget_known_device(&mut core.kept, &core.connected, &name, Instant::now())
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
            // Another device may be open from here on.
            core.last_profile = None;
            let session = core.controller.open(DeviceId(id))?;
            core.connected.opened(DeviceId(id), session.reported_name());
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
            // What was kept for the device is shown again, so a profile
            // that it showed when the application ended is active again.
            let marks = profile_marks(session, &core.kept, None);
            let profiles = session.reported_name().map(|name| core.kept.profiles(name));
            Ok(DeviceView::new(
                session.capabilities(),
                StateView::new(current, marks),
                session.lighting(),
                profiles,
            ))
        })
        .await
}

/// Reads the state of the open device. It says as well which profile of
/// the device is active, by its name.
#[tauri::command]
pub async fn device_state(state: State<'_, AppState>) -> Result<StateView, CommandError> {
    state.run(Core::state).await
}

/// Reads what the open device reports about its battery and its firmware.
/// Nothing on the device is changed, and nothing of it is kept.
#[tauri::command]
pub async fn device_about(state: State<'_, AppState>) -> Result<AboutView, CommandError> {
    state
        .run(|core| Ok(core.controller.session()?.about()?.into()))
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
            core.last_profile = None;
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
            let names = core.kept.profiles(device);
            core.last_profile = Some(name);
            Ok(names)
        })
        .await
}

/// Shows the profile `name` of the open device and returns what the
/// device shows then. That is also what is kept as chosen for the device.
///
/// A failure after the profile was looked up is part of what is returned,
/// next to what the device shows in spite of it.
#[tauri::command]
pub async fn show_profile(
    state: State<'_, AppState>,
    name: String,
) -> Result<ProfileShownView, CommandError> {
    state
        .run(move |core| {
            let session = core.controller.session()?;
            let shown = show_kept_profile(session, &mut core.kept, &name, Instant::now())?;
            // A profile that the device shows in part was not shown.
            if shown.failure.is_none() {
                core.last_profile = Some(name);
            }
            Ok(shown)
        })
        .await
}

/// Shows the profile `name` of the device of `session`, and keeps what the
/// device shows then as what the user chose for it.
///
/// That is kept also if the profile could be shown in part only: the part
/// that the device confirmed is what it shows from then on. The failure
/// is returned together with it, so that the user interface can follow
/// what the device shows.
fn show_kept_profile<T: Transport>(
    session: &mut Session<T>,
    kept: &mut Kept,
    name: &str,
    now: Instant,
) -> Result<ProfileShownView, CommandError> {
    let device = session
        .reported_name()
        .ok_or_else(CommandError::no_profiles)?
        .to_owned();
    let profile = kept
        .profile(&device, name)
        .ok_or_else(CommandError::unknown_profile)?
        .clone();
    let shown = session.show_lighting(&profile);
    // A session without lighting has nothing of the profile to keep: it
    // showed none of it, or it no longer answers for what the device shows.
    if !session.lighting().is_empty() {
        kept.note(Some(&device), session.lighting(), now);
    }
    let failure = match shown {
        Ok(true) => None,
        // The device took the lighting back in between, or its keys keep
        // colors from before. The session holds what the device shows.
        Ok(false) => Some(CommandError::profile_in_part()),
        Err(error) => Some(CommandError::from(error)),
    };
    Ok(ProfileShownView {
        shown: LightingView::from(session.lighting()),
        failure,
    })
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
            if core.last_profile.as_deref() == Some(name.as_str()) {
                core.last_profile = None;
            }
            Ok(core.kept.profiles(device))
        })
        .await
}

/// Ends the application, as "Quit" in the menu of the tray icon does. The
/// lighting is handed back to the device on the way out.
///
/// The window has this command because not every desktop shows the tray
/// icon, and a window that was closed is hidden where a second start can
/// bring it back: without it, such a desktop would have no way to quit.
#[tauri::command]
pub fn quit(app: tauri::AppHandle) {
    app.exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kept::tests::{RED, TestDirectory, lighting};
    use chrylux_control::Lighting;
    use chrylux_device::{Device, SOFTWARE_ID};
    use chrylux_hidpp::{Frame, ReportKind};
    use chrylux_lighting::Rgb;
    use chrylux_lighting::effects::Effect;
    use chrylux_transport::mock::MockTransport;
    use std::collections::BTreeMap;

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

    const DEVICE_INDEX: u8 = 0x01;
    const NAME: u8 = 0x03;
    const EFFECTS: u8 = 0x0A;
    const SET_EFFECT: u8 = 1;
    const CONTROL: u8 = 5;

    fn reply(feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
        Frame::request(
            ReportKind::Long,
            DEVICE_INDEX,
            feature_index,
            function,
            SOFTWARE_ID,
            params,
        )
        .unwrap()
        .to_bytes()
    }

    /// The reply of the root feature that places a feature at `index`.
    fn lookup(index: u8) -> Vec<u8> {
        reply(0, 0, &[index, 0, 0])
    }

    /// The reply of a device that refuses to show an effect: it is busy.
    fn refusal() -> Vec<u8> {
        let mut refusal = vec![
            0x11,
            DEVICE_INDEX,
            0xFF,
            EFFECTS,
            (SET_EFFECT << 4) | SOFTWARE_ID,
            8,
        ];
        refusal.resize(20, 0);
        refusal
    }

    /// Replies for opening a device named "Kb" with a cluster for the keys
    /// and one for the logo, each with the effects off and static. It has
    /// no brightness, no power state of its lighting and no key colors.
    fn queue_open(transport: &mut MockTransport) {
        transport.queue_report(lookup(NAME));
        transport.queue_report(reply(NAME, 0, &[2]));
        transport.queue_report(reply(NAME, 1, b"Kb"));
        transport.queue_report(lookup(0));
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(reply(EFFECTS, 0, &[0xFF, 0x00, 0x02]));
        for (cluster, location) in [(0, 0x01), (1, 0x02)] {
            transport.queue_report(reply(EFFECTS, 0, &[cluster, 0x00, 0x00, location, 0x02]));
            transport.queue_report(reply(EFFECTS, 0, &[cluster, 0x00, 0x00, 0x00]));
            transport.queue_report(reply(EFFECTS, 0, &[cluster, 0x01, 0x00, 0x01]));
        }
        let mut no_power = vec![0x11, DEVICE_INDEX, 0xFF, EFFECTS, (8 << 4) | SOFTWARE_ID, 7];
        no_power.resize(20, 0);
        transport.queue_report(no_power);
        transport.queue_report(lookup(0));
    }

    fn open(transport: &mut MockTransport) -> Session<&mut MockTransport> {
        Session::open(Device::new(transport, DEVICE_INDEX, ReportKind::Long)).unwrap()
    }

    fn on_both(color: Rgb) -> Lighting {
        let effect = Effect::Static { color };
        Lighting::new(BTreeMap::from([(0, effect), (1, effect)]), BTreeMap::new())
    }

    #[test]
    fn worker_looks_again_five_times_with_twice_the_wait_each_time() {
        let start = Instant::now();
        assert_eq!(Again::default().due_in(start), None);
        assert!(!Again::default().is_due(start));

        let mut again = Again::begin(start);
        let mut now = start;
        let mut waits = Vec::new();
        while let Some(wait) = again.due_in(now) {
            assert!(!again.is_due(now));
            now += wait;
            assert!(again.is_due(now));
            waits.push(wait.as_secs());
            again = again.later(now);
        }
        assert_eq!(waits, [1, 2, 4, 8, 16]);
        assert_eq!(again, Again::default());
        // A look that is late does not bring the next one closer.
        let late = Again::begin(start).later(start + Duration::from_secs(10));
        assert_eq!(
            late.due_in(start + Duration::from_secs(10)),
            Some(Duration::from_secs(2))
        );
    }

    #[test]
    fn worker_looks_in_a_moment_and_twice_at_least_after_a_device_linked() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        // No look was due: two looks, after 1 and 3 seconds.
        let again = Again::default().hurry(start);
        assert_eq!(again.due_in(start), Some(second));
        let again = again.later(start + second);
        assert_eq!(again.due_in(start + second), Some(2 * second));
        assert_eq!(again.later(start + 3 * second), Again::default());

        // Looks that were due later come earlier, and none is lost.
        let waiting = Again::begin(start).later(start).later(start).later(start);
        assert_eq!(waiting.due_in(start), Some(8 * second));
        let hurried = waiting.hurry(start);
        assert_eq!(hurried.due_in(start), Some(second));
        assert_eq!(hurried.later(start).later(start), Again::default());
        let all = Again::begin(start).hurry(start + second);
        assert_eq!(all, Again::begin(start + second));
    }

    #[test]
    fn known_devices_say_what_is_kept_for_each_in_the_order_of_the_names() {
        let now = Instant::now();
        let mut kept = Kept::load(None);
        assert_eq!(known_views(&kept), []);
        kept.save_profile("Mouse", "Work", &lighting(RED), now)
            .unwrap();
        kept.note(Some("Kb"), &lighting(RED), now);
        kept.note(Some("Headset"), &lighting(RED), now);
        let view = |name: &str, has_lighting, profiles| KnownDeviceView {
            name: name.to_owned(),
            has_lighting,
            profiles,
        };

        assert_eq!(
            known_views(&kept),
            [
                view("Headset", true, 0),
                view("Kb", true, 0),
                view("Mouse", false, 1)
            ]
        );
    }

    #[test]
    fn device_that_is_not_connected_is_forgotten_and_a_connected_one_is_not() {
        let directory = TestDirectory::new("forget");
        let now = Instant::now();
        let mut kept = Kept::load(Some(directory.file()));
        kept.save_profile("Mouse", "Work", &lighting(RED), now)
            .unwrap();
        kept.note(Some("Kb"), &lighting(RED), now);
        kept.save();
        let found = |id, name: &str| DeviceSummary {
            id: DeviceId(id),
            name: name.to_owned(),
        };
        let connected = Connected::of(&[found(1, "Kb")]);

        // The connected device keeps everything.
        let refused = forget_known_device(&mut kept, &connected, "Kb", now).unwrap_err();
        assert_eq!(refused.code, "device_connected");
        assert_eq!(kept.of("Kb"), Some(&lighting(RED)));
        assert_eq!(kept.due_in(now), None);

        // A scan that could not read the name of the keyboard lists it
        // under a general one. Nothing says yet that it is this one.
        let mut unread = Connected::of(&[found(1, "Logitech device"), found(2, "Pad")]);
        assert!(!unread.has("Kb"));
        // Opened, it reported its name, and keeps everything from then on,
        // also while another device is open and after one without a name.
        unread.opened(DeviceId(1), Some("Kb"));
        unread.opened(DeviceId(2), Some("Pad"));
        unread.opened(DeviceId(1), None);
        let refused = forget_known_device(&mut kept, &unread, "Kb", now).unwrap_err();
        assert_eq!(refused.code, "device_connected");
        assert!(unread.has("Logitech device"));
        assert_eq!(kept.of("Kb"), Some(&lighting(RED)));
        assert_eq!(kept.due_in(now), None);
        // A device that is not one of the scan adds no name.
        unread.opened(DeviceId(3), Some("Mouse"));
        assert!(!unread.has("Mouse"));

        // A name nothing is kept for changes nothing.
        let known = forget_known_device(&mut kept, &connected, "Other", now).unwrap();
        assert_eq!(known.len(), 2);
        assert_eq!(kept.due_in(now), None);

        let known = forget_known_device(&mut kept, &connected, "Mouse", now).unwrap();
        assert_eq!(
            known.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
            ["Kb"]
        );
        assert!(kept.profiles("Mouse").is_empty());
        // The file follows, and the next start reads it without the device.
        assert!(kept.due_in(now).is_some());
        kept.save();
        let read = Kept::load(Some(directory.file()));
        assert_eq!(read.devices().count(), 1);
        assert_eq!(read.of("Kb"), Some(&lighting(RED)));
    }

    #[test]
    fn shown_profile_is_kept_as_what_the_user_chose() {
        let now = Instant::now();
        let mut kept = Kept::load(None);
        kept.save_profile("Kb", "Work", &on_both(RED), now).unwrap();

        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        // The device has the lighting, and the host takes it.
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        let mut session = open(&mut transport);

        let unknown = show_kept_profile(&mut session, &mut kept, "Game", now).unwrap_err();
        assert_eq!(unknown.code, "unknown_profile");
        assert_eq!(kept.of("Kb"), None);

        let profile = show_kept_profile(&mut session, &mut kept, "Work", now).unwrap();
        assert_eq!(profile.failure, None);
        assert_eq!(profile.shown, LightingView::from(&on_both(RED)));
        assert_eq!(kept.of("Kb"), Some(&on_both(RED)));
        std::mem::forget(session);
    }

    #[test]
    fn profile_that_the_device_shows_is_marked_as_active() {
        const BLUE: Rgb = Rgb::new(0, 0, 0xFF);
        let now = Instant::now();
        let mut kept = Kept::load(None);
        kept.save_profile("Kb", "Blue", &lighting(BLUE), now)
            .unwrap();
        kept.save_profile("Kb", "Keys", &lighting(RED), now)
            .unwrap();
        kept.save_profile("Kb", "Both", &on_both(RED), now).unwrap();
        let marks = |active: Option<&str>, changed: Option<&str>| ProfileMarks {
            active: active.map(str::to_owned),
            changed: changed.map(str::to_owned),
        };

        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        let mut session = open(&mut transport);

        // The device shows its own lighting, and so no profile.
        assert_eq!(profile_marks(&session, &kept, None), marks(None, None));
        assert_eq!(
            profile_marks(&session, &kept, Some("Keys")),
            marks(None, None)
        );

        let shown = show_kept_profile(&mut session, &mut kept, "Both", now).unwrap();
        assert_eq!(shown.failure, None);
        // Both clusters are red. That is all of two profiles, and the one
        // that names both clusters comes first.
        assert_eq!(
            profile_marks(&session, &kept, None),
            marks(Some("Both"), None)
        );
        // Unless the other one was shown last.
        assert_eq!(
            profile_marks(&session, &kept, Some("Keys")),
            marks(Some("Keys"), None)
        );
        // A profile that is not shown is not the changed one while
        // another one is active.
        for last in ["Blue", "Gone"] {
            assert_eq!(
                profile_marks(&session, &kept, Some(last)),
                marks(Some("Both"), None)
            );
        }

        // With only a profile that the device does not show, that one is
        // changed if it was shown last.
        let mut other = Kept::load(None);
        other
            .save_profile("Kb", "Blue", &lighting(BLUE), now)
            .unwrap();
        assert_eq!(profile_marks(&session, &other, None), marks(None, None));
        assert_eq!(
            profile_marks(&session, &other, Some("Blue")),
            marks(None, Some("Blue"))
        );
        assert_eq!(
            profile_marks(&session, &other, Some("Gone")),
            marks(None, None)
        );
        std::mem::forget(session);
    }

    #[test]
    fn profile_that_waits_to_be_shown_again_is_not_marked_as_active() {
        const DEVICE_HAS_IT: [u8; 3] = [0x00, 0x00, 0x00];
        const TAKEN: [u8; 3] = [0x01, 0x03, 0x04];
        let now = Instant::now();
        let mut kept = Kept::load(None);
        kept.save_profile("Kb", "Both", &on_both(RED), now).unwrap();
        let both = || ProfileMarks {
            active: Some("Both".to_owned()),
            changed: None,
        };

        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(reply(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        // The device says that something changed. It is the same device,
        // and it has the lighting back.
        let mut event = vec![0x11, DEVICE_INDEX, 0x04, 0x00, 0x01, 0x01, 0x01];
        event.resize(20, 0);
        transport.queue_waiting_report(event);
        transport.queue_report(lookup(NAME));
        transport.queue_report(reply(NAME, 0, &[2]));
        transport.queue_report(reply(NAME, 1, b"Kb"));
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(reply(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        // The keys get their effect again. Before the logo gets its own,
        // the device has the lighting once more.
        transport.queue_report(reply(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(reply(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(reply(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(reply(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(reply(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        // The user asks for the profile, and the host is in control.
        for _ in 0..2 {
            transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
            transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        }
        let mut session = open(&mut transport);

        let shown = show_kept_profile(&mut session, &mut kept, "Both", now).unwrap();
        assert_eq!(shown.failure, None);
        assert_eq!(profile_marks(&session, &kept, None), both());
        assert_eq!(profile_marks(&session, &kept, Some("Both")), both());

        assert_eq!(session.attend(|| now), Ok(true));
        // The session holds all of the profile, to show it once more, and
        // the device shows the logo of it alone. The profile is not
        // active, so that the user can ask for it.
        assert_eq!(session.lighting(), &on_both(RED));
        assert_eq!(
            profile_marks(&session, &kept, None),
            ProfileMarks::default()
        );
        assert_eq!(
            profile_marks(&session, &kept, Some("Both")),
            ProfileMarks {
                active: None,
                changed: Some("Both".to_owned()),
            }
        );

        // Shown by the user, all of it is confirmed, and it is active.
        let shown = show_kept_profile(&mut session, &mut kept, "Both", now).unwrap();
        assert_eq!(shown.failure, None);
        assert_eq!(profile_marks(&session, &kept, None), both());
        std::mem::forget(session);
    }

    #[test]
    fn part_of_a_profile_that_the_device_showed_is_kept_when_the_rest_fails() {
        let now = Instant::now();
        let mut kept = Kept::load(None);
        kept.save_profile("Kb", "Work", &on_both(RED), now).unwrap();

        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        // The effect on the logo is refused.
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(refusal());
        let mut session = open(&mut transport);

        let profile = show_kept_profile(&mut session, &mut kept, "Work", now).unwrap();
        // The keys show the profile, and that is what is shown again.
        let keys = Lighting::new(
            BTreeMap::from([(0, Effect::Static { color: RED })]),
            BTreeMap::new(),
        );
        // The failure comes with what the device shows in spite of it.
        assert!(profile.failure.is_some());
        assert_eq!(profile.shown, LightingView::from(&keys));
        assert_eq!(session.lighting(), &keys);
        assert_eq!(kept.of("Kb"), Some(&keys));
        std::mem::forget(session);
    }

    #[test]
    fn profile_is_reported_as_shown_in_part_when_the_device_took_the_lighting_back() {
        let now = Instant::now();
        let mut kept = Kept::load(None);
        kept.save_profile("Kb", "Work", &on_both(RED), now).unwrap();

        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        // The device has the lighting again, and the host takes it once
        // more: the effect on the keys is gone.
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(reply(EFFECTS, SET_EFFECT, &[]));
        let mut session = open(&mut transport);

        let profile = show_kept_profile(&mut session, &mut kept, "Work", now).unwrap();
        let logo = Lighting::new(
            BTreeMap::from([(1, Effect::Static { color: RED })]),
            BTreeMap::new(),
        );
        assert_eq!(
            profile.failure.map(|failure| failure.code),
            Some("profile_shown_in_part")
        );
        assert_eq!(profile.shown, LightingView::from(&logo));
        assert_eq!(kept.of("Kb"), Some(&logo));
        std::mem::forget(session);
    }

    #[test]
    fn profile_of_which_nothing_was_shown_leaves_what_is_kept() {
        let now = Instant::now();
        let mut kept = Kept::load(None);
        kept.save_profile("Kb", "Work", &on_both(RED), now).unwrap();
        kept.note(Some("Kb"), &lighting(RED), now);

        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(reply(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(refusal());
        let mut session = open(&mut transport);

        let profile = show_kept_profile(&mut session, &mut kept, "Work", now).unwrap();
        assert!(profile.failure.is_some());
        assert!(profile.shown.effects.is_empty());
        assert!(session.lighting().is_empty());
        assert_eq!(kept.of("Kb"), Some(&lighting(RED)));
        std::mem::forget(session);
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
