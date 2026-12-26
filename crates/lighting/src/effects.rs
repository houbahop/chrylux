// SPDX-License-Identifier: GPL-3.0-or-later

//! Lighting effects per cluster, HID++ feature `0x8071`.
//!
//! A device groups its lights into clusters, such as the keys and the logo.
//! Each cluster has its own list of effects. An effect is set by its
//! position in that list, so the list is read from the device first.
//!
//! The host sets effects while it is in control of the lighting.
//! [`HostControl::take`] reads the control state the device is in and
//! switches to host control. The returned guard puts the device back into
//! that state when it is released or dropped.

use chrylux_device::{Device, DeviceError};
use chrylux_hidpp::Hidpp20Error;
use chrylux_policy::FeatureId;
use chrylux_transport::Transport;

use crate::{LightingError, Rgb};

/// The HID++ feature behind this module.
pub const FEATURE: FeatureId = FeatureId(0x8071);

const GET_INFO: u8 = 0;
const SET_CLUSTER_EFFECT: u8 = 1;
const SOFTWARE_CONTROL: u8 = 5;
const POWER_STATE: u8 = 8;

/// Stands for "all" in the cluster and effect position of an info request.
const ALL: u8 = 0xFF;

/// Most clusters a device is expected to report. A higher count is treated
/// as a malformed reply.
const MAX_CLUSTERS: u8 = 16;

/// Most effects one cluster is expected to report.
const MAX_EFFECTS: u8 = 32;

/// Last byte of an effect request: show the effect, do not store it.
const DO_NOT_STORE: u8 = 0x01;

const READ_CONTROL: u8 = 0x00;
const WRITE_CONTROL: u8 = 0x01;

const READ_POWER: u8 = 0x00;
const WRITE_POWER: u8 = 0x01;

/// Shortest period of an animated effect, in milliseconds.
pub const MIN_PERIOD_MS: u16 = 1_000;

/// Longest period of an animated effect, in milliseconds.
pub const MAX_PERIOD_MS: u16 = 20_000;

/// Intensity sent with animated effects, in percent.
const FULL_INTENSITY: u8 = 100;

/// Where on the device a cluster sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    /// The main lights, on a keyboard the keys.
    Primary,
    /// The logo.
    Logo,
    /// Another place, with the value the device reported.
    Other(u16),
}

impl From<u16> for Location {
    fn from(value: u16) -> Self {
        match value {
            0x0001 => Self::Primary,
            0x0002 => Self::Logo,
            other => Self::Other(other),
        }
    }
}

/// One entry of a cluster's effect list, as the device reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectSlot {
    index: u8,
    id: u16,
}

impl EffectSlot {
    /// Position in the cluster's list.
    pub const fn index(&self) -> u8 {
        self.index
    }

    /// Effect ID.
    pub const fn id(&self) -> u16 {
        self.id
    }
}

/// A group of lights that is set as one, as the device reported it.
///
/// A value of this type comes from [`clusters`] only and cannot be changed
/// afterwards, so the position an effect is sent to is always one the device
/// reported for that effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cluster {
    index: u8,
    location: Location,
    effects: Vec<EffectSlot>,
}

impl Cluster {
    /// Position among the device's clusters.
    pub const fn index(&self) -> u8 {
        self.index
    }

    /// Where the cluster sits.
    pub const fn location(&self) -> Location {
        self.location
    }

    /// Effects the cluster can show.
    pub fn effects(&self) -> &[EffectSlot] {
        &self.effects
    }

    /// Whether the cluster lists `effect`.
    pub fn supports(&self, effect: Effect) -> bool {
        self.effects.iter().any(|slot| slot.id == effect.id())
    }
}

/// An effect and its settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Lights off.
    Off,
    /// One fixed color.
    Static {
        /// The color.
        color: Rgb,
    },
    /// One color fading in and out.
    Breathe {
        /// The color.
        color: Rgb,
        /// Length of one cycle in milliseconds.
        period_ms: u16,
    },
    /// All colors in turn.
    Cycle {
        /// Length of one cycle in milliseconds.
        period_ms: u16,
    },
}

impl Effect {
    /// The effect ID a device lists this effect under.
    pub const fn id(&self) -> u16 {
        match self {
            Self::Off => 0x0000,
            Self::Static { .. } => 0x0001,
            Self::Cycle { .. } => 0x0003,
            Self::Breathe { .. } => 0x000A,
        }
    }

    /// The ten parameter bytes of the effect.
    fn params(&self) -> Result<[u8; 10], LightingError> {
        let mut params = [0u8; 10];
        match *self {
            Self::Off => {}
            Self::Static { color } => {
                let [r, g, b] = color.to_bytes();
                params = [r, g, b, 0, 0, 0, 0, 0, 0, 0];
            }
            Self::Breathe { color, period_ms } => {
                let [r, g, b] = color.to_bytes();
                let [high, low] = period(period_ms)?;
                params = [r, g, b, high, low, 0, FULL_INTENSITY, 0, 0, 0];
            }
            Self::Cycle { period_ms } => {
                let [high, low] = period(period_ms)?;
                params = [0, 0, 0, 0, 0, high, low, FULL_INTENSITY, 0, 0];
            }
        }
        Ok(params)
    }
}

fn period(period_ms: u16) -> Result<[u8; 2], LightingError> {
    if (MIN_PERIOD_MS..=MAX_PERIOD_MS).contains(&period_ms) {
        Ok(period_ms.to_be_bytes())
    } else {
        Err(LightingError::OutOfRange {
            value: period_ms,
            min: MIN_PERIOD_MS,
            max: MAX_PERIOD_MS,
        })
    }
}

/// Reads the clusters of the device and the effects of each.
pub fn clusters<T: Transport>(device: &mut Device<T>) -> Result<Vec<Cluster>, LightingError> {
    let reply = device.call(FEATURE, GET_INFO, &[ALL, ALL, 0])?;
    let [marker, _, count, ..] = reply.params() else {
        return Err(LightingError::MalformedReply);
    };
    let count = *count;
    // A reply that describes one cluster has that cluster's index here.
    if *marker != ALL || count > MAX_CLUSTERS {
        return Err(LightingError::MalformedReply);
    }

    let mut clusters = Vec::with_capacity(usize::from(count));
    for index in 0..count {
        let reply = device.call(FEATURE, GET_INFO, &[index, ALL, 0])?;
        let [echo, _, location_high, location_low, effect_count, ..] = reply.params() else {
            return Err(LightingError::MalformedReply);
        };
        if *echo != index || *effect_count > MAX_EFFECTS {
            return Err(LightingError::MalformedReply);
        }
        let location = Location::from(u16::from_be_bytes([*location_high, *location_low]));

        let mut effects = Vec::with_capacity(usize::from(*effect_count));
        for effect_index in 0..*effect_count {
            let reply = device.call(FEATURE, GET_INFO, &[index, effect_index, 0])?;
            let [cluster_echo, effect_echo, id_high, id_low, ..] = reply.params() else {
                return Err(LightingError::MalformedReply);
            };
            if *cluster_echo != index || *effect_echo != effect_index {
                return Err(LightingError::MalformedReply);
            }
            effects.push(EffectSlot {
                index: effect_index,
                id: u16::from_be_bytes([*id_high, *id_low]),
            });
        }

        clusters.push(Cluster {
            index,
            location,
            effects,
        });
    }
    Ok(clusters)
}

/// The parameters of the request that shows `effect` on `cluster`.
fn effect_request(cluster: &Cluster, effect: Effect) -> Result<[u8; 13], LightingError> {
    let slot = cluster
        .effects
        .iter()
        .find(|slot| slot.id == effect.id())
        .ok_or(LightingError::UnsupportedEffect {
            cluster: cluster.index,
            effect: effect.id(),
        })?;
    let [p0, p1, p2, p3, p4, p5, p6, p7, p8, p9] = effect.params()?;
    Ok([
        cluster.index,
        slot.index,
        p0,
        p1,
        p2,
        p3,
        p4,
        p5,
        p6,
        p7,
        p8,
        p9,
        DO_NOT_STORE,
    ])
}

/// Checks that `cluster` can show `effect`, without sending anything.
///
/// Fails exactly where [`set_effect`] refuses to send: for an effect the
/// cluster does not list and for a period outside the limits.
pub fn check_effect(cluster: &Cluster, effect: Effect) -> Result<(), LightingError> {
    effect_request(cluster, effect).map(|_| ())
}

/// Shows `effect` on `cluster`. The request asks the device not to store it.
///
/// An effect the cluster does not list, or a period outside
/// [`MIN_PERIOD_MS`] to [`MAX_PERIOD_MS`], is refused without being sent.
pub fn set_effect<T: Transport>(
    device: &mut Device<T>,
    cluster: &Cluster,
    effect: Effect,
) -> Result<(), LightingError> {
    let request = effect_request(cluster, effect)?;
    device.call(FEATURE, SET_CLUSTER_EFFECT, &request)?;
    Ok(())
}

/// Who is in control of the lighting, as the device reports it.
///
/// The two bytes are kept as the device sent them, so that the state read
/// before taking control can be written back unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Control {
    /// Control mode.
    pub mode: u8,
    /// Flags that belong to the mode.
    pub flags: u8,
}

impl Control {
    /// The host is in control of the lighting.
    pub const HOST: Self = Self {
        mode: 0x03,
        flags: 0x04,
    };

    /// The device is in control of the lighting.
    pub const DEVICE: Self = Self {
        mode: 0x00,
        flags: 0x00,
    };
}

/// Reads who is in control of the lighting.
pub fn control<T: Transport>(device: &mut Device<T>) -> Result<Control, LightingError> {
    let reply = device.call(FEATURE, SOFTWARE_CONTROL, &[READ_CONTROL])?;
    let [operation, mode, flags, ..] = reply.params() else {
        return Err(LightingError::MalformedReply);
    };
    // The reply to a write has the same layout and carries the state that
    // was written, so it must not pass as the state the device is in.
    if *operation != READ_CONTROL {
        return Err(LightingError::MalformedReply);
    }
    Ok(Control {
        mode: *mode,
        flags: *flags,
    })
}

/// Sets who is in control of the lighting.
///
/// The device confirms a write by sending the written state back. A reply
/// that names another operation or another state is not taken for that
/// confirmation and returns [`LightingError::MalformedReply`].
pub fn set_control<T: Transport>(
    device: &mut Device<T>,
    control: Control,
) -> Result<(), LightingError> {
    let request = [WRITE_CONTROL, control.mode, control.flags];
    let reply = device.call(FEATURE, SOFTWARE_CONTROL, &request)?;
    if reply.params().get(..request.len()) == Some(request.as_slice()) {
        Ok(())
    } else {
        Err(LightingError::MalformedReply)
    }
}

/// The power state of the lighting, as the device reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerState(pub u8);

impl PowerState {
    /// The lights show what the device is sent.
    pub const ACTIVE: Self = Self(0x01);
}

/// Reads the power state of the lighting, or `None` if the device has no
/// such state.
///
/// A keyboard leaves [`PowerState::ACTIVE`] on its own when no key was
/// pressed for some time. Under host control it does not come back on its
/// own: it shows its own lighting, and it takes effects and key colors
/// without showing them, until [`activate`] is called.
pub fn power_state<T: Transport>(
    device: &mut Device<T>,
) -> Result<Option<PowerState>, LightingError> {
    let reply = match device.call(FEATURE, POWER_STATE, &[READ_POWER]) {
        Ok(reply) => reply,
        Err(DeviceError::Hidpp20(Hidpp20Error::InvalidFunctionId | Hidpp20Error::Unsupported)) => {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    let [operation, state, ..] = reply.params() else {
        return Err(LightingError::MalformedReply);
    };
    if *operation != READ_POWER {
        return Err(LightingError::MalformedReply);
    }
    Ok(Some(PowerState(*state)))
}

/// Puts the lighting into the power state [`PowerState::ACTIVE`].
pub fn activate<T: Transport>(device: &mut Device<T>) -> Result<(), LightingError> {
    let request = [WRITE_POWER, PowerState::ACTIVE.0];
    let reply = device.call(FEATURE, POWER_STATE, &request)?;
    // The reply names the operation, but not the state that was written.
    if reply.params().first() == Some(&WRITE_POWER) {
        Ok(())
    } else {
        Err(LightingError::MalformedReply)
    }
}

/// Makes the device show what it is sent, if it stopped doing so. Returns
/// whether it had stopped.
pub fn ensure_active<T: Transport>(device: &mut Device<T>) -> Result<bool, LightingError> {
    match power_state(device)? {
        None | Some(PowerState::ACTIVE) => Ok(false),
        Some(_) => activate(device).map(|()| true),
    }
}

/// Reads the control state of the device, then puts the host in control.
///
/// Returns the state read before, for [`set_control`] to write back when
/// the host is done. [`HostControl`] does that on its own and is the better
/// choice wherever the device can stay borrowed for that time.
///
/// If the state cannot be read, control is not taken. If taking control
/// fails, the state read before is written back, because the request may
/// have reached the device without its reply coming back. If that fails
/// as well, the error is [`LightingError::ControlNotRestored`].
pub fn take_control<T: Transport>(device: &mut Device<T>) -> Result<Control, LightingError> {
    let previous = control(device)?;
    if let Err(taking) = set_control(device, Control::HOST) {
        return Err(match set_control(device, previous) {
            Ok(()) => taking,
            Err(restoring) => LightingError::ControlNotRestored {
                taking: Box::new(taking),
                restoring: Box::new(restoring),
            },
        });
    }
    Ok(previous)
}

/// Host control of the lighting of one device.
///
/// While this value lives, the host is in control. The device is put back
/// into the control state it was in before, either by [`HostControl::release`],
/// which reports whether that worked, or when the value is dropped.
#[derive(Debug)]
pub struct HostControl<'a, T: Transport> {
    device: &'a mut Device<T>,
    previous: Control,
    released: bool,
}

impl<'a, T: Transport> HostControl<'a, T> {
    /// Reads the control state of the device, then puts the host in control.
    ///
    /// Fails like [`take_control`], which does the work.
    pub fn take(device: &'a mut Device<T>) -> Result<Self, LightingError> {
        let previous = take_control(device)?;
        Ok(Self {
            device,
            previous,
            released: false,
        })
    }

    /// The device, for lighting requests under host control.
    pub fn device(&mut self) -> &mut Device<T> {
        self.device
    }

    /// The control state the device was in before.
    pub fn previous(&self) -> Control {
        self.previous
    }

    /// Puts the device back into the control state it was in before.
    pub fn release(mut self) -> Result<(), LightingError> {
        self.released = true;
        set_control(self.device, self.previous)
    }
}

impl<T: Transport> Drop for HostControl<'_, T> {
    fn drop(&mut self) {
        if !self.released {
            // Nothing can be reported from here. `release` is the way to
            // learn whether the device took the state back.
            let _ = set_control(self.device, self.previous);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{device, error_reply, long, lookup_reply, requests};
    use chrylux_transport::mock::MockTransport;

    const INDEX: u8 = 0x0A;

    fn keys() -> Cluster {
        Cluster {
            index: 1,
            location: Location::Primary,
            effects: vec![
                EffectSlot {
                    index: 0,
                    id: 0x0000,
                },
                EffectSlot {
                    index: 1,
                    id: 0x0001,
                },
                EffectSlot {
                    index: 2,
                    id: 0x000A,
                },
                EffectSlot {
                    index: 3,
                    id: 0x0003,
                },
            ],
        }
    }

    fn ready() -> MockTransport {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport
    }

    #[test]
    fn clusters_and_their_effects_are_read() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, GET_INFO, &[0xFF, 0x00, 0x02]));
        transport.queue_report(long(INDEX, GET_INFO, &[0x00, 0x00, 0x00, 0x02, 0x01]));
        transport.queue_report(long(INDEX, GET_INFO, &[0x00, 0x00, 0x00, 0x01]));
        transport.queue_report(long(INDEX, GET_INFO, &[0x01, 0x00, 0x00, 0x01, 0x02]));
        transport.queue_report(long(INDEX, GET_INFO, &[0x01, 0x00, 0x00, 0x00]));
        transport.queue_report(long(INDEX, GET_INFO, &[0x01, 0x01, 0x00, 0x0A]));

        let clusters = clusters(&mut device(&mut transport)).unwrap();

        assert_eq!(
            clusters,
            vec![
                Cluster {
                    index: 0,
                    location: Location::Logo,
                    effects: vec![EffectSlot {
                        index: 0,
                        id: 0x0001
                    }],
                },
                Cluster {
                    index: 1,
                    location: Location::Primary,
                    effects: vec![
                        EffectSlot {
                            index: 0,
                            id: 0x0000
                        },
                        EffectSlot {
                            index: 1,
                            id: 0x000A
                        },
                    ],
                },
            ]
        );
        assert_eq!(
            requests(&transport),
            vec![
                long(INDEX, GET_INFO, &[0xFF, 0xFF, 0x00]),
                long(INDEX, GET_INFO, &[0x00, 0xFF, 0x00]),
                long(INDEX, GET_INFO, &[0x00, 0x00, 0x00]),
                long(INDEX, GET_INFO, &[0x01, 0xFF, 0x00]),
                long(INDEX, GET_INFO, &[0x01, 0x00, 0x00]),
                long(INDEX, GET_INFO, &[0x01, 0x01, 0x00]),
            ]
        );
    }

    #[test]
    fn implausible_counts_and_wrong_echoes_are_rejected() {
        // More clusters than any device has.
        let mut transport = ready();
        transport.queue_report(long(INDEX, GET_INFO, &[0xFF, 0x00, MAX_CLUSTERS + 1]));
        assert_eq!(
            clusters(&mut device(&mut transport)),
            Err(LightingError::MalformedReply)
        );
        assert_eq!(requests(&transport).len(), 1);

        // More effects than any cluster has.
        let mut transport = ready();
        transport.queue_report(long(INDEX, GET_INFO, &[0xFF, 0x00, 0x01]));
        transport.queue_report(long(
            INDEX,
            GET_INFO,
            &[0x00, 0x00, 0x00, 0x01, MAX_EFFECTS + 1],
        ));
        assert_eq!(
            clusters(&mut device(&mut transport)),
            Err(LightingError::MalformedReply)
        );

        // The reply describes another cluster than the one asked for.
        let mut transport = ready();
        transport.queue_report(long(INDEX, GET_INFO, &[0xFF, 0x00, 0x01]));
        transport.queue_report(long(INDEX, GET_INFO, &[0x05, 0x00, 0x00, 0x01, 0x01]));
        assert_eq!(
            clusters(&mut device(&mut transport)),
            Err(LightingError::MalformedReply)
        );

        // The reply describes another effect than the one asked for.
        let mut transport = ready();
        transport.queue_report(long(INDEX, GET_INFO, &[0xFF, 0x00, 0x01]));
        transport.queue_report(long(INDEX, GET_INFO, &[0x00, 0x00, 0x00, 0x01, 0x01]));
        transport.queue_report(long(INDEX, GET_INFO, &[0x00, 0x03, 0x00, 0x01]));
        assert_eq!(
            clusters(&mut device(&mut transport)),
            Err(LightingError::MalformedReply)
        );
    }

    #[test]
    fn cluster_list_with_a_wrong_marker_is_rejected() {
        // The reply describes cluster 0 instead of the list of clusters.
        let mut transport = ready();
        transport.queue_report(long(INDEX, GET_INFO, &[0x00, 0x00, 0x00, 0x02, 0x01]));

        assert_eq!(
            clusters(&mut device(&mut transport)),
            Err(LightingError::MalformedReply)
        );
        assert_eq!(requests(&transport).len(), 1);
    }

    #[test]
    fn lighting_that_is_not_active_is_made_active() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, POWER_STATE, &[READ_POWER, 0x02]));
        transport.queue_report(long(INDEX, POWER_STATE, &[WRITE_POWER, 0x00]));
        transport.queue_report(long(INDEX, POWER_STATE, &[READ_POWER, 0x01]));

        let mut device = device(&mut transport);
        assert_eq!(ensure_active(&mut device), Ok(true));
        assert_eq!(ensure_active(&mut device), Ok(false));

        assert_eq!(
            requests(&transport),
            vec![
                long(INDEX, POWER_STATE, &[READ_POWER]),
                long(INDEX, POWER_STATE, &[WRITE_POWER, 0x01]),
                long(INDEX, POWER_STATE, &[READ_POWER]),
            ]
        );
    }

    #[test]
    fn device_without_power_state_is_left_alone() {
        // The device does not know the function: error 7.
        let mut transport = ready();
        transport.queue_report(error_reply(INDEX, POWER_STATE, 7));
        transport.queue_report(error_reply(INDEX, POWER_STATE, 7));

        let mut device = device(&mut transport);
        assert_eq!(power_state(&mut device), Ok(None));
        assert_eq!(ensure_active(&mut device), Ok(false));

        assert_eq!(
            requests(&transport),
            vec![long(INDEX, POWER_STATE, &[READ_POWER]); 2]
        );
    }

    #[test]
    fn write_reply_is_not_taken_for_the_power_state() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, POWER_STATE, &[WRITE_POWER, 0x01]));
        transport.queue_report(long(INDEX, POWER_STATE, &[READ_POWER, 0x01]));

        let mut device = device(&mut transport);
        assert_eq!(power_state(&mut device), Err(LightingError::MalformedReply));
        assert_eq!(activate(&mut device), Err(LightingError::MalformedReply));
    }

    #[test]
    fn write_reply_is_not_taken_for_the_control_state() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x03, 0x04]));

        let mut device = device(&mut transport);
        assert!(matches!(
            HostControl::take(&mut device),
            Err(LightingError::MalformedReply)
        ));
        // Control is not taken, so there is nothing to write back either.
        assert_eq!(
            requests(&transport),
            vec![long(INDEX, SOFTWARE_CONTROL, &[READ_CONTROL])]
        );
    }

    #[test]
    fn check_effect_refuses_what_set_effect_refuses() {
        let keys = keys();
        assert_eq!(check_effect(&keys, Effect::Off), Ok(()));
        assert_eq!(
            check_effect(&keys, Effect::Cycle { period_ms: 5_000 }),
            Ok(())
        );
        assert_eq!(
            check_effect(&keys, Effect::Cycle { period_ms: 999 }),
            Err(LightingError::OutOfRange {
                value: 999,
                min: MIN_PERIOD_MS,
                max: MAX_PERIOD_MS
            })
        );

        let logo = Cluster {
            index: 0,
            location: Location::Logo,
            effects: vec![EffectSlot {
                index: 0,
                id: 0x0001,
            }],
        };
        assert_eq!(
            check_effect(&logo, Effect::Off),
            Err(LightingError::UnsupportedEffect {
                cluster: 0,
                effect: 0x0000
            })
        );
    }

    #[test]
    fn cluster_reports_what_it_supports() {
        let keys = keys();
        assert_eq!(keys.index(), 1);
        assert_eq!(keys.location(), Location::Primary);
        assert_eq!(keys.effects().len(), 4);
        assert_eq!(keys.effects()[2].index(), 2);
        assert_eq!(keys.effects()[2].id(), 0x000A);
        assert!(keys.supports(Effect::Off));
        assert!(keys.supports(Effect::Cycle { period_ms: 0 }));

        let logo = Cluster {
            index: 0,
            location: Location::Logo,
            effects: vec![EffectSlot {
                index: 0,
                id: 0x0001,
            }],
        };
        assert!(logo.supports(Effect::Static { color: Rgb::BLACK }));
        assert!(!logo.supports(Effect::Off));
    }

    #[test]
    fn static_color_is_sent_to_the_slot_of_the_effect() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, SET_CLUSTER_EFFECT, &[]));

        let effect = Effect::Static {
            color: Rgb::new(0x11, 0x22, 0x33),
        };
        assert_eq!(
            set_effect(&mut device(&mut transport), &keys(), effect),
            Ok(())
        );
        assert_eq!(
            requests(&transport),
            vec![long(
                INDEX,
                SET_CLUSTER_EFFECT,
                &[1, 1, 0x11, 0x22, 0x33, 0, 0, 0, 0, 0, 0, 0, DO_NOT_STORE]
            )]
        );
    }

    #[test]
    fn animated_effects_carry_their_period() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, SET_CLUSTER_EFFECT, &[]));
        transport.queue_report(long(INDEX, SET_CLUSTER_EFFECT, &[]));
        transport.queue_report(long(INDEX, SET_CLUSTER_EFFECT, &[]));

        let mut device = device(&mut transport);
        let breathe = Effect::Breathe {
            color: Rgb::new(0xAA, 0xBB, 0xCC),
            period_ms: 5_000,
        };
        set_effect(&mut device, &keys(), breathe).unwrap();
        set_effect(&mut device, &keys(), Effect::Cycle { period_ms: 20_000 }).unwrap();
        set_effect(&mut device, &keys(), Effect::Off).unwrap();

        assert_eq!(
            requests(&transport),
            vec![
                long(
                    INDEX,
                    SET_CLUSTER_EFFECT,
                    &[
                        1,
                        2,
                        0xAA,
                        0xBB,
                        0xCC,
                        0x13,
                        0x88,
                        0,
                        100,
                        0,
                        0,
                        0,
                        DO_NOT_STORE
                    ]
                ),
                long(
                    INDEX,
                    SET_CLUSTER_EFFECT,
                    &[1, 3, 0, 0, 0, 0, 0, 0x4E, 0x20, 100, 0, 0, DO_NOT_STORE]
                ),
                long(
                    INDEX,
                    SET_CLUSTER_EFFECT,
                    &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, DO_NOT_STORE]
                ),
            ]
        );
    }

    #[test]
    fn effect_the_cluster_does_not_list_is_not_sent() {
        let mut transport = MockTransport::new();
        let logo = Cluster {
            index: 0,
            location: Location::Logo,
            effects: vec![EffectSlot {
                index: 0,
                id: 0x0001,
            }],
        };

        assert_eq!(
            set_effect(
                &mut device(&mut transport),
                &logo,
                Effect::Cycle { period_ms: 5_000 }
            ),
            Err(LightingError::UnsupportedEffect {
                cluster: 0,
                effect: 0x0003
            })
        );
        assert!(transport.written().is_empty());
    }

    #[test]
    fn period_out_of_range_is_not_sent() {
        for period_ms in [0, MIN_PERIOD_MS - 1, MAX_PERIOD_MS + 1, u16::MAX] {
            let mut transport = MockTransport::new();
            assert_eq!(
                set_effect(
                    &mut device(&mut transport),
                    &keys(),
                    Effect::Cycle { period_ms }
                ),
                Err(LightingError::OutOfRange {
                    value: period_ms,
                    min: MIN_PERIOD_MS,
                    max: MAX_PERIOD_MS
                })
            );
            assert!(transport.written().is_empty());
        }
    }

    /// Replies to: read control, take control, hand control back.
    fn control_replies(transport: &mut MockTransport) {
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[0x01, 0x03, 0x04]));
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[0x01, 0x02, 0x06]));
    }

    #[test]
    fn released_control_goes_back_to_the_state_before() {
        let mut transport = ready();
        control_replies(&mut transport);

        let mut device = device(&mut transport);
        let host = HostControl::take(&mut device).unwrap();
        assert_eq!(
            host.previous(),
            Control {
                mode: 0x02,
                flags: 0x06
            }
        );
        assert_eq!(host.release(), Ok(()));

        assert_eq!(
            requests(&transport),
            vec![
                long(INDEX, SOFTWARE_CONTROL, &[READ_CONTROL]),
                long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x03, 0x04]),
                long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x02, 0x06]),
            ]
        );
    }

    #[test]
    fn control_write_needs_the_written_state_in_the_reply() {
        let wanted = Control {
            mode: 0x02,
            flags: 0x06,
        };

        let mut transport = ready();
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x02, 0x06]));
        assert_eq!(set_control(&mut device(&mut transport), wanted), Ok(()));

        // Another operation, another mode, other flags.
        for reply in [
            [READ_CONTROL, 0x02, 0x06],
            [WRITE_CONTROL, 0x03, 0x06],
            [WRITE_CONTROL, 0x02, 0x04],
        ] {
            let mut transport = ready();
            transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &reply));
            assert_eq!(
                set_control(&mut device(&mut transport), wanted),
                Err(LightingError::MalformedReply),
                "reply {reply:02x?}"
            );
        }
    }

    #[test]
    fn unconfirmed_handback_is_an_error() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[0x01, 0x03, 0x04]));
        // The device answers the handback with the host state.
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[0x01, 0x03, 0x04]));

        let mut device = device(&mut transport);
        let host = HostControl::take(&mut device).unwrap();
        assert_eq!(host.release(), Err(LightingError::MalformedReply));
    }

    #[test]
    fn dropped_control_goes_back_to_the_state_before() {
        let mut transport = ready();
        control_replies(&mut transport);
        transport.queue_report(long(INDEX, SET_CLUSTER_EFFECT, &[]));

        let mut device = device(&mut transport);
        {
            let mut host = HostControl::take(&mut device).unwrap();
            // A failing request in between, as an early return would leave it.
            let failed = set_effect(host.device(), &keys(), Effect::Cycle { period_ms: 1 });
            assert!(failed.is_err());
        }

        assert_eq!(
            requests(&transport),
            vec![
                long(INDEX, SOFTWARE_CONTROL, &[READ_CONTROL]),
                long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x03, 0x04]),
                long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x02, 0x06]),
            ]
        );
    }

    #[test]
    fn control_is_not_taken_if_the_current_state_cannot_be_read() {
        let mut transport = ready();
        transport.queue_report(crate::testing::error_reply(INDEX, SOFTWARE_CONTROL, 0x02));

        let mut device = device(&mut transport);
        assert!(matches!(
            HostControl::take(&mut device),
            Err(LightingError::Device(_))
        ));
        assert_eq!(
            requests(&transport),
            vec![long(INDEX, SOFTWARE_CONTROL, &[READ_CONTROL])]
        );
    }

    #[test]
    fn failed_take_and_failed_restore_are_both_reported() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(crate::testing::error_reply(INDEX, SOFTWARE_CONTROL, 0x02));
        transport.queue_report(crate::testing::error_reply(INDEX, SOFTWARE_CONTROL, 0x08));

        let mut device = device(&mut transport);
        let error = HostControl::take(&mut device).unwrap_err();

        let LightingError::ControlNotRestored { taking, restoring } = &error else {
            panic!("unexpected error {error:?}");
        };
        assert!(matches!(**taking, LightingError::Device(_)));
        assert!(matches!(**restoring, LightingError::Device(_)));
        assert_ne!(taking, restoring);
        assert!(
            error
                .to_string()
                .contains("the previous lighting control state could not be written back")
        );
        assert_eq!(
            requests(&transport),
            vec![
                long(INDEX, SOFTWARE_CONTROL, &[READ_CONTROL]),
                long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x03, 0x04]),
                long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x02, 0x06]),
            ]
        );
    }

    #[test]
    fn refused_take_writes_the_state_before_again() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[0x00, 0x02, 0x06]));
        transport.queue_report(crate::testing::error_reply(INDEX, SOFTWARE_CONTROL, 0x02));
        transport.queue_report(long(INDEX, SOFTWARE_CONTROL, &[0x01, 0x02, 0x06]));

        let mut device = device(&mut transport);
        assert!(matches!(
            HostControl::take(&mut device),
            Err(LightingError::Device(_))
        ));
        assert_eq!(
            requests(&transport),
            vec![
                long(INDEX, SOFTWARE_CONTROL, &[READ_CONTROL]),
                long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x03, 0x04]),
                long(INDEX, SOFTWARE_CONTROL, &[WRITE_CONTROL, 0x02, 0x06]),
            ]
        );
    }
}
