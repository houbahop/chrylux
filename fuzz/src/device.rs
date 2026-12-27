// SPDX-License-Identifier: GPL-3.0-or-later

//! A device that answers anything, asked through one handle.

use chrylux_device::{Device, DeviceError};
use chrylux_hidpp::ReportKind;
use chrylux_policy::{FeatureId, evaluate};

use crate::Scripted;

/// How many bytes of the input say what is asked. The rest is the device.
pub const PLAN: usize = 48;

/// Asks a scripted device what the first bytes of `data` say, and returns
/// how many of the questions it answered.
///
/// No answer may make the handle panic, and a request the allowlist
/// refuses is not sent.
pub fn run(data: &[u8]) -> usize {
    let (plan, script) = data.split_at(data.len().min(PLAN));
    let mut plan = plan.iter().copied();
    let mut next = move || plan.next();
    let kind = match next() {
        Some(byte) if byte % 2 == 1 => ReportKind::Short,
        Some(_) => ReportKind::Long,
        None => return 0,
    };
    let mut device = Device::new(Scripted::new(script), next().unwrap_or(1), kind);

    let mut answered = 0;
    while let Some(step) = next() {
        match step % 8 {
            0 => answered += usize::from(device.protocol_version().is_ok()),
            1 => answered += usize::from(device.features().is_ok()),
            2 => answered += usize::from(device.name().is_ok()),
            3 => drop(device.take_events()),
            4 => device.forget_features(),
            5 => drop(device.take_out_of_reach()),
            6 => {
                let feature = FeatureId(u16::from_be_bytes([
                    next().unwrap_or(0),
                    next().unwrap_or(0),
                ]));
                let before = device.transport().writes();
                let found = device.supports(feature);
                if !evaluate(feature, 0).is_allowed() {
                    assert!(matches!(found, Err(DeviceError::Denied { .. })));
                    assert_eq!(device.transport().writes(), before);
                }
            }
            _ => {
                let feature = FeatureId(u16::from_be_bytes([
                    next().unwrap_or(0),
                    next().unwrap_or(0),
                ]));
                let function = next().unwrap_or(0);
                let length = usize::from(next().unwrap_or(0)) % 20;
                let params: Vec<u8> = (0..length).map(|_| next().unwrap_or(0)).collect();
                let before = device.transport().writes();
                let reply = device.call(feature, function, &params);
                if !evaluate(feature, function).is_allowed() {
                    assert!(matches!(reply, Err(DeviceError::Denied { .. })));
                    assert_eq!(device.transport().writes(), before);
                }
                answered += usize::from(reply.is_ok());
            }
        }
    }
    answered
}
