// SPDX-License-Identifier: GPL-3.0-or-later

//! Command line tool that sets the lighting of a connected Logitech device.
//!
//! The lighting commands put the host in control of the lighting, show what
//! was asked for, wait, and then put the device back into the control state
//! it was in before. Effects are sent with the request not to store them in
//! the device.

mod args;

use std::fmt;
use std::process::ExitCode;
use std::time::Duration;

use chrylux_device::{DEFAULT_TIMEOUT, Device, DeviceError, SoftwareIds};
#[cfg(test)]
use chrylux_hidpp::Frame;
use chrylux_hidpp::{DEVICE_INDEX_DIRECT, ReportKind};
use chrylux_info::InfoError;
use chrylux_info::battery::{self, Battery, Supply};
use chrylux_info::firmware::{self, Kind, Part};
use chrylux_lighting::effects::{self, Cluster, Control, Effect, HostControl, Location};
use chrylux_lighting::{LightingError, Rgb, brightness, per_key};
use chrylux_policy::FeatureId;
use chrylux_transport::hid::{HidEnumerator, HidTransport};
use chrylux_transport::{Transport, TransportError};

use args::Command;

const HELP: &str = "\
chrylux-light: set the lighting of a connected Logitech device

Usage: chrylux-light COMMAND [OPTION]...

Commands:
  info                   Show what the device reports about its lighting,
                         its battery and its firmware
  brightness [VALUE]     Show the brightness, or set it
  static COLOR           Show one color
  breathe COLOR          Fade one color in and out
  cycle                  Run through all colors
  off                    Switch the lights off
  keys COLOR ZONE...     Light the given zones and leave the others dark
  release                Hand the lighting back to every connected device
                         with lighting effects

Options:
  --seconds N            How long the lighting stays, 1 to 3600 (default 10)
  --period MS            Length of one breathe or cycle run in milliseconds,
                         1000 to 20000 (default 5000)
  -h, --help             Show this help
  -V, --version          Show the version

COLOR is six hexadecimal digits, such as ff8800. ZONE is a zone ID from 1 to
255, as listed by the info command.

The commands from static to keys put the host in control of the lighting,
wait for the given time and then put the device back into the control state
it was in before. Effects are sent with the request not to store them in the
device. If the tool is stopped while it waits, the device stays under host
control. The release command hands the lighting back then. It does so on
every connected device with lighting effects.
";

/// How long each device index gets to answer while looking for a device.
const SCAN_TIMEOUT: Duration = Duration::from_millis(500);

/// How often the connected devices are looked at before giving up.
const SCAN_ATTEMPTS: usize = 3;

/// Pause before the devices are looked at again.
const SCAN_PAUSE: Duration = Duration::from_millis(500);

/// The lighting features, any of which makes a device worth showing.
const LIGHTING_FEATURES: [FeatureId; 3] = [brightness::FEATURE, effects::FEATURE, per_key::FEATURE];

/// Device indexes to look at: the device itself, then the slots of a receiver.
const DEVICE_INDEXES: [u8; 7] = [DEVICE_INDEX_DIRECT, 1, 2, 3, 4, 5, 6];

/// Why a command did not succeed.
#[derive(Debug)]
enum Failure {
    Transport(TransportError),
    Lighting(LightingError),
    Info(InfoError),
    NoDevice,
    NoClusterWithEffect,
    /// A command for every device failed on at least one. The single
    /// failures are printed as they happen.
    NotEveryDevice,
    /// Lighting control could not be handed back.
    NotHandedBack {
        /// What went wrong before that, if anything.
        applying: Option<LightingError>,
        /// What went wrong while handing control back.
        handback: LightingError,
    },
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(f, "{error}"),
            Self::Lighting(error) => write!(f, "{error}"),
            Self::Info(error) => write!(f, "{error}"),
            Self::NoDevice => f.write_str(
                "no connected Logitech device with the lighting feature for this command answered. \
                 Check that it is switched on and that this user may open its HID device.",
            ),
            Self::NoClusterWithEffect => f.write_str("the device does not have this effect"),
            Self::NotEveryDevice => f.write_str("the command did not succeed on every device"),
            Self::NotHandedBack { applying, handback } => {
                if let Some(applying) = applying {
                    write!(f, "{applying}. In addition, ")?;
                }
                write!(
                    f,
                    "lighting control could not be handed back: {handback}. \
                     The device may still be under host control. \
                     Run `chrylux-light release` once it answers again."
                )
            }
        }
    }
}

impl From<TransportError> for Failure {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

impl From<LightingError> for Failure {
    fn from(error: LightingError) -> Self {
        Self::Lighting(error)
    }
}

impl From<InfoError> for Failure {
    fn from(error: InfoError) -> Self {
        Self::Info(error)
    }
}

impl From<DeviceError> for Failure {
    fn from(error: DeviceError) -> Self {
        Self::Lighting(error.into())
    }
}

type Handle<'a> = Device<&'a mut HidTransport>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match args::parse(&args) {
        Ok(command) => command,
        Err(error) => {
            eprint!("chrylux-light: {error}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };

    let outcome = match command {
        Command::Help => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("chrylux-light {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Command::Info => on_devices(Needs::Any(&LIGHTING_FEATURES), Scope::First, info),
        Command::Brightness(value) => {
            on_devices(Needs::All(&[brightness::FEATURE]), Scope::First, |device| {
                show_or_set_brightness(device, value)
            })
        }
        // A lighting command may have been stopped on any device with
        // effects, so the lighting is handed back on all of them.
        Command::Release => on_devices(Needs::All(&[effects::FEATURE]), Scope::Every, release),
        Command::Effect { effect, hold } => {
            on_devices(Needs::All(&[effects::FEATURE]), Scope::First, |device| {
                show_effect(device, effect, hold)
            })
        }
        Command::Keys { color, zones, hold } => on_devices(
            Needs::All(&[effects::FEATURE, per_key::FEATURE]),
            Scope::First,
            |device| light_keys(device, color, &zones, hold),
        ),
    };

    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("chrylux-light: {failure}");
            ExitCode::FAILURE
        }
    }
}

/// The features a device must have for a command.
#[derive(Debug, Clone, Copy)]
enum Needs {
    /// Every one of these.
    All(&'static [FeatureId]),
    /// At least one of these.
    Any(&'static [FeatureId]),
}

/// Which of the devices with the needed features a command works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The first one found.
    First,
    /// Every one. A failure on one device does not keep the others out.
    Every,
}

/// Runs `action` on connected devices that have the needed features.
///
/// A wireless device that is asleep can miss the first requests, so the
/// devices are looked at again after a pause if none answered.
fn on_devices(
    needs: Needs,
    scope: Scope,
    mut action: impl FnMut(&mut Handle<'_>) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let enumerator = HidEnumerator::new()?;
    for attempt in 0..SCAN_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(SCAN_PAUSE);
        }
        let mut found = false;
        let mut failed = false;
        for interface in enumerator.interfaces() {
            let Ok(Some(mut transport)) = enumerator.open(&interface) else {
                continue;
            };
            if !transport.supports(ReportKind::Long) {
                continue;
            }
            for index in DEVICE_INDEXES {
                let mut scan = Device::new(&mut transport, index, ReportKind::Long)
                    .with_timeout(SCAN_TIMEOUT)
                    .with_software_ids(&SoftwareIds::of_this_process());
                if scan.protocol_version().is_err() || !has_features(&mut scan, needs) {
                    continue;
                }
                // The handle of the scan goes on. It knows which requests of
                // the scan were left unanswered, so a late reply to one of
                // them is not taken for the reply to a later request.
                let mut device = scan.with_timeout(DEFAULT_TIMEOUT);
                found = true;
                let result = action(&mut device);
                match (scope, result) {
                    (Scope::First, result) => return result,
                    (Scope::Every, Ok(())) => {}
                    (Scope::Every, Err(failure)) => {
                        eprintln!("chrylux-light: {failure}");
                        failed = true;
                    }
                }
            }
        }
        if found {
            return if failed {
                Err(Failure::NotEveryDevice)
            } else {
                Ok(())
            };
        }
    }
    Err(Failure::NoDevice)
}

/// Whether the device has what `needs` asks for. A failed lookup counts as
/// "does not have".
fn has_features<T: Transport>(device: &mut Device<T>, needs: Needs) -> bool {
    let mut has = |feature: &FeatureId| device.supports(*feature).unwrap_or(false);
    match needs {
        Needs::All(features) => features.iter().all(&mut has),
        Needs::Any(features) => features.iter().any(&mut has),
    }
}

/// Turns "the device does not have this feature" into `None`.
fn if_supported<T>(result: Result<T, LightingError>) -> Result<Option<T>, Failure> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(LightingError::Device(DeviceError::FeatureNotSupported(_))) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The name of the device, or a stand-in if it does not report one.
fn device_name<T: Transport>(device: &mut Device<T>) -> Result<String, DeviceError> {
    match device.name() {
        Ok(name) => Ok(name),
        Err(DeviceError::FeatureNotSupported(_)) => Ok("(no name reported)".to_owned()),
        Err(error) => Err(error),
    }
}

fn info(device: &mut Handle<'_>) -> Result<(), Failure> {
    println!("Device: {}", device_name(device)?);

    match if_supported(effects::control(device))? {
        Some(control) => println!(
            "Lighting control: mode {}, flags {:#04x}{}",
            control.mode,
            control.flags,
            match control {
                Control::HOST => " (host)",
                Control::DEVICE => " (device)",
                _ => "",
            }
        ),
        None => println!("Lighting control: not available"),
    }

    match if_supported(brightness::range(device))? {
        Some(range) => {
            let value = brightness::get(device)?;
            println!(
                "Brightness: {value} (range {} to {}, {} steps)",
                range.min, range.max, range.steps
            );
        }
        None => println!("Brightness: not available"),
    }

    for cluster in if_supported(effects::clusters(device))?.unwrap_or_default() {
        let names: Vec<String> = cluster
            .effects()
            .iter()
            .map(|slot| effect_name(slot.id()))
            .collect();
        println!(
            "Cluster {} ({}): {}",
            cluster.index(),
            location_name(cluster.location()),
            names.join(", ")
        );
    }

    match if_supported(per_key::zones(device))? {
        Some(zones) => {
            let ids: Vec<u8> = zones.iter().collect();
            println!(
                "Zones with their own color: {} ({})",
                ids.len(),
                ranges(&ids)
            );
        }
        None => println!("Zones with their own color: not available"),
    }

    match battery::read(device) {
        Ok(battery) => println!("Battery: {}", battery_text(battery)),
        Err(InfoError::Device(DeviceError::FeatureNotSupported(_))) => {
            println!("Battery: not available");
        }
        Err(error) => return Err(error.into()),
    }

    match firmware::parts(device) {
        Ok(parts) => {
            for part in parts.iter().filter(|part| !part.is_blank()) {
                println!("{}", part_text(part));
            }
        }
        Err(InfoError::Device(DeviceError::FeatureNotSupported(_))) => {
            println!("Firmware: not available");
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// The battery as one line of text, such as
/// `3.785 V, about 35 % full, on battery`. How full it is, is an estimate
/// from the voltage, and is left out where there is none.
fn battery_text(battery: Battery) -> String {
    let supply = match battery.supply {
        Supply::Battery => "on battery",
        Supply::Charging => "charging",
        Supply::Full => "full, on power from outside",
        Supply::NotCharging => "on power from outside, not charging",
        _ => "on power from outside",
    };
    let estimate = match (battery.supply, battery.estimated_percent()) {
        (Supply::Battery, Some(percent)) => format!("about {percent} % full, "),
        _ => String::new(),
    };
    format!(
        "{}.{:03} V, {estimate}{supply}",
        battery.millivolts / 1000,
        battery.millivolts % 1000
    )
}

/// One part of the device as one line of text.
fn part_text(part: &Part) -> String {
    let kind = match part.kind {
        Kind::Application => "Firmware".to_owned(),
        Kind::Bootloader => "Bootloader".to_owned(),
        Kind::Hardware => "Hardware".to_owned(),
        Kind::Other(number) => format!("Part of kind {number}"),
    };
    let running = if part.active { " (running)" } else { "" };
    format!("{kind}: {part}{running}")
}

fn location_name(location: Location) -> String {
    match location {
        Location::Primary => "primary".to_owned(),
        Location::Logo => "logo".to_owned(),
        Location::Other(value) => format!("location {value:#06x}"),
    }
}

fn effect_name(id: u16) -> String {
    match id {
        0x0000 => "off".to_owned(),
        0x0001 => "static".to_owned(),
        0x0003 => "cycle".to_owned(),
        0x000A => "breathe".to_owned(),
        other => format!("effect {other:#06x}"),
    }
}

/// Writes ascending IDs as ranges, such as `1-3, 7, 9-10`.
fn ranges(ids: &[u8]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut run: Option<(u8, u8)> = None;
    for id in ids {
        run = match run {
            Some((first, last)) if last.checked_add(1) == Some(*id) => Some((first, *id)),
            Some(finished) => {
                parts.push(range_text(finished));
                Some((*id, *id))
            }
            None => Some((*id, *id)),
        };
    }
    if let Some(finished) = run {
        parts.push(range_text(finished));
    }
    parts.join(", ")
}

fn range_text((first, last): (u8, u8)) -> String {
    if first == last {
        first.to_string()
    } else {
        format!("{first}-{last}")
    }
}

fn show_or_set_brightness(device: &mut Handle<'_>, value: Option<u16>) -> Result<(), Failure> {
    match value {
        Some(value) => {
            brightness::set(device, value)?;
            println!("Brightness set to {value}.");
        }
        None => println!("Brightness: {}", brightness::get(device)?),
    }
    Ok(())
}

fn release(device: &mut Handle<'_>) -> Result<(), Failure> {
    // The handback comes first. The name is only for the message, so a
    // failure to read it must not stand in the way.
    effects::set_control(device, Control::DEVICE)?;
    let name = device_name(device).unwrap_or_else(|_| "(name not readable)".to_owned());
    println!("{name}: the device is in control of its lighting.");
    Ok(())
}

fn show_effect(device: &mut Handle<'_>, effect: Effect, hold: Duration) -> Result<(), Failure> {
    let clusters = effects::clusters(device)?;
    let targets: Vec<&Cluster> = clusters
        .iter()
        .filter(|cluster| cluster.supports(effect))
        .collect();
    if targets.is_empty() {
        return Err(Failure::NoClusterWithEffect);
    }

    under_host_control(device, hold, |device| {
        for cluster in targets {
            effects::set_effect(device, cluster, effect)?;
        }
        Ok(())
    })
}

fn light_keys(
    device: &mut Handle<'_>,
    color: Rgb,
    targets: &[u8],
    hold: Duration,
) -> Result<(), Failure> {
    let zones = per_key::zones(device)?;
    if let Some(zone) = targets.iter().find(|zone| !zones.contains(**zone)) {
        return Err(LightingError::UnknownZone(*zone).into());
    }
    let clusters = effects::clusters(device)?;
    let dark = Effect::Static { color: Rgb::BLACK };

    under_host_control(device, hold, |device| {
        // Key colors are shown on top of a static effect.
        for cluster in &clusters {
            if cluster.supports(dark) {
                effects::set_effect(device, cluster, dark)?;
            }
        }
        per_key::set_zones_to_one_color(device, &zones, color, targets)?;
        per_key::commit(device)
    })
}

/// Takes control of the lighting, applies it, waits and hands control back.
///
/// Control is handed back also if applying fails.
fn under_host_control(
    device: &mut Handle<'_>,
    hold: Duration,
    apply: impl FnOnce(&mut Handle<'_>) -> Result<(), LightingError>,
) -> Result<(), Failure> {
    let mut host = HostControl::take(device).map_err(|error| match error {
        LightingError::ControlNotRestored { taking, restoring } => Failure::NotHandedBack {
            applying: Some(*taking),
            handback: *restoring,
        },
        other => other.into(),
    })?;
    // A keyboard that was left alone shows its own lighting until then.
    let applied = effects::ensure_active(host.device()).and_then(|_| apply(host.device()));
    if applied.is_ok() {
        println!("Holding the lighting for {} s.", hold.as_secs());
        std::thread::sleep(hold);
    }
    let handed_back = host.release();
    outcome(applied, handed_back)?;
    println!("Lighting control is back in the state it was in before.");
    Ok(())
}

/// The result of a lighting command from its two parts.
///
/// A failed handback is always reported, also when applying failed first.
fn outcome(
    applied: Result<(), LightingError>,
    handed_back: Result<(), LightingError>,
) -> Result<(), Failure> {
    match (applied, handed_back) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(applying), Ok(())) => Err(applying.into()),
        (applied, Err(handback)) => Err(Failure::NotHandedBack {
            applying: applied.err(),
            handback,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_and_parts_are_written_as_one_line_each() {
        let battery = |millivolts, supply| Battery { millivolts, supply };
        assert_eq!(
            battery_text(battery(3785, Supply::Battery)),
            "3.785 V, about 35 % full, on battery"
        );
        assert_eq!(
            battery_text(battery(4180, Supply::Full)),
            "4.180 V, full, on power from outside"
        );
        assert_eq!(
            battery_text(battery(4005, Supply::Charging)),
            "4.005 V, charging"
        );

        let mut part = Part {
            kind: Kind::Application,
            name: "MPK".to_owned(),
            number: 0x09,
            revision: 0x04,
            build: 0x0042,
            active: true,
        };
        assert_eq!(
            part_text(&part),
            "Firmware: MPK 09.04, build 0042 (running)"
        );
        part.kind = Kind::Other(5);
        part.name.clear();
        part.active = false;
        assert_eq!(part_text(&part), "Part of kind 5: 09.04, build 0042");
        part.number = 0;
        part.revision = 0;
        assert_eq!(part_text(&part), "Part of kind 5: build 0042");
    }

    #[test]
    fn ids_are_written_as_ranges() {
        assert_eq!(ranges(&[]), "");
        assert_eq!(ranges(&[7]), "7");
        assert_eq!(ranges(&[1, 2, 3, 7, 9, 10]), "1-3, 7, 9-10");
        assert_eq!(ranges(&[254, 255]), "254-255");
    }

    #[test]
    fn known_effects_and_locations_have_names() {
        assert_eq!(effect_name(0x0001), "static");
        assert_eq!(effect_name(0x000C), "effect 0x000c");
        assert_eq!(location_name(Location::Logo), "logo");
        assert_eq!(location_name(Location::Other(0x0007)), "location 0x0007");
    }

    #[test]
    fn devices_are_chosen_by_the_features_a_command_needs() {
        use chrylux_transport::mock::MockTransport;

        // Root lookups: brightness present, effects absent, per-key absent.
        fn lookups(transport: &mut MockTransport, indexes: &[u8]) {
            for index in indexes {
                let reply = Frame::request(
                    ReportKind::Long,
                    1,
                    0,
                    0,
                    chrylux_device::SOFTWARE_ID,
                    &[*index, 0, 0],
                )
                .unwrap();
                transport.queue_report(reply.to_bytes());
            }
        }

        let mut transport = MockTransport::new();
        lookups(&mut transport, &[0x14]);
        let mut device = Device::new(&mut transport, 1, ReportKind::Long);
        assert!(has_features(
            &mut device,
            Needs::All(&[brightness::FEATURE])
        ));

        let mut transport = MockTransport::new();
        lookups(&mut transport, &[0x00]);
        let mut device = Device::new(&mut transport, 1, ReportKind::Long);
        assert!(!has_features(&mut device, Needs::All(&[effects::FEATURE])));

        // Effects present, per-key absent: not enough for key colors.
        let mut transport = MockTransport::new();
        lookups(&mut transport, &[0x0A, 0x00]);
        let mut device = Device::new(&mut transport, 1, ReportKind::Long);
        assert!(!has_features(
            &mut device,
            Needs::All(&[effects::FEATURE, per_key::FEATURE])
        ));

        // Brightness absent, effects present: enough for the info command.
        let mut transport = MockTransport::new();
        lookups(&mut transport, &[0x00, 0x0A]);
        let mut device = Device::new(&mut transport, 1, ReportKind::Long);
        assert!(has_features(&mut device, Needs::Any(&LIGHTING_FEATURES)));

        // No answer at all counts as "does not have".
        let mut transport = MockTransport::new();
        let mut device =
            Device::new(&mut transport, 1, ReportKind::Long).with_timeout(Duration::from_millis(1));
        assert!(!has_features(&mut device, Needs::Any(&LIGHTING_FEATURES)));
    }

    #[test]
    fn device_without_a_name_gets_a_stand_in() {
        use chrylux_transport::mock::MockTransport;

        // The root feature answers that the name feature does not exist.
        let reply = Frame::request(
            ReportKind::Long,
            1,
            0,
            0,
            chrylux_device::SOFTWARE_ID,
            &[0x00, 0, 0],
        )
        .unwrap();
        let mut transport = MockTransport::new();
        transport.queue_report(reply.to_bytes());
        let mut device = Device::new(&mut transport, 1, ReportKind::Long);
        assert_eq!(
            device_name(&mut device),
            Ok("(no name reported)".to_owned())
        );

        // Any other failure is passed on.
        let mut transport = MockTransport::new();
        let mut device =
            Device::new(&mut transport, 1, ReportKind::Long).with_timeout(Duration::from_millis(1));
        assert_eq!(device_name(&mut device), Err(DeviceError::Timeout));
    }

    #[test]
    fn failed_handback_is_always_reported() {
        let unknown_zone = LightingError::UnknownZone(7);
        let malformed = LightingError::MalformedReply;

        assert!(outcome(Ok(()), Ok(())).is_ok());
        assert!(matches!(
            outcome(Err(unknown_zone.clone()), Ok(())),
            Err(Failure::Lighting(LightingError::UnknownZone(7)))
        ));

        let only_handback = outcome(Ok(()), Err(malformed.clone())).unwrap_err();
        assert!(matches!(
            only_handback,
            Failure::NotHandedBack { applying: None, .. }
        ));
        let text = only_handback.to_string();
        assert!(text.starts_with("lighting control could not be handed back"));
        assert!(text.contains("chrylux-light release"));

        let both = outcome(Err(unknown_zone), Err(malformed))
            .unwrap_err()
            .to_string();
        assert!(both.starts_with("device does not have zone 7. In addition, lighting control"));
        assert!(both.contains("device sent an unexpected reply"));
        assert!(both.contains("chrylux-light release"));
    }

    #[test]
    fn missing_feature_is_not_a_failure() {
        let missing = LightingError::Device(DeviceError::FeatureNotSupported(FeatureId(0x8040)));
        assert!(matches!(if_supported::<()>(Err(missing)), Ok(None)));
        assert!(matches!(if_supported(Ok(5)), Ok(Some(5))));
        assert!(if_supported::<()>(Err(LightingError::MalformedReply)).is_err());
    }
}
