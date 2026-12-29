// SPDX-License-Identifier: GPL-3.0-or-later

//! Read-only probe for Logitech HID++ devices.
//!
//! Lists every connected Logitech interface that carries HID++, asks each
//! device for its protocol version, name and feature table, and shows for
//! every feature whether the Chrylux allowlist permits it.
//!
//! The probe only sends queries: ping, feature lookup, feature table and
//! device name. It changes nothing on the device and does not read serial
//! numbers.

mod names;

use std::fmt::Write as _;
use std::process::ExitCode;
use std::time::Duration;

use chrylux_device::{Device, DeviceError, FeatureEntry, SoftwareIds};
use chrylux_hidpp::{DEVICE_INDEX_DIRECT, ReportKind};
use chrylux_policy::{Verdict, evaluate};
use chrylux_transport::TransportError;
use chrylux_transport::hid::{HidEnumerator, HidInterface, HidTransport, LOGITECH_VENDOR_ID};

use names::feature_name;

const HELP: &str = "\
chrylux-probe: list the HID++ features of connected Logitech devices

Usage: chrylux-probe [OPTION]

Options:
  -h, --help     Show this help
  -V, --version  Show the version

The probe only reads. It sends ping, feature lookup, feature table and
device name queries, and nothing that changes the device.
";

/// How long each device index gets to answer.
const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

/// Device indexes a receiver assigns to paired devices.
const RECEIVER_SLOTS: std::ops::RangeInclusive<u8> = 1..=6;

/// HID++ 1.0 error "invalid sub ID": the answer of a HID++ 1.0 device to a 2.0 ping.
const HIDPP10_INVALID_SUB_ID: u8 = 0x01;

/// HID++ 1.0 error "unknown device": a receiver has nothing paired at this index.
const HIDPP10_UNKNOWN_DEVICE: u8 = 0x08;

/// HID++ 1.0 error "resource error": a receiver cannot reach the device at this index.
const HIDPP10_RESOURCE_ERROR: u8 = 0x09;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {}
        [flag] if flag == "-h" || flag == "--help" => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        [flag] if flag == "-V" || flag == "--version" => {
            println!("chrylux-probe {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {
            eprint!("chrylux-probe: unexpected arguments\n\n{HELP}");
            return ExitCode::from(2);
        }
    }

    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("No Logitech HID++ interface could be probed.");
            eprintln!(
                "Check that the device is connected and that this user may open its HID device."
            );
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("chrylux-probe: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Probes every HID++ interface. Returns whether at least one was found.
fn run() -> Result<bool, TransportError> {
    let enumerator = HidEnumerator::new()?;
    let mut found = false;

    for interface in enumerator.interfaces() {
        if interface.shares_input_node {
            println!(
                "{}: not opened. Its device node also carries keyboard, mouse or other non-vendor collections, or that could not be ruled out.\n",
                describe(&interface)
            );
        }
        let mut transport = match enumerator.open(&interface) {
            Ok(Some(transport)) => transport,
            Ok(None) => continue,
            Err(error) => {
                eprintln!("{}: cannot open: {error}", describe(&interface));
                continue;
            }
        };
        found = true;
        println!("{}", describe(&interface));
        println!("  HID++ reports: {}", report_kinds(&transport));
        probe_interface(&mut transport);
        println!();
    }

    Ok(found)
}

fn describe(interface: &HidInterface) -> String {
    let product = interface
        .product
        .as_deref()
        .map(sanitize)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unnamed device".to_owned());
    format!(
        "{product} ({LOGITECH_VENDOR_ID:04x}:{:04x}, interface {})",
        interface.product_id, interface.interface_number
    )
}

/// Drops control characters from a string that came from a device.
fn sanitize(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn report_kinds(transport: &HidTransport) -> String {
    [
        (ReportKind::Short, "short"),
        (ReportKind::Long, "long"),
        (ReportKind::VeryLong, "very long"),
    ]
    .into_iter()
    .filter(|(kind, _)| transport.supports(*kind))
    .map(|(_, label)| label)
    .collect::<Vec<_>>()
    .join(", ")
}

/// Picks the report kind for requests: long if the interface has it, then
/// short, then very long.
fn request_kind(supports: impl Fn(ReportKind) -> bool) -> Option<ReportKind> {
    [ReportKind::Long, ReportKind::Short, ReportKind::VeryLong]
        .into_iter()
        .find(|kind| supports(*kind))
}

fn probe_interface(transport: &mut HidTransport) {
    let Some(kind) = request_kind(|kind| transport.supports(kind)) else {
        println!("  No HID++ report kind available");
        return;
    };

    match probe_device(transport, DEVICE_INDEX_DIRECT, kind) {
        Outcome::FeatureSet => return,
        Outcome::Hidpp10 => {
            println!("  Device index 0xff: HID++ 1.0, a receiver. Checking its paired devices.");
        }
        Outcome::Unreachable => {
            println!("  Device index 0xff: no answer. Checking receiver device indexes.");
        }
    }

    let mut silent = Vec::new();
    for slot in RECEIVER_SLOTS {
        match probe_device(transport, slot, kind) {
            Outcome::FeatureSet => {}
            Outcome::Hidpp10 => println!("  Device index {slot:#04x}: HID++ 1.0, no feature table"),
            Outcome::Unreachable => silent.push(format!("{slot:#04x}")),
        }
    }
    if !silent.is_empty() {
        println!(
            "  No device answered at index {} (empty slot, or device off or out of range)",
            silent.join(", ")
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// HID++ 2.0 or later: the name and the feature table were printed,
    /// as far as the device gave them.
    FeatureSet,
    /// The device speaks HID++ 1.0 only.
    Hidpp10,
    /// Nothing usable at this device index.
    Unreachable,
}

fn probe_device(transport: &mut HidTransport, index: u8, kind: ReportKind) -> Outcome {
    let mut device = Device::new(transport, index, kind)
        .with_timeout(PROBE_TIMEOUT)
        .with_software_ids(&SoftwareIds::of_this_process());

    let version = match device.protocol_version() {
        Ok(version) => version,
        Err(DeviceError::Hidpp10(HIDPP10_INVALID_SUB_ID)) => return Outcome::Hidpp10,
        Err(DeviceError::Timeout)
        | Err(DeviceError::Hidpp10(HIDPP10_UNKNOWN_DEVICE | HIDPP10_RESOURCE_ERROR)) => {
            return Outcome::Unreachable;
        }
        Err(error) => {
            println!("  Device index {index:#04x}: {error}");
            return Outcome::Unreachable;
        }
    };

    println!("  Device index {index:#04x}: HID++ {version}");
    match device.name() {
        Ok(name) => println!("  Name: {name}"),
        Err(error) => println!("  Name: not available ({error})"),
    }
    match device.features() {
        Ok(entries) => print!("{}", render_features(&entries)),
        Err(error) => println!("  Feature table: not available ({error})"),
    }
    Outcome::FeatureSet
}

fn render_features(entries: &[FeatureEntry]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "  {:<6} {:<8} {:<8} {:<12} {:<8} description",
        "index", "feature", "version", "flags", "policy"
    );
    for entry in entries {
        let name = feature_name(entry.id).unwrap_or("unknown feature");
        let (policy, description) = match evaluate(entry.id, 0) {
            Verdict::Allowed => ("allowed", name.to_owned()),
            Verdict::Denied(reason) => ("blocked", format!("{name} ({reason})")),
        };
        let _ = writeln!(
            out,
            "  {:<6} {:<8} {:<8} {:<12} {:<8} {description}",
            format!("{:#04x}", entry.index),
            entry.id.to_string(),
            entry.version,
            flags(entry),
            policy,
        );
    }
    out
}

fn flags(entry: &FeatureEntry) -> String {
    let labels: Vec<&str> = [
        (entry.flags.obsolete(), "obsolete"),
        (entry.flags.hidden(), "hidden"),
        (entry.flags.engineering(), "eng"),
    ]
    .into_iter()
    .filter(|(set, _)| *set)
    .map(|(_, label)| label)
    .collect();

    if labels.is_empty() {
        "-".to_owned()
    } else {
        labels.join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrylux_device::FeatureFlags;
    use chrylux_policy::FeatureId;

    #[test]
    fn feature_rows_show_policy_and_reason() {
        let rendered = render_features(&[
            FeatureEntry {
                index: 0x0C,
                id: FeatureId(0x8081),
                flags: FeatureFlags(0),
                version: 2,
            },
            FeatureEntry {
                index: 0x0E,
                id: FeatureId(0x00C2),
                flags: FeatureFlags(0x60),
                version: 0,
            },
            FeatureEntry {
                index: 0x0F,
                id: FeatureId(0xABCD),
                flags: FeatureFlags(0),
                version: 1,
            },
        ]);
        let rows: Vec<&str> = rendered.lines().collect();

        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[1],
            "  0x0c   0x8081   2        -            allowed  per-key lighting"
        );
        assert_eq!(
            rows[2],
            "  0x0e   0x00c2   0        hidden,eng   blocked  DFU control (signed) (firmware update is blocked)"
        );
        assert_eq!(
            rows[3],
            "  0x0f   0xabcd   1        -            blocked  unknown feature (this feature is not allowlisted)"
        );
    }

    #[test]
    fn request_kind_prefers_long_then_short_then_very_long() {
        let only =
            |supported: &'static [ReportKind]| request_kind(move |kind| supported.contains(&kind));

        assert_eq!(
            only(&[ReportKind::Short, ReportKind::Long, ReportKind::VeryLong]),
            Some(ReportKind::Long)
        );
        assert_eq!(
            only(&[ReportKind::Short, ReportKind::VeryLong]),
            Some(ReportKind::Short)
        );
        assert_eq!(only(&[ReportKind::VeryLong]), Some(ReportKind::VeryLong));
        assert_eq!(only(&[]), None);
    }

    #[test]
    fn control_characters_are_removed_from_device_strings() {
        assert_eq!(sanitize("G915\x1b[31m\r\n keyboard"), "G915[31m keyboard");
    }
}
