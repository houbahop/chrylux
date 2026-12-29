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
/// changed longest ago makes room for one more, unless it has profiles.
pub const MAX_DEVICES: usize = 16;

/// How many profiles a device can have.
pub const MAX_PROFILES: usize = 16;

/// The size of the largest file that is read. The largest content that is
/// written is smaller.
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;

/// A device reports the length of its name in one byte.
const MAX_NAME_CHARS: usize = 255;

/// The longest name of a profile.
const MAX_PROFILE_NAME_CHARS: usize = 40;

/// A device has at most this many clusters, by its protocol.
const MAX_EFFECTS: usize = 16;

/// A zone is named by one byte.
const MAX_KEY_COLORS: usize = 256;

/// The version of the form that is written.
const VERSION: u32 = 2;

/// The version before profiles, which is still read.
const VERSION_WITHOUT_PROFILES: u32 = 1;

/// What is kept for one device.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Device {
    name: String,
    /// What the user chose last. Empty if there is nothing to show again.
    lighting: Lighting,
    /// Lighting the user gave a name, in the order of the names.
    profiles: Vec<(String, Lighting)>,
}

impl Device {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            lighting: Lighting::default(),
            profiles: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.lighting.is_empty() && self.profiles.is_empty()
    }
}

/// One device that something is kept for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptDevice<'a> {
    /// The name the device reports.
    pub name: &'a str,
    /// Whether lighting is kept to be shown again on the device.
    pub has_lighting: bool,
    /// How many profiles the device has.
    pub profiles: usize,
}

/// The lighting the user chose for each device, and the profiles of each
/// device, by the name the device reports. Devices that report the same
/// name share both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedLighting {
    /// The device whose lighting changed last comes first.
    devices: Vec<Device>,
}

impl SavedLighting {
    fn place(&self, device: &str) -> Option<usize> {
        self.devices.iter().position(|kept| kept.name == device)
    }

    fn device(&self, device: &str) -> Option<&Device> {
        self.devices.iter().find(|kept| kept.name == device)
    }

    /// Makes room for one more device, by giving up the one without
    /// profiles whose lighting changed longest ago. Returns whether there
    /// is room.
    fn make_room(&mut self) -> bool {
        if self.devices.len() < MAX_DEVICES {
            return true;
        }
        match self
            .devices
            .iter()
            .rposition(|kept| kept.profiles.is_empty())
        {
            Some(oldest) => {
                self.devices.remove(oldest);
                true
            }
            None => false,
        }
    }

    /// The devices something is kept for. The device whose lighting
    /// changed last comes first.
    pub fn devices(&self) -> impl Iterator<Item = KeptDevice<'_>> {
        self.devices.iter().map(|kept| KeptDevice {
            name: &kept.name,
            has_lighting: !kept.lighting.is_empty(),
            profiles: kept.profiles.len(),
        })
    }

    /// Gives up everything that is kept for the device with the name
    /// `device`: its lighting and its profiles. Returns whether there was
    /// anything.
    pub fn forget(&mut self, device: &str) -> bool {
        match self.place(device) {
            Some(place) => {
                self.devices.remove(place);
                true
            }
            None => false,
        }
    }

    /// The lighting that is kept to be shown again on the device with the
    /// name `device`.
    pub fn of(&self, device: &str) -> Option<&Lighting> {
        self.device(device)
            .map(|kept| &kept.lighting)
            .filter(|lighting| !lighting.is_empty())
    }

    /// Keeps `lighting` to be shown again on the device with the name
    /// `device`, in place of what was kept for that. Returns whether that
    /// changed anything. The profiles of the device stay as they are.
    ///
    /// Lighting that is empty is not kept: the device has nothing to show
    /// again then. The same holds for a name or lighting that is beyond
    /// what the file can hold, which no device gives rise to, and for one
    /// device more than there is room for.
    pub fn set(&mut self, device: &str, lighting: &Lighting) -> bool {
        let kept = !lighting.is_empty() && fits_name(device) && fits(lighting);
        let place = self.place(device);
        let Some(place) = place else {
            if !kept || !self.make_room() {
                return false;
            }
            let mut new = Device::new(device);
            new.lighting = lighting.clone();
            self.devices.insert(0, new);
            return true;
        };
        let mut known = self.devices.remove(place);
        let wanted = if kept {
            lighting.clone()
        } else {
            Lighting::default()
        };
        // A device that got lighting is the one that changed last.
        let moved = kept && place != 0;
        let changed = known.lighting != wanted || moved;
        known.lighting = wanted;
        if !known.is_empty() {
            self.devices.insert(if kept { 0 } else { place }, known);
        }
        changed
    }

    /// The names of the profiles of the device with the name `device`, in
    /// their order.
    pub fn profiles(&self, device: &str) -> impl Iterator<Item = &str> {
        self.device(device)
            .into_iter()
            .flat_map(|kept| kept.profiles.iter().map(|(name, _)| name.as_str()))
    }

    /// The lighting of the profile `name` of the device with the name
    /// `device`.
    pub fn profile(&self, device: &str, name: &str) -> Option<&Lighting> {
        self.device(device)?
            .profiles
            .iter()
            .find(|(profile, _)| profile == name)
            .map(|(_, lighting)| lighting)
    }

    /// Keeps `lighting` as the profile `name` of the device with the name
    /// `device`, in place of a profile of that name. Returns whether that
    /// changed anything.
    pub fn set_profile(
        &mut self,
        device: &str,
        name: &str,
        lighting: &Lighting,
    ) -> Result<bool, ProfileError> {
        if !fits_profile_name(name) {
            return Err(ProfileError::Name);
        }
        if lighting.is_empty() {
            return Err(ProfileError::NoLighting);
        }
        if !fits_name(device) || !fits(lighting) {
            return Err(ProfileError::NotKept);
        }
        let place = match self.place(device) {
            Some(place) => place,
            None => {
                if !self.make_room() {
                    return Err(ProfileError::TooManyDevices);
                }
                self.devices.push(Device::new(device));
                self.devices.len() - 1
            }
        };
        let Some(known) = self.devices.get_mut(place) else {
            return Err(ProfileError::NotKept);
        };
        match known
            .profiles
            .binary_search_by(|(profile, _)| profile.as_str().cmp(name))
        {
            Ok(found) => {
                let Some((_, kept)) = known.profiles.get_mut(found) else {
                    return Err(ProfileError::NotKept);
                };
                let changed = kept != lighting;
                *kept = lighting.clone();
                Ok(changed)
            }
            Err(_) if known.profiles.len() >= MAX_PROFILES => {
                // A device that was added for this profile has nothing.
                if known.is_empty() {
                    self.devices.remove(place);
                }
                Err(ProfileError::TooManyProfiles)
            }
            Err(position) => {
                known
                    .profiles
                    .insert(position, (name.to_owned(), lighting.clone()));
                Ok(true)
            }
        }
    }

    /// Gives up the profile `name` of the device with the name `device`.
    /// Returns whether there was one.
    pub fn remove_profile(&mut self, device: &str, name: &str) -> bool {
        let Some(place) = self.place(device) else {
            return false;
        };
        let Some(known) = self.devices.get_mut(place) else {
            return false;
        };
        let before = known.profiles.len();
        known.profiles.retain(|(profile, _)| profile != name);
        let removed = known.profiles.len() != before;
        if known.is_empty() {
            self.devices.remove(place);
        }
        removed
    }

    /// Reads what [`SavedLighting::to_json`] wrote, also in the form it
    /// had before there were profiles.
    ///
    /// Everything else is refused as a whole: nothing is taken from a file
    /// of which a part is not understood.
    pub fn from_json(bytes: &[u8]) -> Result<Self, FormatError> {
        let syntax = |error: serde_json::Error| FormatError::Syntax {
            line: error.line(),
            column: error.column(),
        };
        let version = serde_json::from_slice::<Object<Versioned>>(bytes)
            .map_err(syntax)?
            .0
            .version;
        match version {
            VERSION => serde_json::from_slice::<Object<Document>>(bytes)
                .map_err(syntax)?
                .0
                .try_into(),
            VERSION_WITHOUT_PROFILES => {
                serde_json::from_slice::<Object<DocumentWithoutProfiles>>(bytes)
                    .map_err(syntax)
                    .map(|document| Document::from(document.0))?
                    .try_into()
            }
            other => Err(FormatError::Version(other)),
        }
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

/// A name the user gave: short, on one line, and without blanks at its
/// ends, where they could not be seen.
fn fits_profile_name(name: &str) -> bool {
    let length = name.chars().count();
    (1..=MAX_PROFILE_NAME_CHARS).contains(&length)
        && !name.chars().any(char::is_control)
        && name.trim() == name
}

fn fits(lighting: &Lighting) -> bool {
    lighting.effects().len() <= MAX_EFFECTS && lighting.key_colors().len() <= MAX_KEY_COLORS
}

/// Why lighting was not kept as a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProfileError {
    /// The name is empty, longer than 40 characters, has a control
    /// character in it or a blank at one of its ends.
    Name,
    /// There is no lighting to keep.
    NoLighting,
    /// The device has as many profiles as it can have.
    TooManyProfiles,
    /// Every device there is room for has profiles.
    TooManyDevices,
    /// The name of the device or the lighting is beyond what the file can
    /// hold, which no device gives rise to.
    NotKept,
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name => write!(
                f,
                "the name of a profile has 1 to {MAX_PROFILE_NAME_CHARS} characters \
                 and no blank at its ends"
            ),
            Self::NoLighting => f.write_str("there is no lighting to keep as a profile"),
            Self::TooManyProfiles => {
                write!(f, "a device can have {MAX_PROFILES} profiles")
            }
            Self::TooManyDevices => {
                write!(f, "profiles can be kept for {MAX_DEVICES} devices")
            }
            Self::NotKept => f.write_str("the lighting of this device cannot be kept"),
        }
    }
}

impl std::error::Error for ProfileError {}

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

/// The part every version of the file has. The rest is read once the
/// version is known.
#[derive(Debug, Deserialize)]
struct Versioned {
    version: u32,
}

/// The whole file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    devices: Vec<Object<DeviceEntry>>,
}

/// What is kept for one device: the lighting to show again, which can be
/// none, and its profiles.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceEntry {
    name: String,
    effects: Vec<Object<EffectEntry>>,
    keys: Vec<Object<KeyEntry>>,
    profiles: Vec<Object<ProfileEntry>>,
}

/// Lighting with a name the user gave it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileEntry {
    name: String,
    effects: Vec<Object<EffectEntry>>,
    keys: Vec<Object<KeyEntry>>,
}

/// The whole file in the form before there were profiles.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentWithoutProfiles {
    #[allow(dead_code, reason = "read to refuse a file without it")]
    version: u32,
    devices: Vec<Object<DeviceEntryWithoutProfiles>>,
}

/// The lighting of one device in that form.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceEntryWithoutProfiles {
    name: String,
    effects: Vec<Object<EffectEntry>>,
    keys: Vec<Object<KeyEntry>>,
}

impl From<DocumentWithoutProfiles> for Document {
    fn from(document: DocumentWithoutProfiles) -> Self {
        let devices = document
            .devices
            .into_iter()
            .map(|Object(entry)| {
                Object(DeviceEntry {
                    name: entry.name,
                    effects: entry.effects,
                    keys: entry.keys,
                    profiles: Vec::new(),
                })
            })
            .collect();
        Self {
            version: VERSION,
            devices,
        }
    }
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

fn effect_entries(lighting: &Lighting) -> Vec<Object<EffectEntry>> {
    lighting
        .effects()
        .iter()
        .map(|(cluster, effect)| {
            Object(EffectEntry {
                cluster: *cluster,
                effect: Object((*effect).into()),
            })
        })
        .collect()
}

fn key_entries(lighting: &Lighting) -> Vec<Object<KeyEntry>> {
    lighting
        .key_colors()
        .iter()
        .map(|(zone, color)| {
            Object(KeyEntry {
                zone: *zone,
                color: Color(*color),
            })
        })
        .collect()
}

impl From<&SavedLighting> for Document {
    fn from(saved: &SavedLighting) -> Self {
        let devices = saved
            .devices
            .iter()
            .map(|device| {
                Object(DeviceEntry {
                    name: device.name.clone(),
                    effects: effect_entries(&device.lighting),
                    keys: key_entries(&device.lighting),
                    profiles: device
                        .profiles
                        .iter()
                        .map(|(name, lighting)| {
                            Object(ProfileEntry {
                                name: name.clone(),
                                effects: effect_entries(lighting),
                                keys: key_entries(lighting),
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

/// The lighting that `effects` and `keys` describe, if it is within the
/// limits and names no cluster and no zone twice.
fn lighting_from(
    effects: Vec<Object<EffectEntry>>,
    keys: Vec<Object<KeyEntry>>,
) -> Result<Lighting, FormatError> {
    if effects.len() > MAX_EFFECTS {
        return Err(FormatError::Invalid("there are too many effects"));
    }
    if keys.len() > MAX_KEY_COLORS {
        return Err(FormatError::Invalid("there are too many key colors"));
    }
    let mut by_cluster = BTreeMap::new();
    for Object(EffectEntry { cluster, effect }) in effects {
        if by_cluster.insert(cluster, Effect::from(effect.0)).is_some() {
            return Err(FormatError::Invalid("a cluster is there twice"));
        }
    }
    let mut by_zone = BTreeMap::new();
    for Object(KeyEntry { zone, color }) in keys {
        if by_zone.insert(zone, color.0).is_some() {
            return Err(FormatError::Invalid("a zone is there twice"));
        }
    }
    Ok(Lighting::new(by_cluster, by_zone))
}

impl TryFrom<Document> for SavedLighting {
    type Error = FormatError;

    fn try_from(document: Document) -> Result<Self, Self::Error> {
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
            if entry.profiles.len() > MAX_PROFILES {
                return Err(FormatError::Invalid("a device has too many profiles"));
            }
            let lighting = lighting_from(entry.effects, entry.keys)?;
            let mut profiles = Vec::with_capacity(entry.profiles.len());
            for Object(profile) in entry.profiles {
                if !fits_profile_name(&profile.name) {
                    return Err(FormatError::Invalid(
                        "a profile has a name that cannot be given",
                    ));
                }
                let kept = lighting_from(profile.effects, profile.keys)?;
                if kept.is_empty() {
                    return Err(FormatError::Invalid("a profile has no lighting"));
                }
                profiles.push((profile.name, kept));
            }
            profiles.sort_by(|(a, _), (b, _)| a.cmp(b));
            if profiles.windows(2).any(|pair| match pair {
                [(a, _), (b, _)] => a == b,
                _ => false,
            }) {
                return Err(FormatError::Invalid("a profile is there twice"));
            }
            let device = Device {
                name: entry.name,
                lighting,
                profiles,
            };
            if device.is_empty() {
                return Err(FormatError::Invalid("a device has nothing kept"));
            }
            devices.push(device);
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
            r#"{{"version":2,"devices":[{{"name":"Kb","effects":[{effects}],"keys":[{keys}],"profiles":[]}}]}}"#
        )
    }

    /// A file with one device that has lighting and the given profiles.
    fn with_profiles(profiles: &str) -> String {
        format!(
            r#"{{"version":2,"devices":[{{"name":"Kb","effects":[{STATIC}],"keys":[],"profiles":[{profiles}]}}]}}"#
        )
    }

    const STATIC: &str = r##"{"cluster":0,"effect":{"kind":"static","color":"#ff0000"}}"##;

    #[test]
    fn devices_are_listed_with_what_is_kept_for_them_and_can_be_forgotten() {
        let mut saved = SavedLighting::default();
        assert_eq!(saved.devices().count(), 0);
        saved.set_profile("Mouse", "Work", &static_red()).unwrap();
        saved.set_profile("Mouse", "Play", &static_red()).unwrap();
        saved.set("Kb", &static_red());
        let kept = |name, has_lighting, profiles| KeptDevice {
            name,
            has_lighting,
            profiles,
        };
        // The device whose lighting changed last comes first.
        assert_eq!(
            saved.devices().collect::<Vec<_>>(),
            [kept("Kb", true, 0), kept("Mouse", false, 2)]
        );

        // A device that is not kept leaves everything as it is.
        assert!(!saved.forget("Other"));
        assert_eq!(saved.devices().count(), 2);

        assert!(saved.forget("Mouse"));
        assert_eq!(saved.devices().collect::<Vec<_>>(), [kept("Kb", true, 0)]);
        assert_eq!(saved.profiles("Mouse").count(), 0);
        assert_eq!(saved.of("Kb"), Some(&static_red()));
        // What is written holds nothing of the device any more.
        let written = String::from_utf8(saved.to_json().unwrap()).unwrap();
        assert!(!written.contains("Mouse"));
        assert_eq!(read(&written), Ok(saved));
    }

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
        assert_eq!(saved.set_profile("Mouse", "Work", &static_red()), Ok(true));
        assert_eq!(saved.set_profile("Mouse", "Dark", &mouse), Ok(true));

        let json = saved.to_json().unwrap();
        assert_eq!(
            String::from_utf8(json.clone()).unwrap(),
            concat!(
                r#"{"version":2,"devices":["#,
                r#"{"name":"Kb \"1\"","effects":["#,
                r##"{"cluster":0,"effect":{"kind":"static","color":"#000000"}},"##,
                r##"{"cluster":1,"effect":{"kind":"breathe","color":"#00a0ff","period_ms":3000}}"##,
                r##"],"keys":[{"zone":4,"color":"#ff0000"},{"zone":9,"color":"#ffd23f"}],"##,
                r#""profiles":[]},"#,
                r#"{"name":"Mouse","effects":["#,
                r#"{"cluster":0,"effect":{"kind":"off"}},"#,
                r#"{"cluster":1,"effect":{"kind":"cycle","period_ms":20000}}"#,
                r#"],"keys":[],"profiles":["#,
                r#"{"name":"Dark","effects":["#,
                r#"{"cluster":0,"effect":{"kind":"off"}},"#,
                r#"{"cluster":1,"effect":{"kind":"cycle","period_ms":20000}}"#,
                r#"],"keys":[]},"#,
                r#"{"name":"Work","effects":["#,
                r##"{"cluster":0,"effect":{"kind":"static","color":"#ff0000"}}"##,
                r#"],"keys":[]}"#,
                r#"]}"#,
                r#"]}"#,
            )
        );

        let read = SavedLighting::from_json(&json).unwrap();
        assert_eq!(read, saved);
        assert_eq!(read.of("Kb \"1\""), Some(&keyboard));
        assert_eq!(read.of("Mouse"), Some(&mouse));
        assert_eq!(read.of("mouse"), None);
        assert_eq!(read.profiles("Mouse").collect::<Vec<_>>(), ["Dark", "Work"]);
        assert_eq!(read.profile("Mouse", "Work"), Some(&static_red()));
        assert_eq!(read.profile("Mouse", "work"), None);
        assert_eq!(read.profiles("Kb \"1\"").count(), 0);
    }

    #[test]
    fn file_without_devices_is_read_as_nothing_kept() {
        assert_eq!(
            read(r#"{"version":2,"devices":[]}"#),
            Ok(SavedLighting::default())
        );
        assert_eq!(
            String::from_utf8(SavedLighting::default().to_json().unwrap()).unwrap(),
            r#"{"version":2,"devices":[]}"#
        );
    }

    #[test]
    fn content_of_another_form_is_refused_as_a_whole() {
        let wrong_form = [
            String::new(),
            "null".to_owned(),
            "[]".to_owned(),
            "lighting".to_owned(),
            r#"{"version":2}"#.to_owned(),
            r#"{"devices":[]}"#.to_owned(),
            r#"{"version":"2","devices":[]}"#.to_owned(),
            r#"{"version":-1,"devices":[]}"#.to_owned(),
            r#"{"version":2,"devices":{}}"#.to_owned(),
            r#"{"version":2,"devices":[],"run":"calc.exe"}"#.to_owned(),
            r#"{"version":2,"version":2,"devices":[]}"#.to_owned(),
            r#"{"version":2,"devices":[]} {}"#.to_owned(),
            r#"{"version":2,"devices":[]}x"#.to_owned(),
            r#"{"version":2,"devices":[{"name":"Kb","effects":[],"profiles":[]}]}"#.to_owned(),
            r#"{"version":2,"devices":[{"name":7,"effects":[],"keys":[],"profiles":[]}]}"#
                .to_owned(),
            r#"{"version":2,"devices":[{"name":"Kb","effects":[],"keys":[],"profiles":[],"path":"x"}]}"#
                .to_owned(),
            // Each version in the form of the other one.
            format!(r#"{{"version":2,"devices":[{{"name":"Kb","effects":[{STATIC}],"keys":[]}}]}}"#),
            format!(
                r#"{{"version":1,"devices":[{{"name":"Kb","effects":[{STATIC}],"keys":[],"profiles":[]}}]}}"#
            ),
            // Profiles of another form.
            with_profiles(r#"{"name":"Work","effects":[]}"#),
            with_profiles(r#"{"name":"Work","keys":[]}"#),
            with_profiles(r#"{"effects":[],"keys":[]}"#),
            with_profiles(r#"{"name":7,"effects":[],"keys":[]}"#),
            with_profiles(r#"{"name":"Work","effects":[],"keys":[],"profiles":[]}"#),
            with_profiles(r#"{"name":"Work","effects":[],"keys":[],"run":"x"}"#),
            with_profiles(r#"["Work",[],[]]"#),
            with_profiles(r#""Work""#),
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
            r#"[2,[]]"#.to_owned(),
            format!(r#"{{"version":2,"devices":[["Kb",[{STATIC}],[],[]]]}}"#),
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
        for version in [0, 3, u32::MAX] {
            assert_eq!(
                read(&format!(r#"{{"version":{version},"devices":[]}}"#)),
                Err(FormatError::Version(version))
            );
        }

        let device = |name: &str| {
            format!(
                r#"{{"name":{},"effects":[{STATIC}],"keys":[],"profiles":[]}}"#,
                serde_json::json!(name)
            )
        };
        let file =
            |devices: &[String]| format!(r#"{{"version":2,"devices":[{}]}}"#, devices.join(","));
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

        assert_eq!(invalid(&one_device("", "")), "a device has nothing kept");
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
            "there are too many effects"
        );
        let keys = vec![key; MAX_KEY_COLORS + 1].join(",");
        assert_eq!(
            invalid(&one_device("", &keys)),
            "there are too many key colors"
        );
    }

    #[test]
    fn profiles_that_are_not_allowed_are_refused() {
        let profile = |name: &str, effects: &str, keys: &str| {
            format!(
                r#"{{"name":{},"effects":[{effects}],"keys":[{keys}]}}"#,
                serde_json::json!(name)
            )
        };
        let invalid = |profiles: &str| match read(&with_profiles(profiles)) {
            Err(FormatError::Invalid(reason)) => reason,
            other => panic!("{profiles}: {other:?}"),
        };
        let work = profile("Work", STATIC, "");
        assert!(read(&with_profiles(&work)).is_ok());

        for name in ["", " Work", "Work ", "Wo\nrk", &"w".repeat(41)] {
            assert_eq!(
                invalid(&profile(name, STATIC, "")),
                "a profile has a name that cannot be given"
            );
        }
        assert!(read(&with_profiles(&profile(&"\u{fffd}".repeat(40), STATIC, ""))).is_ok());
        assert_eq!(
            invalid(&format!("{work},{work}")),
            "a profile is there twice"
        );
        assert_eq!(
            invalid(&profile("Work", "", "")),
            "a profile has no lighting"
        );
        assert_eq!(
            invalid(&profile("Work", &format!("{STATIC},{STATIC}"), "")),
            "a cluster is there twice"
        );
        let key = r#"{"zone":3,"color":"00ff00"}"#;
        assert_eq!(
            invalid(&profile("Work", "", &format!("{key},{key}"))),
            "a zone is there twice"
        );

        let many: Vec<String> = (0..=MAX_PROFILES)
            .map(|n| profile(&format!("P{n:02}"), STATIC, ""))
            .collect();
        assert!(read(&with_profiles(&many[..MAX_PROFILES].join(","))).is_ok());
        assert_eq!(invalid(&many.join(",")), "a device has too many profiles");

        // A device with profiles needs no lighting to show again, and the
        // profiles are in the order of their names however they are read.
        let saved = read(&format!(
            r#"{{"version":2,"devices":[{{"name":"Kb","effects":[],"keys":[],"profiles":[{},{}]}}]}}"#,
            profile("b", STATIC, ""),
            profile("a", STATIC, "")
        ))
        .unwrap();
        assert_eq!(saved.of("Kb"), None);
        assert_eq!(saved.profiles("Kb").collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn form_before_profiles_is_read_and_written_in_the_form_of_now() {
        let before = format!(
            r#"{{"version":1,"devices":[{{"name":"Kb","effects":[{STATIC}],"keys":[]}}]}}"#
        );
        let saved = read(&before).unwrap();
        assert_eq!(saved.of("Kb"), Some(&static_red()));
        assert_eq!(saved.profiles("Kb").count(), 0);
        assert_eq!(
            String::from_utf8(saved.to_json().unwrap()).unwrap(),
            one_device(STATIC, "")
        );

        // It is as strict as it was.
        for json in [
            r#"{"version":1,"devices":[{"name":"Kb","effects":[],"keys":[]}]}"#.to_owned(),
            format!(r#"{{"version":1,"devices":[{{"name":"Kb","effects":[{STATIC}]}}]}}"#),
            format!(
                r#"{{"version":1,"devices":[{{"name":"Kb","effects":[{STATIC}],"keys":[],"x":1}}]}}"#
            ),
            format!(r#"{{"version":1,"devices":[["Kb",[{STATIC}],[]]]}}"#),
        ] {
            assert!(read(&json).is_err(), "{json}");
        }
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

    #[test]
    fn profiles_are_kept_by_name_next_to_the_lighting_to_show_again() {
        let off = effects(&[(0, Effect::Off)]);
        let mut saved = SavedLighting::default();

        // A device that has nothing to show again can have profiles.
        assert_eq!(saved.set_profile("Kb", "Work", &static_red()), Ok(true));
        assert_eq!(saved.set_profile("Kb", "Work", &static_red()), Ok(false));
        assert_eq!(saved.set_profile("Kb", "Game", &off), Ok(true));
        assert_eq!(saved.of("Kb"), None);
        assert_eq!(saved.profiles("Kb").collect::<Vec<_>>(), ["Game", "Work"]);
        assert_eq!(saved.profiles("Other").count(), 0);

        // A profile of the same name is replaced.
        assert_eq!(saved.set_profile("Kb", "Work", &off), Ok(true));
        assert_eq!(saved.profile("Kb", "Work"), Some(&off));
        assert_eq!(saved.profiles("Kb").count(), 2);

        // The lighting to show again comes and goes without them.
        assert!(saved.set("Kb", &static_red()));
        assert!(saved.set("Kb", &Lighting::default()));
        assert!(!saved.set("Kb", &Lighting::default()));
        assert_eq!(saved.profiles("Kb").count(), 2);

        assert!(saved.remove_profile("Kb", "Game"));
        assert!(!saved.remove_profile("Kb", "Game"));
        assert!(!saved.remove_profile("Other", "Work"));
        assert_eq!(saved.profiles("Kb").collect::<Vec<_>>(), ["Work"]);
        // The device goes with its last profile.
        assert!(saved.remove_profile("Kb", "Work"));
        assert_eq!(saved, SavedLighting::default());

        // And it stays for its lighting.
        assert!(saved.set("Kb", &static_red()));
        assert_eq!(saved.set_profile("Kb", "Work", &off), Ok(true));
        assert!(saved.remove_profile("Kb", "Work"));
        assert_eq!(saved.of("Kb"), Some(&static_red()));
    }

    #[test]
    fn profile_that_cannot_be_kept_is_refused_with_the_reason() {
        let mut saved = SavedLighting::default();
        for name in ["", " ", "Work ", "\tWork", "Wo\u{7}rk", &"w".repeat(41)] {
            assert_eq!(
                saved.set_profile("Kb", name, &static_red()),
                Err(ProfileError::Name),
                "{name:?}"
            );
        }
        assert_eq!(
            saved.set_profile("Kb", &"w".repeat(40), &static_red()),
            Ok(true)
        );
        assert!(saved.remove_profile("Kb", &"w".repeat(40)));

        assert_eq!(
            saved.set_profile("Kb", "Work", &Lighting::default()),
            Err(ProfileError::NoLighting)
        );
        assert_eq!(
            saved.set_profile("", "Work", &static_red()),
            Err(ProfileError::NotKept)
        );
        let many: Vec<(u8, Effect)> = (0..=16).map(|cluster| (cluster, Effect::Off)).collect();
        assert_eq!(
            saved.set_profile("Kb", "Work", &effects(&many)),
            Err(ProfileError::NotKept)
        );
        assert_eq!(saved, SavedLighting::default());

        for number in 0..MAX_PROFILES {
            let name = format!("P{number:02}");
            assert_eq!(saved.set_profile("Kb", &name, &static_red()), Ok(true));
        }
        assert_eq!(
            saved.set_profile("Kb", "One more", &static_red()),
            Err(ProfileError::TooManyProfiles)
        );
        // One that is there can still be replaced.
        let off = effects(&[(0, Effect::Off)]);
        assert_eq!(saved.set_profile("Kb", "P03", &off), Ok(true));
        assert_eq!(saved.profiles("Kb").count(), MAX_PROFILES);
    }

    #[test]
    fn device_with_profiles_does_not_make_room() {
        let mut saved = SavedLighting::default();
        assert!(saved.set("Kept", &static_red()));
        assert_eq!(saved.set_profile("Kept", "Work", &static_red()), Ok(true));
        for number in 1..MAX_DEVICES {
            assert!(saved.set(&format!("Kb {number}"), &static_red()));
        }
        // The oldest device has profiles, so the one after it goes.
        assert!(saved.set("One more", &static_red()));
        assert!(saved.of("Kept").is_some());
        assert!(saved.of("Kb 1").is_none());
        assert!(saved.of("Kb 2").is_some());
        assert_eq!(saved.devices.len(), MAX_DEVICES);

        // A profile for a new device takes a place in the same way.
        assert_eq!(saved.set_profile("New", "Work", &static_red()), Ok(true));
        assert!(saved.of("Kb 2").is_none());
        assert_eq!(saved.devices.len(), MAX_DEVICES);

        // With profiles on every device there is no room for another one.
        let mut full = SavedLighting::default();
        for number in 0..MAX_DEVICES {
            let name = format!("Kb {number}");
            assert_eq!(full.set_profile(&name, "Work", &static_red()), Ok(true));
        }
        let before = full.clone();
        assert!(!full.set("One more", &static_red()));
        assert_eq!(
            full.set_profile("One more", "Work", &static_red()),
            Err(ProfileError::TooManyDevices)
        );
        assert_eq!(full, before);
        // The lighting of a device that is there is still kept.
        assert!(full.set("Kb 3", &static_red()));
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
            // The longest names, of the characters that take the most room.
            let mut name = "\u{10FFFF}".repeat(MAX_NAME_CHARS - 2);
            name.push_str(&format!("{number:02}"));
            assert!(saved.set(&name, &lighting));
            for profile in 0..MAX_PROFILES {
                let mut profile_name = "\u{10FFFF}".repeat(MAX_PROFILE_NAME_CHARS - 2);
                profile_name.push_str(&format!("{profile:02}"));
                assert_eq!(saved.set_profile(&name, &profile_name, &lighting), Ok(true));
            }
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
