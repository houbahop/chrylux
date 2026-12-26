// SPDX-License-Identifier: GPL-3.0-or-later

//! Colors of single keys, HID++ feature `0x8081`.
//!
//! Every light that can be set on its own is a zone with an ID from 1 to
//! 255. The device reports which zones it has. Colors are collected in the
//! device and shown together when the frame is ended with [`commit`].
//!
//! Key colors are set while the host is in control of the lighting, see
//! [`crate::effects::HostControl`].

use chrylux_device::{Device, DeviceError};
use chrylux_hidpp::Hidpp20Error;
use chrylux_policy::FeatureId;
use chrylux_transport::Transport;

use crate::{LightingError, Rgb};

/// The HID++ feature behind this module.
pub const FEATURE: FeatureId = FeatureId(0x8081);

const GET_INFO: u8 = 0;
const SET_ZONES: u8 = 1;
const SET_ZONES_ONE_COLOR: u8 = 6;
const FRAME_END: u8 = 7;

/// Info pages a device can have.
const PAGES: u8 = 3;

/// Bytes of zone bits in one info page. The first bit of a page is the zone
/// with the ID `page * 8 * PAGE_BYTES`.
const PAGE_BYTES: usize = 14;

/// Zones with their own color in one request.
const ZONES_PER_REQUEST: usize = 4;

/// Zones that share a color in one request.
const ZONES_PER_COLOR_REQUEST: usize = 13;

/// From this many zones on, a color is sent with requests of its own:
/// below that, sending the zones one by one takes no more requests.
const SHARED_COLOR_MIN: usize = ZONES_PER_REQUEST;

/// The zones a device reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zones {
    /// One bit per zone ID, lowest bit of the first byte for ID 0.
    bits: [u8; 32],
}

impl Zones {
    /// Whether the device has `zone`. Zone 0 does not exist.
    pub fn contains(&self, zone: u8) -> bool {
        zone != 0
            && self
                .bits
                .get(usize::from(zone / 8))
                .is_some_and(|byte| (byte >> (zone % 8)) & 1 == 1)
    }

    /// The zone IDs in ascending order.
    pub fn iter(&self) -> impl Iterator<Item = u8> + '_ {
        (1..=u8::MAX).filter(|zone| self.contains(*zone))
    }

    /// Number of zones.
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// Whether the device reports no zone at all.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Reads which zones the device has.
pub fn zones<T: Transport>(device: &mut Device<T>) -> Result<Zones, LightingError> {
    let mut bits = [0u8; 32];

    for page in 0..PAGES {
        let reply = match device.call(FEATURE, GET_INFO, &[0, page]) {
            Ok(reply) => reply,
            // A device with fewer pages turns down the ones it does not have.
            Err(DeviceError::Hidpp20(Hidpp20Error::InvalidArgument)) if page > 0 => break,
            Err(error) => return Err(error.into()),
        };
        let [_, page_echo, page_bits @ ..] = reply.params() else {
            return Err(LightingError::MalformedReply);
        };
        if *page_echo != page {
            return Err(LightingError::MalformedReply);
        }
        let Some(page_bits) = page_bits.get(..PAGE_BYTES) else {
            return Err(LightingError::MalformedReply);
        };

        let offset = usize::from(page) * PAGE_BYTES;
        for (position, byte) in page_bits.iter().enumerate() {
            // Zone IDs are one byte wide, so bits past ID 255 have no meaning.
            if let Some(slot) = bits.get_mut(offset + position) {
                *slot = *byte;
            }
        }
    }

    Ok(Zones { bits })
}

/// Sets the color of single zones in the frame that is being built.
///
/// A zone the device does not have is refused before anything is sent.
pub fn set_zones<T: Transport>(
    device: &mut Device<T>,
    zones: &Zones,
    colors: &[(u8, Rgb)],
) -> Result<(), LightingError> {
    if let Some((zone, _)) = colors.iter().find(|(zone, _)| !zones.contains(*zone)) {
        return Err(LightingError::UnknownZone(*zone));
    }

    for chunk in colors.chunks(ZONES_PER_REQUEST) {
        let Some(last) = chunk.last() else {
            continue;
        };
        // Unused places repeat the last zone, so that no other zone is touched.
        let mut params = Vec::with_capacity(ZONES_PER_REQUEST * 4);
        for (zone, color) in chunk
            .iter()
            .chain(std::iter::repeat(last))
            .take(ZONES_PER_REQUEST)
        {
            let [r, g, b] = color.to_bytes();
            params.extend_from_slice(&[*zone, r, g, b]);
        }
        device.call(FEATURE, SET_ZONES, &params)?;
    }
    Ok(())
}

/// Sets several zones to the same color in the frame that is being built.
///
/// A zone the device does not have is refused before anything is sent.
pub fn set_zones_to_one_color<T: Transport>(
    device: &mut Device<T>,
    zones: &Zones,
    color: Rgb,
    targets: &[u8],
) -> Result<(), LightingError> {
    if let Some(zone) = targets.iter().find(|zone| !zones.contains(**zone)) {
        return Err(LightingError::UnknownZone(*zone));
    }

    for chunk in targets.chunks(ZONES_PER_COLOR_REQUEST) {
        let Some(last) = chunk.last() else {
            continue;
        };
        let mut params = Vec::with_capacity(3 + ZONES_PER_COLOR_REQUEST);
        params.extend_from_slice(&color.to_bytes());
        // Unused places repeat the last zone, so that no other zone is touched.
        params.extend(
            chunk
                .iter()
                .chain(std::iter::repeat(last))
                .take(ZONES_PER_COLOR_REQUEST),
        );
        device.call(FEATURE, SET_ZONES_ONE_COLOR, &params)?;
    }
    Ok(())
}

/// Sets the colors of many zones in the frame that is being built, with
/// as few requests as the colors allow.
///
/// Zones that share a color with at least three others are sent together,
/// the rest one by one. A zone the device does not have is refused before
/// anything is sent. Each zone is meant to be named once: if it is named
/// with two colors, which of them is shown is not defined.
pub fn set_colors<T: Transport>(
    device: &mut Device<T>,
    zones: &Zones,
    colors: &[(u8, Rgb)],
) -> Result<(), LightingError> {
    if let Some((zone, _)) = colors.iter().find(|(zone, _)| !zones.contains(*zone)) {
        return Err(LightingError::UnknownZone(*zone));
    }

    let split = split_by_color(colors);
    for (color, targets) in &split.shared {
        set_zones_to_one_color(device, zones, *color, targets)?;
    }
    set_zones(device, zones, &split.single)
}

/// Colors and zones, sorted by how they are sent.
struct Split {
    /// The colors that are worth requests of their own, each with its zones.
    shared: Vec<(Rgb, Vec<u8>)>,
    /// The zones that are sent one by one.
    single: Vec<(u8, Rgb)>,
}

fn split_by_color(colors: &[(u8, Rgb)]) -> Split {
    let mut shared: Vec<(Rgb, Vec<u8>)> = Vec::new();
    for (zone, color) in colors {
        match shared.iter_mut().find(|(known, _)| known == color) {
            Some((_, targets)) => targets.push(*zone),
            None => shared.push((*color, vec![*zone])),
        }
    }

    let mut single = Vec::new();
    shared.retain(|(color, targets)| {
        let enough = targets.len() >= SHARED_COLOR_MIN;
        if !enough {
            single.extend(targets.iter().map(|zone| (*zone, *color)));
        }
        enough
    });
    Split { shared, single }
}

/// Ends the frame: the device shows the colors set since the last frame.
pub fn commit<T: Transport>(device: &mut Device<T>) -> Result<(), LightingError> {
    device.call(FEATURE, FRAME_END, &[0; 5])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{device, error_reply, long, lookup_reply, requests};
    use chrylux_transport::mock::MockTransport;

    const INDEX: u8 = 0x0B;

    fn ready() -> MockTransport {
        let mut transport = MockTransport::new();
        transport.queue_report(lookup_reply(INDEX));
        transport
    }

    fn page(page: u8, bits: [u8; PAGE_BYTES]) -> Vec<u8> {
        let mut params = vec![0, page];
        params.extend_from_slice(&bits);
        long(INDEX, GET_INFO, &params)
    }

    fn zones_of(ids: &[u8]) -> Zones {
        let mut bits = [0u8; 32];
        for id in ids {
            bits[usize::from(id / 8)] |= 1 << (id % 8);
        }
        Zones { bits }
    }

    #[test]
    fn many_colors_are_sent_with_few_requests() {
        const RED: Rgb = Rgb::new(0xFF, 0, 0);
        const BLUE: Rgb = Rgb::new(0, 0, 0xFF);
        const GREEN: Rgb = Rgb::new(0, 0xFF, 0);
        let known = zones_of(&[1, 2, 3, 4, 5, 6, 7]);
        let mut transport = ready();
        transport.queue_report(long(INDEX, SET_ZONES_ONE_COLOR, &[]));
        transport.queue_report(long(INDEX, SET_ZONES, &[]));

        // Red is on five zones, blue and green on one each.
        let colors = [
            (1, RED),
            (6, BLUE),
            (2, RED),
            (3, RED),
            (7, GREEN),
            (4, RED),
            (5, RED),
        ];
        set_colors(&mut device(&mut transport), &known, &colors).unwrap();

        assert_eq!(
            requests(&transport),
            vec![
                long(
                    INDEX,
                    SET_ZONES_ONE_COLOR,
                    &[0xFF, 0, 0, 1, 2, 3, 4, 5, 5, 5, 5, 5, 5, 5, 5, 5]
                ),
                long(
                    INDEX,
                    SET_ZONES,
                    &[6, 0, 0, 0xFF, 7, 0, 0xFF, 0, 7, 0, 0xFF, 0, 7, 0, 0xFF, 0]
                ),
            ]
        );
    }

    #[test]
    fn unknown_zone_among_many_colors_sends_nothing() {
        let known = zones_of(&[1, 2]);
        let mut transport = ready();

        let colors = [(1, Rgb::BLACK), (9, Rgb::BLACK)];
        assert_eq!(
            set_colors(&mut device(&mut transport), &known, &colors),
            Err(LightingError::UnknownZone(9))
        );
        assert!(transport.written().is_empty());
    }

    #[test]
    fn zones_are_collected_from_all_pages() {
        let mut transport = ready();
        let mut first = [0u8; PAGE_BYTES];
        first[0] = 0b0000_0111; // IDs 0, 1 and 2
        first[13] = 0b1000_0000; // ID 111
        let mut second = [0u8; PAGE_BYTES];
        second[0] = 0b0000_0001; // ID 112
        second[5] = 0b0000_0010; // ID 153
        let mut third = [0xFFu8; PAGE_BYTES];
        third[3] = 0b0111_1111; // IDs 224 to 254, and bits past 255
        transport.queue_report(page(0, first));
        transport.queue_report(page(1, second));
        transport.queue_report(page(2, third));

        let zones = zones(&mut device(&mut transport)).unwrap();

        let mut expected = vec![1u8, 2, 111, 112, 153];
        expected.extend(224..=254);
        assert_eq!(zones.iter().collect::<Vec<_>>(), expected);
        assert_eq!(zones.len(), expected.len());
        assert!(!zones.contains(0));
        assert!(!zones.contains(255));
        assert_eq!(
            requests(&transport),
            vec![
                long(INDEX, GET_INFO, &[0, 0]),
                long(INDEX, GET_INFO, &[0, 1]),
                long(INDEX, GET_INFO, &[0, 2]),
            ]
        );
    }

    #[test]
    fn device_with_fewer_pages_is_read_up_to_the_last_one() {
        let mut transport = ready();
        let mut first = [0u8; PAGE_BYTES];
        first[1] = 0b0000_0001; // ID 8
        transport.queue_report(page(0, first));
        transport.queue_report(error_reply(INDEX, GET_INFO, 0x02));

        let zones = zones(&mut device(&mut transport)).unwrap();

        assert_eq!(zones.iter().collect::<Vec<_>>(), vec![8]);
        assert!(!zones.is_empty());
    }

    #[test]
    fn missing_first_page_and_wrong_page_are_errors() {
        let mut transport = ready();
        transport.queue_report(error_reply(INDEX, GET_INFO, 0x02));
        assert!(matches!(
            zones(&mut device(&mut transport)),
            Err(LightingError::Device(_))
        ));

        let mut transport = ready();
        transport.queue_report(page(1, [0xFF; PAGE_BYTES]));
        assert_eq!(
            zones(&mut device(&mut transport)),
            Err(LightingError::MalformedReply)
        );
    }

    #[test]
    fn zone_colors_are_sent_four_per_request() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, SET_ZONES, &[]));
        transport.queue_report(long(INDEX, SET_ZONES, &[]));

        let zones = zones_of(&[1, 2, 3, 4, 5, 6]);
        let red = Rgb::new(0xFF, 0, 0);
        let blue = Rgb::new(0, 0, 0xFF);
        let colors = [
            (1, red),
            (2, blue),
            (3, red),
            (4, blue),
            (5, red),
            (6, blue),
        ];
        set_zones(&mut device(&mut transport), &zones, &colors).unwrap();

        assert_eq!(
            requests(&transport),
            vec![
                long(
                    INDEX,
                    SET_ZONES,
                    &[1, 0xFF, 0, 0, 2, 0, 0, 0xFF, 3, 0xFF, 0, 0, 4, 0, 0, 0xFF]
                ),
                // The two unused places repeat zone 6.
                long(
                    INDEX,
                    SET_ZONES,
                    &[5, 0xFF, 0, 0, 6, 0, 0, 0xFF, 6, 0, 0, 0xFF, 6, 0, 0, 0xFF]
                ),
            ]
        );
    }

    #[test]
    fn shared_color_is_sent_thirteen_zones_per_request() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, SET_ZONES_ONE_COLOR, &[]));
        transport.queue_report(long(INDEX, SET_ZONES_ONE_COLOR, &[]));

        let ids: Vec<u8> = (1..=15).collect();
        let zones = zones_of(&ids);
        let color = Rgb::new(1, 2, 3);
        set_zones_to_one_color(&mut device(&mut transport), &zones, color, &ids).unwrap();

        assert_eq!(
            requests(&transport),
            vec![
                long(
                    INDEX,
                    SET_ZONES_ONE_COLOR,
                    &[1, 2, 3, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]
                ),
                // The eleven unused places repeat zone 15.
                long(
                    INDEX,
                    SET_ZONES_ONE_COLOR,
                    &[1, 2, 3, 14, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15]
                ),
            ]
        );
    }

    #[test]
    fn zone_the_device_does_not_have_stops_the_whole_request() {
        let zones = zones_of(&[1, 2, 3]);
        let color = Rgb::new(9, 9, 9);

        let mut transport = MockTransport::new();
        assert_eq!(
            set_zones(
                &mut device(&mut transport),
                &zones,
                &[(1, color), (2, color), (3, color), (4, color), (7, color)]
            ),
            Err(LightingError::UnknownZone(4))
        );
        assert_eq!(
            set_zones_to_one_color(&mut device(&mut transport), &zones, color, &[1, 0]),
            Err(LightingError::UnknownZone(0))
        );
        assert!(transport.written().is_empty());
    }

    #[test]
    fn empty_lists_send_nothing() {
        let mut transport = MockTransport::new();
        let zones = zones_of(&[1]);

        set_zones(&mut device(&mut transport), &zones, &[]).unwrap();
        set_zones_to_one_color(&mut device(&mut transport), &zones, Rgb::BLACK, &[]).unwrap();

        assert!(transport.written().is_empty());
    }

    #[test]
    fn commit_ends_the_frame() {
        let mut transport = ready();
        transport.queue_report(long(INDEX, FRAME_END, &[]));

        commit(&mut device(&mut transport)).unwrap();

        assert_eq!(
            requests(&transport),
            vec![long(INDEX, FRAME_END, &[0, 0, 0, 0, 0])]
        );
    }
}
