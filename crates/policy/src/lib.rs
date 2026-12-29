// SPDX-License-Identifier: GPL-3.0-or-later

//! Which HID++ requests Chrylux is allowed to send.
//!
//! The policy is default-deny: a request goes out only if its feature ID and
//! function ID are on the allowlist below. Everything else is refused, whether
//! it is known to be dangerous or simply unknown. The reason attached to a
//! refusal is for logs and error messages, it does not change the outcome.
//!
//! The user interface never reaches this layer with raw bytes. It calls typed
//! commands, and those resolve their feature through [`evaluate`].

#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic
    )
)]

use core::fmt;

/// A HID++ 2.0 feature ID, as reported by the device's root feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FeatureId(pub u16);

impl fmt::Display for FeatureId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#06x}", self.0)
    }
}

/// Set of function IDs (0 to 15) allowed on one feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionMask(u16);

impl FunctionMask {
    /// Every function of the feature.
    pub const ALL: Self = Self(u16::MAX);

    /// Only the listed functions. IDs above 15 are left out.
    pub const fn of(functions: &[u8]) -> Self {
        let mut mask = 0u16;
        let mut rest = functions;
        while let [function, tail @ ..] = rest {
            if *function <= 0x0F {
                mask |= 1 << *function;
            }
            rest = tail;
        }
        Self(mask)
    }

    /// Whether `function` is in the set. IDs above 15 never are.
    pub const fn contains(self, function: u8) -> bool {
        function <= 0x0F && (self.0 >> function) & 1 == 1
    }
}

/// One allowlisted feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllowedFeature {
    /// Which feature the entry allows.
    pub id: FeatureId,
    /// Name used in logs and in the probe output.
    pub name: &'static str,
    /// Functions that may be called.
    pub functions: FunctionMask,
}

/// The complete allowlist.
///
/// The discovery features only read. Of the firmware feature, the two
/// functions that read how many parts a device has and the version of each
/// are open, and the one that reads its serial number is not. Of the
/// battery feature, the function that reads the voltage is open.
///
/// The lighting features change lighting and nothing else, and only the
/// functions Chrylux uses are open: the ones that read, set the brightness,
/// set an effect, hand lighting control to the host and back, make the
/// device show the lighting again after it stopped on its own, and set key
/// colors. The remaining functions of these features, such as those that
/// change the lighting stored in the device, stay refused. Onboard profiles
/// (`0x8100`) are deliberately absent: that feature can also write stored
/// macros.
pub const ALLOWED_FEATURES: &[AllowedFeature] = &[
    allow(0x0000, "root"),
    allow(0x0001, "feature set"),
    allow_functions(0x0003, "device firmware version", &[0, 1]),
    allow(0x0005, "device name"),
    allow_functions(0x1001, "battery voltage", &[0]),
    allow_functions(0x8040, "brightness control", &[0, 1, 2]),
    allow_functions(0x8071, "RGB effects", &[0, 1, 5, 8]),
    allow_functions(0x8081, "per-key lighting", &[0, 1, 6, 7]),
];

const fn allow(id: u16, name: &'static str) -> AllowedFeature {
    AllowedFeature {
        id: FeatureId(id),
        name,
        functions: FunctionMask::ALL,
    }
}

const fn allow_functions(id: u16, name: &'static str, functions: &[u8]) -> AllowedFeature {
    AllowedFeature {
        id: FeatureId(id),
        name,
        functions: FunctionMask::of(functions),
    }
}

/// Why a request is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DenyReason {
    /// Firmware update (DFU). Never allowed.
    FirmwareUpdate,
    /// Switching the device to another host, or reading its host list.
    HostSwitching,
    /// Key and button remapping.
    InputRemapping,
    /// Onboard memory, which includes stored macros.
    OnboardMemory,
    /// Manufacturing, test, reset and hidden features. Never allowed.
    ManufacturingOrHidden,
    /// HID++ 1.0 register access, which covers receiver pairing.
    RegisterAccess,
    /// The feature is allowlisted but this function is not.
    FunctionNotAllowed,
    /// The feature is not on the allowlist.
    NotAllowlisted,
}

impl fmt::Display for DenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::FirmwareUpdate => "firmware update is blocked",
            Self::HostSwitching => "host switching is blocked",
            Self::InputRemapping => "input remapping is blocked",
            Self::OnboardMemory => "onboard memory access is blocked",
            Self::ManufacturingOrHidden => "manufacturing and hidden features are blocked",
            Self::RegisterAccess => "HID++ 1.0 register access is blocked",
            Self::FunctionNotAllowed => "this function is not allowlisted",
            Self::NotAllowlisted => "this feature is not allowlisted",
        })
    }
}

/// Outcome of a policy check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[must_use]
pub enum Verdict {
    /// The request may be sent.
    Allowed,
    /// The request must not be sent.
    Denied(DenyReason),
}

impl Verdict {
    /// Whether the request may be sent.
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

/// Decides whether a HID++ 2.0 request to `feature` with `function` may be sent.
pub fn evaluate(feature: FeatureId, function: u8) -> Verdict {
    match ALLOWED_FEATURES.iter().find(|entry| entry.id == feature) {
        Some(entry) if entry.functions.contains(function) => Verdict::Allowed,
        Some(_) => Verdict::Denied(DenyReason::FunctionNotAllowed),
        None => Verdict::Denied(deny_reason(feature)),
    }
}

/// Decides whether a HID++ 1.0 register request may be sent.
///
/// Receiver pairing and unpairing work through registers, so every register
/// request is refused.
pub fn evaluate_register_access(_sub_id: u8, _register: u8) -> Verdict {
    Verdict::Denied(DenyReason::RegisterAccess)
}

/// Explains why a feature that is not allowlisted is refused.
fn deny_reason(feature: FeatureId) -> DenyReason {
    match feature.0 {
        0x00C0..=0x00DF => DenyReason::FirmwareUpdate,
        0x1814 | 0x1815 => DenyReason::HostSwitching,
        0x1800..=0x18FF | 0x1E00..=0x1FFF => DenyReason::ManufacturingOrHidden,
        0x1B00..=0x1CFF => DenyReason::InputRemapping,
        0x8100 => DenyReason::OnboardMemory,
        _ => DenyReason::NotAllowlisted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn denied(feature: u16) -> DenyReason {
        match evaluate(FeatureId(feature), 0) {
            Verdict::Denied(reason) => reason,
            Verdict::Allowed => panic!("feature {feature:#06x} must be denied"),
        }
    }

    #[test]
    fn firmware_update_is_denied() {
        for feature in [0x00C0, 0x00C1, 0x00C2, 0x00C3, 0x00D0] {
            assert_eq!(denied(feature), DenyReason::FirmwareUpdate);
        }
    }

    #[test]
    fn host_switching_is_denied() {
        assert_eq!(denied(0x1814), DenyReason::HostSwitching);
        assert_eq!(denied(0x1815), DenyReason::HostSwitching);
    }

    #[test]
    fn remapping_and_onboard_memory_are_denied() {
        for feature in [0x1B00, 0x1B04, 0x1C00] {
            assert_eq!(denied(feature), DenyReason::InputRemapping);
        }
        assert_eq!(denied(0x8100), DenyReason::OnboardMemory);
    }

    #[test]
    fn manufacturing_and_hidden_features_are_denied() {
        for feature in [0x1802, 0x1806, 0x1E00, 0x1F1F, 0x1F20] {
            assert_eq!(denied(feature), DenyReason::ManufacturingOrHidden);
        }
    }

    #[test]
    fn unknown_features_are_denied() {
        for feature in [
            0x0002, 0x1000, 0x1004, 0x4522, 0x8010, 0x8020, 0x8070, 0x8080, 0xFFFF,
        ] {
            assert_eq!(denied(feature), DenyReason::NotAllowlisted);
        }
    }

    #[test]
    fn register_access_is_denied() {
        for sub_id in [0x80, 0x81, 0x82, 0x83] {
            for register in 0..=u8::MAX {
                assert_eq!(
                    evaluate_register_access(sub_id, register),
                    Verdict::Denied(DenyReason::RegisterAccess)
                );
            }
        }
    }

    #[test]
    fn function_ids_above_fifteen_are_denied() {
        assert_eq!(
            evaluate(FeatureId(0x0000), 0x10),
            Verdict::Denied(DenyReason::FunctionNotAllowed)
        );
        assert!(!FunctionMask::ALL.contains(0x10));
        assert!(FunctionMask::ALL.contains(0x0F));
    }

    #[test]
    fn function_mask_holds_exactly_the_listed_functions() {
        let mask = FunctionMask::of(&[0, 5, 15, 16, 200]);
        for function in 0..=u8::MAX {
            assert_eq!(
                mask.contains(function),
                matches!(function, 0 | 5 | 15),
                "function {function}"
            );
        }
        assert!(!FunctionMask::of(&[]).contains(0));
    }

    #[test]
    fn features_allow_only_the_functions_in_use() {
        let open: [(u16, &[u8]); 5] = [
            (0x0003, &[0, 1]),
            (0x1001, &[0]),
            (0x8040, &[0, 1, 2]),
            (0x8071, &[0, 1, 5, 8]),
            (0x8081, &[0, 1, 6, 7]),
        ];
        for (feature, functions) in open {
            for function in 0..=0x0Fu8 {
                let expected = if functions.contains(&function) {
                    Verdict::Allowed
                } else {
                    Verdict::Denied(DenyReason::FunctionNotAllowed)
                };
                assert_eq!(
                    evaluate(FeatureId(feature), function),
                    expected,
                    "feature {feature:#06x} function {function}"
                );
            }
        }
    }

    #[test]
    fn allowlist_has_no_duplicates_and_no_blocked_category() {
        for (position, entry) in ALLOWED_FEATURES.iter().enumerate() {
            assert_eq!(
                deny_reason(entry.id),
                DenyReason::NotAllowlisted,
                "{} sits in a blocked range",
                entry.id
            );
            let duplicate = ALLOWED_FEATURES
                .iter()
                .skip(position + 1)
                .any(|other| other.id == entry.id);
            assert!(!duplicate, "{} is listed twice", entry.id);
        }
    }

    /// Walks the whole feature ID space: nothing outside the allowlist gets through.
    #[test]
    fn only_allowlisted_features_are_allowed() {
        let mut allowed = Vec::new();
        for feature in 0..=u16::MAX {
            if evaluate(FeatureId(feature), 0).is_allowed() {
                allowed.push(FeatureId(feature));
            }
        }
        let expected: Vec<FeatureId> = ALLOWED_FEATURES.iter().map(|entry| entry.id).collect();
        assert_eq!(allowed, expected);
    }
}
