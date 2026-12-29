// SPDX-License-Identifier: GPL-3.0-or-later

//! Lighting of one open device.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::{Duration, Instant};

use chrylux_device::{Device, DeviceError};
use chrylux_info::InfoError;
use chrylux_info::battery::{self, Battery};
use chrylux_info::firmware::{self, Part};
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

/// What a device reports about itself besides its lighting.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct About {
    /// The battery, if the device reports one.
    pub battery: Option<Battery>,
    /// The parts of the device that have a version, without those the
    /// device reported nothing about. Empty if the device reports none.
    pub firmware: Vec<Part>,
}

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

/// Lighting of a device: the effect of each cluster, and the colors of
/// single keys.
///
/// A session keeps what its device was asked to show and confirmed, see
/// [`Session::lighting`], and shows lighting that was kept elsewhere, see
/// [`Session::show_lighting`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lighting {
    /// The effect of each cluster, by the index of the cluster.
    effects: BTreeMap<u8, Effect>,
    /// The colors of single keys, by zone. Empty while the keys show an
    /// effect.
    key_colors: BTreeMap<u8, Rgb>,
}

impl Lighting {
    /// Lighting from the effect of each cluster, by the index of the
    /// cluster, and the color of single keys, by zone.
    ///
    /// Nothing is checked here. Whether a device has the clusters, effects
    /// and zones is checked where the lighting is shown.
    pub const fn new(effects: BTreeMap<u8, Effect>, key_colors: BTreeMap<u8, Rgb>) -> Self {
        Self {
            effects,
            key_colors,
        }
    }

    /// The effect of each cluster, by the index of the cluster.
    pub const fn effects(&self) -> &BTreeMap<u8, Effect> {
        &self.effects
    }

    /// The colors of single keys, by zone. Keys with colors show them on
    /// top of the dark effect that their cluster has then.
    pub const fn key_colors(&self) -> &BTreeMap<u8, Rgb> {
        &self.key_colors
    }

    /// Whether there is neither an effect nor a key color.
    pub fn is_empty(&self) -> bool {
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
    /// Clusters that may show another effect than the one that is kept for
    /// them: a request for one failed, and the device may show it all the
    /// same. A cluster leaves when the device confirms an effect for it.
    unsure: BTreeSet<u8>,
    /// The same for the colors of single keys. It ends when the device
    /// confirms an effect for the keys, which takes the place of them.
    key_colors_unsure: bool,
    /// Whether showing the lighting again was begun and not finished, so
    /// that the device may show a part of it. Every part of it is unsure
    /// then, and it is finished as well once the device confirmed each.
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
    /// Whether the device sent an event since its name was last compared.
    /// A device sends one when it is in reach again, and by then it can be
    /// another device.
    in_doubt: bool,
    /// Whether another device answered in place of the one the session
    /// was opened with. Nothing is sent from then on.
    gone: bool,
    /// The parts of the device that have a version, once they were read.
    /// They are read again after the device was out of reach.
    firmware: Option<Vec<Part>>,
    /// Whether the session was closed. Dropping it sends nothing then.
    closed: bool,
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
            unsure: BTreeSet::new(),
            key_colors_unsure: false,
            incomplete: false,
            unseen_events: false,
            looked_at: None,
            look_again: None,
            listen_from: None,
            in_doubt: false,
            gone: false,
            firmware: None,
            closed: false,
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
        self.verify()?;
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

    /// Reads what the device reports about its battery and its firmware.
    /// Nothing on the device is changed.
    ///
    /// The battery is read each time. The firmware is read once and again
    /// after the device was out of reach, because a device runs the same
    /// firmware for as long as it stays in reach.
    ///
    /// A wireless device stays awake while it is asked, so this is for
    /// when somebody wants to know, and not for asking again and again.
    pub fn about(&mut self) -> Result<About, ControlError> {
        self.verify()?;
        let battery = match battery::read(&mut self.device) {
            Ok(battery) => Some(battery),
            Err(InfoError::Device(DeviceError::FeatureNotSupported(_))) => None,
            Err(error) => return Err(error.into()),
        };
        let firmware = match &self.firmware {
            Some(parts) => parts.clone(),
            None => {
                let parts = match firmware::parts(&mut self.device) {
                    Ok(parts) => parts,
                    Err(InfoError::Device(DeviceError::FeatureNotSupported(_))) => Vec::new(),
                    Err(error) => return Err(error.into()),
                };
                let parts: Vec<Part> = parts.into_iter().filter(|part| !part.is_blank()).collect();
                self.firmware = Some(parts.clone());
                parts
            }
        };
        Ok(About { battery, firmware })
    }

    /// Sets the brightness. A value outside the range of the device is
    /// refused without being sent.
    pub fn set_brightness(&mut self, value: u16) -> Result<(), ControlError> {
        if self.capabilities.brightness.is_none() {
            return Err(ControlError::NoBrightness);
        }
        self.verify()?;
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
        let target = |clusters: &[Cluster]| {
            clusters
                .iter()
                .position(|candidate| candidate.index() == cluster)
        };
        let Some(place) = target(&self.capabilities.clusters) else {
            return Err(ControlError::UnknownCluster(cluster));
        };
        if let Some(target) = self.capabilities.clusters.get(place) {
            effects::check_effect(target, effect)?;
        }
        self.verify()?;
        let took_control = self.claim()?;
        let Some(target) = self.capabilities.clusters.get(place) else {
            return Err(ControlError::UnknownCluster(cluster));
        };
        let shown = effects::set_effect(&mut self.device, target, effect);
        let on_keys = target.location() == Location::Primary;
        // An effect on the keys takes the place of their colors. Not so if
        // the device answered with a refusal, or if the effect was not
        // sent: then the keys are as before. After any other failure the
        // effect may be shown all the same.
        if on_keys && !was_refused(&shown) {
            self.key_colors_shown = false;
        }
        if shown.is_err() && !was_refused(&shown) {
            self.unsure.insert(cluster);
            self.key_colors_unsure |= on_keys;
        }
        shown?;
        self.unsure.remove(&cluster);
        if on_keys {
            self.lighting.key_colors.clear();
            self.key_colors_unsure = false;
        }
        self.lighting.effects.insert(cluster, effect);
        self.settle();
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
        self.put_key_colors(colors, false)
    }

    /// Shows `colors` as [`Session::show_key_colors`] does. With
    /// `from_dark`, the keys are made dark first also if they show key
    /// colors already, so that `colors` take the place of those.
    fn put_key_colors(
        &mut self,
        colors: &[(u8, Rgb)],
        from_dark: bool,
    ) -> Result<Shown, ControlError> {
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
        self.verify()?;
        let took_control = self.claim()?;
        let Some(zones) = &self.capabilities.key_zones else {
            return Err(ControlError::NoKeyColors);
        };
        if from_dark || !self.key_colors_shown {
            let dark = Effect::Static { color: Rgb::BLACK };
            let keys =
                self.capabilities.clusters.iter().find(|cluster| {
                    cluster.location() == Location::Primary && cluster.supports(dark)
                });
            if let Some(keys) = keys {
                let shown = effects::set_effect(&mut self.device, keys, dark);
                // The keys keep their colors only if the device refused
                // the effect or if it was not sent.
                if !was_refused(&shown) {
                    self.key_colors_shown = false;
                }
                if shown.is_err() && !was_refused(&shown) {
                    self.unsure.insert(keys.index());
                    self.key_colors_unsure = true;
                }
                shown?;
                // The keys are dark now, whatever they showed before, and
                // that is what there is to show again until they have
                // colors.
                self.unsure.remove(&keys.index());
                self.key_colors_unsure = false;
                self.lighting.key_colors.clear();
                self.lighting.effects.insert(keys.index(), dark);
            }
        }
        let painted = per_key::set_colors(&mut self.device, zones, colors)
            .and_then(|()| per_key::commit(&mut self.device));
        // Colors go to the device in several requests and show with the
        // last one. After a failure some of them can be there, to show
        // with the next ones.
        if painted.is_err() {
            self.key_colors_unsure = true;
        }
        painted?;
        self.key_colors_shown = true;
        // The colors took the place of every effect on the keys. What
        // stays of those is the dark they were given first.
        let clusters = &self.capabilities.clusters;
        self.lighting.effects.retain(|index, effect| {
            *effect == Effect::Static { color: Rgb::BLACK } || !is_primary(clusters, *index)
        });
        self.lighting.key_colors.extend(colors.iter().copied());
        self.settle();
        Ok(Shown { took_control })
    }

    /// Counts the lighting as shown again in full if no part of it is
    /// unsure any more. Commands can get it there one by one after
    /// showing it again failed, and there is nothing left to send then.
    fn settle(&mut self) {
        let unsure = self
            .lighting
            .effects
            .keys()
            .any(|cluster| self.unsure.contains(cluster))
            || (self.key_colors_unsure && !self.lighting.key_colors.is_empty());
        if !unsure {
            self.incomplete = false;
        }
    }

    /// Shows `wanted`, as [`Session::show_effect`] and
    /// [`Session::show_key_colors`] do for its parts one after the other.
    /// Returns whether the device shows all of it afterwards, as
    /// [`Session::shows`] says it. It does not if it took the lighting
    /// back in between.
    ///
    /// Key colors of `wanted` take the place of the ones the keys show:
    /// the keys are made dark first, so that a key without a color in
    /// `wanted` has none afterwards. On a keyboard whose keys have no
    /// static effect they cannot be made dark, and keys that had a color
    /// keep it: `wanted` is not shown in full then either. A cluster that
    /// `wanted` does not name
    /// keeps what it shows. So do the keys, with their colors, if `wanted`
    /// has neither an effect nor colors for them, or if a part of `wanted`
    /// fails before their turn.
    ///
    /// The lighting can come from a file, so all of it is checked against
    /// what the device reported before anything is sent: if the device
    /// lacks one cluster, effect or zone of it, nothing of it is shown.
    pub fn show_lighting(&mut self, wanted: &Lighting) -> Result<bool, ControlError> {
        self.check(wanted)?;
        if wanted.is_empty() {
            return Ok(true);
        }
        let complete = self.replay(wanted, true)?;
        // Every part was confirmed. What the keys showed before can still
        // be there, if nothing could make them dark.
        Ok(complete && self.shows(wanted))
    }

    /// Whether the device has every cluster, effect and zone of `wanted`.
    /// Nothing is sent.
    fn check(&self, wanted: &Lighting) -> Result<(), ControlError> {
        for (index, effect) in &wanted.effects {
            let cluster = self
                .capabilities
                .clusters
                .iter()
                .find(|cluster| cluster.index() == *index)
                .ok_or(ControlError::UnknownCluster(*index))?;
            effects::check_effect(cluster, *effect)?;
        }
        if wanted.key_colors.is_empty() {
            return Ok(());
        }
        let Some(zones) = &self.capabilities.key_zones else {
            return Err(ControlError::NoKeyColors);
        };
        match wanted
            .key_colors
            .keys()
            .find(|zone| !zones.contains(**zone))
        {
            Some(zone) => Err(LightingError::UnknownZone(*zone).into()),
            None => Ok(()),
        }
    }

    /// What the device was asked to show and confirmed since the host took
    /// control. It is kept to be shown again when the device takes the
    /// lighting back, and it is empty while the device shows its own.
    pub const fn lighting(&self) -> &Lighting {
        &self.lighting
    }

    /// Whether the device shows all of `wanted`, so that showing it with
    /// [`Session::show_lighting`] would change nothing.
    ///
    /// That is less than being the same as [`Session::lighting`]: a
    /// cluster that `wanted` does not name can show anything. The keys
    /// count as named with an effect for their cluster or with colors,
    /// and their colors have to be the same then, none included.
    ///
    /// An effect that `wanted` has for the keys next to colors for them
    /// does not count, because it is not shown either: the keys are dark
    /// below their colors.
    ///
    /// Nothing is asked of the device: this is about what it confirmed.
    /// Lighting that is empty is never shown, and neither is lighting the
    /// device cannot show. A part that waits to be shown again, or that a
    /// failed request may have changed, is not shown until the device
    /// confirms it once more.
    pub fn shows(&self, wanted: &Lighting) -> bool {
        if wanted.is_empty() || self.check(wanted).is_err() {
            return false;
        }
        let clusters = &self.capabilities.clusters;
        let colors_wanted = !wanted.key_colors.is_empty();
        let effects_shown = wanted
            .effects
            .iter()
            .filter(|(cluster, _)| !(colors_wanted && is_primary(clusters, **cluster)))
            .all(|(cluster, effect)| {
                !self.unsure.contains(cluster) && self.lighting.effects.get(cluster) == Some(effect)
            });
        let keys_named = colors_wanted
            || wanted
                .effects
                .keys()
                .any(|cluster| is_primary(clusters, *cluster));
        let keys_shown = !self.key_colors_unsure
            && (!colors_wanted || self.key_colors_shown)
            && wanted.key_colors == self.lighting.key_colors;
        effects_shown && (!keys_named || keys_shown)
    }

    /// The name the device reported, if it reported one. A device without
    /// one cannot be told from another device.
    pub fn reported_name(&self) -> Option<&str> {
        self.reported_name.as_deref()
    }

    /// Whether another device answered in place of the one the session
    /// was opened with. Every request of the session fails from then on,
    /// and nothing is sent.
    pub const fn is_gone(&self) -> bool {
        self.gone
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
    /// asked for its name, and then whether the host is still in control
    /// and whether it still shows what it is sent, and not again within
    /// two seconds. If it does not, every effect and key color the device
    /// confirmed since the host took control is sent again, and the state
    /// is looked at once more two seconds later. That second look also
    /// follows a first one that failed, and it sends again what was left
    /// unfinished.
    ///
    /// If another device answers, the error is
    /// [`ControlError::DeviceChanged`], and the session is gone: see
    /// [`Session::is_gone`].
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
            Ok(_) => self.note_events(),
            Err(error) => {
                self.listen_from = start.checked_add(LISTEN_AGAIN);
                // What could not be read can be an event.
                self.in_doubt = true;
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
        // One more look: whether the device still shows the lighting, or
        // whether it answers by then. A look that was itself the second
        // one is not followed by a third.
        if by_event && !self.gone && !matches!(shown, Ok(false)) {
            self.look_again = done.checked_add(LOOK_AGAIN);
        }
        shown
    }

    /// Asks the device whether it still shows the lighting of the host, and
    /// shows it again if not. Returns whether it was shown again.
    fn look(&mut self) -> Result<bool, ControlError> {
        // Nobody asked for what is sent from here, so the device is
        // compared each time, also without a new event: a request that
        // failed since the last time says as much as an event does.
        self.in_doubt = true;
        self.verify()?;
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

    /// Notes that the device sent events: its state is worth a look, and
    /// it can be another device by now.
    fn note_events(&mut self) {
        self.unseen_events = true;
        self.in_doubt = true;
    }

    /// Makes sure that the device is still the one the session was opened
    /// with, before anything is asked of it or written to it.
    ///
    /// Nothing is asked unless the device sent an event since its name was
    /// last compared. Then the feature indexes are looked up again, because
    /// another device has its own, and the name is read. With another name
    /// or none, the session is gone: it gives up the lighting and the
    /// control state it had saved, and fails with
    /// [`ControlError::DeviceChanged`] from then on.
    ///
    /// A device that reported no name to begin with cannot be compared.
    fn verify(&mut self) -> Result<(), ControlError> {
        if self.gone {
            return Err(ControlError::DeviceChanged);
        }
        match self.device.take_events() {
            Ok(0) => {}
            Ok(_) => self.note_events(),
            // An event can have been taken before the read failed. It is
            // counted and comes with the next ones. Until then nothing is
            // sent.
            Err(error) => {
                self.in_doubt = true;
                return Err(error.into());
            }
        }
        // A request that failed says as much as an event: the device was
        // out of reach, and no event has to follow when another one
        // answers.
        if self.device.take_out_of_reach() {
            self.in_doubt = true;
        }
        if !self.in_doubt {
            return Ok(());
        }
        self.device.forget_features();
        self.firmware = None;
        if self.reported_name.is_some() {
            let reported = reported_name(&mut self.device)?;
            if reported.is_none() || reported != self.reported_name {
                self.gone = true;
                self.before = None;
                self.key_colors_shown = false;
                self.forget_lighting();
                return Err(ControlError::DeviceChanged);
            }
        }
        self.in_doubt = false;
        Ok(())
    }

    /// Sends everything the device was asked to show once more. If that
    /// fails or stays unfinished, all of it stays to be shown again.
    fn show_again(&mut self) -> Result<(), ControlError> {
        let wanted = self.lighting.clone();
        // What the keys showed before says nothing about now.
        self.key_colors_shown = false;
        let complete = self.replay(&wanted, false);
        if self.gone {
            return complete.map(|_| ());
        }
        match complete {
            Ok(true) => self.incomplete = false,
            Ok(false) | Err(_) => {
                // The device may show any part of it, or none.
                self.unsure.extend(wanted.effects.keys().copied());
                self.key_colors_unsure |= !wanted.key_colors.is_empty();
                self.lighting = wanted;
                self.incomplete = true;
            }
        }
        complete.map(|_| ())
    }

    /// Returns whether all of `wanted` is shown. It is not if the host had
    /// to take control once more after the first request: the device took
    /// the lighting back in between, and what was sent before is gone.
    ///
    /// With `from_dark`, the key colors of `wanted` take the place of the
    /// ones the keys show.
    fn replay(&mut self, wanted: &Lighting, from_dark: bool) -> Result<bool, ControlError> {
        let mut complete = true;
        let mut first = true;
        for (cluster, effect) in &wanted.effects {
            // Keys with colors are made dark together with those.
            if !wanted.key_colors.is_empty() && is_primary(&self.capabilities.clusters, *cluster) {
                continue;
            }
            let shown = self.show_effect(*cluster, *effect)?;
            complete &= first || !shown.took_control;
            first = false;
        }
        if !wanted.key_colors.is_empty() {
            let colors: Vec<(u8, Rgb)> = wanted
                .key_colors
                .iter()
                .map(|(zone, color)| (*zone, *color))
                .collect();
            let shown = self.put_key_colors(&colors, from_dark)?;
            complete &= first || !shown.took_control;
        }
        Ok(complete)
    }

    /// Stops keeping what was shown, and looking for the device to take
    /// it back.
    fn forget_lighting(&mut self) {
        self.lighting = Lighting::default();
        self.unsure.clear();
        self.key_colors_unsure = false;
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
        if self.before.is_some() {
            // Not to another device that answers by now.
            self.verify()?;
            Self::restore(&mut self.device, &mut self.before)?;
        }
        self.forget_lighting();
        Ok(())
    }

    /// Hands the lighting back for the last time, and tries once more if
    /// that fails. Returns the error of the first try if both fail.
    ///
    /// Nothing is sent after this, also not when the session is dropped,
    /// so that [`Session::is_gone`] says afterwards all there is to learn
    /// about the device. The session is of no use from then on, which is
    /// why only its owner in this crate and its drop close it.
    pub(crate) fn close(&mut self) -> Result<(), ControlError> {
        if self.closed {
            return Ok(());
        }
        let handed_back = match self.hand_back() {
            // Not if another device answers: there is nothing to try then.
            Err(first) if !self.gone => self.hand_back().map_err(|_| first),
            done => done,
        };
        self.closed = true;
        handed_back
    }

    /// Makes sure that the device shows what it is sent next: the host in
    /// control, and the lighting in its active power state. Returns whether
    /// that took a change.
    ///
    /// After such a change nothing shown before counts, and that holds
    /// from the moment of the change: also if what follows it fails, what
    /// was kept to be shown again is from before and is given up.
    fn claim(&mut self) -> Result<bool, ControlError> {
        Self::notice_lost_control(&mut self.device, &mut self.before)?;
        let took_control = self.before.is_none();
        if took_control {
            let saved = effects::control(&mut self.device)?;
            // The request that follows can put the host in control also if
            // its reply is lost and the way back fails as well.
            self.start_over();
            self.take_control(saved)?;
        }
        let woke = self.capabilities.power && effects::ensure_active(&mut self.device)?;
        if woke {
            self.start_over();
        }
        Ok(took_control || woke)
    }

    /// Gives up what was kept to be shown again, and with it what was left
    /// unfinished: the device shows none of it any more.
    fn start_over(&mut self) {
        self.key_colors_shown = false;
        self.lighting = Lighting::default();
        self.unsure.clear();
        self.key_colors_unsure = false;
        self.incomplete = false;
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

    /// Puts the host in control of a device whose control state was `saved`.
    ///
    /// The state is saved before the request is sent. If the reply to the
    /// request is lost, the device can be under host control all the same,
    /// and the saved state is what lets a later handback put that right.
    /// It is written back at once, and it stays saved if that fails too.
    ///
    /// The request can have failed because the device is out of reach, and
    /// another one can answer by now. The way back is therefore a write
    /// like any other: the device is made sure of first. If that cannot be
    /// done, the state stays saved, and if another device answers, the
    /// error is [`ControlError::DeviceChanged`] and nothing is written.
    fn take_control(&mut self, saved: Control) -> Result<(), ControlError> {
        self.before = Some(saved);
        let Err(taking) = effects::set_control(&mut self.device, Control::HOST) else {
            return Ok(());
        };
        let restoring = match self.verify() {
            Ok(()) => Self::restore(&mut self.device, &mut self.before),
            Err(ControlError::Lighting(unsure)) => Err(unsure),
            Err(other) => return Err(other),
        };
        Err(match restoring {
            Ok(()) => taking,
            Err(restoring) => LightingError::ControlNotRestored {
                taking: Box::new(taking),
                restoring: Box::new(restoring),
            },
        }
        .into())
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
        // Nothing can be reported from here. `close` is the way to learn
        // how handing back went.
        let _ = self.close();
    }
}

/// Whether the cluster with the index `index` is the one of the keys.
fn is_primary(clusters: &[Cluster], index: u8) -> bool {
    clusters
        .iter()
        .any(|cluster| cluster.index() == index && cluster.location() == Location::Primary)
}

/// Whether a request to show something left the device as it was: it
/// answered with a refusal, or the request was not sent. After any other
/// failure the device may show it all the same.
fn was_refused(shown: &Result<(), LightingError>) -> bool {
    matches!(
        shown,
        Err(LightingError::Device(
            DeviceError::Hidpp20(_) | DeviceError::Hidpp10(_) | DeviceError::TooManyReports
        ))
    )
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

    /// A reply after one request stayed without a reply: the next
    /// software ID is used from then on.
    fn later(feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
        Frame::request(
            ReportKind::Long,
            DEVICE_INDEX,
            feature_index,
            function,
            SOFTWARE_ID + 1,
            params,
        )
        .unwrap()
        .to_bytes()
    }

    /// Replies to the look at the device that follows a request without a
    /// reply: it answers, and it has the name it had.
    fn queue_same_device_later(transport: &mut MockTransport) {
        transport.queue_report(later(0, 1, &[4, 2, 1]));
        transport.queue_report(later(0, 0, &[NAME, 0, 0]));
        transport.queue_report(later(NAME, 0, &[2]));
        transport.queue_report(later(NAME, 1, b"Kb"));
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

    const DEVICE_HAS_IT: [u8; 3] = [0x00, 0x00, 0x00];
    const HOST_HAS_IT: [u8; 3] = [0x00, 0x03, 0x04];
    const TAKEN: [u8; 3] = [0x01, 0x03, 0x04];

    /// Replies to the first effect of a session on a device with a power
    /// state: control is taken, the lighting is active.
    fn queue_first_effect(transport: &mut MockTransport) {
        queue_take(transport);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
    }

    /// Replies to the question for the name after the features were
    /// forgotten.
    fn queue_name(transport: &mut MockTransport, name: &[u8]) {
        transport.queue_report(lookup(NAME));
        transport.queue_report(long(NAME, 0, &[2]));
        transport.queue_report(long(NAME, 1, name));
    }

    /// An event waits, and the session looks at the device because of it.
    fn queue_event_and_look(transport: &mut MockTransport, control: [u8; 3]) {
        transport.queue_waiting_report(event());
        queue_look(transport, control);
    }

    /// Replies to a look at the device: the name, then who is in control.
    fn queue_look(transport: &mut MockTransport, control: [u8; 3]) {
        queue_name(transport, b"Kb");
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, CONTROL, &control));
    }

    /// Replies to an effect on a device that has the lighting back:
    /// control is taken as for the first one.
    fn queue_effect_again(transport: &mut MockTransport) {
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &TAKEN));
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
        let take = long(EFFECTS, CONTROL, &TAKEN);

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // Events wait, and the device has the lighting back.
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        queue_effect_again(&mut transport);
        // Two seconds later the session looks again without an event. The
        // device took the lighting back once more.
        queue_look(&mut transport, DEVICE_HAS_IT);
        queue_effect_again(&mut transport);

        let mut session = open(&mut transport);
        let start = Instant::now();
        assert!(!session.wants_attention());
        session.show_effect(0, RED).unwrap();
        assert!(session.wants_attention());

        assert_eq!(attend_at(&mut session, start, 400), Ok(true));
        let count = asked(&session);
        assert_eq!(attend_at(&mut session, start, 401), Ok(false));
        assert_eq!(asked(&session), count);
        assert_eq!(attend_at(&mut session, start, 402), Ok(true));
        // After that, nothing is asked without an event.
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
        queue_event_and_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        // The same a second later is not even asked. Two seconds after
        // the look, the event counts.
        queue_event_and_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let count = asked(&session);
        let start = Instant::now();

        assert_eq!(attend_at(&mut session, start, 0), Ok(false));
        assert_eq!(asked(&session), count + 6);
        assert_eq!(attend_at(&mut session, start, 1), Ok(false));
        assert_eq!(asked(&session), count + 6);
        assert_eq!(attend_at(&mut session, start, 2), Ok(false));
        assert_eq!(asked(&session), count + 12);
        std::mem::forget(session);

        assert_eq!(
            writes(&transport),
            vec![long(EFFECTS, CONTROL, &TAKEN), static_red()]
        );
    }

    #[test]
    fn device_of_the_same_name_is_asked_at_the_indexes_it_has_now() {
        const NAME_NOW: u8 = 0x22;
        const EFFECTS_NOW: u8 = 0x21;

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        transport.queue_waiting_report(event());
        transport.queue_report(lookup(NAME_NOW));
        transport.queue_report(long(NAME_NOW, 0, &[2]));
        transport.queue_report(long(NAME_NOW, 1, b"Kb"));
        transport.queue_report(lookup(EFFECTS_NOW));
        transport.queue_report(long(EFFECTS_NOW, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS_NOW, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS_NOW, CONTROL, &TAKEN));
        transport.queue_report(long(EFFECTS_NOW, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS_NOW, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let count = asked(&session);
        assert_eq!(session.attend(Instant::now), Ok(true));
        std::mem::forget(session);

        let indexes: Vec<u8> = transport.written()[count..]
            .iter()
            .map(|request| request[2])
            .collect();
        assert_eq!(
            indexes,
            [
                0x00,
                NAME_NOW,
                NAME_NOW,
                0x00,
                EFFECTS_NOW,
                EFFECTS_NOW,
                EFFECTS_NOW,
                EFFECTS_NOW,
                EFFECTS_NOW
            ]
        );
    }

    #[test]
    fn lighting_that_is_no_longer_active_is_shown_again() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // The host is in control, but the lighting is not active.
        queue_event_and_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x02]));
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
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
                long(EFFECTS, CONTROL, &TAKEN),
                static_red(),
                long(EFFECTS, POWER, &[0x01, 0x01]),
                static_red(),
            ]
        );
    }

    const KEY_RED: [u8; 4] = [1, 0xFF, 0, 0];
    const KEY_BLUE: [u8; 4] = [2, 0, 0, 0xFF];

    fn dark() -> Vec<u8> {
        long(
            EFFECTS,
            SET_EFFECT,
            &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01],
        )
    }

    /// Replies to the first key colors of a session on a device without a
    /// power state: control, dark keys, one request of colors, the frame.
    fn queue_first_key_colors(transport: &mut MockTransport) {
        queue_take(transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
    }

    #[test]
    fn key_colors_are_shown_again_with_every_key_they_were_given() {
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);
        let take = long(EFFECTS, CONTROL, &TAKEN);
        let end = long(KEYS, 7, &[0; 5]);

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        // Red on one key, then blue on another.
        queue_first_key_colors(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        // The device is back and has the lighting. The keys are made dark
        // once, before the colors.
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(lookup(KEYS));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        session.show_key_colors(&[(2, blue)]).unwrap();
        assert_eq!(session.attend(Instant::now), Ok(true));
        assert!(!session.incomplete);
        std::mem::forget(session);

        let both = [KEY_RED.as_slice(), &KEY_BLUE.repeat(3)].concat();
        assert_eq!(
            writes(&transport),
            vec![
                take.clone(),
                dark(),
                long(KEYS, 1, &KEY_RED.repeat(4)),
                end.clone(),
                long(KEYS, 1, &KEY_BLUE.repeat(4)),
                end.clone(),
                take,
                dark(),
                long(KEYS, 1, &both),
                end,
            ]
        );
    }

    #[test]
    fn kept_lighting_with_key_colors_is_shown_and_kept_again() {
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);
        let black = Effect::Static { color: Rgb::BLACK };
        let wanted = Lighting::new(
            BTreeMap::from([(0, black)]),
            BTreeMap::from([(1, red), (2, blue)]),
        );

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_first_key_colors(&mut transport);

        let mut session = open(&mut transport);
        assert!(session.lighting().is_empty());
        assert_eq!(session.show_lighting(&wanted), Ok(true));
        assert_eq!(session.lighting(), &wanted);
        assert!(session.wants_attention());
        std::mem::forget(session);

        let both = [KEY_RED.as_slice(), &KEY_BLUE.repeat(3)].concat();
        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &TAKEN),
                dark(),
                long(KEYS, 1, &both),
                long(KEYS, 7, &[0; 5]),
            ]
        );
    }

    #[test]
    fn key_colors_of_kept_lighting_take_the_place_of_the_ones_shown() {
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);
        let wanted = Lighting::new(BTreeMap::new(), BTreeMap::from([(2, blue)]));

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_first_key_colors(&mut transport);
        // The host is still in control. The keys are made dark again.
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        assert_eq!(session.show_lighting(&wanted), Ok(true));
        // The key that was red is no longer among the ones with a color.
        assert_eq!(session.lighting().key_colors(), wanted.key_colors());
        std::mem::forget(session);

        let end = long(KEYS, 7, &[0; 5]);
        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &TAKEN),
                dark(),
                long(KEYS, 1, &KEY_RED.repeat(4)),
                end.clone(),
                dark(),
                long(KEYS, 1, &KEY_BLUE.repeat(4)),
                end,
            ]
        );
    }

    #[test]
    fn kept_lighting_that_does_not_fit_the_device_is_not_shown_in_part() {
        let red = Rgb::new(0xFF, 0, 0);
        let fits = BTreeMap::from([(0, RED)]);
        let colors = |zone: u8| BTreeMap::from([(zone, red)]);

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        let mut session = open(&mut transport);
        let count = asked(&session);

        // A cluster, an effect and a zone the device does not have, each
        // next to something that it has.
        let cluster = Lighting::new(BTreeMap::from([(0, RED), (5, RED)]), BTreeMap::new());
        assert_eq!(
            session.show_lighting(&cluster),
            Err(ControlError::UnknownCluster(5))
        );
        let breathe = Effect::Breathe {
            color: red,
            period_ms: 5_000,
        };
        let effect = Lighting::new(BTreeMap::from([(0, breathe)]), colors(1));
        assert!(matches!(
            session.show_lighting(&effect),
            Err(ControlError::Lighting(_))
        ));
        let period = Lighting::new(
            BTreeMap::from([(0, Effect::Cycle { period_ms: 1 })]),
            BTreeMap::new(),
        );
        assert!(matches!(
            session.show_lighting(&period),
            Err(ControlError::Lighting(_))
        ));
        let zone = Lighting::new(fits.clone(), colors(9));
        assert_eq!(
            session.show_lighting(&zone),
            Err(LightingError::UnknownZone(9).into())
        );
        assert_eq!(session.show_lighting(&Lighting::default()), Ok(true));

        assert_eq!(asked(&session), count);
        assert!(session.lighting().is_empty());
        std::mem::forget(session);

        // And key colors on a device that has none.
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        let mut session = open(&mut transport);
        let count = asked(&session);
        assert_eq!(
            session.show_lighting(&Lighting::new(fits, colors(1))),
            Err(ControlError::NoKeyColors)
        );
        assert_eq!(asked(&session), count);
        std::mem::forget(session);
    }

    #[test]
    fn key_colors_that_were_made_dark_are_not_shown_again() {
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_first_key_colors(&mut transport);
        // An effect on the keys whose reply is lost: what the keys show is
        // not known.
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_read_error(TransportError::Io("lost".to_owned()));
        // Blue on another key. After the request without a reply the name
        // is compared, and the keys are made dark first.
        transport.queue_report(later(0, 1, &[4, 2, 1]));
        transport.queue_report(later(0, 0, &[NAME, 0, 0]));
        transport.queue_report(later(NAME, 0, &[2]));
        transport.queue_report(later(NAME, 1, b"Kb"));
        transport.queue_report(later(0, 0, &[EFFECTS, 0, 0]));
        transport.queue_report(later(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(later(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(later(0, 0, &[KEYS, 0, 0]));
        transport.queue_report(later(KEYS, 1, &[]));
        transport.queue_report(later(KEYS, 7, &[]));

        let only =
            |zone: u8, color: Rgb| Lighting::new(BTreeMap::new(), BTreeMap::from([(zone, color)]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        assert!(session.shows(&only(1, red)));
        assert!(session.show_effect(0, RED).is_err());
        // Red is kept, to be shown again, and it does not count as shown.
        assert_eq!(session.lighting(), &{
            let dark = Effect::Static { color: Rgb::BLACK };
            Lighting::new(BTreeMap::from([(0, dark)]), BTreeMap::from([(1, red)]))
        });
        assert!(!session.shows(&only(1, red)));
        session.show_key_colors(&[(2, blue)]).unwrap();
        assert!(session.shows(&only(2, blue)));

        // Red is gone from the keys, and from what is shown again.
        let kept: Vec<(u8, Rgb)> = session
            .lighting
            .key_colors
            .iter()
            .map(|(zone, color)| (*zone, *color))
            .collect();
        assert_eq!(kept, [(2, blue)]);
        assert_eq!(
            session.lighting.effects.get(&0),
            Some(&Effect::Static { color: Rgb::BLACK })
        );
        std::mem::forget(session);
    }

    #[test]
    fn dark_keys_without_colors_are_shown_again_as_dark() {
        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(lookup(KEYS));
        transport.queue_report(long(KEYS, 7, &[]));
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[]).unwrap();
        assert!(session.wants_attention());
        assert_eq!(session.attend(Instant::now), Ok(true));
        std::mem::forget(session);

        let take = long(EFFECTS, CONTROL, &TAKEN);
        assert_eq!(
            writes(&transport),
            vec![take.clone(), dark(), long(KEYS, 7, &[0; 5]), take, dark()]
        );
    }

    /// A device with one cluster for the keys and one for the logo, with a
    /// power state of its lighting and without key colors.
    fn queue_open_with_logo(transport: &mut MockTransport) {
        queue_open_with_logo_up_to_keys(transport);
        transport.queue_report(lookup(0)); // no key colors
    }

    /// The replies of that device up to the question for key colors.
    fn queue_open_with_logo_up_to_keys(transport: &mut MockTransport) {
        transport.queue_report(lookup(NAME));
        transport.queue_report(long(NAME, 0, &[2]));
        transport.queue_report(long(NAME, 1, b"Kb"));
        transport.queue_report(lookup(BRIGHTNESS));
        transport.queue_report(long(BRIGHTNESS, 0, &[0x00, 0x64, 0x05, 0x03, 0x00, 0x00]));
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, 0, &[0xFF, 0x00, 0x02]));
        for (cluster, location) in [(0, 0x01), (1, 0x02)] {
            transport.queue_report(long(EFFECTS, 0, &[cluster, 0x00, 0x00, location, 0x02]));
            transport.queue_report(long(EFFECTS, 0, &[cluster, 0x00, 0x00, 0x00]));
            transport.queue_report(long(EFFECTS, 0, &[cluster, 0x01, 0x00, 0x01]));
        }
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
    }

    /// The same device, with the zones 1 to 7 for key colors.
    fn queue_open_with_logo_and_keys(transport: &mut MockTransport) {
        queue_open_with_logo_up_to_keys(transport);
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

    /// Replies for opening a keyboard named "Kb" whose keys have the
    /// effects off and cycle, and so none that makes them dark below key
    /// colors. It has the zones 1 to 7 and no power state.
    fn queue_open_with_keys_without_static(transport: &mut MockTransport) {
        transport.queue_report(lookup(NAME));
        transport.queue_report(long(NAME, 0, &[2]));
        transport.queue_report(long(NAME, 1, b"Kb"));
        transport.queue_report(lookup(BRIGHTNESS));
        transport.queue_report(long(BRIGHTNESS, 0, &[0x00, 0x64, 0x05, 0x03, 0x00, 0x00]));
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(long(EFFECTS, 0, &[0xFF, 0x00, 0x01]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x00, 0x00, 0x01, 0x02]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x00, 0x00, 0x00]));
        transport.queue_report(long(EFFECTS, 0, &[0x00, 0x01, 0x00, 0x03]));
        transport.queue_report(no_power());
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

    #[test]
    fn lighting_is_not_shown_in_full_over_key_colors_that_cannot_be_made_dark() {
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);
        let wanted = Lighting::new(BTreeMap::new(), BTreeMap::from([(2, blue)]));

        let mut transport = MockTransport::new();
        queue_open_with_keys_without_static(&mut transport);
        // Red on one key: control, the colors and the frame. No effect
        // comes before them.
        queue_take(&mut transport);
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        // Blue on another key, as lighting of its own.
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        // Every request was confirmed, and the first key is still red.
        assert_eq!(session.show_lighting(&wanted), Ok(false));
        assert!(!session.shows(&wanted));
        assert_eq!(
            session.lighting().key_colors(),
            &BTreeMap::from([(1, red), (2, blue)])
        );
        std::mem::forget(session);
    }

    #[test]
    fn key_colors_stay_when_kept_lighting_has_nothing_for_the_keys() {
        let red = Rgb::new(0xFF, 0, 0);
        let logo_alone = Lighting::new(BTreeMap::from([(1, RED)]), BTreeMap::new());

        let mut transport = MockTransport::new();
        queue_open_with_logo_and_keys(&mut transport);
        // Red on one key.
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        // The effect on the logo.
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        assert_eq!(session.show_lighting(&logo_alone), Ok(true));
        // The keys are not named, so nothing is sent for them.
        assert!(session.key_colors_shown);
        assert_eq!(session.lighting().key_colors(), &BTreeMap::from([(1, red)]));
        assert_eq!(session.lighting().effects().get(&1), Some(&RED));
        std::mem::forget(session);
        let sent = writes(&transport);
        assert_eq!(sent.last(), Some(&static_red_on(1)));
        assert_eq!(sent.iter().filter(|request| **request == dark()).count(), 1);
        assert_eq!(sent.len(), 5);
    }

    #[test]
    fn key_colors_stay_when_kept_lighting_fails_before_their_turn() {
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);
        let wanted = Lighting::new(BTreeMap::from([(1, RED)]), BTreeMap::from([(2, blue)]));

        let mut transport = MockTransport::new();
        queue_open_with_logo_and_keys(&mut transport);
        // Red on one key.
        queue_take(&mut transport);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));
        // The effect on the logo is refused by the device.
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(busy(EFFECTS, SET_EFFECT));
        // Blue on another key, on top of what the keys show.
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        assert!(session.show_lighting(&wanted).is_err());
        // The keys were not reached, and they still show their colors.
        assert!(session.key_colors_shown);
        assert_eq!(session.lighting().key_colors(), &BTreeMap::from([(1, red)]));
        session.show_key_colors(&[(2, blue)]).unwrap();
        assert_eq!(
            session.lighting().key_colors(),
            &BTreeMap::from([(1, red), (2, blue)])
        );
        std::mem::forget(session);

        // The keys were made dark once, before the first color.
        let darkened = writes(&transport)
            .iter()
            .filter(|request| **request == dark())
            .count();
        assert_eq!(darkened, 1);
    }

    fn static_red_on(cluster: u8) -> Vec<u8> {
        long(
            EFFECTS,
            SET_EFFECT,
            &[cluster, 1, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01],
        )
    }

    #[test]
    fn kept_lighting_is_shown_on_every_cluster_it_names() {
        let wanted = Lighting::new(BTreeMap::from([(0, RED), (1, RED)]), BTreeMap::new());

        let mut transport = MockTransport::new();
        queue_open_with_logo(&mut transport);
        queue_first_effect(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        assert_eq!(session.show_lighting(&wanted), Ok(true));
        assert_eq!(session.lighting(), &wanted);
        assert_eq!(session.reported_name(), Some("Kb"));
        std::mem::forget(session);

        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &TAKEN),
                static_red_on(0),
                static_red_on(1),
            ]
        );
    }

    #[test]
    fn device_shows_lighting_that_names_a_part_of_what_it_shows() {
        let blue = Effect::Static {
            color: Rgb::new(0, 0, 0xFF),
        };
        let wanted = Lighting::new(BTreeMap::from([(0, RED), (1, RED)]), BTreeMap::new());

        let mut transport = MockTransport::new();
        queue_open_with_logo(&mut transport);
        queue_first_effect(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        // A device that shows its own lighting shows nothing of the host.
        assert!(!session.shows(&wanted));
        assert_eq!(session.show_lighting(&wanted), Ok(true));
        let before = asked(&session);

        assert!(session.shows(&wanted));
        for cluster in [0, 1] {
            let alone = Lighting::new(BTreeMap::from([(cluster, RED)]), BTreeMap::new());
            assert!(session.shows(&alone));
            let other = Lighting::new(BTreeMap::from([(cluster, blue)]), BTreeMap::new());
            assert!(!session.shows(&other));
        }
        let unknown = Lighting::new(BTreeMap::from([(0, RED), (2, RED)]), BTreeMap::new());
        assert!(!session.shows(&unknown));
        assert!(!session.shows(&Lighting::default()));
        // Nothing was asked of the device for that.
        assert_eq!(asked(&session), before);
        std::mem::forget(session);
    }

    #[test]
    fn key_colors_are_part_of_what_the_keys_show() {
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);
        let black = Effect::Static { color: Rgb::BLACK };
        let colors = BTreeMap::from([(1, red), (2, blue)]);
        let wanted = Lighting::new(BTreeMap::from([(0, black)]), colors.clone());

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_first_key_colors(&mut transport);

        let mut session = open(&mut transport);
        assert_eq!(session.show_lighting(&wanted), Ok(true));

        assert!(session.shows(&wanted));
        assert!(session.shows(&Lighting::new(BTreeMap::new(), colors)));
        // One color less is other lighting, and so are dark keys.
        let fewer = Lighting::new(BTreeMap::new(), BTreeMap::from([(1, red)]));
        assert!(!session.shows(&fewer));
        let dark_keys = Lighting::new(BTreeMap::from([(0, black)]), BTreeMap::new());
        assert!(!session.shows(&dark_keys));
        std::mem::forget(session);
    }

    #[test]
    fn effect_that_wanted_lighting_has_below_key_colors_does_not_count() {
        let red = Rgb::new(0xFF, 0, 0);
        let black = Effect::Static { color: Rgb::BLACK };
        let colors = BTreeMap::from([(1, red)]);
        // A file can hold an effect for the keys next to colors for them.
        let wanted = Lighting::new(BTreeMap::from([(0, RED)]), colors.clone());

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_first_key_colors(&mut transport);

        let mut session = open(&mut transport);
        assert_eq!(session.show_lighting(&wanted), Ok(true));
        // The keys are dark below their colors, and not red.
        assert_eq!(
            session.lighting(),
            &Lighting::new(BTreeMap::from([(0, black)]), colors.clone())
        );
        assert!(session.shows(&wanted));
        // An effect that the device does not have is another matter:
        // lighting with it cannot be shown at all.
        let breathe = Effect::Breathe {
            color: red,
            period_ms: 1000,
        };
        let lacking = Lighting::new(BTreeMap::from([(0, breathe)]), colors);
        assert!(session.show_lighting(&lacking).is_err());
        assert!(!session.shows(&lacking));
        std::mem::forget(session);
    }

    #[test]
    fn effect_does_not_count_as_shown_after_a_request_for_another_one_failed() {
        let blue = Effect::Static {
            color: Rgb::new(0, 0, 0xFF),
        };
        let on = |cluster: u8| Lighting::new(BTreeMap::from([(cluster, RED)]), BTreeMap::new());
        let on_both = Lighting::new(BTreeMap::from([(0, RED), (1, RED)]), BTreeMap::new());

        let mut transport = MockTransport::new();
        queue_open_with_logo(&mut transport);
        queue_first_effect(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        // Blue on the logo, and the reply is lost.
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_read_error(TransportError::Io("lost".to_owned()));
        // Red on the logo once more.
        queue_same_device_later(&mut transport);
        transport.queue_report(later(0, 0, &[EFFECTS, 0, 0]));
        transport.queue_report(later(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(later(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(later(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        assert_eq!(session.show_lighting(&on_both), Ok(true));
        assert!(session.shows(&on_both));

        assert!(session.show_effect(1, blue).is_err());
        // Red is what is kept for the logo, and the logo may be blue.
        assert_eq!(session.lighting(), &on_both);
        assert!(!session.shows(&on(1)));
        assert!(!session.shows(&on_both));
        assert!(session.shows(&on(0)));

        session.show_effect(1, RED).unwrap();
        assert!(session.shows(&on_both));
        std::mem::forget(session);
    }

    #[test]
    fn key_colors_do_not_count_as_shown_after_more_of_them_failed() {
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);
        let first = Lighting::new(BTreeMap::new(), BTreeMap::from([(1, red)]));

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_first_key_colors(&mut transport);
        // Blue on another key, and the reply is lost.
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_read_error(TransportError::Io("lost".to_owned()));
        // The first color once more, on keys that are made dark for it.
        queue_same_device_later(&mut transport);
        transport.queue_report(later(0, 0, &[EFFECTS, 0, 0]));
        transport.queue_report(later(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(later(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(later(0, 0, &[KEYS, 0, 0]));
        transport.queue_report(later(KEYS, 1, &[]));
        transport.queue_report(later(KEYS, 7, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        assert!(session.shows(&first));

        assert!(session.show_key_colors(&[(2, blue)]).is_err());
        // Blue may be on its key, or come with the next colors.
        assert!(!session.shows(&first));

        assert_eq!(session.show_lighting(&first), Ok(true));
        assert!(session.shows(&first));
        std::mem::forget(session);
    }

    #[test]
    fn commands_finish_lighting_that_was_not_shown_again_in_full() {
        let on = |cluster: u8| Lighting::new(BTreeMap::from([(cluster, RED)]), BTreeMap::new());
        let on_both = Lighting::new(BTreeMap::from([(0, RED), (1, RED)]), BTreeMap::new());
        let still_shown = |transport: &mut MockTransport| {
            transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
            transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
            transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        };

        let mut transport = MockTransport::new();
        queue_open_with_logo(&mut transport);
        queue_first_effect(&mut transport);
        still_shown(&mut transport);
        // The device is back and has the lighting, and it has it once
        // more before the logo gets its effect again.
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        queue_effect_again(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        queue_effect_again(&mut transport);
        // Both effects by command, with the host in control.
        still_shown(&mut transport);
        still_shown(&mut transport);
        // The next look: the host is in control and the lighting active.
        queue_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));

        let mut session = open(&mut transport);
        assert_eq!(session.show_lighting(&on_both), Ok(true));
        let start = Instant::now();
        assert_eq!(attend_at(&mut session, start, 0), Ok(true));
        assert!(session.incomplete);
        assert!(!session.shows(&on(0)));
        assert!(!session.shows(&on(1)));

        session.show_effect(0, RED).unwrap();
        // The keys are confirmed, and the logo still waits.
        assert!(session.incomplete);
        assert!(session.shows(&on(0)));
        assert!(!session.shows(&on_both));

        session.show_effect(1, RED).unwrap();
        assert!(!session.incomplete);
        assert!(session.shows(&on_both));
        // Nothing is left to send at the look that follows.
        assert_eq!(attend_at(&mut session, start, 2), Ok(false));
        std::mem::forget(session);
    }

    #[test]
    fn kept_lighting_the_device_took_back_in_between_counts_as_shown_in_part() {
        let wanted = Lighting::new(BTreeMap::from([(0, RED), (1, RED)]), BTreeMap::new());

        let mut transport = MockTransport::new();
        queue_open_with_logo(&mut transport);
        queue_first_effect(&mut transport);
        // The device has the lighting again before the second effect.
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        assert_eq!(session.show_lighting(&wanted), Ok(false));
        // Only the second effect is on the device.
        assert_eq!(
            session.lighting(),
            &Lighting::new(BTreeMap::from([(1, RED)]), BTreeMap::new())
        );
        std::mem::forget(session);
    }

    #[test]
    fn lighting_the_device_took_back_while_it_was_shown_again_is_sent_once_more() {
        let take = long(EFFECTS, CONTROL, &TAKEN);
        let still_shown = |transport: &mut MockTransport| {
            transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
            transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
            transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        };

        let mut transport = MockTransport::new();
        queue_open_with_logo(&mut transport);
        queue_first_effect(&mut transport);
        still_shown(&mut transport);
        // The device is back. The keys get their effect, and before the
        // logo gets its own the device has the lighting once more.
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        queue_effect_again(&mut transport);
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        queue_effect_again(&mut transport);
        // At the next look the host is in control and the lighting is
        // active. Both effects are sent again all the same.
        queue_look(&mut transport, HOST_HAS_IT);
        still_shown(&mut transport);
        still_shown(&mut transport);

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        session.show_effect(1, RED).unwrap();
        let start = Instant::now();

        assert_eq!(attend_at(&mut session, start, 0), Ok(true));
        assert!(session.incomplete);
        assert_eq!(attend_at(&mut session, start, 2), Ok(true));
        assert!(!session.incomplete);
        let count = asked(&session);
        assert_eq!(attend_at(&mut session, start, 4), Ok(false));
        assert_eq!(asked(&session), count);
        std::mem::forget(session);

        assert_eq!(
            writes(&transport),
            vec![
                take.clone(),
                static_red_on(0),
                static_red_on(1),
                take.clone(),
                static_red_on(0),
                take,
                static_red_on(1),
                static_red_on(0),
                static_red_on(1),
            ]
        );
    }

    #[test]
    fn key_colors_shown_again_do_not_count_on_keys_that_were_dark_before() {
        let red = Rgb::new(0xFF, 0, 0);
        let take = long(EFFECTS, CONTROL, &TAKEN);
        let frame = [long(KEYS, 1, &KEY_RED.repeat(4)), long(KEYS, 7, &[0; 5])];

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_first_key_colors(&mut transport);
        // The device is back. Control is taken, and the request that
        // makes the keys dark gets no usable answer.
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(busy(EFFECTS, SET_EFFECT));
        // At the next look the host is in control. The keys are made dark
        // before they get their colors.
        queue_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        transport.queue_report(lookup(KEYS));
        transport.queue_report(long(KEYS, 1, &[]));
        transport.queue_report(long(KEYS, 7, &[]));

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        let start = Instant::now();

        assert!(attend_at(&mut session, start, 0).is_err());
        assert_eq!(attend_at(&mut session, start, 2), Ok(true));
        assert!(!session.incomplete);
        std::mem::forget(session);

        let mut expected = vec![take.clone(), dark()];
        expected.extend(frame.clone());
        expected.extend([take, dark(), dark()]);
        expected.extend(frame);
        assert_eq!(writes(&transport), expected);
    }

    #[test]
    fn another_device_gets_neither_the_lighting_nor_the_handback() {
        // A device with another name, and one without a name. Both have
        // the name at another index than the first device.
        let other: [&dyn Fn(&mut MockTransport); 2] = [
            &|transport| {
                transport.queue_report(lookup(0x22));
                transport.queue_report(long(0x22, 0, &[2]));
                transport.queue_report(long(0x22, 1, b"Xy"));
            },
            &|transport| transport.queue_report(lookup(0)),
        ];
        for queue_other_name in other {
            let mut transport = MockTransport::new();
            queue_open_with_power(&mut transport);
            queue_first_effect(&mut transport);
            transport.queue_waiting_report(event());
            queue_other_name(&mut transport);
            // An event later on is not taken.
            transport.queue_waiting_report(event());

            let mut session = open(&mut transport);
            session.show_effect(0, RED).unwrap();
            let before = asked(&session);
            let start = Instant::now();
            assert_eq!(
                attend_at(&mut session, start, 0),
                Err(ControlError::DeviceChanged)
            );
            assert!(session.is_gone());
            assert!(!session.wants_attention());

            // Nothing was asked but the name, and nothing is asked or
            // written from now on, also not when the session is closed.
            let count = asked(&session);
            assert!(count <= before + 3);
            assert!(
                session.device.transport().written()[before..]
                    .iter()
                    .all(|request| matches!(request[2], 0x00 | 0x22))
            );
            assert_eq!(attend_at(&mut session, start, 2), Ok(false));
            assert_eq!(attend_at(&mut session, start, 60), Ok(false));
            assert_eq!(
                session.show_effect(0, RED),
                Err(ControlError::DeviceChanged)
            );
            assert_eq!(session.show_key_colors(&[]), Err(ControlError::NoKeyColors));
            assert_eq!(session.set_brightness(50), Err(ControlError::DeviceChanged));
            assert_eq!(session.state(), Err(ControlError::DeviceChanged));
            assert_eq!(session.hand_back(), Ok(()));
            drop(session);

            assert_eq!(transport.written().len(), count);
            assert_eq!(
                writes(&transport),
                vec![long(EFFECTS, CONTROL, &TAKEN), static_red()]
            );
        }
    }

    #[test]
    fn command_after_an_event_compares_the_name_before_it_writes() {
        // The same device: the command goes on.
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        transport.queue_waiting_report(event());
        queue_name(&mut transport, b"Kb");
        transport.queue_report(lookup(EFFECTS));
        queue_first_effect(&mut transport);

        let mut session = open(&mut transport);
        assert_eq!(
            session.show_effect(0, RED),
            Ok(Shown { took_control: true })
        );
        std::mem::forget(session);

        // Another device: nothing is written, also not to hand back.
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        transport.queue_waiting_report(event());
        queue_name(&mut transport, b"Xy");

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert_eq!(session.hand_back(), Err(ControlError::DeviceChanged));
        assert!(session.is_gone());
        drop(session);

        assert_eq!(
            writes(&transport),
            vec![long(EFFECTS, CONTROL, &TAKEN), static_red()]
        );
    }

    #[test]
    fn close_tries_twice_and_leaves_nothing_for_the_drop() {
        let failed = TransportError::Io("failed".to_owned());

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // An event waits. The first try cannot read the name, and the
        // second one finds another device.
        transport.queue_waiting_report(event());
        transport.queue_read_error(failed.clone());
        transport.queue_report(later(0, 1, &[4, 2, 1]));
        transport.queue_report(later(0, 0, &[NAME, 0, 0]));
        transport.queue_report(later(NAME, 0, &[2]));
        transport.queue_report(later(NAME, 1, b"Xy"));
        // Replies that nobody asks for.
        transport.queue_report(later(0, 0, &[NAME, 0, 0]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert_eq!(
            session.close(),
            Err(ControlError::Lighting(LightingError::Device(
                DeviceError::Transport(failed)
            )))
        );
        assert!(session.is_gone());
        let count = asked(&session);
        assert_eq!(session.close(), Ok(()));
        drop(session);

        assert_eq!(transport.written().len(), count);
        assert_eq!(
            writes(&transport),
            vec![long(EFFECTS, CONTROL, &TAKEN), static_red()]
        );
    }

    #[test]
    fn close_that_could_not_hand_back_leaves_nothing_for_the_drop() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        transport.queue_report(busy(EFFECTS, CONTROL));
        transport.queue_report(busy(EFFECTS, CONTROL));
        // A reply that nobody asks for.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert!(session.close().is_err());
        assert!(!session.is_gone());
        drop(session);

        let handback = long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]);
        assert_eq!(
            writes(&transport),
            vec![
                long(EFFECTS, CONTROL, &TAKEN),
                static_red(),
                handback.clone(),
                handback
            ]
        );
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
        transport.queue_waiting_report(event());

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
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(BRIGHTNESS, 1, &[0x00, 0x32]));
        // An event that nobody takes.
        transport.queue_waiting_report(event());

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
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(busy(BRIGHTNESS, 1));
        // The next event shows the lighting again.
        transport.queue_waiting_report(event());
        queue_name(&mut transport, b"Kb");
        transport.queue_report(lookup(EFFECTS));
        queue_effect_again(&mut transport);

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert!(session.state().is_err());
        assert!(session.wants_attention());
        assert_eq!(session.attend(Instant::now), Ok(true));
        std::mem::forget(session);

        let take = long(EFFECTS, CONTROL, &TAKEN);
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
        transport.queue_waiting_read_error(TransportError::Io("gone".to_owned()));
        // Ten seconds later events are taken again.
        queue_event_and_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));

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
        assert_eq!(asked(&session), count + 6);
        std::mem::forget(session);
    }

    #[test]
    fn command_after_a_request_that_failed_compares_the_name() {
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
        transport.queue_report(unreachable);
        // Another device answers afterwards, and it sent no event.
        queue_name(&mut transport, b"Xy");

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert!(session.show_effect(0, RED).is_err());
        assert!(!session.is_gone());

        assert_eq!(session.set_brightness(50), Err(ControlError::DeviceChanged));
        assert!(session.is_gone());
        drop(session);

        assert_eq!(
            writes(&transport),
            vec![long(EFFECTS, CONTROL, &TAKEN), static_red()]
        );
    }

    #[test]
    fn command_after_events_could_not_be_read_compares_the_name() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // Events cannot be read, and none waits afterwards.
        transport.queue_waiting_read_error(TransportError::Io("gone".to_owned()));
        queue_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert!(session.attend(Instant::now).is_err());
        let count = asked(&session);

        session.show_effect(0, RED).unwrap();
        let features: Vec<u8> = session.device.transport().written()[count..]
            .iter()
            .map(|request| request[2])
            .collect();
        assert_eq!(
            features,
            [0x00, NAME, NAME, 0x00, EFFECTS, EFFECTS, EFFECTS]
        );
        std::mem::forget(session);
    }

    #[test]
    fn effect_that_was_not_sent_leaves_the_key_colors_as_they_are() {
        let red = Rgb::new(0xFF, 0, 0);

        let mut transport = MockTransport::new();
        queue_open_with_keys(&mut transport);
        queue_first_key_colors(&mut transport);
        // The host is still in control. Before the effect is sent, more
        // reports wait than are read at a time.
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        for _ in 0..64 {
            transport.queue_waiting_report(long(0x30, 0, &[]));
        }

        let mut session = open(&mut transport);
        session.show_key_colors(&[(1, red)]).unwrap();
        let count = asked(&session);

        assert_eq!(
            session.show_effect(0, RED),
            Err(ControlError::Lighting(LightingError::Device(
                DeviceError::TooManyReports
            )))
        );
        // Only the question for control was asked.
        assert_eq!(asked(&session), count + 1);
        assert!(session.key_colors_shown);
        assert_eq!(session.lighting.key_colors.get(&1), Some(&red));
        std::mem::forget(session);
    }

    #[test]
    fn look_that_failed_is_tried_once_more() {
        // What a receiver answers for a device it cannot reach.
        let unreachable = vec![0x10, DEVICE_INDEX, 0x8F, NAME, SOFTWARE_ID, 0x09, 0x00];

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // The device says it is back, and does not answer yet.
        transport.queue_waiting_report(event());
        transport.queue_report(lookup(NAME));
        transport.queue_report(unreachable.clone());
        // Two seconds later it still does not. That was the last try
        // without a new event.
        transport.queue_report(lookup(NAME));
        transport.queue_report(unreachable);
        // With one, the lighting is shown again.
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        queue_effect_again(&mut transport);

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let start = Instant::now();

        assert!(attend_at(&mut session, start, 0).is_err());
        let count = asked(&session);
        assert_eq!(attend_at(&mut session, start, 1), Ok(false));
        assert_eq!(asked(&session), count);
        assert!(attend_at(&mut session, start, 2).is_err());
        assert!(!session.is_gone());

        // The last look is two seconds ago before the event counts.
        let count = asked(&session);
        assert_eq!(attend_at(&mut session, start, 3), Ok(false));
        assert_eq!(asked(&session), count);
        assert_eq!(attend_at(&mut session, start, 4), Ok(true));
        std::mem::forget(session);
    }

    #[test]
    fn lighting_that_was_shown_again_in_part_is_finished_at_the_next_look() {
        let take = long(EFFECTS, CONTROL, &TAKEN);

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // Control is taken again, and the effect is refused.
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(busy(EFFECTS, SET_EFFECT));
        // At the next look the host is in control and the lighting is
        // active. The effect is sent all the same.
        queue_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, CONTROL, &HOST_HAS_IT));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));
        // After that the lighting is complete, and a look changes nothing.
        queue_event_and_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));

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

    /// Replies to an effect that is sent again and refused, on a device
    /// that has the lighting back.
    fn queue_effect_again_refused(transport: &mut MockTransport) {
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(busy(EFFECTS, SET_EFFECT));
    }

    #[test]
    fn second_look_compares_the_name_without_a_new_event() {
        let take = long(EFFECTS, CONTROL, &TAKEN);

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        queue_effect_again_refused(&mut transport);
        // Two seconds later another device answers, and it sent no event.
        queue_name(&mut transport, b"Xy");

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let start = Instant::now();

        assert!(attend_at(&mut session, start, 0).is_err());
        assert!(!session.is_gone());
        assert_eq!(
            attend_at(&mut session, start, 2),
            Err(ControlError::DeviceChanged)
        );
        assert!(session.is_gone());
        drop(session);

        assert_eq!(
            writes(&transport),
            vec![take.clone(), static_red(), take, static_red()]
        );
    }

    #[test]
    fn events_that_could_not_be_read_to_the_end_stop_the_command() {
        let failed = TransportError::Io("failed".to_owned());

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // An event is read, and the read after it fails.
        transport.queue_waiting_report(event());
        transport.queue_waiting_read_error(failed.clone());
        // The next command finds the event, and compares the name first.
        queue_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));
        transport.queue_report(long(EFFECTS, SET_EFFECT, &[]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let count = asked(&session);

        assert_eq!(
            session.show_effect(0, RED),
            Err(ControlError::Lighting(LightingError::Device(
                DeviceError::Transport(failed)
            )))
        );
        assert_eq!(asked(&session), count);

        assert_eq!(
            session.show_effect(0, RED),
            Ok(Shown {
                took_control: false
            })
        );
        let features: Vec<u8> = session.device.transport().written()[count..]
            .iter()
            .map(|request| request[2])
            .collect();
        assert_eq!(
            features,
            [0x00, NAME, NAME, 0x00, EFFECTS, EFFECTS, EFFECTS]
        );
        std::mem::forget(session);
    }

    #[test]
    fn command_that_took_control_and_failed_keeps_nothing_from_before() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // The device has the lighting back. The next command takes
        // control, and the question for the power state is refused.
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &TAKEN));
        transport.queue_report(busy(EFFECTS, POWER));
        // An event after that changes nothing.
        transport.queue_waiting_report(event());

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert!(session.wants_attention());

        assert!(session.show_effect(0, RED).is_err());
        assert!(!session.wants_attention());
        let count = asked(&session);
        assert_eq!(session.attend(Instant::now), Ok(false));
        assert_eq!(asked(&session), count);
        std::mem::forget(session);
    }

    #[test]
    fn command_that_could_not_take_control_keeps_nothing_from_before() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // The device has the lighting back. The next command asks for
        // control, and gets no usable answer to that or to the way back.
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        transport.queue_report(busy(EFFECTS, CONTROL));
        transport.queue_report(busy(EFFECTS, CONTROL));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        assert!(session.wants_attention());

        assert!(matches!(
            session.show_effect(0, RED),
            Err(ControlError::Lighting(
                LightingError::ControlNotRestored { .. }
            ))
        ));
        assert!(!session.wants_attention());
        std::mem::forget(session);
    }

    /// What a receiver answers for a device it cannot reach, to the request
    /// for a function of a feature.
    fn unreachable(feature_index: u8, function: u8) -> Vec<u8> {
        vec![
            0x10,
            DEVICE_INDEX,
            0x8F,
            feature_index,
            (function << 4) | SOFTWARE_ID,
            0x09,
            0x00,
        ]
    }

    #[test]
    fn way_back_from_a_failed_take_does_not_go_to_another_device() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        // The device is asked for control and is out of reach by then.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(unreachable(EFFECTS, CONTROL));
        // Another device answers when the state is to be written back.
        queue_name(&mut transport, b"Xy");

        let mut session = open(&mut transport);
        assert_eq!(
            session.show_effect(0, RED),
            Err(ControlError::DeviceChanged)
        );
        assert!(session.is_gone());
        drop(session);

        // The request for control is the only one that set anything.
        assert_eq!(writes(&transport), vec![long(EFFECTS, CONTROL, &TAKEN)]);
    }

    #[test]
    fn way_back_from_a_failed_take_waits_for_a_device_that_can_be_told() {
        let handback = long(EFFECTS, CONTROL, &[0x01, 0x02, 0x06]);

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        // The device is asked for control and is out of reach, also for
        // its name.
        transport.queue_report(long(EFFECTS, CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(unreachable(EFFECTS, CONTROL));
        transport.queue_report(lookup(NAME));
        transport.queue_report(unreachable(NAME, 0));
        // Later it answers, and the state is written back.
        queue_name(&mut transport, b"Kb");
        transport.queue_report(lookup(EFFECTS));
        transport.queue_report(handback.clone());

        let mut session = open(&mut transport);
        assert!(matches!(
            session.show_effect(0, RED),
            Err(ControlError::Lighting(
                LightingError::ControlNotRestored { .. }
            ))
        ));
        assert!(!session.is_gone());
        assert_eq!(writes(session.device.transport()).len(), 1);

        assert_eq!(session.hand_back(), Ok(()));
        drop(session);

        assert_eq!(
            writes(&transport),
            vec![long(EFFECTS, CONTROL, &TAKEN), handback]
        );
    }

    #[test]
    fn command_that_takes_control_ends_what_was_left_unfinished() {
        let take = long(EFFECTS, CONTROL, &TAKEN);

        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        // The lighting is shown again in part.
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        queue_effect_again_refused(&mut transport);
        // The device takes the lighting back, and a command takes control.
        transport.queue_report(long(EFFECTS, CONTROL, &DEVICE_HAS_IT));
        queue_effect_again(&mut transport);
        // The look that was due finds the lighting of the command, and
        // sends nothing.
        queue_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));

        let mut session = open(&mut transport);
        session.show_effect(0, RED).unwrap();
        let start = Instant::now();

        assert!(attend_at(&mut session, start, 0).is_err());
        assert!(session.incomplete);
        assert_eq!(
            session.show_effect(0, RED),
            Ok(Shown { took_control: true })
        );
        assert!(!session.incomplete);
        assert_eq!(attend_at(&mut session, start, 2), Ok(false));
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
    fn second_look_comes_two_seconds_after_the_lighting_was_shown_again() {
        let mut transport = MockTransport::new();
        queue_open_with_power(&mut transport);
        queue_first_effect(&mut transport);
        queue_event_and_look(&mut transport, DEVICE_HAS_IT);
        queue_effect_again(&mut transport);
        queue_look(&mut transport, HOST_HAS_IT);
        transport.queue_report(long(EFFECTS, POWER, &[0x00, 0x01]));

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
        assert_eq!(asked(&session), count + 6);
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

    const BATTERY: u8 = 0x06;
    const FIRMWARE: u8 = 0x02;

    /// The reply of a battery at 3785 mV that is not being charged.
    fn battery_reply() -> Vec<u8> {
        long(BATTERY, 0, &[0x0E, 0xC9, 0x00])
    }

    /// Replies to the read of the firmware: a bootloader, a part the
    /// device says nothing about, and the main firmware.
    fn queue_firmware(transport: &mut MockTransport) {
        transport.queue_report(lookup(FIRMWARE));
        transport.queue_report(long(FIRMWARE, 0, &[3, 0xAA, 0xBB, 0xCC, 0xDD]));
        transport.queue_report(long(
            FIRMWARE,
            1,
            &[0x01, b'B', b'O', b'T', 0x77, 0x02, 0x00, 0x39, 0x00],
        ));
        transport.queue_report(long(FIRMWARE, 1, &[0x08]));
        transport.queue_report(long(
            FIRMWARE,
            1,
            &[0x00, b'M', b'P', b'K', 0x09, 0x04, 0x00, 0x42, 0x01],
        ));
    }

    /// What the device of the two helpers above reports.
    fn told() -> About {
        About {
            battery: Some(Battery {
                millivolts: 3785,
                supply: chrylux_info::battery::Supply::Battery,
            }),
            firmware: vec![
                Part {
                    kind: chrylux_info::firmware::Kind::Bootloader,
                    name: "BOT".to_owned(),
                    number: 0x77,
                    revision: 0x02,
                    build: 0x0039,
                    active: false,
                },
                Part {
                    kind: chrylux_info::firmware::Kind::Application,
                    name: "MPK".to_owned(),
                    number: 0x09,
                    revision: 0x04,
                    build: 0x0042,
                    active: true,
                },
            ],
        }
    }

    #[test]
    fn battery_is_read_each_time_and_the_firmware_once() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(lookup(BATTERY));
        transport.queue_report(battery_reply());
        queue_firmware(&mut transport);
        // The second time: charging, at a higher voltage.
        transport.queue_report(long(BATTERY, 0, &[0x10, 0x04, 0x80]));

        let mut session = open(&mut transport);
        let opened = asked(&session);
        assert_eq!(session.about(), Ok(told()));
        // Two lookups, the battery, the count and three parts.
        assert_eq!(asked(&session), opened + 7);

        let again = session.about().unwrap();
        assert_eq!(asked(&session), opened + 8);
        assert_eq!(
            again.battery,
            Some(Battery {
                millivolts: 4100,
                supply: chrylux_info::battery::Supply::Charging,
            })
        );
        assert_eq!(again.firmware, told().firmware);
        drop(session);

        // Nothing was set, and nothing was handed back.
        assert!(writes(&transport).is_empty());
        assert_eq!(transport.written().len(), 13 + 8);
    }

    #[test]
    fn device_without_battery_and_firmware_has_nothing_to_tell() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(lookup(0));
        transport.queue_report(lookup(0));

        let mut session = open(&mut transport);
        let opened = asked(&session);
        assert_eq!(session.about(), Ok(About::default()));
        // The two lookups and nothing else.
        assert_eq!(asked(&session), opened + 2);
    }

    #[test]
    fn firmware_is_read_again_after_the_device_sent_an_event() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(lookup(BATTERY));
        transport.queue_report(battery_reply());
        queue_firmware(&mut transport);
        // The device was away and is back: it can run another firmware.
        transport.queue_waiting_report(event());
        queue_name(&mut transport, b"Kb");
        transport.queue_report(lookup(BATTERY));
        transport.queue_report(battery_reply());
        queue_firmware(&mut transport);

        let mut session = open(&mut transport);
        assert_eq!(session.about(), Ok(told()));
        let count = asked(&session);
        assert_eq!(session.about(), Ok(told()));
        // The name with its lookup, then everything as the first time.
        assert_eq!(asked(&session), count + 3 + 7);
    }

    #[test]
    fn another_device_is_not_asked_about_itself() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(lookup(BATTERY));
        transport.queue_report(battery_reply());
        queue_firmware(&mut transport);
        transport.queue_waiting_report(event());
        queue_name(&mut transport, b"Xx");

        let mut session = open(&mut transport);
        assert_eq!(session.about(), Ok(told()));
        let count = asked(&session);
        assert_eq!(session.about(), Err(ControlError::DeviceChanged));
        assert!(session.is_gone());
        // The name was asked for and nothing else.
        assert_eq!(asked(&session), count + 3);
        assert_eq!(session.about(), Err(ControlError::DeviceChanged));
        assert_eq!(asked(&session), count + 3);
    }

    #[test]
    fn firmware_that_could_not_be_read_is_read_the_next_time() {
        let mut transport = MockTransport::new();
        queue_open(&mut transport);
        transport.queue_report(lookup(BATTERY));
        transport.queue_report(battery_reply());
        transport.queue_report(lookup(FIRMWARE));
        transport.queue_report(long(FIRMWARE, 0, &[2]));
        transport.queue_report(busy(FIRMWARE, 1));
        // The next time.
        transport.queue_report(battery_reply());
        transport.queue_report(long(FIRMWARE, 0, &[1]));
        transport.queue_report(long(
            FIRMWARE,
            1,
            &[0x00, b'M', b'P', b'K', 0x09, 0x04, 0x00, 0x42, 0x01],
        ));

        let mut session = open(&mut transport);
        assert!(matches!(
            session.about(),
            Err(ControlError::Info(InfoError::Device(DeviceError::Hidpp20(
                _
            ))))
        ));
        let about = session.about().unwrap();
        assert_eq!(about.firmware.len(), 1);
        assert_eq!(about.firmware[0].name, "MPK");
    }
}
