// SPDX-License-Identifier: GPL-3.0-or-later

//! The lighting of each device, and the form it has in the file.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io;
use std::marker::PhantomData;
use std::str::FromStr;

use chrylux_control::Lighting;
use chrylux_lighting::Rgb;
use chrylux_lighting::effects::Effect;
use serde::de::value::MapAccessDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// For how many devices lighting is kept. The device whose lighting
/// changed longest ago makes room for one more.
pub const MAX_DEVICES: usize = 16;

/// The size of the largest file that is read. The largest content that is
/// written is smaller.
pub const MAX_FILE_BYTES: usize = 256 * 1024;

/// A device reports the length of its name in one byte.
const MAX_NAME_CHARS: usize = 255;

/// A device has at most this many clusters, by its protocol.
const MAX_EFFECTS: usize = 16;

/// A zone is named by one byte.
const MAX_KEY_COLORS: usize = 256;

/// The version of the form that is written, and the only one that is read.
const VERSION: u32 = 1;

/// The lighting the user chose for each device, by the name the device
/// reports. Devices that report the same name share their lighting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedLighting {
    /// The device whose lighting changed last comes first.
    devices: Vec<(String, Lighting)>,
}

impl SavedLighting {
    /// The lighting that is kept for the device with the name `device`.
    pub fn of(&self, device: &str) -> Option<&Lighting> {
        self.devices
            .iter()
            .find(|(name, _)| name == device)
            .map(|(_, lighting)| lighting)
    }

    /// Keeps `lighting` for the device with the name `device`, in place of
    /// what was kept for it. Returns whether that changed anything.
    ///
    /// Lighting that is empty is not kept: the device has nothing to show
    /// again then. The same holds for a name or lighting that is beyond
    /// what the file can hold, which no device gives rise to.
    pub fn set(&mut self, device: &str, lighting: &Lighting) -> bool {
        let kept = !lighting.is_empty() && fits_name(device) && fits(lighting);
        let place = self.devices.iter().position(|(name, _)| name == device);
        match (place, kept) {
            (None, false) => false,
            (Some(place), false) => {
                self.devices.remove(place);
                true
            }
            (Some(0), true) if self.of(device) == Some(lighting) => false,
            (place, true) => {
                if let Some(place) = place {
                    self.devices.remove(place);
                }
                self.devices
                    .insert(0, (device.to_owned(), lighting.clone()));
                self.devices.truncate(MAX_DEVICES);
                true
            }
        }
    }

    /// Reads what [`SavedLighting::to_json`] wrote.
    ///
    /// Everything else is refused as a whole: nothing is taken from a file
    /// of which a part is not understood.
    pub fn from_json(bytes: &[u8]) -> Result<Self, FormatError> {
        let document: Object<Document> =
            serde_json::from_slice(bytes).map_err(|error| FormatError::Syntax {
                line: error.line(),
                column: error.column(),
            })?;
        document.0.try_into()
    }

    /// The content of the file: JSON without line breaks.
    pub fn to_json(&self) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&Document::from(self))?)
    }
}

fn fits_name(name: &str) -> bool {
    let length = name.chars().count();
    (1..=MAX_NAME_CHARS).contains(&length) && !name.chars().any(char::is_control)
}

fn fits(lighting: &Lighting) -> bool {
    lighting.effects().len() <= MAX_EFFECTS && lighting.key_colors().len() <= MAX_KEY_COLORS
}

/// Why the content of a file is not the lighting of devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FormatError {
    /// The content is not JSON of the expected form. A field that is
    /// unknown, missing or of another type is such a case.
    Syntax {
        /// The line of the place that was not understood, counted from 1.
        line: usize,
        /// The column of that place, counted from 1.
        column: usize,
    },
    /// The file has the form of another version of the application.
    Version(u32),
    /// The form is right, and what it says is not allowed, for the reason
    /// given.
    Invalid(&'static str),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { line, column } => write!(
                f,
                "the content is not understood at line {line}, column {column}"
            ),
            Self::Version(version) => {
                write!(f, "the content has version {version}, not {VERSION}")
            }
            Self::Invalid(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for FormatError {}

/// A value that is written as a JSON object and read from one only.
///
/// What is derived for a type with named fields also reads it from a list
/// of its values in the order of the fields. The file has one form, so
/// that is refused here.
#[derive(Debug, Clone, Copy)]
struct Object<T>(T);

impl<T: Serialize> Serialize for Object<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

/// The whole file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    devices: Vec<Object<DeviceEntry>>,
}

/// The lighting of one device.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceEntry {
    name: String,
    effects: Vec<Object<EffectEntry>>,
    keys: Vec<Object<KeyEntry>>,
}

/// The effect of one cluster.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EffectEntry {
    cluster: u8,
    effect: Object<SavedEffect>,
}

/// An effect with its settings.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SavedEffect {
    /// A variant with braces, so that unknown fields are refused here as
    /// well.
    Off {},
    Static {
        color: Color,
    },
    Breathe {
        color: Color,
        period_ms: u16,
    },
    Cycle {
        period_ms: u16,
    },
}

impl From<Effect> for SavedEffect {
    fn from(effect: Effect) -> Self {
        match effect {
            Effect::Off => Self::Off {},
            Effect::Static { color } => Self::Static {
                color: Color(color),
            },
            Effect::Breathe { color, period_ms } => Self::Breathe {
                color: Color(color),
                period_ms,
            },
            Effect::Cycle { period_ms } => Self::Cycle { period_ms },
        }
    }
}

impl From<SavedEffect> for Effect {
    fn from(effect: SavedEffect) -> Self {
        match effect {
            SavedEffect::Off {} => Self::Off,
            SavedEffect::Static { color } => Self::Static { color: color.0 },
            SavedEffect::Breathe { color, period_ms } => Self::Breathe {
                color: color.0,
                period_ms,
            },
            SavedEffect::Cycle { period_ms } => Self::Cycle { period_ms },
        }
    }
}

/// The color of one zone.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyEntry {
    zone: u8,
    color: Color,
}

/// A color, written as `#rrggbb`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
struct Color(Rgb);

impl TryFrom<String> for Color {
    type Error = <Rgb as FromStr>::Err;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse().map(Self)
    }
}

impl From<Color> for String {
    fn from(color: Color) -> Self {
        color.0.to_string()
    }
}

impl From<&SavedLighting> for Document {
    fn from(saved: &SavedLighting) -> Self {
        let devices = saved
            .devices
            .iter()
            .map(|(name, lighting)| {
                Object(DeviceEntry {
                    name: name.clone(),
                    effects: lighting
                        .effects()
                        .iter()
                        .map(|(cluster, effect)| {
                            Object(EffectEntry {
                                cluster: *cluster,
                                effect: Object((*effect).into()),
                            })
                        })
                        .collect(),
                    keys: lighting
                        .key_colors()
                        .iter()
                        .map(|(zone, color)| {
                            Object(KeyEntry {
                                zone: *zone,
                                color: Color(*color),
                            })
                        })
                        .collect(),
                })
            })
            .collect();
        Self {
            version: VERSION,
            devices,
        }
    }
}

impl TryFrom<Document> for SavedLighting {
    type Error = FormatError;

    fn try_from(document: Document) -> Result<Self, Self::Error> {
        if document.version != VERSION {
            return Err(FormatError::Version(document.version));
        }
        if document.devices.len() > MAX_DEVICES {
            return Err(FormatError::Invalid("there are too many devices"));
        }
        let mut names = HashSet::new();
        let mut devices = Vec::with_capacity(document.devices.len());
        for Object(entry) in document.devices {
            if !fits_name(&entry.name) {
                return Err(FormatError::Invalid(
                    "a device has a name that no device reports",
                ));
            }
            if !names.insert(entry.name.clone()) {
                return Err(FormatError::Invalid("a device is there twice"));
            }
            if entry.effects.len() > MAX_EFFECTS {
                return Err(FormatError::Invalid("a device has too many effects"));
            }
            if entry.keys.len() > MAX_KEY_COLORS {
                return Err(FormatError::Invalid("a device has too many key colors"));
            }
            let mut effects = BTreeMap::new();
            for Object(EffectEntry { cluster, effect }) in entry.effects {
                if effects.insert(cluster, Effect::from(effect.0)).is_some() {
                    return Err(FormatError::Invalid("a cluster is there twice"));
                }
            }
            let mut key_colors = BTreeMap::new();
            for Object(KeyEntry { zone, color }) in entry.keys {
                if key_colors.insert(zone, color.0).is_some() {
                    return Err(FormatError::Invalid("a zone is there twice"));
                }
            }
            let lighting = Lighting::new(effects, key_colors);
            if lighting.is_empty() {
                return Err(FormatError::Invalid("a device has no lighting"));
            }
            devices.push((entry.name, lighting));
        }
        Ok(Self { devices })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RED: Rgb = Rgb::new(0xFF, 0, 0);

    fn effects(effects: &[(u8, Effect)]) -> Lighting {
        Lighting::new(effects.iter().copied().collect(), BTreeMap::new())
    }

    pub(crate) fn static_red() -> Lighting {
        effects(&[(0, Effect::Static { color: RED })])
    }

    fn read(json: &str) -> Result<SavedLighting, FormatError> {
        SavedLighting::from_json(json.as_bytes())
    }

    /// A file with one device, from its effects and its key colors.
    fn one_device(effects: &str, keys: &str) -> String {
        format!(
            r#"{{"version":1,"devices":[{{"name":"Kb","effects":[{effects}],"keys":[{keys}]}}]}}"#
        )
    }

    const STATIC: &str = r##"{"cluster":0,"effect":{"kind":"static","color":"#ff0000"}}"##;

    #[test]
    fn lighting_is_written_in_a_fixed_form_and_read_back() {
        let keyboard = Lighting::new(
            BTreeMap::from([
                (
                    0,
                    Effect::Static {
                        color: Rgb::new(0, 0, 0),
                    },
                ),
                (
                    1,
                    Effect::Breathe {
                        color: Rgb::new(0, 0xA0, 0xFF),
                        period_ms: 3_000,
                    },
                ),
            ]),
            BTreeMap::from([(4, RED), (9, Rgb::new(0xFF, 0xD2, 0x3F))]),
        );
        let mouse = effects(&[(0, Effect::Off), (1, Effect::Cycle { period_ms: 20_000 })]);

        let mut saved = SavedLighting::default();
        assert!(saved.set("Mouse", &mouse));
        assert!(saved.set("Kb \"1\"", &keyboard));

        let json = saved.to_json().unwrap();
        assert_eq!(
            String::from_utf8(json.clone()).unwrap(),
            concat!(
                r#"{"version":1,"devices":["#,
                r#"{"name":"Kb \"1\"","effects":["#,
                r##"{"cluster":0,"effect":{"kind":"static","color":"#000000"}},"##,
                r##"{"cluster":1,"effect":{"kind":"breathe","color":"#00a0ff","period_ms":3000}}"##,
                r##"],"keys":[{"zone":4,"color":"#ff0000"},{"zone":9,"color":"#ffd23f"}]},"##,
                r#"{"name":"Mouse","effects":["#,
                r#"{"cluster":0,"effect":{"kind":"off"}},"#,
                r#"{"cluster":1,"effect":{"kind":"cycle","period_ms":20000}}"#,
                r#"],"keys":[]}"#,
                r#"]}"#,
            )
        );

        let read = SavedLighting::from_json(&json).unwrap();
        assert_eq!(read, saved);
        assert_eq!(read.of("Kb \"1\""), Some(&keyboard));
        assert_eq!(read.of("Mouse"), Some(&mouse));
        assert_eq!(read.of("mouse"), None);
    }

    #[test]
    fn file_without_devices_is_read_as_nothing_kept() {
        assert_eq!(
            read(r#"{"version":1,"devices":[]}"#),
            Ok(SavedLighting::default())
        );
        assert_eq!(
            String::from_utf8(SavedLighting::default().to_json().unwrap()).unwrap(),
            r#"{"version":1,"devices":[]}"#
        );
    }

    #[test]
    fn content_of_another_form_is_refused_as_a_whole() {
        let wrong_form = [
            String::new(),
            "null".to_owned(),
            "[]".to_owned(),
            "lighting".to_owned(),
            r#"{"version":1}"#.to_owned(),
            r#"{"devices":[]}"#.to_owned(),
            r#"{"version":"1","devices":[]}"#.to_owned(),
            r#"{"version":-1,"devices":[]}"#.to_owned(),
            r#"{"version":1,"devices":{}}"#.to_owned(),
            r#"{"version":1,"devices":[],"run":"calc.exe"}"#.to_owned(),
            r#"{"version":1,"version":1,"devices":[]}"#.to_owned(),
            r#"{"version":1,"devices":[]} {}"#.to_owned(),
            r#"{"version":1,"devices":[]}x"#.to_owned(),
            r#"{"version":1,"devices":[{"name":"Kb","effects":[]}]}"#.to_owned(),
            r#"{"version":1,"devices":[{"name":7,"effects":[],"keys":[]}]}"#.to_owned(),
            r#"{"version":1,"devices":[{"name":"Kb","effects":[],"keys":[],"path":"x"}]}"#
                .to_owned(),
            one_device(r#"{"cluster":0}"#, ""),
            one_device(
                r#"{"cluster":0,"effect":{"kind":"off"},"bytes":[16,1]}"#,
                "",
            ),
            one_device(r#"{"cluster":256,"effect":{"kind":"off"}}"#, ""),
            one_device(r#"{"cluster":-1,"effect":{"kind":"off"}}"#, ""),
            one_device(r#"{"cluster":"0","effect":{"kind":"off"}}"#, ""),
            one_device(r#"{"cluster":0,"effect":"off"}"#, ""),
            one_device(r#"{"cluster":0,"effect":{}}"#, ""),
            one_device(r#"{"cluster":0,"effect":{"kind":"wave"}}"#, ""),
            one_device(
                r#"{"cluster":0,"effect":{"kind":"off","color":"000000"}}"#,
                "",
            ),
            one_device(r#"{"cluster":0,"effect":{"kind":"static"}}"#, ""),
            one_device(
                r#"{"cluster":0,"effect":{"kind":"static","color":"red"}}"#,
                "",
            ),
            one_device(
                r#"{"cluster":0,"effect":{"kind":"static","color":255}}"#,
                "",
            ),
            one_device(
                r#"{"cluster":0,"effect":{"kind":"static","color":"ff0000","period_ms":1}}"#,
                "",
            ),
            one_device(r#"{"cluster":0,"effect":{"kind":"cycle"}}"#, ""),
            one_device(
                r#"{"cluster":0,"effect":{"kind":"cycle","period_ms":65536}}"#,
                "",
            ),
            one_device(
                r#"{"cluster":0,"effect":{"kind":"cycle","periodMs":3000}}"#,
                "",
            ),
            one_device(STATIC, r#"{"zone":1}"#),
            one_device(STATIC, r#"{"zone":256,"color":"ff0000"}"#),
            one_device(STATIC, r#"{"zone":1,"color":"ff00"}"#),
            one_device(STATIC, r#"{"zone":1,"color":"ff0000","extra":1}"#),
            // The values of an object in the order of its fields, as a list.
            r#"[1,[]]"#.to_owned(),
            format!(r#"{{"version":1,"devices":[["Kb",[{STATIC}],[]]]}}"#),
            one_device(r#"[0,{"kind":"off"}]"#, ""),
            one_device(r#"{"cluster":0,"effect":["off"]}"#, ""),
            one_device(r#"{"cluster":0,"effect":["cycle",3000]}"#, ""),
            one_device(STATIC, r#"[1,"ff0000"]"#),
        ];
        for json in wrong_form {
            assert!(
                matches!(read(&json), Err(FormatError::Syntax { .. })),
                "{json}"
            );
        }
    }

    #[test]
    fn right_form_with_content_that_is_not_allowed_is_refused() {
        assert_eq!(
            read(r#"{"version":2,"devices":[]}"#),
            Err(FormatError::Version(2))
        );
        assert_eq!(
            read(r#"{"version":0,"devices":[]}"#),
            Err(FormatError::Version(0))
        );

        let device = |name: &str| {
            format!(
                r#"{{"name":{},"effects":[{STATIC}],"keys":[]}}"#,
                serde_json::json!(name)
            )
        };
        let file =
            |devices: &[String]| format!(r#"{{"version":1,"devices":[{}]}}"#, devices.join(","));
        let invalid = |json: &str| match read(json) {
            Err(FormatError::Invalid(reason)) => reason,
            other => panic!("{json}: {other:?}"),
        };

        let many: Vec<String> = (0..=MAX_DEVICES)
            .map(|n| device(&format!("Kb {n}")))
            .collect();
        assert!(read(&file(&many[..MAX_DEVICES])).is_ok());
        assert_eq!(invalid(&file(&many)), "there are too many devices");

        assert_eq!(
            invalid(&file(&[device("Kb"), device("Kb")])),
            "a device is there twice"
        );
        for name in [String::new(), "Kb\u{1b}[2J".to_owned(), "k".repeat(256)] {
            assert_eq!(
                invalid(&file(&[device(&name)])),
                "a device has a name that no device reports"
            );
        }
        assert!(read(&file(&[device(&"\u{fffd}".repeat(255))])).is_ok());

        assert_eq!(invalid(&one_device("", "")), "a device has no lighting");
        assert_eq!(
            invalid(&one_device(&format!("{STATIC},{STATIC}"), "")),
            "a cluster is there twice"
        );
        let key = r#"{"zone":3,"color":"00ff00"}"#;
        assert_eq!(
            invalid(&one_device("", &format!("{key},{key}"))),
            "a zone is there twice"
        );
        let effect =
            |cluster: usize| format!(r#"{{"cluster":{cluster},"effect":{{"kind":"off"}}}}"#);
        let effects: Vec<String> = (0..=MAX_EFFECTS).map(effect).collect();
        assert!(read(&one_device(&effects[..MAX_EFFECTS].join(","), "")).is_ok());
        assert_eq!(
            invalid(&one_device(&effects.join(","), "")),
            "a device has too many effects"
        );
        let keys = vec![key; MAX_KEY_COLORS + 1].join(",");
        assert_eq!(
            invalid(&one_device("", &keys)),
            "a device has too many key colors"
        );
    }

    #[test]
    fn colors_are_read_with_or_without_the_hash() {
        let saved = read(&one_device(
            r#"{"cluster":0,"effect":{"kind":"static","color":"FF0000"}}"#,
            "",
        ))
        .unwrap();
        assert_eq!(saved.of("Kb"), Some(&static_red()));
    }

    #[test]
    fn lighting_that_is_set_takes_the_place_of_what_was_kept() {
        let off = effects(&[(0, Effect::Off)]);
        let mut saved = SavedLighting::default();

        assert!(saved.set("A", &static_red()));
        assert!(!saved.set("A", &static_red()));
        assert!(saved.set("B", &off));
        // The same lighting, and the device is no longer the last one.
        assert!(saved.set("A", &static_red()));
        assert!(saved.set("A", &off));
        assert_eq!(saved.of("A"), Some(&off));
        assert_eq!(saved.of("B"), Some(&off));
        assert_eq!(saved.devices.len(), 2);

        // Nothing to show again: the device is no longer kept.
        assert!(saved.set("A", &Lighting::default()));
        assert!(!saved.set("A", &Lighting::default()));
        assert_eq!(saved.of("A"), None);
        assert_eq!(saved.devices.len(), 1);
    }

    #[test]
    fn device_whose_lighting_changed_longest_ago_makes_room() {
        let mut saved = SavedLighting::default();
        for number in 0..MAX_DEVICES {
            assert!(saved.set(&format!("Kb {number}"), &static_red()));
        }
        // The first one is used again, so the second one is the oldest.
        assert!(saved.set("Kb 0", &effects(&[(0, Effect::Off)])));
        assert!(saved.set("One more", &static_red()));

        assert_eq!(saved.devices.len(), MAX_DEVICES);
        assert!(saved.of("Kb 0").is_some());
        assert!(saved.of("Kb 1").is_none());
        assert!(saved.of("Kb 2").is_some());
        assert!(saved.of("One more").is_some());
    }

    #[test]
    fn name_or_lighting_beyond_the_limits_is_not_kept() {
        let mut saved = SavedLighting::default();
        assert!(!saved.set("", &static_red()));
        assert!(!saved.set("Kb\n", &static_red()));
        assert!(!saved.set(&"k".repeat(MAX_NAME_CHARS + 1), &static_red()));
        let many: Vec<(u8, Effect)> = (0..=16).map(|cluster| (cluster, Effect::Off)).collect();
        assert!(!saved.set("Kb", &effects(&many)));
        assert_eq!(saved, SavedLighting::default());

        // And it takes away what was kept for the device.
        assert!(saved.set("Kb", &static_red()));
        assert!(saved.set("Kb", &effects(&many)));
        assert_eq!(saved.of("Kb"), None);
    }

    /// The largest content there can be.
    pub(crate) fn largest() -> SavedLighting {
        let breathe = Effect::Breathe {
            color: Rgb::new(0xFF, 0xFF, 0xFF),
            period_ms: u16::MAX,
        };
        let lighting = Lighting::new(
            (0..16).map(|cluster| (cluster + 240, breathe)).collect(),
            (0..=u8::MAX).map(|zone| (zone, RED)).collect(),
        );
        let mut saved = SavedLighting::default();
        for number in 0..MAX_DEVICES {
            // The longest name, of the characters that take the most room.
            let mut name = "\u{10FFFF}".repeat(MAX_NAME_CHARS - 2);
            name.push_str(&format!("{number:02}"));
            assert!(saved.set(&name, &lighting));
        }
        saved
    }

    #[test]
    fn largest_content_fits_into_the_largest_file_that_is_read() {
        let saved = largest();
        let json = saved.to_json().unwrap();
        assert!(json.len() > MAX_FILE_BYTES / 2, "{}", json.len());
        assert!(json.len() <= MAX_FILE_BYTES, "{}", json.len());
        assert_eq!(SavedLighting::from_json(&json), Ok(saved));
    }
}
