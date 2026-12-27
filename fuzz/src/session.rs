// SPDX-License-Identifier: GPL-3.0-or-later

//! A device that answers anything, used as the application uses one.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrylux_control::{Lighting, Session};
use chrylux_device::Device;
use chrylux_hidpp::ReportKind;
use chrylux_lighting::Rgb;
use chrylux_lighting::effects::Effect;

use crate::Scripted;

/// How many bytes of the input say what is asked. The rest is the device.
pub const PLAN: usize = 64;

/// How far a run got, for the tests of the seed inputs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Reached {
    /// The clusters the device reported.
    pub clusters: usize,
    /// The zones the device reported for key colors.
    pub zones: usize,
    /// How often lighting was shown in full.
    pub shown_in_full: usize,
    /// The most effects the session kept at a time.
    pub effects_kept: usize,
    /// The most key colors the session kept at a time.
    pub key_colors_kept: usize,
}

/// An effect of any kind, with any color and any period.
fn effect(next: &mut impl FnMut() -> u8) -> Effect {
    let color = Rgb::new(next(), next(), next());
    let period_ms = u16::from_be_bytes([next(), next()]);
    match next() % 4 {
        0 => Effect::Off,
        1 => Effect::Static { color },
        2 => Effect::Breathe { color, period_ms },
        _ => Effect::Cycle { period_ms },
    }
}

/// Opens a scripted device and asks of it what the first bytes of `data`
/// say. Returns how far that got, and nothing if the device did not open.
///
/// No answer may make the session panic, and what it keeps as shown is
/// lighting the device said it has.
pub fn run(data: &[u8]) -> Option<Reached> {
    let (plan, script) = data.split_at(data.len().min(PLAN));
    let mut plan = plan.iter().copied();
    let mut next = move || plan.next().unwrap_or(0);
    let steps = usize::from(next() % 16);

    let device = Device::new(Scripted::new(script), 1, ReportKind::Long);
    let Ok(mut session) = Session::open(device) else {
        return None;
    };
    let clusters: Vec<u8> = session
        .capabilities()
        .clusters()
        .iter()
        .map(|cluster| cluster.index())
        .collect();
    let zones: Vec<u8> = session
        .capabilities()
        .key_zones()
        .map(|zones| zones.iter().collect())
        .unwrap_or_default();
    // A cluster or a zone of the device most of the time, and any other
    // one now and then.
    let pick = |known: &[u8], byte: u8| match known.get(usize::from(byte) % (known.len() + 1)) {
        Some(known) => *known,
        None => byte,
    };

    let mut reached = Reached {
        clusters: clusters.len(),
        zones: zones.len(),
        ..Reached::default()
    };
    let start = Instant::now();
    let mut seconds = 0u64;
    for _ in 0..steps {
        let step = next();
        match step % 8 {
            0 => drop(session.state()),
            1 => drop(session.about()),
            2 => {
                let value = u16::from_be_bytes([next(), next()]);
                drop(session.set_brightness(value));
            }
            3 => {
                let cluster = pick(&clusters, next());
                drop(session.show_effect(cluster, effect(&mut next)));
            }
            4 => {
                let count = usize::from(next() % 4);
                let colors: Vec<(u8, Rgb)> = (0..count)
                    .map(|_| (pick(&zones, next()), Rgb::new(next(), next(), next())))
                    .collect();
                drop(session.show_key_colors(&colors));
            }
            5 => {
                let mut effects = BTreeMap::new();
                for _ in 0..next() % 3 {
                    effects.insert(pick(&clusters, next()), effect(&mut next));
                }
                let mut colors = BTreeMap::new();
                for _ in 0..next() % 3 {
                    colors.insert(pick(&zones, next()), Rgb::new(next(), next(), next()));
                }
                let wanted = Lighting::new(effects, colors);
                if session.show_lighting(&wanted) == Ok(true) && !wanted.is_empty() {
                    assert!(session.shows(&wanted), "{wanted:?} was shown in full");
                    reached.shown_in_full += 1;
                }
            }
            6 => {
                seconds += u64::from(next() % 8);
                let now = start + Duration::from_secs(seconds);
                drop(session.attend(|| now));
            }
            _ => drop(session.hand_back()),
        }

        // Whatever the device answered, the session keeps lighting for
        // the clusters and zones the device reported, and no other.
        let kept = session.lighting();
        assert!(kept.effects().keys().all(|index| clusters.contains(index)));
        assert!(kept.key_colors().keys().all(|zone| zones.contains(zone)));
        if session.is_gone() {
            assert!(kept.is_empty());
        }
        if session.shows(kept) {
            assert!(!kept.is_empty());
        }
        reached.effects_kept = reached.effects_kept.max(kept.effects().len());
        reached.key_colors_kept = reached.key_colors_kept.max(kept.key_colors().len());
    }
    Some(reached)
}
