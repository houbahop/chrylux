// SPDX-License-Identifier: GPL-3.0-or-later

//! HID++ 2.0 requests to one device.
//!
//! [`Device`] is the only place in Chrylux that turns a request into bytes
//! for a transport. Every request names its feature by ID and passes the
//! allowlist in `chrylux-policy` before anything is written, so a refused
//! request never reaches the device.

#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic
    )
)]

use std::collections::BTreeMap;
use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use chrylux_hidpp::{ErrorReply, Frame, FrameError, Hidpp20Error, ReportKind};
use chrylux_policy::{DenyReason, FeatureId, Verdict, evaluate};
use chrylux_transport::{Transport, TransportError};

/// Software ID a device handle puts into its requests to recognize its own
/// replies, until a request stays without a reply, unless it was given
/// [`SoftwareIds`] to take its IDs from.
pub const SOFTWARE_ID: u8 = 0x0D;

/// Lowest software ID a device handle uses. 0 marks events, and 1 is the ID
/// of the Linux kernel driver.
const FIRST_SOFTWARE_ID: u8 = 0x02;

/// Highest software ID. The field is four bits wide.
const LAST_SOFTWARE_ID: u8 = 0x0F;

/// The software ID to continue with after a request went out and its reply
/// was not seen.
const fn next_software_id(current: u8) -> u8 {
    if current >= LAST_SOFTWARE_ID || current < FIRST_SOFTWARE_ID {
        FIRST_SOFTWARE_ID
    } else {
        current + 1
    }
}

/// The software IDs that the device handles of one program take turns with.
///
/// Every program that has a device open sees all of its replies, and knows
/// its own by the software ID alone. A program therefore starts with an ID
/// picked by chance, so that two programs seldom use the same one, and all
/// of its handles share the IDs: after a request stayed without a reply, no
/// handle uses the ID of that request until the thirteen other IDs had
/// their turn. A handle picks the ID when it sends a request, so a late
/// reply to another handle is not taken for its own, whichever of the two
/// was made first.
///
/// With enough unanswered requests an ID is in use again while a reply
/// with it can still be on its way. The handles therefore also share how
/// many requests stayed without a reply. A handle sends nothing but a ping
/// until the device has echoed one of its pings since the last of those
/// requests, whichever handle sent it, and a handle that was given shared
/// IDs starts like that. The byte a ping carries is shared too, so that
/// the echo of one handle's ping is not the echo of another's.
///
/// Handles that share IDs also take turns: from a request, and a ping
/// that has to go before it, to its reply or its timeout, no other handle
/// sends one. Two threads that ask the same of one device at the same
/// time would otherwise not know their replies apart.
///
/// Clones share the same IDs.
#[derive(Debug, Clone)]
pub struct SoftwareIds {
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    /// The ID of the next request.
    current: AtomicU8,
    /// The byte the last ping carried.
    ping: AtomicU8,
    /// How many requests stayed without a reply.
    unanswered: AtomicU32,
    /// Held by the handle that is between a request and its reply.
    turn: Mutex<()>,
}

impl SoftwareIds {
    /// IDs that start at `first`, for requests that must look the same in
    /// every run. A value that is not a usable software ID counts as the
    /// lowest usable one.
    pub fn starting_at(first: u8) -> Self {
        let first = if (FIRST_SOFTWARE_ID..=LAST_SOFTWARE_ID).contains(&first) {
            first
        } else {
            FIRST_SOFTWARE_ID
        };
        Self {
            shared: Arc::new(Shared {
                current: AtomicU8::new(first),
                ping: AtomicU8::new(0),
                unanswered: AtomicU32::new(0),
                turn: Mutex::new(()),
            }),
        }
    }

    /// The IDs of this process. They start at an ID picked by chance when
    /// they are asked for the first time.
    pub fn of_this_process() -> Self {
        static IDS: OnceLock<SoftwareIds> = OnceLock::new();
        IDS.get_or_init(|| Self::starting_at(software_id_by_chance()))
            .clone()
    }

    /// The ID of the next request.
    fn current(&self) -> u8 {
        self.shared.current.load(Ordering::Relaxed)
    }

    /// The byte for the next ping, which differs from the one before.
    fn next_ping(&self) -> u8 {
        self.shared
            .ping
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
    }

    /// Waits until no other handle is between a request and its reply.
    /// The turn ends when the result is dropped.
    fn turn(&self) -> MutexGuard<'_, ()> {
        // The lock guards nothing that a thread could leave half done.
        self.shared
            .turn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// How many requests stayed without a reply so far.
    fn unanswered(&self) -> u32 {
        self.shared.unanswered.load(Ordering::Relaxed)
    }

    /// Notes that a request with `used` stayed without a reply, and moves
    /// on to the next ID, unless that was done since `used` was picked.
    fn retire(&self, used: u8) {
        self.shared.unanswered.fetch_add(1, Ordering::Relaxed);
        self.shared
            .current
            .update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                if current == used {
                    next_software_id(current)
                } else {
                    current
                }
            });
    }
}

/// A usable software ID, picked by chance.
///
/// The chance comes from the keys the standard library draws for its hash
/// maps, which the operating system seeds.
fn software_id_by_chance() -> u8 {
    let count = u64::from(LAST_SOFTWARE_ID - FIRST_SOFTWARE_ID) + 1;
    let chance = RandomState::new().build_hasher().finish() % count;
    u8::try_from(chance).map_or(FIRST_SOFTWARE_ID, |offset| FIRST_SOFTWARE_ID + offset)
}

/// How many waiting reports are taken from a transport in one go. A device
/// that never stops sending cannot keep a program busy with more.
const WAITING_REPORTS: usize = 64;

/// First value of the sub ID byte that is not a feature index. The values
/// from here on are HID++ 1.0 sub IDs, among them the register accesses, and
/// the markers of error replies.
const FIRST_RESERVED_SUB_ID: u8 = 0x80;

/// How long a device gets to answer one request.
///
/// A wireless keyboard that was left alone for a minute was seen to take
/// up to 1.9 seconds for its first reply. The replies after that came at
/// once.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

const ROOT: FeatureId = FeatureId(0x0000);
const FEATURE_SET: FeatureId = FeatureId(0x0001);
const DEVICE_NAME: FeatureId = FeatureId(0x0005);

const ROOT_GET_FEATURE: u8 = 0;
const ROOT_PING: u8 = 1;
const FEATURE_SET_GET_COUNT: u8 = 0;
const FEATURE_SET_GET_FEATURE_ID: u8 = 1;
const DEVICE_NAME_GET_COUNT: u8 = 0;
const DEVICE_NAME_GET_NAME: u8 = 1;

/// HID++ protocol version a device reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolVersion {
    /// Major version. 2 or higher means the device has a feature set.
    pub major: u8,
    /// Minor version.
    pub minor: u8,
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Flags a device attaches to a feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureFlags(pub u8);

impl FeatureFlags {
    /// The feature is obsolete.
    pub const fn obsolete(self) -> bool {
        self.0 & 0x80 != 0
    }

    /// The feature is hidden from end-user software.
    pub const fn hidden(self) -> bool {
        self.0 & 0x40 != 0
    }

    /// The feature is for engineering use.
    pub const fn engineering(self) -> bool {
        self.0 & 0x20 != 0
    }
}

/// One row of a device's feature table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureEntry {
    /// Index the device assigned to the feature.
    pub index: u8,
    /// Feature ID.
    pub id: FeatureId,
    /// Flags reported for the feature.
    pub flags: FeatureFlags,
    /// Version of the feature.
    pub version: u8,
}

/// Why a request did not produce a result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeviceError {
    /// The allowlist refused the request. Nothing was sent.
    Denied {
        /// Feature the request named.
        feature: FeatureId,
        /// Function the request named.
        function: u8,
        /// Reason given by the policy.
        reason: DenyReason,
    },
    /// The device does not have this feature.
    FeatureNotSupported(FeatureId),
    /// The request could not be encoded.
    Frame(FrameError),
    /// The transport failed.
    Transport(TransportError),
    /// No reply arrived in time.
    Timeout,
    /// The device refused the request with a HID++ 2.0 error.
    Hidpp20(Hidpp20Error),
    /// The device refused the request with a HID++ 1.0 error code.
    Hidpp10(u8),
    /// The reply did not have the expected content.
    MalformedReply,
    /// More reports waited than are read before a request, so that a
    /// reply from before could not be ruled out. Nothing was sent.
    TooManyReports,
}

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied {
                feature,
                function,
                reason,
            } => write!(
                f,
                "request to feature {feature} function {function} refused: {reason}"
            ),
            Self::FeatureNotSupported(feature) => {
                write!(f, "device does not support feature {feature}")
            }
            Self::Frame(error) => write!(f, "invalid request: {error}"),
            Self::Transport(error) => write!(f, "{error}"),
            Self::Timeout => f.write_str("device did not answer in time"),
            Self::Hidpp20(code) => write!(f, "device refused the request: {code:?}"),
            Self::Hidpp10(code) => {
                write!(f, "device refused the request: HID++ 1.0 error {code:#04x}")
            }
            Self::MalformedReply => f.write_str("device sent an unexpected reply"),
            Self::TooManyReports => {
                f.write_str("more reports of the device wait than can be read at once")
            }
        }
    }
}

impl std::error::Error for DeviceError {}

impl From<FrameError> for DeviceError {
    fn from(error: FrameError) -> Self {
        Self::Frame(error)
    }
}

impl From<TransportError> for DeviceError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

/// One HID++ device behind a transport.
#[derive(Debug)]
pub struct Device<T> {
    transport: T,
    device_index: u8,
    kind: ReportKind,
    timeout: Duration,
    /// Where the software ID of each request comes from.
    software_ids: SoftwareIds,
    /// How many requests of the handles with the same software IDs had
    /// stayed without a reply when the device last echoed a ping of this
    /// handle. `None` before the first such ping. With more of them by
    /// now, a reply may still arrive that is not meant for the request of
    /// the moment.
    in_step_at: Option<u32>,
    /// Feature index per feature ID, as resolved through the root feature.
    indexes: BTreeMap<FeatureId, u8>,
    /// Events the device sent since they were last asked for.
    events: usize,
    /// Whether a request failed, since this was last asked, in a way after
    /// which another device can answer.
    out_of_reach: bool,
}

impl<T: Transport> Device<T> {
    /// Addresses the device at `device_index`, sending requests as `kind` reports.
    pub fn new(transport: T, device_index: u8, kind: ReportKind) -> Self {
        Self {
            transport,
            device_index,
            kind,
            timeout: DEFAULT_TIMEOUT,
            software_ids: SoftwareIds::starting_at(SOFTWARE_ID),
            // The IDs are its own so far, and no request is out.
            in_step_at: Some(0),
            indexes: BTreeMap::new(),
            events: 0,
            out_of_reach: false,
        }
    }

    /// Sets how long the device gets to answer one request.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Takes the software IDs of the requests from `ids`, which the handle
    /// shares with every other handle that was given the same ones.
    ///
    /// A reply to one of those handles can still be on its way. The handle
    /// therefore starts like one with an unanswered request: it pings the
    /// device before its first request, unless that is a ping itself.
    pub fn with_software_ids(mut self, ids: &SoftwareIds) -> Self {
        self.software_ids = ids.clone();
        self.in_step_at = None;
        self
    }

    /// Device index this handle addresses.
    pub const fn device_index(&self) -> u8 {
        self.device_index
    }

    /// The transport, for inspection.
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// Takes the reports that wait in the transport, without waiting for
    /// more, and returns how many events the device sent since this was
    /// last asked. Events that arrived while a request waited for its reply
    /// count as well.
    ///
    /// An event is a report a device sends without being asked, for example
    /// when it is in reach again. Nothing is written.
    ///
    /// No more reports are read in one call than a fixed number. If more
    /// wait, that counts as one event, because an event can be among them.
    pub fn take_events(&mut self) -> Result<usize, DeviceError> {
        self.skip_waiting()?;
        Ok(std::mem::take(&mut self.events))
    }

    /// Reads the reports that wait in the transport, without waiting for
    /// more, and counts the events among them. Returns whether none is
    /// left: not if more waited than are read in one go.
    fn skip_waiting(&mut self) -> Result<bool, DeviceError> {
        for _ in 0..WAITING_REPORTS {
            let Some(bytes) = self.transport.read_report(Duration::ZERO)? else {
                return Ok(true);
            };
            if let Ok(frame) = Frame::parse(&bytes) {
                self.note_event(&frame);
            }
        }
        // What was not read can be an event.
        self.events = self.events.saturating_add(1);
        Ok(false)
    }

    /// Forgets the feature indexes learned so far, so that they are looked
    /// up again. For a device that was out of reach: another device can
    /// have taken its place, and that device assigns its own indexes.
    pub fn forget_features(&mut self) {
        self.indexes.clear();
    }

    /// Whether a request failed, since this was last asked, in a way after
    /// which another device can answer at the same address: without a
    /// reply, with a HID++ 1.0 error, or with a read that failed before
    /// the request was sent. The handle has forgotten the feature indexes
    /// each time. Whoever knows the device by more than its address has
    /// reason to look at it again.
    pub fn take_out_of_reach(&mut self) -> bool {
        std::mem::take(&mut self.out_of_reach)
    }

    /// Notes that the device that answers next can be another one, and
    /// forgets the feature indexes, which that device assigns on its own.
    fn note_out_of_reach(&mut self) {
        self.indexes.clear();
        self.out_of_reach = true;
    }

    /// Counts `frame` if it is an event of this device: a report with a
    /// feature index and without the software ID of a request.
    fn note_event(&mut self, frame: &Frame) {
        if frame.device_index() == self.device_index
            && frame.sub_id() < FIRST_RESERVED_SUB_ID
            && frame.software_id() == 0
        {
            self.events = self.events.saturating_add(1);
        }
    }

    /// Sends one request and returns the device's reply.
    ///
    /// The request is checked against the allowlist first. A refused request
    /// returns [`DeviceError::Denied`] without touching the transport.
    pub fn call(
        &mut self,
        feature: FeatureId,
        function: u8,
        params: &[u8],
    ) -> Result<Frame, DeviceError> {
        check(feature, function)?;
        let index = self.feature_index(feature)?;
        self.exchange(index, function, params, |_| true)
    }

    /// Asks the device whether it has `feature`.
    ///
    /// For the allowlist this counts as a request to function 0 of the
    /// feature. A refused feature returns [`DeviceError::Denied`] without
    /// touching the transport.
    pub fn supports(&mut self, feature: FeatureId) -> Result<bool, DeviceError> {
        check(feature, 0)?;
        match self.feature_index(feature) {
            Ok(_) => Ok(true),
            Err(DeviceError::FeatureNotSupported(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Asks the device for its HID++ protocol version.
    pub fn protocol_version(&mut self) -> Result<ProtocolVersion, DeviceError> {
        let ids = self.software_ids.clone();
        let turn = ids.turn();
        let reply = self.ping();
        drop(turn);
        match reply?.params() {
            [major, minor, ..] => Ok(ProtocolVersion {
                major: *major,
                minor: *minor,
            }),
            _ => Err(DeviceError::MalformedReply),
        }
    }

    /// Reads the device's feature table, root feature included.
    pub fn features(&mut self) -> Result<Vec<FeatureEntry>, DeviceError> {
        let reply = self.call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])?;
        let Some(count) = reply.params().first().copied() else {
            return Err(DeviceError::MalformedReply);
        };

        // The count excludes the root feature at index 0.
        let mut entries = Vec::with_capacity(usize::from(count) + 1);
        for index in 0..=count {
            let reply = self.call(FEATURE_SET, FEATURE_SET_GET_FEATURE_ID, &[index])?;
            // A short reply has room for the ID and the flags only.
            let [high, low, flags, rest @ ..] = reply.params() else {
                return Err(DeviceError::MalformedReply);
            };
            entries.push(FeatureEntry {
                index,
                id: FeatureId(u16::from_be_bytes([*high, *low])),
                flags: FeatureFlags(*flags),
                version: rest.first().copied().unwrap_or(0),
            });
        }
        Ok(entries)
    }

    /// Reads the device's marketing name.
    ///
    /// The name comes from the device and may be shown to the user, so
    /// control characters are dropped.
    pub fn name(&mut self) -> Result<String, DeviceError> {
        let reply = self.call(DEVICE_NAME, DEVICE_NAME_GET_COUNT, &[])?;
        let Some(length) = reply.params().first().copied() else {
            return Err(DeviceError::MalformedReply);
        };
        let length = usize::from(length);

        let mut bytes: Vec<u8> = Vec::with_capacity(length);
        while bytes.len() < length {
            let offset = u8::try_from(bytes.len()).map_err(|_| DeviceError::MalformedReply)?;
            let reply = self.call(DEVICE_NAME, DEVICE_NAME_GET_NAME, &[offset])?;
            let missing = length - bytes.len();
            let chunk = reply.params();
            let chunk = chunk.get(..missing).unwrap_or(chunk);
            if chunk.is_empty() {
                return Err(DeviceError::MalformedReply);
            }
            bytes.extend_from_slice(chunk);
        }

        Ok(String::from_utf8_lossy(&bytes)
            .chars()
            .filter(|c| !c.is_control())
            .collect())
    }

    /// Resolves the index the device assigned to `feature`.
    ///
    /// Only called for features that already passed the allowlist.
    fn feature_index(&mut self, feature: FeatureId) -> Result<u8, DeviceError> {
        if feature == ROOT {
            return Ok(0);
        }
        if let Some(index) = self.indexes.get(&feature) {
            return Ok(*index);
        }

        check(ROOT, ROOT_GET_FEATURE)?;
        let reply = self.exchange(0, ROOT_GET_FEATURE, &feature.0.to_be_bytes(), |_| true)?;
        match reply.params().first().copied() {
            Some(0) => Err(DeviceError::FeatureNotSupported(feature)),
            // The index comes from the device and becomes the sub ID byte of
            // later requests. A reserved value there would turn a request to
            // an allowed feature into something else, such as a register write.
            Some(index) if index < FIRST_RESERVED_SUB_ID => {
                self.indexes.insert(feature, index);
                Ok(index)
            }
            Some(_) | None => Err(DeviceError::MalformedReply),
        }
    }

    /// Pings the device and returns the reply that echoes this ping.
    ///
    /// Every ping carries a different byte that the device echoes. A reply
    /// with another echo belongs to an earlier ping and is skipped.
    ///
    /// A device answers in the order it was asked. Once the echo is here,
    /// every late reply to an earlier request has arrived before it and was
    /// dropped, so the handle is in step with the device again.
    fn ping(&mut self) -> Result<Frame, DeviceError> {
        check(ROOT, ROOT_PING)?;
        let unanswered = self.software_ids.unanswered();
        let ping_data = self.software_ids.next_ping();
        let reply = self.round_trip(0, ROOT_PING, &[0, 0, ping_data], |reply| {
            reply.params().get(2) == Some(&ping_data)
        })?;
        self.in_step_at = Some(unanswered);
        Ok(reply)
    }

    /// Sends one request and returns its reply.
    ///
    /// If a request stayed without a reply since the device last echoed a
    /// ping of this handle, the device is pinged first. That holds for the
    /// requests of every handle with the same software IDs. Nothing else
    /// is sent until a ping was answered.
    fn exchange(
        &mut self,
        feature_index: u8,
        function: u8,
        params: &[u8],
        belongs: impl Fn(&Frame) -> bool,
    ) -> Result<Frame, DeviceError> {
        // One turn for the ping and the request: no other handle with the
        // same software IDs sends anything in between.
        let ids = self.software_ids.clone();
        let _turn = ids.turn();
        if self.in_step_at != Some(self.software_ids.unanswered()) {
            self.ping()?;
        }
        self.round_trip(feature_index, function, params, belongs)
    }

    /// Notes that a request may be out without its reply having been seen.
    ///
    /// The feature indexes learned so far are forgotten as well. While a
    /// device is out of reach, another device can take its place, for
    /// example by being paired to the same receiver slot, and that device
    /// assigns its own indexes.
    fn mark_unanswered(&mut self, software_id: u8) {
        self.in_step_at = None;
        self.software_ids.retire(software_id);
        self.note_out_of_reach();
    }

    /// Writes one request and waits for the reply that belongs to it.
    ///
    /// Reports that wait before the request is written are read and left
    /// aside first. After that, reports that do not parse, events, replies
    /// meant for other software on the same device, and replies that
    /// `belongs` turns down are skipped until the timeout runs out.
    ///
    /// After a timeout, a failed read or a failed write the reply may still
    /// arrive: a write can go out although the transport reported a failure.
    /// The handle then continues with another software ID and is marked as
    /// out of step with the device, so that the late reply cannot be taken
    /// for the reply to a later request.
    fn round_trip(
        &mut self,
        feature_index: u8,
        function: u8,
        params: &[u8],
        belongs: impl Fn(&Frame) -> bool,
    ) -> Result<Frame, DeviceError> {
        // A reply that waits already was written before this request. It
        // is the reply to another request, also if it looks like the one
        // to this: another handle of the program can have asked the same
        // with the same software ID. Nothing was sent so far, so a read
        // that fails leaves no request without its reply.
        match self.skip_waiting() {
            Ok(true) => {}
            // Some still wait, and a reply to this request can be among
            // them. The next request reads on.
            Ok(false) => return Err(DeviceError::TooManyReports),
            // A transport that failed can come back with another device,
            // which assigns its own feature indexes.
            Err(error) => {
                self.note_out_of_reach();
                return Err(error);
            }
        }

        let software_id = self.software_ids.current();
        let request = Frame::request(
            self.kind,
            self.device_index,
            feature_index,
            function,
            software_id,
            params,
        )?;
        if let Err(error) = self.transport.write_report(&request.to_bytes()) {
            self.mark_unanswered(software_id);
            return Err(error.into());
        }

        let deadline = Instant::now() + self.timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let report = if remaining.is_zero() {
                Ok(None)
            } else {
                self.transport.read_report(remaining)
            };
            let bytes = match report {
                Ok(Some(bytes)) => bytes,
                unanswered => {
                    self.mark_unanswered(software_id);
                    return Err(unanswered
                        .err()
                        .map_or(DeviceError::Timeout, DeviceError::Transport));
                }
            };
            let Ok(frame) = Frame::parse(&bytes) else {
                continue;
            };
            if !frame.is_reply_to(&request) {
                self.note_event(&frame);
                continue;
            }
            match frame.error() {
                Some(ErrorReply::Hidpp20 { code, .. }) => return Err(DeviceError::Hidpp20(code)),
                Some(ErrorReply::Hidpp10 { code, .. }) => {
                    // A HID++ 1.0 error comes from a receiver that cannot
                    // reach the device, or from a device without features.
                    // The device that answers next may be another one, so
                    // the indexes learned so far are forgotten.
                    self.note_out_of_reach();
                    return Err(DeviceError::Hidpp10(code));
                }
                None if belongs(&frame) => return Ok(frame),
                None => {}
            }
        }
    }
}

fn check(feature: FeatureId, function: u8) -> Result<(), DeviceError> {
    match evaluate(feature, function) {
        Verdict::Allowed => Ok(()),
        Verdict::Denied(reason) => Err(DeviceError::Denied {
            feature,
            function,
            reason,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrylux_transport::mock::MockTransport;

    const DEVICE_INDEX: u8 = 0x01;

    fn device(transport: &mut MockTransport) -> Device<&mut MockTransport> {
        Device::new(transport, DEVICE_INDEX, ReportKind::Long)
    }

    /// A long reply from the device under test to a request with `software_id`.
    fn reply_to(software_id: u8, feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
        Frame::request(
            ReportKind::Long,
            DEVICE_INDEX,
            feature_index,
            function,
            software_id,
            params,
        )
        .unwrap()
        .to_bytes()
    }

    /// A long reply to a request with the software ID a new handle starts with.
    fn reply(feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
        reply_to(SOFTWARE_ID, feature_index, function, params)
    }

    fn request(feature_index: u8, function: u8, params: &[u8]) -> Vec<u8> {
        reply(feature_index, function, params)
    }

    #[test]
    fn protocol_version_pings_the_root_feature() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));

        let version = device(&mut transport).protocol_version().unwrap();

        assert_eq!(version, ProtocolVersion { major: 4, minor: 2 });
        assert_eq!(transport.written(), &[request(0, ROOT_PING, &[0, 0, 1])]);
    }

    #[test]
    fn ping_reply_with_another_echo_is_skipped() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_PING, &[9, 9, 0x77]));
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));

        assert_eq!(
            device(&mut transport).protocol_version(),
            Ok(ProtocolVersion { major: 4, minor: 2 })
        );
    }

    #[test]
    fn ping_reply_with_a_wrong_echo_alone_is_a_timeout() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 0x77]));

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::Timeout)
        );
    }

    #[test]
    fn late_reply_to_a_timed_out_request_is_not_taken_for_the_next_one() {
        let mut transport = MockTransport::new();
        let mut device = device(&mut transport);

        // The lookup of the device name feature gets no answer in time.
        assert_eq!(device.name(), Err(DeviceError::Timeout));

        // Its answer arrives late, ahead of the answers to the next requests.
        let next_id = next_software_id(SOFTWARE_ID);
        let transport = &mut *device.transport;
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x03, 0, 0]));
        transport.queue_report(reply_to(next_id, 0, ROOT_PING, &[4, 2, 1]));
        transport.queue_report(reply_to(next_id, 0, ROOT_GET_FEATURE, &[0x01, 0, 2]));
        transport.queue_report(reply_to(next_id, 0x01, FEATURE_SET_GET_COUNT, &[7]));

        let count = device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();

        assert_eq!(count.params().first(), Some(&7));
        assert_eq!(
            device.transport().written(),
            &[
                request(0, ROOT_GET_FEATURE, &[0x00, 0x05]),
                reply_to(next_id, 0, ROOT_PING, &[0, 0, 1]),
                reply_to(next_id, 0, ROOT_GET_FEATURE, &[0x00, 0x01]),
                reply_to(next_id, 0x01, FEATURE_SET_GET_COUNT, &[]),
            ]
        );
    }

    #[test]
    fn nothing_but_pings_is_sent_until_the_device_answers_one() {
        let mut transport = MockTransport::new();
        let mut device = device(&mut transport);

        assert_eq!(device.name(), Err(DeviceError::Timeout));
        assert_eq!(
            device.call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[]),
            Err(DeviceError::Timeout)
        );
        assert_eq!(device.name(), Err(DeviceError::Timeout));

        let functions: Vec<u8> = device
            .transport()
            .written()
            .iter()
            .map(|request| request[3] >> 4)
            .collect();
        assert_eq!(functions, vec![ROOT_GET_FEATURE, ROOT_PING, ROOT_PING]);
    }

    #[test]
    fn late_reply_is_dropped_even_after_every_software_id_was_used() {
        let mut transport = MockTransport::new();
        let mut device = device(&mut transport);

        // One lookup and 13 pings stay without a reply. The software ID is
        // back at the one the lookup was sent with.
        assert_eq!(device.name(), Err(DeviceError::Timeout));
        for _ in 0..13 {
            assert_eq!(
                device.call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[]),
                Err(DeviceError::Timeout)
            );
        }
        assert_eq!(device.software_ids.current(), SOFTWARE_ID);

        // The reply to the lookup arrives now, with a software ID that is in use again.
        let transport = &mut *device.transport;
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x03, 0, 0]));
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 14]));
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x01, 0, 2]));
        transport.queue_report(reply(0x01, FEATURE_SET_GET_COUNT, &[7]));

        let count = device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();

        assert_eq!(count.params().first(), Some(&7));
        assert_eq!(
            device.transport().written().last(),
            Some(&request(0x01, FEATURE_SET_GET_COUNT, &[]))
        );
    }

    #[test]
    fn late_reply_after_a_failed_read_is_not_taken_for_the_next_request() {
        let mut transport = MockTransport::new();
        let failure = TransportError::Io("read failed".to_owned());
        transport.queue_read_error(failure.clone());
        let mut device = device(&mut transport);

        // The lookup of the device name feature is sent, then reading fails.
        assert_eq!(device.name(), Err(DeviceError::Transport(failure)));

        let next_id = next_software_id(SOFTWARE_ID);
        let transport = &mut *device.transport;
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x03, 0, 0]));
        transport.queue_report(reply_to(next_id, 0, ROOT_PING, &[4, 2, 1]));
        transport.queue_report(reply_to(next_id, 0, ROOT_GET_FEATURE, &[0x01, 0, 2]));
        transport.queue_report(reply_to(next_id, 0x01, FEATURE_SET_GET_COUNT, &[7]));

        let count = device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();

        assert_eq!(count.params().first(), Some(&7));
        assert_eq!(
            device.transport().written().last(),
            Some(&reply_to(next_id, 0x01, FEATURE_SET_GET_COUNT, &[]))
        );
    }

    #[test]
    fn late_reply_after_a_failed_write_is_not_taken_for_the_next_request() {
        let mut transport = MockTransport::new();
        let failure = TransportError::Io("write failed".to_owned());
        transport.queue_write_error(failure.clone());
        let mut device = device(&mut transport);

        // The transport reports a failure for the lookup of the device name
        // feature, but the request reaches the device.
        assert_eq!(device.name(), Err(DeviceError::Transport(failure)));

        let next_id = next_software_id(SOFTWARE_ID);
        let transport = &mut *device.transport;
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x03, 0, 0]));
        transport.queue_report(reply_to(next_id, 0, ROOT_PING, &[4, 2, 1]));
        transport.queue_report(reply_to(next_id, 0, ROOT_GET_FEATURE, &[0x01, 0, 2]));
        transport.queue_report(reply_to(next_id, 0x01, FEATURE_SET_GET_COUNT, &[7]));

        let count = device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();

        assert_eq!(count.params().first(), Some(&7));
        assert_eq!(
            device.transport().written(),
            &[
                reply_to(next_id, 0, ROOT_PING, &[0, 0, 1]),
                reply_to(next_id, 0, ROOT_GET_FEATURE, &[0x00, 0x01]),
                reply_to(next_id, 0x01, FEATURE_SET_GET_COUNT, &[]),
            ]
        );
    }

    #[test]
    fn feature_indexes_are_looked_up_again_after_an_unanswered_request() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x0C, 0, 2]));
        transport.queue_report(reply(0x0C, 0, &[0xAA]));
        let mut device = device(&mut transport);

        device.call(FeatureId(0x8081), 0, &[]).unwrap();
        assert_eq!(
            device.call(FeatureId(0x8081), 1, &[]),
            Err(DeviceError::Timeout)
        );

        // The device that answers now has the feature at another index.
        let next_id = next_software_id(SOFTWARE_ID);
        let transport = &mut *device.transport;
        transport.queue_report(reply_to(next_id, 0, ROOT_PING, &[4, 2, 1]));
        transport.queue_report(reply_to(next_id, 0, ROOT_GET_FEATURE, &[0x05, 0, 2]));
        transport.queue_report(reply_to(next_id, 0x05, 0, &[0xBB]));

        let reply = device.call(FeatureId(0x8081), 0, &[]).unwrap();

        assert_eq!(reply.params().first(), Some(&0xBB));
        assert_eq!(
            device.transport().written(),
            &[
                request(0, ROOT_GET_FEATURE, &[0x80, 0x81]),
                request(0x0C, 0, &[]),
                request(0x0C, 1, &[]),
                reply_to(next_id, 0, ROOT_PING, &[0, 0, 1]),
                reply_to(next_id, 0, ROOT_GET_FEATURE, &[0x80, 0x81]),
                reply_to(next_id, 0x05, 0, &[]),
            ]
        );
    }

    #[test]
    fn feature_indexes_are_looked_up_again_after_a_hidpp10_error() {
        // 0x08: unknown device, 0x09: the receiver cannot reach the device.
        for code in [0x08u8, 0x09] {
            let mut transport = MockTransport::new();
            transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x0C, 0, 2]));
            transport.queue_report(reply(0x0C, 0, &[0xAA]));
            transport.queue_report([
                0x10,
                DEVICE_INDEX,
                0x8F,
                0x0C,
                0x10 | SOFTWARE_ID,
                code,
                0x00,
            ]);
            // The device that answers afterwards has the feature at another index.
            transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x05, 0, 2]));
            transport.queue_report(reply(0x05, 0, &[0xBB]));
            let mut device = device(&mut transport);

            device.call(FeatureId(0x8081), 0, &[]).unwrap();
            assert_eq!(
                device.call(FeatureId(0x8081), 1, &[]),
                Err(DeviceError::Hidpp10(code))
            );
            let reply = device.call(FeatureId(0x8081), 0, &[]).unwrap();

            assert_eq!(reply.params().first(), Some(&0xBB));
            assert_eq!(
                device.transport().written(),
                &[
                    request(0, ROOT_GET_FEATURE, &[0x80, 0x81]),
                    request(0x0C, 0, &[]),
                    request(0x0C, 1, &[]),
                    request(0, ROOT_GET_FEATURE, &[0x80, 0x81]),
                    request(0x05, 0, &[]),
                ]
            );
        }
    }

    #[test]
    fn software_id_changes_after_every_timeout_and_avoids_reserved_ids() {
        let mut transport = MockTransport::new();
        let mut device = device(&mut transport);

        let mut seen = Vec::new();
        for _ in 0..14 {
            assert_eq!(device.protocol_version(), Err(DeviceError::Timeout));
            seen.push(device.software_ids.current());
        }

        let mut distinct = seen.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), 14);
        assert!(seen.iter().all(|id| (0x02..=0x0F).contains(id)));
        assert_eq!(seen.last(), Some(&SOFTWARE_ID));

        let used: Vec<u8> = device
            .transport()
            .written()
            .iter()
            .map(|request| request[3] & 0x0F)
            .collect();
        assert_eq!(used.first(), Some(&SOFTWARE_ID));
        assert_eq!(used.get(1), Some(&next_software_id(SOFTWARE_ID)));
    }

    #[test]
    fn handle_does_not_start_with_the_id_another_one_left_unanswered() {
        let ids = SoftwareIds::starting_at(SOFTWARE_ID);
        let next_id = next_software_id(SOFTWARE_ID);

        let mut transport = MockTransport::new();
        let mut first = device(&mut transport).with_software_ids(&ids);
        assert_eq!(first.protocol_version(), Err(DeviceError::Timeout));

        // The reply to the first handle comes late, to a handle that asks
        // the same. It is not the reply to that request.
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));
        transport.queue_report(reply_to(next_id, 0, ROOT_PING, &[2, 0, 2]));
        let mut second = device(&mut transport).with_software_ids(&ids);
        assert_eq!(
            second.protocol_version(),
            Ok(ProtocolVersion { major: 2, minor: 0 })
        );

        let used: Vec<u8> = transport
            .written()
            .iter()
            .map(|request| request[3] & 0x0F)
            .collect();
        assert_eq!(used, [SOFTWARE_ID, next_id]);
    }

    #[test]
    fn handle_made_before_another_one_timed_out_does_not_use_its_id() {
        let ids = SoftwareIds::starting_at(SOFTWARE_ID);
        let next_id = next_software_id(SOFTWARE_ID);
        let mut one = MockTransport::new();
        let mut other = MockTransport::new();
        // The late reply to the first handle, then the reply to the second.
        other.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));
        other.queue_report(reply_to(next_id, 0, ROOT_PING, &[2, 0, 2]));

        // Both handles are there before either sends a request.
        let mut first = device(&mut one).with_software_ids(&ids);
        let mut second = device(&mut other).with_software_ids(&ids);
        assert_eq!(first.protocol_version(), Err(DeviceError::Timeout));
        assert_eq!(
            second.protocol_version(),
            Ok(ProtocolVersion { major: 2, minor: 0 })
        );

        assert_eq!(one.written()[0][3] & 0x0F, SOFTWARE_ID);
        assert_eq!(other.written()[0][3] & 0x0F, next_id);
    }

    #[test]
    fn handle_with_shared_ids_pings_before_its_first_request() {
        let ids = SoftwareIds::starting_at(SOFTWARE_ID);
        let mut transport = MockTransport::new();
        // An earlier handle pinged once.
        let mut earlier = device(&mut transport).with_software_ids(&ids);
        earlier
            .transport
            .queue_report(reply(0, ROOT_PING, &[4, 2, 1]));
        earlier.protocol_version().unwrap();

        // The echo of that ping is not the echo of the next handle's ping.
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 2]));
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x05, 0, 0]));
        transport.queue_report(reply(0x05, 0, &[1]));
        let mut next = device(&mut transport).with_software_ids(&ids);
        next.call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[]).unwrap();

        let sent: Vec<(u8, u8)> = transport.written()[1..]
            .iter()
            .map(|request| (request[2], request[3] >> 4))
            .collect();
        assert_eq!(sent, [(0, ROOT_PING), (0, ROOT_GET_FEATURE), (0x05, 0)]);
        assert_eq!(transport.written()[1][6], 2);
    }

    #[test]
    fn handle_pings_after_a_request_of_another_one_stayed_unanswered() {
        let ids = SoftwareIds::starting_at(SOFTWARE_ID);
        let next_id = next_software_id(SOFTWARE_ID);
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x05, 0, 0]));
        transport.queue_report(reply(0x05, 0, &[1]));
        // After the other handle's request: a ping, then the request.
        transport.queue_report(reply_to(next_id, 0, ROOT_PING, &[4, 2, 3]));
        transport.queue_report(reply_to(next_id, 0x05, 0, &[1]));
        // Nothing stayed unanswered since: no ping.
        transport.queue_report(reply_to(next_id, 0x05, 0, &[1]));
        let mut device = device(&mut transport).with_software_ids(&ids);
        device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();

        let mut other = MockTransport::new();
        let mut silent = Device::new(&mut other, 2, ReportKind::Long).with_software_ids(&ids);
        assert_eq!(silent.protocol_version(), Err(DeviceError::Timeout));

        device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();
        device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();

        let sent: Vec<(u8, u8, u8)> = transport
            .written()
            .iter()
            .map(|request| (request[2], request[3] >> 4, request[3] & 0x0F))
            .collect();
        assert_eq!(
            sent,
            [
                (0, ROOT_PING, SOFTWARE_ID),
                (0, ROOT_GET_FEATURE, SOFTWARE_ID),
                (0x05, 0, SOFTWARE_ID),
                (0, ROOT_PING, next_id),
                (0x05, 0, next_id),
                (0x05, 0, next_id),
            ]
        );
    }

    #[test]
    fn handle_waits_for_its_turn_while_another_one_is_between_request_and_reply() {
        let ids = SoftwareIds::starting_at(SOFTWARE_ID);
        let asked = std::sync::atomic::AtomicBool::new(false);

        std::thread::scope(|scope| {
            let turn = ids.turn();
            scope.spawn(|| {
                let mut transport = MockTransport::new();
                transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));
                let mut device = device(&mut transport).with_software_ids(&ids);
                device.protocol_version().unwrap();
                asked.store(true, Ordering::SeqCst);
            });
            std::thread::sleep(Duration::from_millis(50));
            assert!(!asked.load(Ordering::SeqCst));
            drop(turn);
        });
        assert!(asked.load(Ordering::SeqCst));
    }

    #[test]
    fn handles_take_turns_with_the_ids_they_share() {
        let ids = SoftwareIds::starting_at(SOFTWARE_ID);
        let mut one = MockTransport::new();
        let mut other = MockTransport::new();
        let mut first = device(&mut one).with_software_ids(&ids);
        let mut second = device(&mut other).with_software_ids(&ids);

        for _ in 0..7 {
            assert_eq!(first.protocol_version(), Err(DeviceError::Timeout));
            assert_eq!(second.protocol_version(), Err(DeviceError::Timeout));
        }

        // Every request carried the ID after the one of the request before
        // it, whichever handle sent it.
        let sent = |transport: &MockTransport| -> Vec<u8> {
            transport
                .written()
                .iter()
                .map(|request| request[3] & 0x0F)
                .collect()
        };
        let mut expected = SOFTWARE_ID;
        for (by_first, by_second) in sent(&one).into_iter().zip(sent(&other)) {
            assert_eq!(by_first, expected);
            expected = next_software_id(expected);
            assert_eq!(by_second, expected);
            expected = next_software_id(expected);
        }
        assert_eq!(sent(&one).len(), 7);
        assert_eq!(expected, SOFTWARE_ID);
    }

    #[test]
    fn software_ids_of_the_process_are_usable_and_shared() {
        let ids = SoftwareIds::of_this_process();
        let first = ids.current();
        assert!((0x02..=0x0F).contains(&first));

        ids.retire(first);
        let second = SoftwareIds::of_this_process().current();
        assert_eq!(second, next_software_id(first));
        // An ID that is no longer in use is not retired once more.
        ids.retire(first);
        assert_eq!(ids.current(), second);

        for _ in 0..1000 {
            assert!((0x02..=0x0F).contains(&software_id_by_chance()));
        }
    }

    #[test]
    fn software_ids_start_at_a_usable_id() {
        for unusable in [0x00, 0x01, 0x10, 0xFF] {
            assert_eq!(SoftwareIds::starting_at(unusable).current(), 0x02);
        }
        let ids = SoftwareIds::starting_at(0x0F);
        ids.retire(0x0F);
        assert_eq!(ids.current(), 0x02);
    }

    /// A report the device sends without being asked.
    fn event(device_index: u8, feature_index: u8) -> Vec<u8> {
        let mut event = vec![0x11, device_index, feature_index, 0x00, 0x01, 0x01, 0x01];
        event.resize(20, 0);
        event
    }

    #[test]
    fn events_are_counted_also_between_replies_and_nothing_is_written() {
        let mut transport = MockTransport::new();
        // One event arrives before the reply to a request.
        transport.queue_report(event(DEVICE_INDEX, 0x04));
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));
        // Two wait afterwards, among reports that are no events of this
        // device: the reply to other software, an event of another device,
        // a notification of the receiver and a report that does not parse.
        transport.queue_waiting_report(event(DEVICE_INDEX, 0x0A));
        transport.queue_waiting_report(reply_to(0x03, 0x0A, 5, &[0, 3, 4]));
        transport.queue_waiting_report(event(0x02, 0x04));
        transport.queue_waiting_report([0x10, DEVICE_INDEX, 0x41, 0x11, 0xA1, 0x7C, 0x40]);
        transport.queue_waiting_report([0x11, DEVICE_INDEX, 0x04]);
        transport.queue_waiting_report(event(DEVICE_INDEX, 0x04));
        // What is not there yet is left for later.
        transport.queue_report(event(DEVICE_INDEX, 0x04));

        let mut device = device(&mut transport);
        device.protocol_version().unwrap();
        assert_eq!(device.take_events(), Ok(3));
        assert_eq!(device.take_events(), Ok(0));
        assert_eq!(device.transport().written().len(), 1);
    }

    #[test]
    fn reports_without_end_do_not_keep_taking_events_busy() {
        let mut transport = MockTransport::new();
        for _ in 0..WAITING_REPORTS + 5 {
            transport.queue_waiting_report(event(DEVICE_INDEX, 0x04));
        }

        // More waited than were read, which counts as one event more.
        let mut device = device(&mut transport);
        assert_eq!(device.take_events(), Ok(WAITING_REPORTS + 1));
        assert_eq!(device.take_events(), Ok(5));
    }

    #[test]
    fn reports_that_wait_without_end_count_as_an_event() {
        let mut transport = MockTransport::new();
        // Replies to other software, and an event behind them.
        for _ in 0..WAITING_REPORTS {
            transport.queue_waiting_report(reply_to(0x03, 0x0A, 5, &[0, 3, 4]));
        }
        transport.queue_waiting_report(event(DEVICE_INDEX, 0x04));

        let mut device = device(&mut transport);
        assert_eq!(device.take_events(), Ok(1));
        assert_eq!(device.take_events(), Ok(1));
        assert_eq!(device.take_events(), Ok(0));
    }

    #[test]
    fn reply_that_waits_before_a_request_is_not_its_answer() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x05, 0, 0]));
        transport.queue_report(reply(0x05, 0, &[1]));
        // Another handle asked the same with the same software ID, and
        // its reply waits here as well. An event waits with it.
        transport.queue_waiting_report(reply(0x05, 0, &[9]));
        transport.queue_waiting_report(event(DEVICE_INDEX, 0x04));
        transport.queue_report(reply(0x05, 0, &[2]));

        let mut device = device(&mut transport);
        let count = |device: &mut Device<&mut MockTransport>| {
            device
                .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
                .unwrap()
                .params()[0]
        };
        assert_eq!(count(&mut device), 1);
        assert_eq!(count(&mut device), 2);
        assert_eq!(device.take_events(), Ok(1));
    }

    #[test]
    fn request_is_not_sent_while_reports_still_wait() {
        let mut transport = MockTransport::new();
        // Replies to other software, and one behind them that looks like
        // the reply to the request.
        for _ in 0..WAITING_REPORTS {
            transport.queue_waiting_report(reply_to(0x03, 0x0A, 5, &[0, 3, 4]));
        }
        transport.queue_waiting_report(reply(0, ROOT_PING, &[9, 9, 2]));
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 2]));

        let mut device = device(&mut transport);
        assert_eq!(device.protocol_version(), Err(DeviceError::TooManyReports));
        assert!(device.transport().written().is_empty());
        // The next request reads the rest, and is sent.
        assert_eq!(
            device.protocol_version(),
            Ok(ProtocolVersion { major: 4, minor: 2 })
        );
        assert_eq!(device.transport().written().len(), 1);
        // That more waited than were read counted as an event.
        assert_eq!(device.take_events(), Ok(1));
    }

    #[test]
    fn read_that_fails_before_a_request_forgets_the_feature_indexes() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x05, 0, 0]));
        transport.queue_report(reply(0x05, 0, &[1]));
        transport.queue_waiting_read_error(TransportError::Io("failed".to_owned()));
        // Afterwards the feature is at another index.
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x07, 0, 0]));
        transport.queue_report(reply(0x07, 0, &[1]));

        let mut device = device(&mut transport);
        device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();
        assert!(
            device
                .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
                .is_err()
        );
        device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();

        let asked: Vec<u8> = device
            .transport()
            .written()
            .iter()
            .map(|request| request[2])
            .collect();
        assert_eq!(asked, [0x00, 0x05, 0x00, 0x07]);
    }

    #[test]
    fn requests_that_leave_the_device_in_doubt_are_reported_once() {
        // Without a reply.
        let mut transport = MockTransport::new();
        let mut silent = device(&mut transport);
        assert!(!silent.take_out_of_reach());
        assert_eq!(silent.protocol_version(), Err(DeviceError::Timeout));
        assert!(silent.take_out_of_reach());
        assert!(!silent.take_out_of_reach());

        // With a HID++ 1.0 error.
        let mut transport = MockTransport::new();
        transport.queue_report([
            0x10,
            DEVICE_INDEX,
            0x8F,
            0x00,
            0x10 | SOFTWARE_ID,
            0x09,
            0x00,
        ]);
        let mut unreachable = device(&mut transport);
        assert_eq!(unreachable.protocol_version(), Err(DeviceError::Hidpp10(9)));
        assert!(unreachable.take_out_of_reach());

        // With a read that failed before the request was sent.
        let mut transport = MockTransport::new();
        transport.queue_waiting_read_error(TransportError::Io("failed".to_owned()));
        let mut failing = device(&mut transport);
        assert!(failing.protocol_version().is_err());
        assert!(failing.take_out_of_reach());

        // Not with a refusal of the device itself, or with an answer.
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));
        let mut answering = device(&mut transport);
        answering.protocol_version().unwrap();
        assert!(!answering.take_out_of_reach());
    }

    #[test]
    fn read_that_fails_before_a_request_sends_nothing() {
        let mut transport = MockTransport::new();
        transport.queue_waiting_read_error(TransportError::Io("failed".to_owned()));
        // The second ping carries the next byte.
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 2]));

        let mut device = device(&mut transport);
        assert_eq!(
            device.protocol_version(),
            Err(DeviceError::Transport(TransportError::Io(
                "failed".to_owned()
            )))
        );
        assert!(device.transport().written().is_empty());
        // No request is out, so the next one goes on as if nothing was.
        assert_eq!(
            device.protocol_version(),
            Ok(ProtocolVersion { major: 4, minor: 2 })
        );
        assert_eq!(device.transport().written().len(), 1);
    }

    #[test]
    fn failed_read_keeps_the_events_counted_so_far() {
        let mut transport = MockTransport::new();
        transport.queue_waiting_report(event(DEVICE_INDEX, 0x04));
        transport.queue_waiting_read_error(TransportError::Disconnected);

        let mut device = device(&mut transport);
        assert_eq!(
            device.take_events(),
            Err(DeviceError::Transport(TransportError::Disconnected))
        );
        assert_eq!(device.take_events(), Ok(1));
    }

    #[test]
    fn forgotten_features_are_looked_up_again() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x05, 0, 0]));
        transport.queue_report(reply(0x05, 0, &[1]));
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x06, 0, 0]));
        transport.queue_report(reply(0x06, 0, &[1]));

        let mut device = device(&mut transport);
        device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();
        device.forget_features();
        device
            .call(FEATURE_SET, FEATURE_SET_GET_COUNT, &[])
            .unwrap();

        let indexes: Vec<u8> = device
            .transport()
            .written()
            .iter()
            .map(|request| request[2])
            .collect();
        assert_eq!(indexes, [0x00, 0x05, 0x00, 0x06]);
    }

    #[test]
    fn software_id_stays_the_same_without_a_timeout() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 1]));
        transport.queue_report(reply(0, ROOT_PING, &[4, 2, 2]));

        let mut device = device(&mut transport);
        device.protocol_version().unwrap();
        device.protocol_version().unwrap();

        assert_eq!(device.software_ids.current(), SOFTWARE_ID);
    }

    #[test]
    fn hidpp10_device_answers_ping_with_an_error() {
        let mut transport = MockTransport::new();
        // Short HID++ 1.0 error: invalid sub ID, for sub ID 0x00 and address 0x1D.
        transport.queue_report([0x10, DEVICE_INDEX, 0x8F, 0x00, 0x1D, 0x01, 0x00]);

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::Hidpp10(0x01))
        );
    }

    #[test]
    fn denied_request_sends_nothing() {
        let mut transport = MockTransport::new();
        // A reply is queued so that a request, if one were sent, would succeed.
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x0E, 0, 0]));

        for feature in [0x00C2, 0x00D0, 0x1814, 0x1B04, 0x1C00, 0x1E00, 0x8100] {
            let result = device(&mut transport).call(FeatureId(feature), 0, &[]);
            assert!(
                matches!(result, Err(DeviceError::Denied { .. })),
                "feature {feature:#06x} was not denied"
            );
        }

        assert!(transport.written().is_empty());
    }

    #[test]
    fn supports_asks_the_device_and_keeps_the_index() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x0C, 0, 2]));
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x00, 0, 0]));
        transport.queue_report(reply(0x0C, 0, &[0xAA]));
        let mut device = device(&mut transport);

        assert_eq!(device.supports(FeatureId(0x8081)), Ok(true));
        assert_eq!(device.supports(FeatureId(0x8040)), Ok(false));
        device.call(FeatureId(0x8081), 0, &[]).unwrap();

        assert_eq!(
            device.transport().written(),
            &[
                request(0, ROOT_GET_FEATURE, &[0x80, 0x81]),
                request(0, ROOT_GET_FEATURE, &[0x80, 0x40]),
                request(0x0C, 0, &[]),
            ]
        );
    }

    #[test]
    fn supports_refuses_a_denied_feature_without_asking() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x0E, 0, 0]));

        assert!(matches!(
            device(&mut transport).supports(FeatureId(0x8100)),
            Err(DeviceError::Denied { .. })
        ));
        assert!(transport.written().is_empty());
    }

    #[test]
    fn call_resolves_the_feature_index_once() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x0C, 0, 2]));
        transport.queue_report(reply(0x0C, 0, &[0xAA]));
        transport.queue_report(reply(0x0C, 1, &[0xBB]));

        let mut device = device(&mut transport);
        let first = device.call(FeatureId(0x8081), 0, &[]).unwrap();
        let second = device.call(FeatureId(0x8081), 1, &[0x05]).unwrap();

        assert_eq!(first.params().first(), Some(&0xAA));
        assert_eq!(second.params().first(), Some(&0xBB));
        assert_eq!(
            transport.written(),
            &[
                request(0, ROOT_GET_FEATURE, &[0x80, 0x81]),
                request(0x0C, 0, &[]),
                request(0x0C, 1, &[0x05]),
            ]
        );
    }

    #[test]
    fn reserved_feature_index_is_rejected_and_nothing_is_sent_to_it() {
        // 0x80 and 0x82 are the HID++ 1.0 register writes, 0x8F and 0xFF mark errors.
        for index in [0x80u8, 0x81, 0x82, 0x83, 0x8F, 0xFF] {
            let mut transport = MockTransport::new();
            transport.queue_report(reply(0, ROOT_GET_FEATURE, &[index, 0, 0]));
            // A reply is queued so that a request to that index, if one were sent, would succeed.
            transport.queue_report(reply(index, 0, &[0xAA]));

            let mut device = device(&mut transport);
            assert_eq!(
                device.call(FeatureId(0x8081), 0, &[]),
                Err(DeviceError::MalformedReply),
                "index {index:#04x}"
            );
            assert!(device.indexes.is_empty());
            assert_eq!(
                device.transport().written(),
                &[request(0, ROOT_GET_FEATURE, &[0x80, 0x81])]
            );
        }
    }

    #[test]
    fn highest_feature_index_below_the_reserved_range_is_accepted() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x7F, 0, 0]));
        transport.queue_report(reply(0x7F, 0, &[0xAA]));

        let reply = device(&mut transport)
            .call(FeatureId(0x8081), 0, &[])
            .unwrap();

        assert_eq!(reply.params().first(), Some(&0xAA));
    }

    #[test]
    fn feature_missing_on_the_device_is_reported() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0, 0, 0]));

        assert_eq!(
            device(&mut transport).call(FeatureId(0x8081), 0, &[]),
            Err(DeviceError::FeatureNotSupported(FeatureId(0x8081)))
        );
        assert_eq!(transport.written().len(), 1);
    }

    #[test]
    fn hidpp20_error_reply_is_returned_as_an_error() {
        let mut transport = MockTransport::new();
        let mut error = vec![0x11, DEVICE_INDEX, 0xFF, 0x00, 0x10 | SOFTWARE_ID, 0x02];
        error.resize(20, 0);
        transport.queue_report(error);

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::Hidpp20(Hidpp20Error::InvalidArgument))
        );
    }

    #[test]
    fn unrelated_reports_are_skipped() {
        let mut transport = MockTransport::new();
        // Not HID++ at all.
        transport.queue_report([0x01u8, 0x02, 0x03]);
        // An event: software ID 0.
        let mut event = vec![0x11, DEVICE_INDEX, 0x00, 0x10, 9, 9, 9];
        event.resize(20, 0);
        transport.queue_report(event);
        // A reply to other software on the same device.
        let mut foreign = vec![0x11, DEVICE_INDEX, 0x00, 0x15, 9, 9, 9];
        foreign.resize(20, 0);
        transport.queue_report(foreign);
        // A reply from another device on the same receiver.
        let mut other_device = vec![0x11, 0x02, 0x00, 0x10 | SOFTWARE_ID, 9, 9, 1];
        other_device.resize(20, 0);
        transport.queue_report(other_device);
        transport.queue_report(reply(0, ROOT_PING, &[4, 5, 1]));

        assert_eq!(
            device(&mut transport).protocol_version(),
            Ok(ProtocolVersion { major: 4, minor: 5 })
        );
    }

    #[test]
    fn silence_is_a_timeout() {
        let mut transport = MockTransport::new();

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::Timeout)
        );
    }

    #[test]
    fn transport_failure_is_passed_on() {
        let mut transport = MockTransport::new();
        transport.disconnect();

        assert_eq!(
            device(&mut transport).protocol_version(),
            Err(DeviceError::Transport(TransportError::Disconnected))
        );
    }

    #[test]
    fn features_lists_the_whole_table() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x01, 0, 2]));
        transport.queue_report(reply(0x01, FEATURE_SET_GET_COUNT, &[2]));
        transport.queue_report(reply(0x01, FEATURE_SET_GET_FEATURE_ID, &[0x00, 0x00, 0, 2]));
        transport.queue_report(reply(0x01, FEATURE_SET_GET_FEATURE_ID, &[0x00, 0x01, 0, 2]));
        transport.queue_report(reply(
            0x01,
            FEATURE_SET_GET_FEATURE_ID,
            &[0x00, 0xC2, 0x40, 0],
        ));

        let entries = device(&mut transport).features().unwrap();

        assert_eq!(
            entries,
            vec![
                FeatureEntry {
                    index: 0,
                    id: FeatureId(0x0000),
                    flags: FeatureFlags(0),
                    version: 2
                },
                FeatureEntry {
                    index: 1,
                    id: FeatureId(0x0001),
                    flags: FeatureFlags(0),
                    version: 2
                },
                FeatureEntry {
                    index: 2,
                    id: FeatureId(0x00C2),
                    flags: FeatureFlags(0x40),
                    version: 0
                },
            ]
        );
        assert!(entries.last().unwrap().flags.hidden());
    }

    #[test]
    fn features_accepts_short_replies_without_a_version() {
        let short = |feature_index: u8, function: u8, params: &[u8]| {
            Frame::request(
                ReportKind::Short,
                DEVICE_INDEX,
                feature_index,
                function,
                SOFTWARE_ID,
                params,
            )
            .unwrap()
            .to_bytes()
        };
        let mut transport = MockTransport::new();
        transport.queue_report(short(0, ROOT_GET_FEATURE, &[0x01, 0, 0]));
        transport.queue_report(short(0x01, FEATURE_SET_GET_COUNT, &[1]));
        transport.queue_report(short(0x01, FEATURE_SET_GET_FEATURE_ID, &[0x00, 0x00, 0]));
        transport.queue_report(short(0x01, FEATURE_SET_GET_FEATURE_ID, &[0x80, 0x81, 0x40]));

        let entries = Device::new(&mut transport, DEVICE_INDEX, ReportKind::Short)
            .features()
            .unwrap();

        assert_eq!(
            entries,
            vec![
                FeatureEntry {
                    index: 0,
                    id: FeatureId(0x0000),
                    flags: FeatureFlags(0),
                    version: 0
                },
                FeatureEntry {
                    index: 1,
                    id: FeatureId(0x8081),
                    flags: FeatureFlags(0x40),
                    version: 0
                },
            ]
        );
    }

    #[test]
    fn name_is_read_in_chunks_and_sanitized() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x03, 0, 0]));
        transport.queue_report(reply(0x03, DEVICE_NAME_GET_COUNT, &[20]));
        // 16 bytes per long reply. An escape character is embedded in the name.
        transport.queue_report(reply(0x03, DEVICE_NAME_GET_NAME, b"G915 KEY\x1bBOARD X"));
        transport.queue_report(reply(0x03, DEVICE_NAME_GET_NAME, b"YZ!!trailing"));

        let name = device(&mut transport).name().unwrap();

        assert_eq!(name, "G915 KEYBOARD XYZ!!");
        assert_eq!(
            transport.written().last(),
            Some(&request(0x03, DEVICE_NAME_GET_NAME, &[16]))
        );
    }

    #[test]
    fn empty_name_needs_no_chunk_requests() {
        let mut transport = MockTransport::new();
        transport.queue_report(reply(0, ROOT_GET_FEATURE, &[0x03, 0, 0]));
        transport.queue_report(reply(0x03, DEVICE_NAME_GET_COUNT, &[0]));

        assert_eq!(device(&mut transport).name().unwrap(), "");
        assert_eq!(transport.written().len(), 2);
    }
}
