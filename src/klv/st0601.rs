//! MISB ST 0601 UAS Datalink Local Set encoder.
//!
//! A packet is the 16-byte universal key, a BER length and a local set of
//! `tag, BER length, value` items. Tag 2 (Precision Time Stamp) is always
//! first; tag 65 (LS version) and tag 1 (checksum) are always last.
//!
//! Values outside a tag's range are handled in one of two ways:
//! - tags whose ST 0601 mapping reserves an "out of range" value get that value;
//! - tags without one are clamped to the range.
//!
//! A non-finite value (NaN, infinity) is treated like an out-of-range value
//! where an error value exists, and is omitted otherwise.
//!
//! Heights above the ellipsoid (tags 75 and 78) are not encoded yet: the
//! project has no geoid model, so only MSL heights (tags 15 and 25) are sent.

/// Universal key of the UAS Datalink Local Set.
pub(crate) const UAS_LS_KEY: [u8; 16] = [
    0x06, 0x0E, 0x2B, 0x34, 0x02, 0x0B, 0x01, 0x01, 0x0E, 0x01, 0x03, 0x01, 0x01, 0x00, 0x00, 0x00,
];

/// The ST 0601 edition this encoder follows (tag 65).
pub(crate) const LS_VERSION: u8 = 19;

pub(crate) mod tag {
    pub const CHECKSUM: u8 = 1;
    pub const PRECISION_TIME_STAMP: u8 = 2;
    pub const MISSION_ID: u8 = 3;
    pub const PLATFORM_TAIL_NUMBER: u8 = 4;
    pub const PLATFORM_HEADING: u8 = 5;
    pub const PLATFORM_PITCH: u8 = 6;
    pub const PLATFORM_ROLL: u8 = 7;
    pub const PLATFORM_DESIGNATION: u8 = 10;
    pub const IMAGE_SOURCE_SENSOR: u8 = 11;
    pub const SENSOR_LATITUDE: u8 = 13;
    pub const SENSOR_LONGITUDE: u8 = 14;
    pub const SENSOR_TRUE_ALTITUDE: u8 = 15;
    pub const SENSOR_HFOV: u8 = 16;
    pub const SENSOR_VFOV: u8 = 17;
    pub const SENSOR_REL_AZIMUTH: u8 = 18;
    pub const SENSOR_REL_ELEVATION: u8 = 19;
    pub const SENSOR_REL_ROLL: u8 = 20;
    pub const SLANT_RANGE: u8 = 21;
    pub const TARGET_WIDTH: u8 = 22;
    pub const FRAME_CENTER_LATITUDE: u8 = 23;
    pub const FRAME_CENTER_LONGITUDE: u8 = 24;
    pub const FRAME_CENTER_ELEVATION: u8 = 25;
    /// First of the eight offset-corner tags (26 to 33).
    pub const OFFSET_CORNER_LAT_1: u8 = 26;
    pub const PLATFORM_GROUND_SPEED: u8 = 56;
    pub const PLATFORM_CALL_SIGN: u8 = 59;
    pub const LS_VERSION: u8 = 65;
    /// First of the eight full-corner tags (82 to 89).
    pub const CORNER_LAT_1: u8 = 82;
    pub const PLATFORM_PITCH_FULL: u8 = 90;
    pub const PLATFORM_ROLL_FULL: u8 = 91;
}

/// A latitude and longitude in degrees, WGS84.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LatLon {
    pub lat_deg: f64,
    pub lon_deg: f64,
}

/// The values of one ST 0601 packet. `None` leaves the tag out.
///
/// Angles are degrees, distances metres, speeds metres per second, and
/// altitudes metres above mean sea level.
#[derive(Clone, Debug, Default)]
pub(crate) struct UasMetadata {
    /// Tag 2: microseconds since 1970-01-01 UTC, the capture instant.
    pub timestamp_us: u64,
    /// Tag 3.
    pub mission_id: Option<String>,
    /// Tag 4. ATAK titles its sensor and SPI markers with it.
    pub platform_tail_number: Option<String>,
    /// Tag 5: true heading of the platform, 0 to 360.
    pub platform_heading_deg: Option<f64>,
    /// Tag 6 (within +/-20) and tag 90 (full +/-90).
    pub platform_pitch_deg: Option<f64>,
    /// Tag 7 (within +/-50) and tag 91 (full +/-90).
    pub platform_roll_deg: Option<f64>,
    /// Tag 10.
    pub platform_designation: Option<String>,
    /// Tag 11, for example "EO" or "IR".
    pub image_source_sensor: Option<String>,
    /// Tags 13 and 14.
    pub sensor_position: Option<LatLon>,
    /// Tag 15.
    pub sensor_alt_msl_m: Option<f64>,
    /// Tag 16.
    pub sensor_hfov_deg: Option<f64>,
    /// Tag 17.
    pub sensor_vfov_deg: Option<f64>,
    /// Tag 18: sensor azimuth relative to the platform's nose, 0 to 360.
    pub sensor_rel_azimuth_deg: Option<f64>,
    /// Tag 19: sensor elevation relative to the platform's longitudinal-transverse plane.
    pub sensor_rel_elevation_deg: Option<f64>,
    /// Tag 20: sensor roll relative to the platform, 0 to 360.
    pub sensor_rel_roll_deg: Option<f64>,
    /// Tag 21.
    pub slant_range_m: Option<f64>,
    /// Tag 22: width of the field of view at the frame centre.
    pub target_width_m: Option<f64>,
    /// Tags 23 and 24.
    pub frame_center: Option<LatLon>,
    /// Tag 25.
    pub frame_center_elevation_msl_m: Option<f64>,
    /// Corners in ST 0601 order: upper left, upper right, lower right,
    /// lower left. Encoded both as offsets from the frame centre
    /// (tags 26 to 33, needs `frame_center`) and as full positions (tags 82 to 89).
    pub corners: Option<[LatLon; 4]>,
    /// Tag 56.
    pub platform_ground_speed_mps: Option<f64>,
    /// Tag 59.
    pub platform_call_sign: Option<String>,
}

/// Encodes one ST 0601 packet: key, BER length, local set and checksum.
pub(crate) fn encode(meta: &UasMetadata) -> Vec<u8> {
    let mut set = Vec::with_capacity(256);
    push(
        &mut set,
        tag::PRECISION_TIME_STAMP,
        &meta.timestamp_us.to_be_bytes(),
    );
    push_string(&mut set, tag::MISSION_ID, meta.mission_id.as_deref());
    push_string(
        &mut set,
        tag::PLATFORM_TAIL_NUMBER,
        meta.platform_tail_number.as_deref(),
    );
    if let Some(v) = finite(meta.platform_heading_deg) {
        push(
            &mut set,
            tag::PLATFORM_HEADING,
            &unsigned(wrap_360(v), 0.0, 360.0, 2),
        );
    }
    if let Some(v) = meta.platform_pitch_deg {
        push(&mut set, tag::PLATFORM_PITCH, &signed(v, 20.0, 2, true));
        push(&mut set, tag::PLATFORM_PITCH_FULL, &signed(v, 90.0, 4, true));
    }
    if let Some(v) = meta.platform_roll_deg {
        push(&mut set, tag::PLATFORM_ROLL, &signed(v, 50.0, 2, true));
        push(&mut set, tag::PLATFORM_ROLL_FULL, &signed(v, 90.0, 4, true));
    }
    push_string(
        &mut set,
        tag::PLATFORM_DESIGNATION,
        meta.platform_designation.as_deref(),
    );
    push_string(
        &mut set,
        tag::IMAGE_SOURCE_SENSOR,
        meta.image_source_sensor.as_deref(),
    );
    if let Some(p) = meta.sensor_position {
        push(&mut set, tag::SENSOR_LATITUDE, &signed(p.lat_deg, 90.0, 4, true));
        push(
            &mut set,
            tag::SENSOR_LONGITUDE,
            &signed(p.lon_deg, 180.0, 4, true),
        );
    }
    if let Some(v) = finite(meta.sensor_alt_msl_m) {
        push(
            &mut set,
            tag::SENSOR_TRUE_ALTITUDE,
            &unsigned(v, -900.0, 19000.0, 2),
        );
    }
    if let Some(v) = finite(meta.sensor_hfov_deg) {
        push(&mut set, tag::SENSOR_HFOV, &unsigned(v, 0.0, 180.0, 2));
    }
    if let Some(v) = finite(meta.sensor_vfov_deg) {
        push(&mut set, tag::SENSOR_VFOV, &unsigned(v, 0.0, 180.0, 2));
    }
    if let Some(v) = finite(meta.sensor_rel_azimuth_deg) {
        push(
            &mut set,
            tag::SENSOR_REL_AZIMUTH,
            &unsigned(wrap_360(v), 0.0, 360.0, 4),
        );
    }
    if let Some(v) = meta.sensor_rel_elevation_deg {
        push(
            &mut set,
            tag::SENSOR_REL_ELEVATION,
            &signed(v, 180.0, 4, true),
        );
    }
    if let Some(v) = finite(meta.sensor_rel_roll_deg) {
        push(
            &mut set,
            tag::SENSOR_REL_ROLL,
            &unsigned(wrap_360(v), 0.0, 360.0, 4),
        );
    }
    if let Some(v) = finite(meta.slant_range_m) {
        push(&mut set, tag::SLANT_RANGE, &unsigned(v, 0.0, 5_000_000.0, 4));
    }
    if let Some(v) = finite(meta.target_width_m) {
        push(&mut set, tag::TARGET_WIDTH, &unsigned(v, 0.0, 10_000.0, 2));
    }
    if let Some(c) = meta.frame_center {
        push(
            &mut set,
            tag::FRAME_CENTER_LATITUDE,
            &signed(c.lat_deg, 90.0, 4, true),
        );
        push(
            &mut set,
            tag::FRAME_CENTER_LONGITUDE,
            &signed(c.lon_deg, 180.0, 4, true),
        );
    }
    if let Some(v) = finite(meta.frame_center_elevation_msl_m) {
        push(
            &mut set,
            tag::FRAME_CENTER_ELEVATION,
            &unsigned(v, -900.0, 19000.0, 2),
        );
    }
    if let Some(corners) = meta.corners {
        // Offsets cover +/-0.075 degrees; a farther corner would be clamped
        // to a wrong position, so then only the full corners are sent.
        let near = |c: LatLon| {
            corners.iter().all(|k| {
                (k.lat_deg - c.lat_deg).abs() <= 0.075 && (k.lon_deg - c.lon_deg).abs() <= 0.075
            })
        };
        if let Some(c) = meta.frame_center.filter(|c| near(*c)) {
            for (i, corner) in corners.iter().enumerate() {
                let t = tag::OFFSET_CORNER_LAT_1 + 2 * i as u8;
                push(&mut set, t, &signed(corner.lat_deg - c.lat_deg, 0.075, 2, true));
                push(
                    &mut set,
                    t + 1,
                    &signed(corner.lon_deg - c.lon_deg, 0.075, 2, true),
                );
            }
        }
        for (i, corner) in corners.iter().enumerate() {
            let t = tag::CORNER_LAT_1 + 2 * i as u8;
            push(&mut set, t, &signed(corner.lat_deg, 90.0, 4, true));
            push(&mut set, t + 1, &signed(corner.lon_deg, 180.0, 4, true));
        }
    }
    if let Some(v) = finite(meta.platform_ground_speed_mps) {
        push(
            &mut set,
            tag::PLATFORM_GROUND_SPEED,
            &[v.round().clamp(0.0, 255.0) as u8],
        );
    }
    push_string(
        &mut set,
        tag::PLATFORM_CALL_SIGN,
        meta.platform_call_sign.as_deref(),
    );
    push(&mut set, tag::LS_VERSION, &[LS_VERSION]);
    seal(set)
}

/// Wraps a local set (without checksum) into a full packet and appends tag 1.
fn seal(mut set: Vec<u8>) -> Vec<u8> {
    set.extend_from_slice(&[tag::CHECKSUM, 2]);
    let value_len = set.len() + 2;
    let mut packet = Vec::with_capacity(UAS_LS_KEY.len() + 4 + value_len);
    packet.extend_from_slice(&UAS_LS_KEY);
    push_ber_length(&mut packet, value_len);
    packet.extend_from_slice(&set);
    let sum = checksum(&packet);
    packet.extend_from_slice(&sum.to_be_bytes());
    packet
}

/// ST 0601 checksum: the 16-bit sum of big-endian 16-bit words, from the first
/// byte of the key up to and including the checksum's tag and length bytes.
/// A byte at an even offset is the high byte. Overflow is discarded.
pub(crate) fn checksum(bytes: &[u8]) -> u16 {
    bytes.iter().enumerate().fold(0u16, |sum, (i, &b)| {
        let word = if i % 2 == 0 {
            u16::from(b) << 8
        } else {
            u16::from(b)
        };
        sum.wrapping_add(word)
    })
}

/// BER length: short form below 128, long form otherwise.
pub(crate) fn push_ber_length(out: &mut Vec<u8>, len: usize) {
    if len < 128 {
        out.push(len as u8);
        return;
    }
    let bytes = (len as u64).to_be_bytes();
    let skip = bytes.iter().take_while(|&&b| b == 0).count();
    out.push(0x80 | (bytes.len() - skip) as u8);
    out.extend_from_slice(&bytes[skip..]);
}

fn push(set: &mut Vec<u8>, tag: u8, value: &[u8]) {
    set.push(tag);
    push_ber_length(set, value.len());
    set.extend_from_slice(value);
}

/// ISO 646 string of 1 to 127 bytes; other characters become '?'. Empty
/// strings are left out.
fn push_string(set: &mut Vec<u8>, tag: u8, value: Option<&str>) {
    let Some(value) = value else { return };
    let bytes: Vec<u8> = value
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() {
                c as u8
            } else {
                b'?'
            }
        })
        .take(127)
        .collect();
    if !bytes.is_empty() {
        push(set, tag, &bytes);
    }
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite())
}

fn wrap_360(value: f64) -> f64 {
    let wrapped = value.rem_euclid(360.0);
    // rem_euclid can return 360.0 for tiny negative inputs.
    if wrapped >= 360.0 {
        0.0
    } else {
        wrapped
    }
}

/// Unsigned linear mapping of `[min, max]` onto `0 ..= 2^(8n) - 1`, clamped.
fn unsigned(value: f64, min: f64, max: f64, bytes: usize) -> Vec<u8> {
    let max_int = ((1u64 << (8 * bytes)) - 1) as f64;
    let clamped = value.clamp(min, max);
    let int = ((clamped - min) * max_int / (max - min)).round() as u64;
    int.to_be_bytes()[8 - bytes..].to_vec()
}

/// Signed symmetric mapping of `[-limit, limit]` onto
/// `-(2^(8n-1) - 1) ..= 2^(8n-1) - 1`. The most negative integer is the
/// reserved "out of range" value, used for out-of-range and non-finite
/// inputs when `error_value` is true; otherwise such inputs are clamped.
fn signed(value: f64, limit: f64, bytes: usize, error_value: bool) -> Vec<u8> {
    let max_int = ((1i64 << (8 * bytes - 1)) - 1) as f64;
    let int = if value.is_finite() && value.abs() <= limit {
        (value * max_int / limit).round() as i64
    } else if error_value || !value.is_finite() {
        -(1i64 << (8 * bytes - 1))
    } else {
        (value.clamp(-limit, limit) * max_int / limit).round() as i64
    };
    int.to_be_bytes()[8 - bytes..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The expected bytes below are the worked examples printed in MISB ST 0601
    // for each item, as reproduced in the jmisb test suite
    // (api/src/test/java/org/jmisb/api/klv/st0601/*Test.java).

    #[test]
    fn st_examples_signed_angles() {
        assert_eq!(signed(60.1768229669783, 90.0, 4, true), [0x55, 0x95, 0xB6, 0x6D]);
        assert_eq!(signed(128.426759042045, 180.0, 4, true), [0x5B, 0x53, 0x60, 0xC4]);
        assert_eq!(signed(-168.792324833941, 180.0, 4, true), [0x87, 0xF8, 0x4B, 0x86]);
        assert_eq!(signed(-0.037249367, 0.075, 2, true), [0xC0, 0x6E]);
        assert_eq!(signed(-90.0, 90.0, 4, true), [0x80, 0x00, 0x00, 0x01]);
        assert_eq!(signed(90.0, 90.0, 4, true), [0x7F, 0xFF, 0xFF, 0xFF]);
        assert_eq!(signed(-20.0, 20.0, 2, true), [0x80, 0x01]);
        assert_eq!(signed(20.0, 20.0, 2, true), [0x7F, 0xFF]);
    }

    #[test]
    fn st_examples_unsigned() {
        assert_eq!(unsigned(14190.72, -900.0, 19000.0, 2), [0xC2, 0x21]);
        assert_eq!(unsigned(159.9744, 0.0, 360.0, 2), [0x71, 0xC2]);
        assert_eq!(unsigned(144.5713, 0.0, 180.0, 2), [0xCD, 0x9C]);
        assert_eq!(unsigned(152.6436, 0.0, 180.0, 2), [0xD9, 0x17]);
        assert_eq!(unsigned(160.719211474396, 0.0, 360.0, 4), [0x72, 0x4A, 0x0A, 0x20]);
        assert_eq!(unsigned(176.865437690572, 0.0, 360.0, 4), [0x7D, 0xC5, 0x5E, 0xCE]);
        assert_eq!(unsigned(68590.98329874477, 0.0, 5_000_000.0, 4), [0x03, 0x83, 0x09, 0x26]);
        assert_eq!(unsigned(722.8199, 0.0, 10_000.0, 2), [0x12, 0x81]);
        assert_eq!(unsigned(-900.0, -900.0, 19000.0, 2), [0x00, 0x00]);
        assert_eq!(unsigned(19000.0, -900.0, 19000.0, 2), [0xFF, 0xFF]);
    }

    #[test]
    fn st_example_checksum() {
        // ST 0601 checksum example: 060E 2B34 0200 81BB gives B4FD.
        assert_eq!(checksum(&[0x06, 0x0E, 0x2B, 0x34, 0x02, 0x00, 0x81, 0xBB]), 0xB4FD);
        // An odd byte count adds the last byte as a high byte.
        assert_eq!(checksum(&[0x01, 0x02, 0x03]), 0x0102 + 0x0300);
    }

    #[test]
    fn out_of_range_uses_error_value_or_clamps() {
        assert_eq!(signed(25.0, 20.0, 2, true), [0x80, 0x00]);
        assert_eq!(signed(f64::NAN, 90.0, 4, true), [0x80, 0x00, 0x00, 0x00]);
        assert_eq!(signed(0.2, 0.075, 2, true), [0x80, 0x00]);
        assert_eq!(unsigned(25_000.0, -900.0, 19000.0, 2), [0xFF, 0xFF]);
        assert_eq!(unsigned(-2_000.0, -900.0, 19000.0, 2), [0x00, 0x00]);
        assert_eq!(unsigned(200.0, 0.0, 180.0, 2), [0xFF, 0xFF]);
        assert_eq!(unsigned(wrap_360(-90.0), 0.0, 360.0, 2), unsigned(270.0, 0.0, 360.0, 2));
        // Without the error value, out of range clamps to the end of the range.
        assert_eq!(signed(25.0, 20.0, 2, false), [0x7F, 0xFF]);
        assert_eq!(signed(-25.0, 20.0, 2, false), [0x80, 0x01]);
        assert_eq!(signed(f64::NAN, 20.0, 2, false), [0x80, 0x00]);
        // A tiny negative angle wraps to 0, not to 360.
        assert_eq!(wrap_360(-1e-14), 0.0);
    }

    #[test]
    fn ber_lengths() {
        let mut v = Vec::new();
        push_ber_length(&mut v, 127);
        push_ber_length(&mut v, 128);
        push_ber_length(&mut v, 300);
        assert_eq!(v, [0x7F, 0x81, 0x80, 0x82, 0x01, 0x2C]);
    }

    fn full_metadata() -> UasMetadata {
        UasMetadata {
            timestamp_us: 1_766_000_000_000_000,
            mission_id: Some("KLV EXPERIMENT".into()),
            platform_tail_number: Some("KLV-1".into()),
            platform_heading_deg: Some(159.9744),
            platform_pitch_deg: Some(-0.43),
            platform_roll_deg: Some(12.5),
            platform_designation: Some("SIM UAV".into()),
            image_source_sensor: Some("EO".into()),
            sensor_position: Some(LatLon { lat_deg: 39.9, lon_deg: 25.1 }),
            sensor_alt_msl_m: Some(450.0),
            sensor_hfov_deg: Some(30.0),
            sensor_vfov_deg: Some(16.9),
            sensor_rel_azimuth_deg: Some(270.0),
            sensor_rel_elevation_deg: Some(-26.5),
            sensor_rel_roll_deg: Some(0.0),
            slant_range_m: Some(670.8),
            target_width_m: Some(359.5),
            frame_center: Some(LatLon { lat_deg: 39.905, lon_deg: 25.105 }),
            frame_center_elevation_msl_m: Some(150.0),
            corners: Some([
                LatLon { lat_deg: 39.906, lon_deg: 25.104 },
                LatLon { lat_deg: 39.906, lon_deg: 25.106 },
                LatLon { lat_deg: 39.904, lon_deg: 25.106 },
                LatLon { lat_deg: 39.904, lon_deg: 25.104 },
            ]),
            platform_ground_speed_mps: Some(20.0),
            platform_call_sign: Some("SIM 1".into()),
        }
    }

    /// Walks the local set, checking framing; returns (tag, value) pairs.
    fn parse(packet: &[u8]) -> Vec<(u8, Vec<u8>)> {
        assert_eq!(&packet[..16], &UAS_LS_KEY);
        let (len, mut pos) = match packet[16] {
            l if l < 128 => (l as usize, 17),
            l => {
                let n = (l & 0x7F) as usize;
                let len = packet[17..17 + n]
                    .iter()
                    .fold(0usize, |a, &b| (a << 8) | b as usize);
                (len, 17 + n)
            }
        };
        assert_eq!(pos + len, packet.len());
        let mut items = Vec::new();
        while pos < packet.len() {
            let t = packet[pos];
            let l = packet[pos + 1] as usize;
            assert!(l < 128);
            items.push((t, packet[pos + 2..pos + 2 + l].to_vec()));
            pos += 2 + l;
        }
        items
    }

    #[test]
    fn packet_framing_order_and_checksum() {
        let packet = encode(&full_metadata());
        assert!(packet.len() > 127 + 18, "long-form length is exercised");
        let items = parse(&packet);
        assert_eq!(items.first().unwrap().0, tag::PRECISION_TIME_STAMP);
        assert_eq!(items[items.len() - 2].0, tag::LS_VERSION);
        let (last_tag, sum) = items.last().unwrap();
        assert_eq!(*last_tag, tag::CHECKSUM);
        let expected = checksum(&packet[..packet.len() - 2]);
        assert_eq!(sum.as_slice(), expected.to_be_bytes());
        let tags: Vec<u8> = items.iter().map(|(t, _)| *t).collect();
        for t in [5, 6, 7, 10, 11, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 56, 59, 90, 91] {
            assert!(tags.contains(&t), "tag {t} missing");
        }
        for t in 26..=33 {
            assert!(tags.contains(&t), "offset corner tag {t} missing");
        }
        for t in 82..=89 {
            assert!(tags.contains(&t), "full corner tag {t} missing");
        }
        assert!(!tags.contains(&75) && !tags.contains(&78));
    }

    /// A corner farther than 0.075 degrees from the centre: no offset
    /// corners, only the full ones.
    #[test]
    fn far_corners_send_only_full_corners() {
        let mut meta = full_metadata();
        if let Some(c) = meta.corners.as_mut() {
            c[2] = LatLon { lat_deg: 39.7, lon_deg: 25.3 };
        }
        let tags: Vec<u8> = parse(&encode(&meta)).iter().map(|(t, _)| *t).collect();
        assert!((26..=33).all(|t| !tags.contains(&t)), "{tags:?}");
        assert!((82..=89).all(|t| tags.contains(&t)), "{tags:?}");
    }

    #[test]
    fn minimal_packet_has_time_version_checksum() {
        let packet = encode(&UasMetadata {
            timestamp_us: 1,
            ..Default::default()
        });
        let tags: Vec<u8> = parse(&packet).iter().map(|(t, _)| *t).collect();
        assert_eq!(tags, [2, 65, 1]);
    }

    #[test]
    fn strings_are_ascii_and_bounded() {
        let packet = encode(&UasMetadata {
            mission_id: Some("Ação".into()),
            platform_call_sign: Some("x".repeat(300)),
            platform_designation: Some(String::new()),
            ..Default::default()
        });
        let items = parse(&packet);
        let mission = items.iter().find(|(t, _)| *t == 3).unwrap();
        assert_eq!(mission.1, b"A??o");
        let call = items.iter().find(|(t, _)| *t == 59).unwrap();
        assert_eq!(call.1.len(), 127);
        assert!(!items.iter().any(|(t, _)| *t == 10));
    }
}
