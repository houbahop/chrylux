// SPDX-License-Identifier: GPL-3.0-or-later

//! The seed inputs in `seeds`, written out as what they mean.
//!
//! A fuzzer finds its way through one comparison at a time, and a device
//! has to give a dozen fitting answers before a session with it has
//! clusters and zones. The seeds start the fuzzer behind that point. The
//! tests keep them fitting: each seed has to get as far as it was made
//! for, and the files have to be the ones that are made here.
//!
//! `CHRYLUX_WRITE_SEEDS=1 cargo test` writes the files anew.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrylux_control::Lighting;
use chrylux_lighting::Rgb;
use chrylux_lighting::effects::Effect;
use chrylux_store::SavedLighting;

use crate::{device, session};

/// Feature indexes of the device in the seeds, as on a keyboard.
const NAME: u8 = 0x03;
const EFFECTS: u8 = 0x0A;
const KEYS: u8 = 0x0B;
const BRIGHTNESS: u8 = 0x14;

/// An input in the making: what is asked, and what the device answers.
#[derive(Default)]
struct Seed {
    plan: Vec<u8>,
    script: Vec<u8>,
}

impl Seed {
    fn ask(mut self, bytes: &[u8]) -> Self {
        self.plan.extend_from_slice(bytes);
        self
    }

    /// A reply with these parameters, and zeros after them.
    fn reply(mut self, params: &[u8]) -> Self {
        self.script.push(0x00);
        self.script.extend_from_slice(params);
        self.script.resize(self.script.len() + 16 - params.len(), 0);
        self
    }

    /// A reply that refuses the request, with a code of HID++ 2.0.
    fn refuse(mut self, code: u8) -> Self {
        self.script.extend_from_slice(&[0xC0, code]);
        self
    }

    fn bytes(mut self, plan: usize) -> Vec<u8> {
        assert!(self.plan.len() <= plan, "more is asked than the plan holds");
        self.plan.resize(plan, 0);
        self.plan.extend(self.script);
        self.plan
    }
}

/// The answers of a keyboard named "Kb" while it is opened: a brightness,
/// the keys and a logo with the effects off and static, no power state,
/// and the zones 1 to 7.
fn opened(seed: Seed) -> Seed {
    let mut seed = seed
        .reply(&[NAME])
        .reply(&[2])
        .reply(b"Kb")
        .reply(&[BRIGHTNESS])
        .reply(&[0x00, 0x64, 0x05, 0x03])
        .reply(&[EFFECTS])
        .reply(&[0xFF, 0x00, 0x02]);
    for (cluster, location) in [(0, 0x01), (1, 0x02)] {
        seed = seed
            .reply(&[cluster, 0x00, 0x00, location, 0x02])
            .reply(&[cluster, 0x00, 0x00, 0x00])
            .reply(&[cluster, 0x01, 0x00, 0x01]);
    }
    seed.refuse(7)
        .reply(&[KEYS])
        .reply(&[0x00, 0x00, 0b1111_1110])
        .reply(&[0x00, 0x01])
        .reply(&[0x00, 0x02])
}

const DEVICE_HAS_IT: [u8; 3] = [0x00, 0x02, 0x06];
const TAKEN: [u8; 3] = [0x01, 0x03, 0x04];
const HOST_HAS_IT: [u8; 3] = [0x00, 0x03, 0x04];

/// A session that shows an effect, key colors and then both as one
/// lighting, reads the state and hands back.
fn session_seed() -> Vec<u8> {
    opened(Seed::default())
        .ask(&[5])
        // An effect on the logo: purple, static.
        .ask(&[3, 1, 0xBF, 0x5A, 0xF2, 0, 0, 1])
        .reply(&DEVICE_HAS_IT)
        .reply(&TAKEN)
        .reply(&[])
        // Red on the first zone: the keys are made dark first.
        .ask(&[4, 1, 0, 0xFF, 0, 0])
        .reply(&HOST_HAS_IT)
        .reply(&[])
        .reply(&[])
        .reply(&[])
        // Lighting with the logo in white and the second zone in blue.
        .ask(&[5, 1, 1, 0xFF, 0xFF, 0xFF, 0, 0, 1, 1, 1, 0, 0, 0xFF])
        .reply(&HOST_HAS_IT)
        .reply(&[])
        .reply(&HOST_HAS_IT)
        .reply(&[])
        .reply(&[])
        .reply(&[])
        // The state: who is in control, and the brightness.
        .ask(&[0])
        .reply(&HOST_HAS_IT)
        .reply(&[0x00, 0x32])
        // The lighting goes back to the device.
        .ask(&[7])
        .reply(&DEVICE_HAS_IT)
        .bytes(session::PLAN)
}

/// A handle that reads the feature table and the name, and calls a
/// function of the effects.
fn device_seed() -> Vec<u8> {
    Seed::default()
        // Long reports, device 1.
        .ask(&[0, 1])
        .ask(&[1])
        .reply(&[0x01])
        .reply(&[2])
        .reply(&[0x00, 0x00])
        .reply(&[0x00, 0x01])
        .reply(&[0x80, 0x71])
        .ask(&[2])
        .reply(&[NAME])
        .reply(&[2])
        .reply(b"Kb")
        .ask(&[7, 0x80, 0x71, 0, 0])
        .reply(&[EFFECTS])
        .reply(&[0xFF, 0x00, 0x02])
        .bytes(device::PLAN)
}

/// A file with lighting and one profile for a device.
fn saved_lighting_seed() -> Vec<u8> {
    let red = Effect::Static {
        color: Rgb::new(0xFF, 0, 0),
    };
    let cycle = Effect::Cycle { period_ms: 5000 };
    let lighting = Lighting::new(
        BTreeMap::from([(0, red), (1, cycle)]),
        BTreeMap::from([(1, Rgb::new(0, 0, 0xFF))]),
    );
    let mut saved = SavedLighting::default();
    assert!(saved.set("Kb", &lighting));
    assert_eq!(saved.set_profile("Kb", "Work", &lighting), Ok(true));
    saved.to_json().unwrap()
}

/// A short and a long report.
fn frame_seeds() -> [Vec<u8>; 2] {
    let mut long = vec![0x11, 0x01, EFFECTS, 0x1A, 0xFF, 0x00, 0x02];
    long.resize(20, 0);
    [vec![0x10, 0x01, 0x00, 0x1A, 0x00, 0x00, 0x5A], long]
}

fn seeds() -> Vec<(&'static str, Vec<u8>)> {
    let [short, long] = frame_seeds();
    vec![
        ("frame/short", short),
        ("frame/long", long),
        (
            "saved_lighting/lighting-and-a-profile",
            saved_lighting_seed(),
        ),
        ("device/features-and-name", device_seed()),
        ("session/effect-key-colors-and-both", session_seed()),
    ]
}

#[test]
fn session_seed_shows_lighting_on_keys_and_logo() {
    let reached = session::run(&session_seed()).unwrap();
    assert_eq!((reached.clusters, reached.zones), (2, 7));
    assert_eq!(reached.shown_in_full, 1);
    assert_eq!((reached.effects_kept, reached.key_colors_kept), (2, 1));
}

#[test]
fn device_seed_gets_an_answer_to_every_question() {
    assert_eq!(device::run(&device_seed()), 3);
}

#[test]
fn saved_lighting_seed_is_read() {
    let saved = SavedLighting::from_json(&saved_lighting_seed()).unwrap();
    assert_eq!(saved.profiles("Kb").collect::<Vec<_>>(), ["Work"]);
}

#[test]
fn frame_seeds_are_reports() {
    for seed in frame_seeds() {
        assert_eq!(chrylux_hidpp::Frame::parse(&seed).unwrap().to_bytes(), seed);
    }
}

#[test]
fn seeds_in_the_repository_are_the_ones_made_here() {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("seeds");
    let write = std::env::var_os("CHRYLUX_WRITE_SEEDS").is_some();
    for (name, bytes) in seeds() {
        let path = directory.join(name);
        if write {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &bytes).unwrap();
        }
        let kept = std::fs::read(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(kept, bytes, "{name} is not the seed that is made here");
    }
}
