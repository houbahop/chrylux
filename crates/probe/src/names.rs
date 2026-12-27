// SPDX-License-Identifier: GPL-3.0-or-later

//! Display names for HID++ 2.0 feature IDs.
//!
//! The names only label the probe output. Whether a feature may be used is
//! decided by `chrylux-policy`, never by this table.

use chrylux_policy::{ALLOWED_FEATURES, FeatureId};

/// Names of features that are not on the allowlist.
const OTHER_FEATURES: &[(u16, &str)] = &[
    (0x0002, "feature info"),
    (0x0004, "device unit ID"),
    (0x0006, "device groups"),
    (0x0007, "device friendly name"),
    (0x0008, "keep alive"),
    (0x0020, "config change"),
    (0x0021, "crypto ID"),
    (0x0030, "target software"),
    (0x0080, "wireless signal strength"),
    (0x00C0, "DFU control (legacy)"),
    (0x00C1, "DFU control (unsigned)"),
    (0x00C2, "DFU control (signed)"),
    (0x00C3, "DFU control"),
    (0x00D0, "DFU"),
    (0x1000, "battery status"),
    (0x1004, "unified battery"),
    (0x1010, "charging control"),
    (0x1300, "LED control"),
    (0x1802, "device reset"),
    (0x1805, "out-of-box state"),
    (0x1806, "configurable device properties"),
    (0x1814, "change host"),
    (0x1815, "hosts info"),
    (0x1981, "backlight"),
    (0x1982, "backlight 2"),
    (0x1983, "backlight 3"),
    (0x1B00, "reprogrammable controls"),
    (0x1B01, "reprogrammable controls 2"),
    (0x1B03, "reprogrammable controls 3"),
    (0x1B04, "reprogrammable controls 4"),
    (0x1BC0, "report HID usages"),
    (0x1C00, "persistent remappable action"),
    (0x1D4B, "wireless device status"),
    (0x1DF0, "remaining pairings"),
    (0x1E00, "enable hidden features"),
    (0x1F1F, "firmware properties"),
    (0x1F20, "ADC measurement"),
    (0x40A0, "Fn inversion"),
    (0x40A2, "new Fn inversion"),
    (0x40A3, "Fn inversion with default state"),
    (0x4100, "encryption"),
    (0x4220, "lock key state"),
    (0x4520, "keyboard layout"),
    (0x4521, "disable keys"),
    (0x4522, "disable keys by usage"),
    (0x4530, "dual platform"),
    (0x4531, "multi platform"),
    (0x4540, "keyboard layout 2"),
    (0x8010, "G keys"),
    (0x8020, "M keys"),
    (0x8030, "MR key"),
    (0x8060, "report rate"),
    (0x8070, "color LED effects"),
    (0x8080, "per-key lighting (version 1)"),
    (0x8090, "mode status"),
    (0x8100, "onboard profiles"),
    (0x8110, "mouse button spy"),
    (0x8111, "latency monitoring"),
    (0x8120, "gaming attachments"),
    (0x8123, "force feedback"),
    (0x8300, "sidetone"),
    (0x8310, "equalizer"),
    (0x8320, "headset out"),
];

/// Returns a display name for `feature`, if Chrylux knows one.
pub fn feature_name(feature: FeatureId) -> Option<&'static str> {
    ALLOWED_FEATURES
        .iter()
        .find(|entry| entry.id == feature)
        .map(|entry| entry.name)
        .or_else(|| {
            OTHER_FEATURES
                .iter()
                .find(|(id, _)| *id == feature.0)
                .map(|(_, name)| *name)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlisted_features_use_the_policy_name() {
        assert_eq!(feature_name(FeatureId(0x8081)), Some("per-key lighting"));
    }

    #[test]
    fn other_features_use_the_local_table() {
        assert_eq!(feature_name(FeatureId(0x00D0)), Some("DFU"));
        assert_eq!(feature_name(FeatureId(0xABCD)), None);
    }

    #[test]
    fn local_table_does_not_repeat_the_allowlist() {
        for (id, _) in OTHER_FEATURES {
            assert!(
                !ALLOWED_FEATURES.iter().any(|entry| entry.id.0 == *id),
                "{id:#06x} is named twice"
            );
        }
    }
}
