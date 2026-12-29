// SPDX-License-Identifier: GPL-3.0-or-later

//! The data that crosses the boundary to the user interface.
//!
//! Input from the user interface is not trusted. Every type that comes in
//! rejects unknown fields, and is turned into a typed value of the lighting
//! layer before it is used. Nothing here carries bytes for a device.

use chrylux_control::{About, Capabilities, ControlError, DeviceSummary, Lighting, Shown, State};
use chrylux_info::battery::{Battery, Supply};
use chrylux_info::firmware::{Kind, Part};
use chrylux_lighting::Rgb;
use chrylux_lighting::effects::{Cluster, Effect, Location, MAX_PERIOD_MS, MIN_PERIOD_MS};
use chrylux_store::{KeptDevice, ProfileError};
use serde::{Deserialize, Serialize};

/// One device with lighting that a scan found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceEntry {
    /// The ID to open the device with. It names a device of the last scan
    /// and nothing outside the application.
    pub id: u32,
    /// Name of the device.
    pub name: String,
}

impl From<DeviceSummary> for DeviceEntry {
    fn from(summary: DeviceSummary) -> Self {
        Self {
            id: summary.id.0,
            name: summary.name,
        }
    }
}

/// One device that lighting or profiles are kept for, connected or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownDeviceView {
    /// The name the device reports. What is kept goes by it.
    pub name: String,
    /// Whether lighting is kept to be shown again on the device.
    pub has_lighting: bool,
    /// How many profiles the device has.
    pub profiles: usize,
}

impl From<KeptDevice<'_>> for KnownDeviceView {
    fn from(kept: KeptDevice<'_>) -> Self {
        Self {
            name: kept.name.to_owned(),
            has_lighting: kept.has_lighting,
            profiles: kept.profiles,
        }
    }
}

/// The brightness values a device accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrightnessView {
    /// Lowest brightness.
    pub min: u16,
    /// Highest brightness.
    pub max: u16,
    /// The values the device tells apart, lowest first. Empty if it does
    /// not report any: then every value of the range can be asked for.
    pub levels: Vec<u16>,
}

/// The effects the user interface can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    /// Lights off.
    Off,
    /// One fixed color.
    Static,
    /// One color fading in and out.
    Breathe,
    /// All colors in turn.
    Cycle,
}

impl EffectKind {
    const ALL: [Self; 4] = [Self::Off, Self::Static, Self::Breathe, Self::Cycle];

    /// An effect of this kind, for asking a cluster whether it has it.
    const fn sample(self) -> Effect {
        match self {
            Self::Off => Effect::Off,
            Self::Static => Effect::Static { color: Rgb::BLACK },
            Self::Breathe => Effect::Breathe {
                color: Rgb::BLACK,
                period_ms: MIN_PERIOD_MS,
            },
            Self::Cycle => Effect::Cycle {
                period_ms: MIN_PERIOD_MS,
            },
        }
    }
}

/// One group of lights of a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClusterView {
    /// The index to name the cluster with.
    pub index: u8,
    /// Where the cluster sits: `primary`, `logo` or `other`.
    pub location: &'static str,
    /// The effects the cluster can show.
    pub effects: Vec<EffectKind>,
}

impl From<&Cluster> for ClusterView {
    fn from(cluster: &Cluster) -> Self {
        Self {
            index: cluster.index(),
            location: match cluster.location() {
                Location::Primary => "primary",
                Location::Logo => "logo",
                Location::Other(_) => "other",
            },
            effects: EffectKind::ALL
                .into_iter()
                .filter(|kind| cluster.supports(kind.sample()))
                .collect(),
        }
    }
}

/// What changes while a device is open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateView {
    /// Whether the application is in control of the lighting.
    pub host_in_control: bool,
    /// Whether the device shows its own lighting all the same, as a
    /// keyboard does when no key was pressed for some time.
    pub suspended: bool,
    /// The brightness, if the device has one.
    pub brightness: Option<u16>,
    /// The name of the profile that the device shows, if it shows one.
    pub active_profile: Option<String>,
    /// The name of the profile that was shown or saved last, if the
    /// device shows other lighting by now and no profile at all.
    pub changed_profile: Option<String>,
}

/// The profiles of a device that the user interface marks. The names are
/// the ones the user interface knows already, and nothing else of a
/// profile leaves the core.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileMarks {
    /// The profile that the device shows.
    pub active: Option<String>,
    /// The profile that was shown or saved last and is no longer shown.
    pub changed: Option<String>,
}

impl StateView {
    /// The view of the state of a device and of the marks of its profiles.
    pub fn new(state: State, marks: ProfileMarks) -> Self {
        Self {
            host_in_control: state.host_in_control,
            suspended: state.suspended,
            brightness: state.brightness,
            active_profile: marks.active,
            changed_profile: marks.changed,
        }
    }
}

/// What a device reports about its battery and its firmware.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutView {
    /// The battery, if the device reports one.
    pub battery: Option<BatteryView>,
    /// The parts of the device that have a version.
    pub firmware: Vec<PartView>,
}

/// The battery of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatteryView {
    /// The voltage in millivolts.
    pub millivolts: u16,
    /// An estimate of how full the battery is, in percent, worked out from
    /// the voltage. `None` while the battery is being charged, when the
    /// voltage does not say it.
    pub percent: Option<u8>,
    /// Where the device takes its power from: `battery`, `charging`,
    /// `full`, `notCharging` or `unknown`. The last four mean power from
    /// outside.
    pub supply: &'static str,
}

/// One part of a device and its version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartView {
    /// What the part is: `application`, `bootloader`, `hardware` or
    /// `other`.
    pub kind: &'static str,
    /// The short name of the firmware, its version and its build as one
    /// text, such as `MPK 09.04, build 0042`. The name is letters and
    /// digits only, and the rest is written from numbers.
    pub version: String,
    /// Whether this is the firmware the device runs.
    pub active: bool,
}

impl From<About> for AboutView {
    fn from(about: About) -> Self {
        Self {
            battery: about.battery.map(BatteryView::from),
            firmware: about.firmware.iter().map(PartView::from).collect(),
        }
    }
}

impl From<Battery> for BatteryView {
    fn from(battery: Battery) -> Self {
        Self {
            millivolts: battery.millivolts,
            percent: battery.estimated_percent(),
            supply: match battery.supply {
                Supply::Battery => "battery",
                Supply::Charging => "charging",
                Supply::Full => "full",
                Supply::NotCharging => "notCharging",
                _ => "unknown",
            },
        }
    }
}

impl From<&Part> for PartView {
    fn from(part: &Part) -> Self {
        Self {
            kind: match part.kind {
                Kind::Application => "application",
                Kind::Bootloader => "bootloader",
                Kind::Hardware => "hardware",
                Kind::Other(_) => "other",
            },
            version: part.to_string(),
            active: part.active,
        }
    }
}

/// What showing an effect did besides the effect itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShownView {
    /// Whether the application took control of the lighting for this
    /// effect. Effects shown before are gone then, on every cluster.
    pub took_control: bool,
}

impl From<Shown> for ShownView {
    fn from(shown: Shown) -> Self {
        Self {
            took_control: shown.took_control,
        }
    }
}

/// An open device: what it can do and the state it is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    /// Name of the device.
    pub name: String,
    /// The brightness values the device accepts, if it has a brightness.
    pub brightness: Option<BrightnessView>,
    /// The clusters of the device.
    pub clusters: Vec<ClusterView>,
    /// The zones whose color can be set one by one: keys and other single
    /// lights. Empty if the device has none.
    pub key_zones: Vec<u8>,
    /// Shortest period of an animated effect, in milliseconds.
    pub min_period_ms: u16,
    /// Longest period of an animated effect, in milliseconds.
    pub max_period_ms: u16,
    /// The state of the device.
    pub state: StateView,
    /// What the device shows of the application: nothing, or what was kept
    /// for it and is shown again.
    pub shown: LightingView,
    /// The names of the profiles of the device. `None` for a device that
    /// reports no name: nothing is kept for it.
    pub profiles: Option<Vec<String>>,
}

/// The effect one cluster shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClusterEffectView {
    /// The index of the cluster.
    pub cluster: u8,
    /// The effect with its settings.
    pub effect: EffectSettings,
}

/// The color one zone shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyColorView {
    /// The zone, as the device reported it.
    pub zone: u8,
    /// The color as `#rrggbb`.
    pub color: String,
}

/// The lighting a device shows for the application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LightingView {
    /// The effect of each cluster that has one.
    pub effects: Vec<ClusterEffectView>,
    /// The colors of single keys. With colors, the cluster of the keys has
    /// a dark effect below them.
    pub key_colors: Vec<KeyColorView>,
}

impl From<&Lighting> for LightingView {
    fn from(lighting: &Lighting) -> Self {
        Self {
            effects: lighting
                .effects()
                .iter()
                .map(|(cluster, effect)| ClusterEffectView {
                    cluster: *cluster,
                    effect: (*effect).into(),
                })
                .collect(),
            key_colors: lighting
                .key_colors()
                .iter()
                .map(|(zone, color)| KeyColorView {
                    zone: *zone,
                    color: color.to_string(),
                })
                .collect(),
        }
    }
}

impl DeviceView {
    /// The view of a device from what it reported, the state it is in,
    /// the lighting it shows and the names of its profiles.
    pub fn new(
        capabilities: &Capabilities,
        state: StateView,
        shown: &Lighting,
        profiles: Option<Vec<String>>,
    ) -> Self {
        Self {
            name: capabilities.name().to_owned(),
            brightness: capabilities.brightness().map(|range| BrightnessView {
                min: range.min,
                max: range.max,
                levels: range.levels(),
            }),
            clusters: capabilities
                .clusters()
                .iter()
                .map(ClusterView::from)
                .collect(),
            key_zones: capabilities
                .key_zones()
                .map(|zones| zones.iter().collect())
                .unwrap_or_default(),
            min_period_ms: MIN_PERIOD_MS,
            max_period_ms: MAX_PERIOD_MS,
            state,
            shown: shown.into(),
            profiles,
        }
    }
}

/// An effect with its settings, as the user interface asks for it and as
/// it is told what a device shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectSettings {
    /// Lights off. A variant with braces, so that unknown fields are
    /// rejected here as well.
    Off {},
    /// One fixed color.
    Static {
        /// The color as `#rrggbb`.
        color: String,
    },
    /// One color fading in and out.
    Breathe {
        /// The color as `#rrggbb`.
        color: String,
        /// Length of one cycle in milliseconds.
        #[serde(rename = "periodMs")]
        period_ms: u16,
    },
    /// All colors in turn.
    Cycle {
        /// Length of one cycle in milliseconds.
        #[serde(rename = "periodMs")]
        period_ms: u16,
    },
}

impl EffectSettings {
    /// The effect of the lighting layer, or an error for a color that is
    /// not six hexadecimal digits.
    ///
    /// Periods are not checked here. The lighting layer refuses a period
    /// outside its limits before anything is sent.
    pub fn into_effect(self) -> Result<Effect, CommandError> {
        Ok(match self {
            Self::Off {} => Effect::Off,
            Self::Static { color } => Effect::Static {
                color: parse_color(&color)?,
            },
            Self::Breathe { color, period_ms } => Effect::Breathe {
                color: parse_color(&color)?,
                period_ms,
            },
            Self::Cycle { period_ms } => Effect::Cycle { period_ms },
        })
    }
}

impl From<Effect> for EffectSettings {
    fn from(effect: Effect) -> Self {
        match effect {
            Effect::Off => Self::Off {},
            Effect::Static { color } => Self::Static {
                color: color.to_string(),
            },
            Effect::Breathe { color, period_ms } => Self::Breathe {
                color: color.to_string(),
                period_ms,
            },
            Effect::Cycle { period_ms } => Self::Cycle { period_ms },
        }
    }
}

/// The color of one zone as the user interface sends it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyColorInput {
    /// The zone, as the device reported it.
    pub zone: u8,
    /// The color as `rrggbb` or `#rrggbb`.
    pub color: String,
}

/// More entries than there are zone numbers cannot all be different zones.
const MAX_KEY_COLORS: usize = 255;

/// Turns what the user interface sent into zones and colors.
///
/// Whether the device has the zones is checked where they are shown.
pub fn key_colors(keys: Vec<KeyColorInput>) -> Result<Vec<(u8, Rgb)>, CommandError> {
    if keys.len() > MAX_KEY_COLORS {
        return Err(CommandError {
            code: "too_many_keys",
            message: format!("at most {MAX_KEY_COLORS} keys can get a color at once"),
        });
    }
    keys.into_iter()
        .map(|key| Ok((key.zone, parse_color(&key.color)?)))
        .collect()
}

fn parse_color(text: &str) -> Result<Rgb, CommandError> {
    text.parse().map_err(|_| CommandError {
        code: "invalid_color",
        message: "a color is six hexadecimal digits, such as #ff8800".to_owned(),
    })
}

/// What came of showing a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileShownView {
    /// What the device shows for the application afterwards. Without a
    /// failure that is the profile, next to what the profile does not
    /// name. After a failure it is as much as the device confirmed and
    /// still shows.
    pub shown: LightingView,
    /// Why the device does not show all of the profile, if it does not.
    pub failure: Option<CommandError>,
}

/// Why a command failed, for the user interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandError {
    /// A fixed word for the kind of failure.
    pub code: &'static str,
    /// A sentence for the user.
    pub message: String,
}

impl From<ControlError> for CommandError {
    fn from(error: ControlError) -> Self {
        let code = match &error {
            ControlError::UnknownDevice => "unknown_device",
            ControlError::DeviceGone => "device_gone",
            ControlError::NoDeviceOpen => "no_device_open",
            ControlError::NoLighting => "no_lighting",
            ControlError::NoBrightness => "no_brightness",
            ControlError::UnknownCluster(_) => "unknown_cluster",
            ControlError::NoKeyColors => "no_key_colors",
            ControlError::ZoneNamedTwice(_) => "zone_named_twice",
            ControlError::DeviceChanged => "device_changed",
            ControlError::Transport(_) => "transport",
            ControlError::Info(_) => "device_about",
            _ => "lighting",
        };
        Self {
            code,
            message: error.to_string(),
        }
    }
}

impl From<ProfileError> for CommandError {
    fn from(error: ProfileError) -> Self {
        let code = match error {
            ProfileError::Name => "invalid_profile_name",
            ProfileError::NoLighting => "no_lighting_to_keep",
            ProfileError::TooManyProfiles => "too_many_profiles",
            ProfileError::TooManyDevices => "too_many_devices",
            _ => "profile_not_kept",
        };
        Self {
            code,
            message: error.to_string(),
        }
    }
}

impl CommandError {
    /// The error for a profile that the open device does not have.
    pub fn unknown_profile() -> Self {
        Self {
            code: "unknown_profile",
            message: "the device has no profile of this name".to_owned(),
        }
    }

    /// The error for a profile of which the device shows a part: it took
    /// the lighting back while the profile was shown, and what was sent
    /// before that is gone, or its keys could not be made dark and keep
    /// colors that the profile does not have.
    pub fn profile_in_part() -> Self {
        Self {
            code: "profile_shown_in_part",
            message: "the device shows a part of the profile: it took the lighting back, or its keys keep colors from before"
                .to_owned(),
        }
    }

    /// The error for giving up what is kept for a device that is
    /// connected.
    pub fn device_connected() -> Self {
        Self {
            code: "device_connected",
            message: "the last scan found a device of this name, and what is kept for a connected device is not removed as a whole"
                .to_owned(),
        }
    }

    /// The error for profiles on a device that reports no name.
    pub fn no_profiles() -> Self {
        Self {
            code: "no_profiles",
            message: "a device that reports no name has no profiles".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn effect(json: &str) -> Result<EffectSettings, serde_json::Error> {
        serde_json::from_str(json)
    }

    #[test]
    fn battery_and_firmware_are_written_as_plain_values() {
        let about = About {
            battery: Some(Battery {
                millivolts: 3785,
                supply: Supply::Battery,
            }),
            firmware: vec![
                Part {
                    kind: Kind::Application,
                    name: "MPK".to_owned(),
                    number: 0x09,
                    revision: 0x04,
                    build: 0x0042,
                    active: true,
                },
                Part {
                    kind: Kind::Other(5),
                    name: String::new(),
                    number: 0,
                    revision: 0,
                    build: 0x00A9,
                    active: false,
                },
            ],
        };
        assert_eq!(
            serde_json::to_string(&AboutView::from(about)).unwrap(),
            concat!(
                r#"{"battery":{"millivolts":3785,"percent":35,"supply":"battery"},"firmware":["#,
                r#"{"kind":"application","version":"MPK 09.04, build 0042","active":true},"#,
                r#"{"kind":"other","version":"build 00a9","active":false}]}"#
            )
        );
        assert_eq!(
            serde_json::to_string(&AboutView::from(About::default())).unwrap(),
            r#"{"battery":null,"firmware":[]}"#
        );
        let view = |supply| {
            BatteryView::from(Battery {
                millivolts: 4000,
                supply,
            })
        };
        let supply = |supply| view(supply).supply;
        assert_eq!(supply(Supply::Charging), "charging");
        assert_eq!(supply(Supply::Full), "full");
        assert_eq!(supply(Supply::NotCharging), "notCharging");
        assert_eq!(supply(Supply::Unknown), "unknown");
        // Without an estimate the field is there and empty.
        assert_eq!(view(Supply::Full).percent, Some(100));
        assert_eq!(view(Supply::Charging).percent, None);
        assert_eq!(
            serde_json::to_string(&view(Supply::Charging)).unwrap(),
            r#"{"millivolts":4000,"percent":null,"supply":"charging"}"#
        );
    }

    #[test]
    fn effects_are_read_from_their_tagged_form() {
        assert_eq!(effect(r#"{"kind":"off"}"#).unwrap(), EffectSettings::Off {});
        assert_eq!(
            effect(r##"{"kind":"static","color":"#ff8800"}"##)
                .unwrap()
                .into_effect(),
            Ok(Effect::Static {
                color: Rgb::new(0xFF, 0x88, 0x00)
            })
        );
        assert_eq!(
            effect(r#"{"kind":"breathe","color":"00a0ff","periodMs":3000}"#)
                .unwrap()
                .into_effect(),
            Ok(Effect::Breathe {
                color: Rgb::new(0x00, 0xA0, 0xFF),
                period_ms: 3_000
            })
        );
        assert_eq!(
            effect(r#"{"kind":"cycle","periodMs":20000}"#)
                .unwrap()
                .into_effect(),
            Ok(Effect::Cycle { period_ms: 20_000 })
        );
    }

    #[test]
    fn malformed_effects_are_rejected() {
        for json in [
            r#"{}"#,
            r#"{"kind":"wave"}"#,
            r#"{"kind":"static"}"#,
            r#"{"kind":"static","color":255}"#,
            r##"{"kind":"static","color":"#ff8800","extra":1}"##,
            r##"{"kind":"static","color":"#ff8800","periodMs":3000}"##,
            r#"{"kind":"off","color":"000000"}"#,
            r#"{"kind":"cycle"}"#,
            r#"{"kind":"cycle","periodMs":-1}"#,
            r#"{"kind":"cycle","periodMs":65536}"#,
            r#"{"kind":"cycle","periodMs":"3000"}"#,
            r#"{"kind":"cycle","period_ms":3000}"#,
            r#"{"kind":"cycle","periodMs":3000,"bytes":[16,1,2]}"#,
            r#"["cycle"]"#,
            r#""off""#,
        ] {
            assert!(effect(json).is_err(), "{json}");
        }
    }

    #[test]
    fn colors_that_are_not_six_hex_digits_are_rejected() {
        for color in ["", "#fff", "red", "#ff88001", "#gg0000", "ff8800 "] {
            let input = EffectSettings::Static {
                color: color.to_owned(),
            };
            let error = input.into_effect().unwrap_err();
            assert_eq!(error.code, "invalid_color", "{color:?}");
        }
    }

    #[test]
    fn errors_carry_a_code_and_a_sentence() {
        let error = CommandError::from(ControlError::UnknownCluster(4));
        assert_eq!(error.code, "unknown_cluster");
        assert_eq!(error.message, "the device has no cluster 4");
        assert_eq!(
            serde_json::to_string(&error).unwrap(),
            r#"{"code":"unknown_cluster","message":"the device has no cluster 4"}"#
        );

        assert_eq!(
            CommandError::from(ControlError::NoDeviceOpen).code,
            "no_device_open"
        );

        let error = CommandError::from(ProfileError::TooManyProfiles);
        assert_eq!(error.code, "too_many_profiles");
        assert_eq!(error.message, "a device can have 16 profiles");
        assert_eq!(
            CommandError::from(ProfileError::Name).code,
            "invalid_profile_name"
        );
        assert_eq!(CommandError::unknown_profile().code, "unknown_profile");
        assert_eq!(CommandError::no_profiles().code, "no_profiles");
        assert_eq!(
            CommandError::profile_in_part().code,
            "profile_shown_in_part"
        );
    }

    #[test]
    fn key_colors_are_read_and_bounded() {
        let keys: Vec<KeyColorInput> = serde_json::from_str(
            r##"[{"zone":1,"color":"#ff0000"},{"zone":210,"color":"0000ff"}]"##,
        )
        .unwrap();
        assert_eq!(
            key_colors(keys),
            Ok(vec![(1, Rgb::new(0xFF, 0, 0)), (210, Rgb::new(0, 0, 0xFF))])
        );

        let key = |zone: u8| KeyColorInput {
            zone,
            color: "000000".to_owned(),
        };
        assert!(key_colors(vec![key(1); MAX_KEY_COLORS]).is_ok());
        assert_eq!(
            key_colors(vec![key(1); MAX_KEY_COLORS + 1])
                .unwrap_err()
                .code,
            "too_many_keys"
        );
        let bad = KeyColorInput {
            zone: 1,
            color: "red".to_owned(),
        };
        assert_eq!(key_colors(vec![bad]).unwrap_err().code, "invalid_color");

        // A zone outside one byte, a missing color and an unknown field.
        for json in [
            r#"[{"zone":256,"color":"000000"}]"#,
            r#"[{"zone":-1,"color":"000000"}]"#,
            r#"[{"zone":1}]"#,
            r#"[{"zone":1,"color":"000000","raw":"11ff"}]"#,
        ] {
            assert!(serde_json::from_str::<Vec<KeyColorInput>>(json).is_err());
        }
    }

    #[test]
    fn shown_lighting_has_the_form_the_user_interface_asks_in() {
        let all = [
            Effect::Off,
            Effect::Static {
                color: Rgb::new(0xFF, 0xD2, 0x3F),
            },
            Effect::Breathe {
                color: Rgb::new(0, 0xA0, 0xFF),
                period_ms: 3_000,
            },
            Effect::Cycle { period_ms: 20_000 },
        ];
        for effect in all {
            let json = serde_json::to_string(&EffectSettings::from(effect)).unwrap();
            assert_eq!(
                self::effect(&json).unwrap().into_effect(),
                Ok(effect),
                "{json}"
            );
        }

        let lighting = Lighting::new(
            [(0, all[1]), (1, all[3])].into(),
            [(4, Rgb::new(0xFF, 0, 0))].into(),
        );
        assert_eq!(
            serde_json::to_string(&LightingView::from(&lighting)).unwrap(),
            concat!(
                r##"{"effects":[{"cluster":0,"effect":{"kind":"static","color":"#ffd23f"}},"##,
                r##"{"cluster":1,"effect":{"kind":"cycle","periodMs":20000}}],"##,
                r##""keyColors":[{"zone":4,"color":"#ff0000"}]}"##,
            )
        );
        assert_eq!(
            serde_json::to_string(&LightingView::from(&Lighting::default())).unwrap(),
            r#"{"effects":[],"keyColors":[]}"#
        );
    }

    #[test]
    fn views_use_the_names_the_user_interface_expects() {
        let state = State {
            host_in_control: true,
            suspended: false,
            brightness: Some(40),
        };
        assert_eq!(
            serde_json::to_string(&StateView::new(state, ProfileMarks::default())).unwrap(),
            concat!(
                r#"{"hostInControl":true,"suspended":false,"brightness":40,"#,
                r#""activeProfile":null,"changedProfile":null}"#,
            )
        );
        let marks = ProfileMarks {
            active: Some("Work".to_owned()),
            changed: None,
        };
        assert_eq!(
            serde_json::to_string(&StateView::new(state, marks)).unwrap(),
            concat!(
                r#"{"hostInControl":true,"suspended":false,"brightness":40,"#,
                r#""activeProfile":"Work","changedProfile":null}"#,
            )
        );
        let shown = ShownView::from(Shown { took_control: true });
        assert_eq!(
            serde_json::to_string(&shown).unwrap(),
            r#"{"tookControl":true}"#
        );
        assert_eq!(
            serde_json::to_string(&EffectKind::ALL).unwrap(),
            r#"["off","static","breathe","cycle"]"#
        );
        let entry = DeviceEntry::from(DeviceSummary {
            id: chrylux_control::DeviceId(7),
            name: "Kb".to_owned(),
        });
        assert_eq!(
            serde_json::to_string(&entry).unwrap(),
            r#"{"id":7,"name":"Kb"}"#
        );

        let lighting = Lighting::new(
            BTreeMap::from([(1, Effect::Off)]),
            BTreeMap::from([(4, Rgb::new(0xFF, 0, 0))]),
        );
        let mut profile = ProfileShownView {
            shown: LightingView::from(&lighting),
            failure: None,
        };
        let shown = concat!(
            r#"{"effects":[{"cluster":1,"effect":{"kind":"off"}}],"#,
            r##""keyColors":[{"zone":4,"color":"#ff0000"}]}"##,
        );
        assert_eq!(
            serde_json::to_string(&profile).unwrap(),
            format!(r#"{{"shown":{shown},"failure":null}}"#)
        );
        profile.failure = Some(CommandError::unknown_profile());
        assert_eq!(
            serde_json::to_string(&profile).unwrap(),
            format!(
                r#"{{"shown":{shown},"failure":{{"code":"unknown_profile","message":"the device has no profile of this name"}}}}"#
            )
        );
    }
}
