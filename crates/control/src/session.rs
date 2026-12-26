// SPDX-License-Identifier: GPL-3.0-or-later

//! Lighting of one open device.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use chrylux_device::{Device, DeviceError};
use chrylux_lighting::brightness::{self, BrightnessRange};
use chrylux_lighting::effects::{self, Cluster, Control, Effect, Location, PowerState};
use chrylux_lighting::per_key::{self, Zones};
use chrylux_lighting::{LightingError, Rgb};
use chrylux_transport::Transport;

use crate::ControlError;

/// Shown for a device that does not report a name.
const UNNAMED: &str = "Logitech device";

/// How long the events of a device are left alone after they made the
/// session look at its state. A device sends several in a row, and one look
/// is enough for them.
const QUIET: Duration = Duration::from_secs(2);

/// How long after the lighting was shown again the session looks once more
/// whether the device still shows it. A device that is back in reach may
/// not be done with starting when it says so.
const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// How long a transport is left alone after taking events from it failed.
const LISTEN_AGAIN: Duration = Duration::from_secs(10);

/// What a device reported about its lighting when the session was opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    name: String,
    brightness: Option<BrightnessRange>,
    clusters: Vec<Cluster>,
    key_zones: Option<Zones>,
    /// Whether the device reports a power state of its lighting.
    power: bool,
}

impl Capabilities {
    /// Name of the device, with control characters removed.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The brightness values the device accepts, if it has a brightness.
    pub const fn brightness(&self) -> Option<BrightnessRange> {
        self.brightness
    }

    /// The clusters of the device with their effects.
    pub fn clusters(&self) -> &[Cluster] {
        &self.clusters
    }

    /// The zones whose color can be set one by one, if the device has any.
    ///
    /// A zone is a key or another single light. They are only offered if
    /// the device also has the feature that puts the host in control.
    pub const fn key_zones(&self) -> Option<&Zones> {
        self.key_zones.as_ref()
    }
}

/// What showing an effect did besides the effect itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    /// Whether the host took control of the lighting for this effect.
    ///
    /// It does for the first effect, and again after the device took the
    /// lighting back on its own, as it does when no key was pressed for
    /// some time. Effects shown before that are gone then, on every
    /// cluster.
    pub took_control: bool,
}

/// What changes while a session is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// Whether the host is in control of the lighting.
    pub host_in_control: bool,
    /// Whether the device shows its own lighting although the host is in
    /// control. A keyboard does that when no key was pressed for some time,
    /// and it goes on with it until the next effect or key colors.
    pub suspended: bool,
    /// The brightness, if the device has one.
    pub brightness: Option<u16>,
}

/// What a device was asked to show and confirmed, kept to show it again.
#[derive(Debug, Clone, Default, PartialEq)]
struct Lighting {
    /// The effect of each cluster, by the index of the cluster.
    effects: BTreeMap<u8, Effect>,
    /// The colors of single keys, by zone. Empty while the keys show an
    /// effect.
    key_colors: BTreeMap<u8, Rgb>,
}

impl Lighting {
    fn is_empty(&self) -> bool {
        self.effects.is_empty() && self.key_colors.is_empty()
    }
}

/// The lighting of one open device.
///
/// The session takes control of the lighting when the first effect is
/// shown, and hands it back in [`Session::hand_back`] or when it is dropped.
///
/// A device can take the lighting back on its own, as a wireless keyboard
/// does when it wakes up after it was left alone. [`Session::attend`] shows
/// the lighting again then.
#[derive(Debug)]
pub struct Session<T: Transport> {
    device: Device<T>,
    capabilities: Capabilities,
    /// The control state the device was in before the host took control.
    /// `Some` while the host is in control.
    before: Option<Control>,
    /// Whether the keys show the colors they were given one by one, and
    /// not an effect.
    key_colors_shown: bool,
    /// The name the device reported, if it reported one. Lighting is shown
    /// again without a command only on a device that reports this name.
    reported_name: Option<String>,
    /// What the device was asked to show since the host took control.
    lighting: Lighting,
    /// Whether showing the lighting again was begun and not finished, so
    /// that the device may show a part of it.
    incomplete: bool,
    /// Whether the device sent events that the session did not look at its
    /// state for.
    unseen_events: bool,
    /// When the session was last done with looking at the state.
    looked_at: Option<Instant>,
    /// When the session looks at the state once more without an event.
    look_again: Option<Instant>,
    /// Until when no events are taken, after the transport failed.
    listen_from: Option<Instant>,
}

impl<T: Transport> Session<T> {
    /// Reads what the device can do and starts a session with it.
    ///
    /// Nothing on the device is changed.
    pub fn open(mut device: Device<T>) -> Result<Self, ControlError> {
        let reported_name = reported_name(&mut device)?;
        let name = reported_name.clone().unwrap_or_else(|| UNNAMED.to_owned());
        let brightness = if_supported(brightness::range(&mut device))?;
        let clusters = if_supported(effects::clusters(&mut device))?;
        let power = match clusters {
            Some(_) => effects::power_state(&mut device)?.is_some(),
            None => false,
        };
        // Key colors need the host in control, which is part of the effects.
        let key_zones = match clusters {
            Some(_) => if_supported(per_key::zones(&mut device))?.filter(|zones| !zones.is_empty()),
            None => None,
        };
        let clusters = clusters.unwrap_or_default();
        if brightness.is_none() && clusters.is_empty() {
            return Err(ControlError::NoLighting);
        }
        Ok(Self {
            device,
            capabilities: Capabilities {
                name,
                brightness,
                clusters,
                key_zones,
                power,
            },
            before: None,
            key_colors_shown: false,
            reported_name,
            lighting: Lighting::default(),
            incomplete: false,
            unseen_events: false,
            looked_at: None,
            look_again: None,
            listen_from: None,
        })
    }

    /// What the device reported when the session was opened.
    pub const fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// Reads the state of the device.
    ///
    /// A device can take the lighting back on its own, for example when it
    /// is switched off and on. The session notices that here and no longer
    /// counts the host as in control. What was shown is not shown again
    /// then: whoever asked knows from the answer that it is gone.
    pub fn state(&mut self) -> Result<State, ControlError> {
        Self::notice_lost_control(&mut self.device, &mut self.before)?;
        let suspended = self.suspended()?;
        let brightness = match self.capabilities.brightness {
            Some(_) => Some(brightness::get(&mut self.device)?),
            None => None,
        };
        // Only now that the answer is complete: after an error nobody was
        // told that the lighting is gone.
        if self.before.is_none() || suspended {
            self.key_colors_shown = false;
            self.forget_lighting();
        }
        Ok(State {
            host_in_control: self.before.is_some(),
            suspended,
            brightness,
        })
    }

    /// Sets the brightness. A value outside the range of the device is
    /// refused without being sent.
    pub fn set_brightness(&mut self, value: u16) -> Result<(), ControlError> {
        if self.capabilities.brightness.is_none() {
            return Err(ControlError::NoBrightness);
        }
        brightness::set(&mut self.device, value)?;
        Ok(())
    }

    /// Shows `effect` on the cluster with the index `cluster`.
    ///
    /// The host takes control of the lighting first, unless it has it
    /// already. Whether it still has it, and whether the device still shows
    /// what it is sent, is asked from the device each time, because a
    /// device can take the lighting back on its own. A cluster
    /// the device does not have, an effect the cluster does not list and a
    /// period outside the limits are refused before anything is sent,
    /// control included.
    pub fn show_effect(&mut self, cluster: u8, effect: Effect) -> Result<Shown, ControlError> {
        let Some(target) = self
            .capabilities
            .clusters
            .iter()
            .find(|candidate| candidate.index() == cluster)
        else {
            return Err(ControlError::UnknownCluster(cluster));
        };
        effects::check_effect(target, effect)?;

        let took_control =
            Self::claim(&mut self.device, &mut self.before, self.capabilities.power)?;
        if took_control {
            self.lighting = Lighting::default();
        }
        let shown = effects::set_effect(&mut self.device, target, effect);
        // An effect on the keys takes the place of their colors. Not so if
        // the device answered with a refusal: then the keys are as before.
        // After any other failure the effect may be shown all the same.
        let refused = matches!(
            shown,
            Err(LightingError::Device(
                DeviceError::Hidpp20(_) | DeviceError::Hidpp10(_)
            ))
        );
        if took_control || (target.location() == Location::Primary && !refused) {
            self.key_colors_shown = false;
        }
        shown?;
        if target.location() == Location::Primary {
            self.lighting.key_colors.clear();
        }
        self.lighting.effects.insert(cluster, effect);
        Ok(Shown { took_control })
    }

    /// Shows `colors`, pairs of a zone and its color, on single keys.
    ///
    /// The host takes control of the lighting first, as for an effect. A
    /// keyboard shows key colors on top of a static effect and not on top
    /// of a moving one, so the keys are made dark first unless they show
    /// key colors already. From then on, zones that are not named keep
    /// what they show. A zone the device does
    /// not have and a zone that is named twice are refused before anything
    /// is sent, control included.
    pub fn show_key_colors(&mut self, colors: &[(u8, Rgb)]) -> Result<Shown, ControlError> {
        let Some(zones) = &self.capabilities.key_zones else {
            return Err(ControlError::NoKeyColors);
        };
        let mut named = HashSet::with_capacity(colors.len());
        for (zone, _) in colors {
            if !zones.contains(*zone) {
                return Err(LightingError::UnknownZone(*zone).into());
            }
            if !named.insert(*zone) {
                return Err(ControlError::ZoneNamedTwice(*zone));
            }
        }

        let took_control =
            Self::claim(&mut self.device, &mut self.before, self.capabilities.power)?;
        if took_control {
            self.key_colors_shown = false;
            self.lighting = Lighting::default();
        }
        if !self.key_colors_shown {
            let dark = Effect::Static { color: Rgb::BLACK };
            let keys =
                self.capabilities.clusters.iter().find(|cluster| {
                    cluster.location() == Location::Primary && cluster.supports(dark)
                });
            if let Some(keys) = keys {
                effects::set_effect(&mut self.device, keys, dark)?;
            }
        }
        per_key::set_colors(&mut self.device, zones, colors)?;
        per_key::commit(&mut self.device)?;
        self.key_colors_shown = true;
        let clusters = &self.capabilities.clusters;
        self.lighting.effects.retain(|index, _| {
            !clusters
                .iter()
                .any(|cluster| cluster.index() == *index && cluster.location() == Location::Primary)
        });
        self.lighting.key_colors.extend(colors.iter().copied());
        Ok(Shown { took_control })
    }

    /// Whether the session has something to show again, so that calling
    /// [`Session::attend`] from time to time is of use.
    ///
    /// It has not on a device that reports no name, because the session
    /// could not tell it from another one.
    pub fn wants_attention(&self) -> bool {
        !self.lighting.is_empty() && self.reported_name.is_some()
    }

    /// Shows the lighting again if the device took it back and said that
    /// something changed. Returns whether it was shown again. `now` is the
    /// clock, which is read before and after the device is asked.
    ///
    /// A device says so with an event, which a wireless keyboard sends when
    /// it is in reach again after it was asleep. The events that wait are
    /// taken without waiting for more. If there were any, the device is
    /// asked whether the host is still in control and whether it still
    /// shows what it is sent, and not again within two seconds. If it does
    /// not, every effect and key color the device confirmed since the host
    /// took control is sent again, and the state is looked at once more two
    /// seconds later. That second look also follows a first one that
    /// failed, and it sends again what a failure left unfinished.
    ///
    /// Another device can have taken the place of the one that was out of
    /// reach. The feature indexes are therefore looked up again before the
    /// device is asked anything, and its name is compared before anything
    /// is shown again. If another device answers, the error is
    /// [`ControlError::DeviceChanged`], and the session gives up both the
    /// lighting and the control state it had saved for handing back.
    ///
    /// Without events nothing is asked, and nothing is written unless the
    /// device took the lighting back. Does nothing after
    /// [`Session::hand_back`], and after [`Session::state`] reported the
    /// lighting as taken back. After the transport failed, no events are
    /// taken for ten seconds.
    pub fn attend(&mut self, now: impl Fn() -> Instant) -> Result<bool, ControlError> {
        if !self.wants_attention() {
            return Ok(false);
        }
        let start = now();
        if self.listen_from.is_some_and(|from| start < from) {
            return Ok(false);
        }
        self.listen_from = None;
        match self.device.take_events() {
            Ok(0) => {}
            Ok(_) => self.unseen_events = true,
            Err(error) => {
                self.listen_from = start.checked_add(LISTEN_AGAIN);
                return Err(error.into());
            }
        }

        let quiet = self
            .looked_at
            .is_some_and(|at| start.saturating_duration_since(at) < QUIET);
        let by_event = self.unseen_events && !quiet;
        let again = self.look_again.is_some_and(|at| start >= at);
        if !by_event && !again {
            return Ok(false);
        }
        self.unseen_events = false;
        self.look_again = None;

        let shown = self.look();
        let done = now();
        self.looked_at = Some(done);
        match shown {
            Err(ControlError::DeviceChanged) => {
                // Nothing of this session is true for the other device,
                // also not what would be written to hand the lighting back.
                self.before = None;
                self.key_colors_shown = false;
                self.forget_lighting();
            }
            // One more look: whether the device still shows the lighting,
            // or whether it answers by then. A look that was itself the
            // second one is not followed by a third.
            Ok(true) | Err(_) if by_event => self.look_again = done.checked_add(LOOK_AGAIN),
            Ok(_) | Err(_) => {}
        }
        shown
    }

    /// Asks the device whether it still shows the lighting of the host, and
    /// shows it again if not. Returns whether it was shown again.
    fn look(&mut self) -> Result<bool, ControlError> {
        // The device was out of reach, and another one can have taken its
        // place, with other feature indexes.
        self.device.forget_features();
        Self::notice_lost_control(&mut self.device, &mut self.before)?;
        if self.before.is_some() && !self.incomplete && !self.suspended()? {
            return Ok(false);
        }
        self.show_again()?;
        Ok(true)
    }

    /// Whether the device shows its own lighting although the host is in
    /// control.
    fn suspended(&mut self) -> Result<bool, ControlError> {
        Ok(self.before.is_some()
            && self.capabilities.power
            && effects::power_state(&mut self.device)? != Some(PowerState::ACTIVE))
    }

    /// Sends everything the device was asked to show once more. If that
    /// fails, all of it stays to be shown again.
    fn show_again(&mut self) -> Result<(), ControlError> {
        let wanted = self.lighting.clone();
        self.incomplete = true;
        let shown = self.replay(&wanted);
        match shown {
            Ok(()) => self.incomplete = false,
            Err(_) => self.lighting = wanted,
        }
        shown
    }

    fn replay(&mut self, wanted: &Lighting) -> Result<(), ControlError> {
        // Two devices without a name are not known to be the same one.
        let reported = reported_name(&mut self.device)?;
        if reported.is_none() || reported != self.reported_name {
            return Err(ControlError::DeviceChanged);
        }
        for (cluster, effect) in &wanted.effects {
            self.show_effect(*cluster, *effect)?;
        }
        if !wanted.key_colors.is_empty() {
            let colors: Vec<(u8, Rgb)> = wanted
                .key_colors
                .iter()
                .map(|(zone, color)| (*zone, *color))
                .collect();
            self.show_key_colors(&colors)?;
        }
        Ok(())
    }

    /// Stops keeping what was shown, and looking for the device to take
    /// it back.
    fn forget_lighting(&mut self) {
        self.lighting = Lighting::default();
        self.incomplete = false;
        self.unseen_events = false;
        self.look_again = None;
    }

    /// Hands the lighting back to the device.
    ///
    /// The device is put into the control state it was in before the host
    /// took control. If that state was host control, which a program leaves
    /// behind when it ends without handing back, the device gets control
    /// instead. Does nothing if the host is not in control.
    ///
    /// After an error the host still counts as in control, so that handing
    /// back can be tried again.
    pub fn hand_back(&mut self) -> Result<(), ControlError> {
        Self::restore(&mut self.device, &mut self.before)?;
        self.forget_lighting();
        Ok(())
    }

    /// Makes sure that the device shows what it is sent next: the host in
    /// control, and the lighting in its active power state. Returns whether
    /// that took a change, after which nothing shown before counts.
    fn claim(
        device: &mut Device<T>,
        before: &mut Option<Control>,
        power: bool,
    ) -> Result<bool, ControlError> {
        Self::notice_lost_control(device, before)?;
        let took_control = before.is_none();
        if took_control {
            Self::take_control(device, before)?;
        }
        let woke = power && effects::ensure_active(device)?;
        Ok(took_control || woke)
    }

    /// Stops counting the host as in control if the device says otherwise.
    ///
    /// What was saved when the host took control says nothing about now: a
    /// device that was switched off and on has the lighting back. Nothing is
    /// asked while the host does not count as in control anyway.
    fn notice_lost_control(
        device: &mut Device<T>,
        before: &mut Option<Control>,
    ) -> Result<(), ControlError> {
        if before.is_some() && effects::control(device)? != Control::HOST {
            *before = None;
        }
        Ok(())
    }

    /// Reads the control state of the device, then puts the host in control.
    ///
    /// The state is saved before the request is sent. If the reply to the
    /// request is lost, the device can be under host control all the same,
    /// and the saved state is what lets a later handback put that right.
    /// It is written back at once, and it stays saved if that fails too.
    fn take_control(
        device: &mut Device<T>,
        before: &mut Option<Control>,
    ) -> Result<(), LightingError> {
        *before = Some(effects::control(device)?);
        let Err(taking) = effects::set_control(device, Control::HOST) else {
            return Ok(());
        };
        Err(match Self::restore(device, before) {
            Ok(()) => taking,
            Err(restoring) => LightingError::ControlNotRestored {
                taking: Box::new(taking),
                restoring: Box::new(restoring),
            },
        })
    }

    /// Writes the saved control state back and forgets it. It stays saved
    /// if the device does not confirm it.
    fn restore(device: &mut Device<T>, before: &mut Option<Control>) -> Result<(), LightingError> {
        let Some(saved) = *before else {
            return Ok(());
        };
        let target = if saved == Control::HOST {
            Control::DEVICE
        } else {
            saved
        };
        effects::set_control(device, target)?;
        *before = None;
        Ok(())
    }
}

impl<T: Transport> Drop for Session<T> {
    fn drop(&mut self) {
        // Nothing can be reported from here. `hand_back` is the way to
        // learn whether the device took the lighting back.
        let _ = self.hand_back();
    }
}

/// The name a device reports, if it reports one that is not blank.
fn reported_name<T: Transport>(device: &mut Device<T>) -> Result<Option<String>, ControlError> {
    match device.name() {
        Ok(name) if !name.trim().is_empty() => Ok(Some(name)),
        Ok(_) | Err(DeviceError::FeatureNotSupported(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Turns "the device does not have this feature" into `None`.
fn if_supported<V>(result: Result<V, LightingError>) -> Result<Option<V>, ControlError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(LightingError::Device(DeviceError::FeatureNotSupported(_))) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrylux_device::SOFTWARE_ID;
    use chrylux_hidpp::{Frame, ReportKind};
    use chrylux_transport::TransportError;
    use chrylux_transport::mock::MockTransport;

    const DEVICE_INDEX: u8 = 0x01;
    const NAME: u8 = 0x03;
    const BRIGHTNESS: u8 = 0x14;
    const EFFECTS: u8 = 0x0A;
    const KEYS: u8 = 0x0B;

    const SET_EFFECT: u8 = 1;
    const CONTROL: u8 = 5;
    const POWER: u8 = 8;

    const RED: Effect = Effect::Static {
        color: Rgb::new(0xFF, 0, 0),
    };

    fn long(feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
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
        long(0, 0, &[index, 0, 0])
    }

    /// Replies for opening a device named "Kb" with a brightness from 0 to
    /// 100 and one cluster with the effects off, static and cycle.
    fn queue_open(transport: &mut MockTransport) {
        queue_open_without_keys(transport);
        transport.queue_report(lookup(0)); // no key colors
    }

    /// The same device, with the zones 1 to 7 for key colors.
    fn queue_open_with_keys(transport: &mut MockTransport) {
        queue_open_without_keys(transport);
        transport.queue_report(lookup(KEYS));
        let mut page = [0u8; 16];
        page[2] = 0b1111_1110;
        transport.queue_report(long(KEYS, 0, &page));
        for number in 1..=2 {
            let mut page = [0u8; 16];
            page[1] = number;
            transport.queue_report(long(KEYS, 0, &page));
        }
    }

    /// The replies up to the question for key colors. The device has no
    /// power state of its lighting.
    fn queue_open_without_keys(transport: &mut MockTransport) {
        queue_open_without_power(transport);
        transport.queue_report(no_power());
    }

    /// The reply of a device that does not know the function for the power
    /// state: error 7.
    fn no_power() -> Vec<u8> {
        let mut refused = vec![
            0x11,
            DEVICE_INDEX,
            0xFF,
            EFFECTS,
            (POWER << 4) | SOFTWARE_ID,
            7,
        ];
        refused.resize(20, 0);
        refused
    }

    /// The same device with a power state of its lighting, which is active,
    /// and without key colors.
    fn queue_open_with_power(transport: &mut MockTransport) {
        queue_open_without_power(transport);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(lookup(0)); // no key colors
    }

    /// The replies up to the question for the power state.
    fn queue_open_without_power(transport: &mut MockTransport) {
        transport.queue_report(lookup(NAME));
        transport.queue_report(long(NAME, 0, &[2]));
        transport.queue_report(long(NAME, 1, b"Kb"));
        transport.queue_report(lookup(BRIGHTNESS));
        transport.queue_report(long(BRIGHTNESS, 0, &[0x00, 0x64, 0x05, 0x03, 0x00, 0x00]));
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, 0, &[0xFF, 0x00, 0x01]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x00, 0x00, 0x01, 0x03]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x00, 0x00, 0x00]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x01, 0x00, 0x01]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x02, 0x00, 0x03]));
    }

    /// Replies to: read control (the device has it), take control.
    fn queue_take(transport: &mut MockTransport) {
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
    }

    fn open(transport: &mut MockTransport) -> Session<&mut MockTransport> {
        Session::open(Device::new(transport, DEVICE_INDEX, ReportKind::Long)).unwrap()
    }

    /// The requests that set something: effects, control and brightness.
    fn writes(transport: &MockTransport) -> Vec<Vec<u8>> {
        transport
            .written()
            .iter()
            .filter(|request| {
                let function = request[3] >> 4;
                match request[2] {
                    EFFECTS => {
                        function == SET_EFFECT
                            || (matches!(function, CONTROL | POWER) && request[4] == 1)
                    }
                    BRIGHTNESS => function == 2,
                    KEYS => function != 0,
                    _ => false,
                }
            })
            .cloned()
            .collect()
    }

    fn static_red() -> Vec<u8> {
        long(
            EFFECTS,
            SET_EFFECT,
            &[0, 1, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01],
        )
    }

    #[test]
    fn open_reads_the_capabilities_and_changes_nothing() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        let session = open(&mut transport);

        let capabilities = session.capabilities();
        assert_eq!(capabilities.name(), "Kb");
        let range = capabilities.brightness().unwrap();
        assert_eq!((range.min, range.max, range.steps), (0, 100, 5));
        assert_eq!(capabilities.clusters().len(), 1);
        assert!(capabilities.clusters()[0].supports(RED));
        drop(session);

        assert!(writes(&transport).is_empty());
        assert_eq!(transport.written().len(), 13);
    }

    #[test]
    fn device_without_lighting_is_refused() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup(0)); // no name
        transport.queue_report(lookup(0)); // no brightness
        transport.queue_report(lookup(0)); // no effects

        let device = Device::new(&mut transport, DEVICE_INDEX, ReportKind::Long);
        assert_eq!(Session::open(device).unwrap_err(), ControlError::NoLighting);
    }

    #[test]
    fn device_without_name_and_brightness_can_be_opened() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup(0)); // no name
        transport.queue_report(lookup(0)); // no brightness
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, 0, &[0xFF, 0x00, 0x01]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x00, 0x00, 0x01, 0x01]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x00, 0x00, 0x01]));
        transport.queue_report(no_power());
        transport.queue_report(lookup(0)); // no key colors

        let mut session = open(&mut transport);

        assert_eq!(session.capabilities().name(), UNNAMED);
        assert_eq!(session.capabilities().brightness(), None);
        assert_eq!(session.set_brightness(10), Err(ControlError::NoBrightness));
        assert_eq!(
            session.state(),
            Ok(State {
                host_in_control: false,
                suspended: false,
                brightness: None
            })
        );
    }

    #[test]
    fn first_effect_takes_control_and_later_ones_do_not() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        // Before the second effect the device says the host still has control.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]));

        let mut session = open(&mut transport);
        assert_eq!(
            session.show_effect(0, RED),
            Ok(Shown { took_control: true })
        );
        assert_eq!(
            session.show_effect(0, Effect::Cycle { period_ms: 5_000 }),
            Ok(Shown {
                took_control: false
            })
        );
        session.hand_back().unwrap();
        // Handing back again, and dropping the session, send nothing more.
        session.hand_back().unwrap();
        drop(session);

        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]),
                static_red(),
                long(
                    EFFECTS,
                    SET_EFFECT,
                    &[0, 2, 0, 0, 0, 0, 0, 0x13, 0x88, 100, 0, 0, 0x01]
                ),
                long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]),
            ]
        );
    }

    #[test]
    fn dropped_session_hands_the_lighting_back() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        drop(session);

        assert_eq!(
            writes(&transport).last(),
            Some(&long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]))
        );
    }

    #[test]
    fn refused_effects_do_not_take_control() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(long(BRIGHTNESS, 1, &[0x00, 0x32]));
        let mut session = open(&mut transport);

        assert_eq!(
            session.show_effect(3, RED),
            Err(ControlError::UnknownCluster(3))
        );
        let breathe = Effect::Breathe {
            color: Rgb::BLACK,
            period_ms: 5_000,
        };
        assert!(matches!(
            session.show_effect(0, breathe),
            Err(ControlError::Lighting(
                LightingError::UnsupportedEffect { .. }
            ))
        ));
        assert!(matches!(
            session.show_effect(0, Effect::Cycle { period_ms: 10 }),
            Err(ControlError::Lighting(LightingError::OutOfRange { .. }))
        ));
        assert_eq!(
            session.state(),
            Ok(State {
                host_in_control: false,
                suspended: false,
                brightness: Some(50)
            })
        );
        drop(session);

        assert!(writes(&transport).is_empty());
    }

    #[test]
    fn leftover_host_control_is_handed_to_the_device() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        // The device is under host control before the session takes it.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x00, 0x00]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        session.hand_back().unwrap();
        drop(session);

        assert_eq!(
            writes(&transport).last(),
            Some(&long(EFFECTS, CONTROL, &[0x01, 0x00, 0x00]))
        );
    }

    #[test]
    fn failed_hand_back_can_be_tried_again() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        // The device answers the first handback with the host state.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert_eq!(
            session.hand_back(),
            Err(ControlError::Lighting(LightingError::MalformedReply))
        );
        assert_eq!(session.hand_back(), Ok(()));
        drop(session);

        let handbacks = long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]);
        assert_eq!(
            writes(&transport)
                .iter()
                .filter(|request| **request == handbacks)
                .count(),
            2
        );
    }

    #[test]
    fn effect_takes_control_again_after_the_device_took_the_lighting_back() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        // The device was switched off and on: it has the lighting back.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x06]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x06]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x00, 0x06]));

        let mut session = open(&mut transport);
        assert_eq!(
            session.show_effect(0, RED),
            Ok(Shown { took_control: true })
        );
        assert_eq!(
            session.show_effect(0, RED),
            Ok(Shown { took_control: true })
        );
        session.hand_back().unwrap();
        drop(session);

        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]),
                static_red(),
                // Control is taken a second time, and what is handed back is
                // the state the device was in then.
                long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]),
                static_red(),
                long(EFFECTS, CONTROL, &[0x01, 0x00, 0x06]),
            ]
        );
    }

    #[test]
    fn control_that_could_not_be_put_back_can_still_be_handed_back() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        // Neither taking control nor putting the old state back is
        // confirmed, but the device is under host control afterwards.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x00, 0x00]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(BRIGHTNESS, 1, &[0x00, 0x32]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]));

        let mut session = open(&mut transport);
        assert!(matches!(
            session.show_effect(0, RED),
            Err(ControlError::Lighting(
                LightingError::ControlNotRestored { .. }
            ))
        ));
        assert_eq!(
            session.state(),
            Ok(State {
                host_in_control: true,
                suspended: false,
                brightness: Some(50)
            })
        );
        assert_eq!(session.hand_back(), Ok(()));
        drop(session);

        let handback = long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]);
        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]),
                handback.clone(),
                handback,
            ]
        );
    }

    #[test]
    fn failed_taking_of_control_that_was_put_back_leaves_nothing_to_hand_back() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x00, 0x00]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]));

        let mut session = open(&mut transport);
        assert_eq!(
            session.show_effect(0, RED),
            Err(ControlError::Lighting(LightingError::MalformedReply))
        );
        session.hand_back().unwrap();
        drop(session);

        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]),
                long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]),
            ]
        );
    }

    #[test]
    fn key_colors_take_control_and_end_with_the_frame() {
        const BLUE: Rgb = Rgb::new(0, 0, 0xFF);
        let red = Rgb::new(0xFF, 0, 0);
        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(KEYS, 6, &[]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]));

        let mut session = open(&mut transport);
        let zones: Vec<u8> = session.capabilities().key_zones().unwrap().iter().collect();
        assert_eq!(zones, vec![1, 2, 3, 4, 5, 6, 7]);
        let colors = [(1, red), (2, red), (3, red), (4, red), (7, BLUE)];
        assert_eq!(
            session.show_key_colors(&colors),
            Ok(Shown { took_control: true })
        );
        session.hand_back().unwrap();
        drop(session);

        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]),
                // The keys are made dark, for the colors to show on top.
                long(
                    EFFECTS,
                    SET_EFFECT,
                    &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01]
                ),
                long(
                    KEYS,
                    6,
                    &[0xFF, 0, 0, 1, 2, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4]
                ),
                long(
                    KEYS,
                    1,
                    &[7, 0, 0, 0xFF, 7, 0, 0, 0xFF, 7, 0, 0, 0xFF, 7, 0, 0, 0xFF]
                ),
                long(KEYS, 7, &[0; 5]),
                long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]),
            ]
        );
    }

    #[test]
    fn key_colors_go_on_top_of_a_dark_effect_once() {
        let red = Rgb::new(0xFF, 0, 0);
        let dark = long(
            EFFECTS,
            SET_EFFECT,
            &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01],
        );
        let one = [1, 0xFF, 0, 0];
        let frame = [long(KEYS, 1, &one.repeat(4)), long(KEYS, 7, &[0; 5])];
        let still_host = long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]);

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        // First colors: control, dark keys, frame.
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        // Second colors: the frame alone.
        transport.queue_report(still_host.clone());
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        // An effect on the keys, then colors again: dark keys once more.
        transport.queue_report(still_host.clone());
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(still_host);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        session.show_key_colors(&[(1, red)]).unwrap();
        session.show_effect(0, RED).unwrap();
        session.show_key_colors(&[(1, red)]).unwrap();
        std::mem::forget(session);

        let mut expected = vec![long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]), dark.clone()];
        expected.extend(frame.clone());
        expected.extend(frame.clone());
        expected.extend([static_red(), dark]);
        expected.extend(frame);
        assert_eq!(writes(&transport), expected);
    }

    #[test]
    fn refused_effect_leaves_the_key_colors_in_place() {
        let red = Rgb::new(0xFF, 0, 0);
        let dark = long(
            EFFECTS,
            SET_EFFECT,
            &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01],
        );
        let one = [1, 0xFF, 0, 0];
        let frame = [long(KEYS, 1, &one.repeat(4)), long(KEYS, 7, &[0; 5])];
        let still_host = long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]);
        // The device is busy: error 8.
        let mut busy = vec![
            0x11,
            DEVICE_INDEX,
            0xFF,
            EFFECTS,
            (SET_EFFECT << 4) | SOFTWARE_ID,
            8,
        ];
        busy.resize(20, 0);

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        // The effect on the keys is refused.
        transport.queue_report(still_host.clone());
        transport.queue_report(busy);
        // The next colors are a frame alone, on top of the ones before.
        transport.queue_report(still_host);
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        assert!(matches!(
            session.show_effect(0, RED),
            Err(ControlError::Lighting(LightingError::Device(
                DeviceError::Hidpp20(_)
            )))
        ));
        session.show_key_colors(&[(1, red)]).unwrap();
        std::mem::forget(session);

        let mut expected = vec![long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]), dark];
        expected.extend(frame.clone());
        expected.push(static_red());
        expected.extend(frame);
        assert_eq!(writes(&transport), expected);
    }

    #[test]
    fn lighting_the_device_took_back_is_woken_for_the_next_effect() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        // First effect: control is taken, the lighting is active.
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        // The state after the device was left alone: host control, but the
        // lighting is no longer active.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x02]));
        transport.queue_report(long(BRIGHTNESS, 1, &[0x00, 0x32]));
        // Second effect: the lighting is made active first.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x02]));
        transport.queue_report(long(EFFECTS, POWER, &[0x01, 0x00]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        // Third effect: nothing but the effect.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]));

        let mut session = open(&mut transport);
        assert_eq!(
            session.show_effect(0, RED),
            Ok(Shown { took_control: true })
        );
        assert_eq!(
            session.state(),
            Ok(State {
                host_in_control: true,
                suspended: true,
                brightness: Some(50)
            })
        );
        // What was shown before is gone, as after taking control.
        assert_eq!(
            session.show_effect(0, RED),
            Ok(Shown { took_control: true })
        );
        assert_eq!(
            session.show_effect(0, RED),
            Ok(Shown {
                took_control: false
            })
        );
        drop(session);

        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]),
                static_red(),
                long(EFFECTS, POWER, &[0x01, 0x01]),
                static_red(),
                static_red(),
                long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]),
            ]
        );
    }

    /// A report the device sends without being asked.
    fn event() -> Vec<u8> {
        let mut event = vec![0x11, DEVICE_INDEX, 0x04, 0x00, 0x01, 0x01, 0x01];
        event.resize(20, 0);
        event
    }

    /// The reply of a device that is busy: error 8.
    fn busy(feature_index: u8, function: u8) -> Vec<u8> {
        let mut busy = vec![
            0x11,
            DEVICE_INDEX,
            0xFF,
            feature_index,
            (function << 4) | SOFTWARE_ID,
            8,
        ];
        busy.resize(20, 0);
        busy
    }

    /// Replies to the first effect of a session on a device with a power
    /// state: control is taken, the lighting is active.
    fn queue_first_effect(transport: &mut MockTransport) {
        queue_take(transport);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
    }

    /// Events wait, and the session looks at a device that has the
    /// lighting back.
    fn queue_events_and_lost(transport: &mut MockTransport) {
        transport.queue_report(event());
        transport.queue_report(event());
        transport.queue_nothing();
        queue_lost(transport);
    }

    /// Replies to a look at a device that has the lighting back.
    fn queue_lost(transport: &mut MockTransport) {
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x00]));
    }

    /// Replies to a look at a device that shows the lighting of the host.
    fn queue_still_shown(transport: &mut MockTransport) {
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
    }

    /// Replies to the question for the name after the features were
    /// forgotten.
    fn queue_name(transport: &mut MockTransport, name: &[u8]) {
        transport.queue_report(lookup(NAME));
        transport.queue_report(long(NAME, 0, &[2]));
        transport.queue_report(long(NAME, 1, name));
    }

    /// Replies to an effect that is shown again on a device that took the
    /// lighting back: the name, then control is taken as for the first one.
    fn queue_effect_again(transport: &mut MockTransport) {
        queue_name(transport, b"Kb");
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x00]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
    }

    /// Calls `attend` at `seconds` after `start`, with a clock that stands
    /// still during the call.
    fn attend_at(
        session: &mut Session<&mut MockTransport>,
        start: Instant,
        seconds: u64,
    ) -> Result<bool, ControlError> {
        session.attend(|| start + Duration::from_secs(seconds))
    }

    fn asked(session: &Session<&mut MockTransport>) -> usize {
        session.device.transport().written().len()
    }

    #[test]
    fn lighting_is_shown_again_when_the_device_says_it_is_back() {
        let take = long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]);

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // No event waits: nothing is asked.
        transport.queue_nothing();
        // Events wait, and the device has the lighting back.
        queue_events_and_lost(&mut transport);
        queue_effect_again(&mut transport);
        // A second later nothing waits, and nothing is asked.
        transport.queue_nothing();
        // Two seconds later the session looks again without an event. The
        // device took the lighting back once more.
        transport.queue_nothing();
        queue_lost(&mut transport);
        queue_effect_again(&mut transport);
        // After that, nothing is asked without an event.
        transport.queue_nothing();

        let mut session = open(&mut transport);
        let start = Instant::now();
        assert!(!session.wants_attention());
        session.show_effect(0, RED).unwrap();
        assert!(session.wants_attention());

        assert_eq!(attend_at(&mut session, start, 0), Ok(false));
        assert_eq!(attend_at(&mut session, start, 400), Ok(true));
        assert_eq!(attend_at(&mut session, start, 401), Ok(false));
        assert_eq!(attend_at(&mut session, start, 402), Ok(true));
        let count = asked(&session);
        assert_eq!(attend_at(&mut session, start, 404), Ok(false));
        assert_eq!(attend_at(&mut session, start, 900), Ok(false));
        assert_eq!(asked(&session), count);
        std::mem::forget(session);

        assert_eq!(
            writes(&transport),
            vec![
                take.clone(),
                static_red(),
                take.clone(),
                static_red(),
                take,
                static_red(),
            ]
        );
    }

    #[test]
    fn events_of_a_device_that_still_shows_the_lighting_change_nothing() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        transport.queue_report(event());
        transport.queue_nothing();
        queue_still_shown(&mut transport);
        // The same a second later: not even asked.
        transport.queue_report(event());
        transport.queue_nothing();
        // Another second later the event counts.
        transport.queue_nothing();
        queue_still_shown(&mut transport);

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let count = asked(&session);
        let start = Instant::now();

        assert_eq!(attend_at(&mut session, start, 0), Ok(false));
        assert_eq!(asked(&session), count + 3);
        assert_eq!(attend_at(&mut session, start, 1), Ok(false));
        assert_eq!(asked(&session), count + 3);
        assert_eq!(attend_at(&mut session, start, 2), Ok(false));
        assert_eq!(asked(&session), count + 6);
        std::mem::forget(session);

        assert_eq!(
            writes(&transport),
            vec![long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]), static_red()]
        );
    }

    #[test]
    fn feature_indexes_are_looked_up_again_before_the_device_is_asked() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        transport.queue_report(event());
        transport.queue_nothing();
        // Another device answers, with its effects at another index. It
        // is not under host control.
        transport.queue_report(lookup(0x21));
        transport.queue_report(long(0x21, CONTROL, &[0x00, 0x00, 0x00]));
        queue_name(&mut transport, b"Xy");

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let count = asked(&session);
        assert_eq!(
            session.attend(Instant::now),
            Err(ControlError::DeviceChanged)
        );
        std::mem::forget(session);

        // Nothing went to the index the first device had its effects at.
        let indexes: Vec<u8> = transport.written()[count..]
            .iter()
            .map(|request| request[2])
            .collect();
        assert_eq!(indexes, [0x00, 0x21, 0x00, NAME, NAME]);
    }

    #[test]
    fn lighting_that_is_no_longer_active_is_shown_again() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // The host is in control, but the lighting is not active.
        transport.queue_report(event());
        transport.queue_nothing();
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x02]));
        queue_name(&mut transport, b"Kb");
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x02]));
        transport.queue_report(long(EFFECTS, POWER, &[0x01, 0x00]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert_eq!(session.attend(Instant::now), Ok(true));
        std::mem::forget(session);

        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]),
                static_red(),
                long(EFFECTS, POWER, &[0x01, 0x01]),
                static_red(),
            ]
        );
    }

    #[test]
    fn key_colors_are_shown_again_with_every_key_they_were_given() {
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);
        let take = long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]);
        let dark = long(
            EFFECTS,
            SET_EFFECT,
            &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01],
        );
        let one = [1, 0xFF, 0, 0];
        let two = [2, 0, 0, 0xFF];
        let end = long(KEYS, 7, &[0; 5]);

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        // Red on one key, then blue on another.
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        // The device is back and has the lighting.
        queue_events_and_lost(&mut transport);
        queue_name(&mut transport, b"Kb");
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x00]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(lookup(KEYS));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        session.show_key_colors(&[(2, blue)]).unwrap();
        assert_eq!(session.attend(Instant::now), Ok(true));
        std::mem::forget(session);

        let both = [one.as_slice(), &two.repeat(3)].concat();
        assert_eq!(
            writes(&transport),
            vec![
                take.clone(),
                dark.clone(),
                long(KEYS, 1, &one.repeat(4)),
                end.clone(),
                long(KEYS, 1, &two.repeat(4)),
                end.clone(),
                take,
                dark,
                long(KEYS, 1, &both),
                end,
            ]
        );
    }

    #[test]
    fn another_device_gets_neither_the_lighting_nor_the_handback() {
        // A device with another name, and one without a name.
        let other: [&dyn Fn(&mut MockTransport); 2] =
            [&|transport| queue_name(transport, b"Xy"), &|transport| {
                transport.queue_report(lookup(0))
            }];
        for queue_other_name in other {
            let mut transport = MockTransport::new();
            queue_open_with_power(&mut transport);
            queue_first_effect(&mut transport);
            // The other device says that the host is in control, but its
            // lighting is not active.
            transport.queue_report(event());
            transport.queue_nothing();
            transport.queue_report(lookup(EFFECTS));
            transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
            transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x02]));
            queue_other_name(&mut transport);
            // An event later on is not taken.
            transport.queue_report(event());

            let mut session = open(&mut transport);
            session.show_effect(0, RED).unwrap();
            let start = Instant::now();
            assert_eq!(
                attend_at(&mut session, start, 0),
                Err(ControlError::DeviceChanged)
            );
            assert!(!session.wants_attention());
            let count = asked(&session);
            assert_eq!(attend_at(&mut session, start, 2), Ok(false));
            assert_eq!(attend_at(&mut session, start, 60), Ok(false));
            assert_eq!(asked(&session), count);
            // Closing the session writes nothing either.
            drop(session);

            assert_eq!(transport.written().len(), count);
            assert_eq!(
                writes(&transport),
                vec![long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]), static_red()]
            );
        }
    }

    #[test]
    fn nothing_is_shown_again_on_a_device_without_a_name() {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup(0)); // no name
        transport.queue_report(lookup(0)); // no brightness
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, 0, &[0xFF, 0x00, 0x01]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x00, 0x00, 0x01, 0x01]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x00, 0x00, 0x01]));
        transport.queue_report(no_power());
        transport.queue_report(lookup(0)); // no key colors
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(event());

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert!(!session.wants_attention());
        let count = asked(&session);
        assert_eq!(session.attend(Instant::now), Ok(false));
        assert_eq!(asked(&session), count);
        assert_eq!(session.device.take_events(), Ok(1));
        std::mem::forget(session);
    }

    #[test]
    fn lighting_that_was_handed_back_or_reported_lost_is_not_shown_again() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        // An effect, and the lighting is handed back.
        queue_first_effect(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]));
        // Another effect, and the state says that the device took the
        // lighting back.
        queue_first_effect(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x00]));
        transport.queue_report(long(BRIGHTNESS, 1, &[0x00, 0x32]));
        // An event that nobody takes.
        transport.queue_report(event());

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        session.hand_back().unwrap();
        assert!(!session.wants_attention());
        assert_eq!(session.attend(Instant::now), Ok(false));

        session.show_effect(0, RED).unwrap();
        assert!(session.wants_attention());
        assert!(!session.state().unwrap().host_in_control);
        assert!(!session.wants_attention());
        let count = asked(&session);
        assert_eq!(session.attend(Instant::now), Ok(false));
        assert_eq!(asked(&session), count);
        assert_eq!(session.device.take_events(), Ok(1));
    }

    #[test]
    fn state_that_could_not_be_read_to_the_end_keeps_the_lighting() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // The device took the lighting back, and the brightness is refused.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x00]));
        transport.queue_report(busy(BRIGHTNESS, 1));
        // The next event shows the lighting again.
        transport.queue_report(event());
        transport.queue_nothing();
        queue_name(&mut transport, b"Kb");
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x00]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert!(session.state().is_err());
        assert!(session.wants_attention());
        assert_eq!(session.attend(Instant::now), Ok(true));
        std::mem::forget(session);

        let take = long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]);
        assert_eq!(
            writes(&transport),
            vec![take.clone(), static_red(), take, static_red()]
        );
    }

    #[test]
    fn transport_that_failed_is_left_alone_for_a_while() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        transport.queue_read_error(TransportError::Io("gone".to_owned()));
        // Ten seconds later events are taken again.
        transport.queue_report(event());
        transport.queue_nothing();
        queue_still_shown(&mut transport);

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let count = asked(&session);
        let start = Instant::now();
        assert_eq!(
            attend_at(&mut session, start, 0),
            Err(ControlError::Lighting(LightingError::Device(
                DeviceError::Transport(TransportError::Io("gone".to_owned()))
            )))
        );
        assert!(session.wants_attention());
        assert_eq!(attend_at(&mut session, start, 9), Ok(false));
        assert_eq!(asked(&session), count);
        assert_eq!(attend_at(&mut session, start, 10), Ok(false));
        assert_eq!(asked(&session), count + 3);
        std::mem::forget(session);
    }

    #[test]
    fn look_that_failed_is_tried_once_more() {
        // What a receiver answers for a device it cannot reach.
        let unreachable = vec![
            0x10,
            DEVICE_INDEX,
            0x8F,
            EFFECTS,
            (CONTROL << 4) | SOFTWARE_ID,
            0x09,
            0x00,
        ];

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // The device says it is back, and does not answer yet.
        transport.queue_report(event());
        transport.queue_nothing();
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(unreachable.clone());
        // A second later nothing is asked. Two seconds later it still does
        // not answer.
        transport.queue_nothing();
        transport.queue_nothing();
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(unreachable);
        // That was the last try without a new event.
        transport.queue_nothing();
        // With one, the lighting is shown again.
        queue_events_and_lost(&mut transport);
        queue_effect_again(&mut transport);

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let start = Instant::now();

        assert!(attend_at(&mut session, start, 0).is_err());
        assert_eq!(attend_at(&mut session, start, 1), Ok(false));
        assert!(attend_at(&mut session, start, 2).is_err());
        let count = asked(&session);
        assert_eq!(attend_at(&mut session, start, 60), Ok(false));
        assert_eq!(asked(&session), count);
        assert_eq!(attend_at(&mut session, start, 61), Ok(true));
        std::mem::forget(session);
    }

    #[test]
    fn lighting_that_was_shown_again_in_part_is_finished_at_the_next_look() {
        let take = long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]);

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // Control is taken again, and the effect is refused.
        queue_events_and_lost(&mut transport);
        queue_name(&mut transport, b"Kb");
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x00]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(busy(EFFECTS, SET_EFFECT));
        // At the next look the host is in control and the lighting is
        // active. The effect is sent all the same.
        transport.queue_nothing();
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        queue_name(&mut transport, b"Kb");
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        // After that the lighting is complete, and a look changes nothing.
        transport.queue_report(event());
        transport.queue_nothing();
        queue_still_shown(&mut transport);

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let start = Instant::now();

        assert!(attend_at(&mut session, start, 0).is_err());
        assert_eq!(attend_at(&mut session, start, 2), Ok(true));
        assert_eq!(attend_at(&mut session, start, 10), Ok(false));
        std::mem::forget(session);

        assert_eq!(
            writes(&transport),
            vec![take.clone(), static_red(), take, static_red(), static_red(),]
        );
    }

    #[test]
    fn second_look_comes_two_seconds_after_the_lighting_was_shown_again() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        queue_events_and_lost(&mut transport);
        queue_effect_again(&mut transport);
        transport.queue_nothing();
        transport.queue_nothing();
        queue_still_shown(&mut transport);

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let start = Instant::now();

        // Showing the lighting again takes five seconds.
        let asked_the_clock = std::cell::Cell::new(0);
        let slow = || {
            asked_the_clock.set(asked_the_clock.get() + 1);
            match asked_the_clock.get() {
                1 => start,
                _ => start + Duration::from_secs(5),
            }
        };
        assert_eq!(session.attend(slow), Ok(true));
        assert_eq!(asked_the_clock.get(), 2);

        let count = asked(&session);
        assert_eq!(attend_at(&mut session, start, 6), Ok(false));
        assert_eq!(asked(&session), count);
        assert_eq!(attend_at(&mut session, start, 7), Ok(false));
        assert_eq!(asked(&session), count + 3);
        std::mem::forget(session);
    }

    #[test]
    fn refused_key_colors_do_not_take_control() {
        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);

        let mut session = open(&mut transport);
        assert_eq!(
            session.show_key_colors(&[(1, Rgb::BLACK), (9, Rgb::BLACK)]),
            Err(ControlError::Lighting(LightingError::UnknownZone(9)))
        );
        assert_eq!(
            session.show_key_colors(&[(1, Rgb::BLACK), (1, Rgb::BLACK)]),
            Err(ControlError::ZoneNamedTwice(1))
        );
        drop(session);
        assert!(writes(&transport).is_empty());

        // A device without key colors refuses them all.
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        let mut session = open(&mut transport);
        assert_eq!(session.capabilities().key_zones(), None);
        assert_eq!(
            session.show_key_colors(&[(1, Rgb::BLACK)]),
            Err(ControlError::NoKeyColors)
        );
    }

    #[test]
    fn state_notices_that_the_device_took_the_lighting_back() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        // First state: still host. Second state: the device has control.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x03, 0x04]));
        transport.queue_report(long(BRIGHTNESS, 1, &[0x00, 0x32]));
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x00, 0x06]));
        transport.queue_report(long(BRIGHTNESS, 1, &[0x00, 0x19]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert_eq!(
            session.state(),
            Ok(State {
                host_in_control: true,
                suspended: false,
                brightness: Some(50)
            })
        );
        assert_eq!(
            session.state(),
            Ok(State {
                host_in_control: false,
                suspended: false,
                brightness: Some(25)
            })
        );
        drop(session);

        // Nothing is handed back, because the host no longer has control.
        assert_eq!(
            writes(&transport),
            vec![long(EFFECTS, CONTROL, &[0x01, 0x03, 0x04]), static_red()]
        );
    }

    #[test]
    fn brightness_is_checked_against_the_range() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(long(BRIGHTNESS, 0, &[0x00, 0x64, 0x05, 0x03, 0x00, 0x00]));
        transport.queue_report(long(BRIGHTNESS, 2, &[]));
        transport.queue_report(long(BRIGHTNESS, 0, &[0x00, 0x64, 0x05, 0x03, 0x00, 0x00]));

        let mut session = open(&mut transport);
        assert_eq!(session.set_brightness(40), Ok(()));
        assert!(matches!(
            session.set_brightness(101),
            Err(ControlError::Lighting(LightingError::OutOfRange { .. }))
        ));
        drop(session);

        assert_eq!(writes(&transport), vec![long(BRIGHTNESS, 2, &[0x00, 0x28])]);
    }
}
