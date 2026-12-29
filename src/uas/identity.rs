use super::constants::{MAV_TYPE_FIXED_WING, MAV_TYPE_HELICOPTER, MAV_TYPE_QUADROTOR};

pub(crate) fn map_vehicle_type(vehicle_type: u8) -> u8 {
    match vehicle_type {
        1 => MAV_TYPE_FIXED_WING,
        3 => MAV_TYPE_HELICOPTER,
        2 => MAV_TYPE_QUADROTOR,
        value => value,
    }
}

pub(crate) fn normalize_heading_deg(value: f32) -> f32 {
    ((value % 360.0) + 360.0) % 360.0
}

pub(crate) fn stable_system_id(entity_uuid: &str) -> u8 {
    let mut hash: u32 = 0x811C9DC5;
    for byte in entity_uuid.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(0x01000193);
    }

    ((hash % 250) as u8) + 1
}

pub(crate) fn stable_mavlink_identity(callsign: &str, entity_uuid: &str) -> String {
    let mut identity = callsign.trim().to_string();

    for suffix in [" [ON]", " [OFF]"] {
        if identity.ends_with(suffix) {
            identity.truncate(identity.len() - suffix.len());
            break;
        }
    }

    if identity.is_empty() {
        entity_uuid.trim().to_string()
    } else {
        identity
    }
}

fn uuid16(entity_uuid: &str) -> [u8; 16] {
    let hex = entity_uuid.replace('-', "");
    let mut bytes = [0u8; 16];

    for index in 0..16 {
        let start = index * 2;
        // `get` is `None` when the pair would split a multi-byte character
        // (a callsign such as "João"); that byte stays 0.
        if let Some(pair) = hex.get(start..start + 2) {
            if let Ok(value) = u8::from_str_radix(pair, 16) {
                bytes[index] = value;
            }
        }
    }

    bytes
}

pub(crate) fn uid64_from_uuid(entity_uuid: &str) -> u64 {
    let uuid = uuid16(entity_uuid);
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&uuid[..8]);
    u64::from_le_bytes(bytes)
}

pub(crate) fn uid2_from_uuid(entity_uuid: &str) -> [u8; 18] {
    let uuid = uuid16(entity_uuid);
    let mut uid2 = [0u8; 18];
    uid2[..16].copy_from_slice(&uuid);

    let checksum = entity_uuid
        .as_bytes()
        .iter()
        .fold(0u16, |acc, value| acc.wrapping_add(*value as u16));
    uid2[16] = (checksum & 0xFF) as u8;
    uid2[17] = (checksum >> 8) as u8;
    uid2
}

/// The UID UAS Tool gives its marker for this vehicle, before the
/// `.<transport id>` it appends on the first connection: AUTOPILOT_VERSION
/// `uid2` as upper-case hex with the trailing zero bytes dropped, or `uid` in
/// hex when `uid2` is all zeros. The transport id is the phone's own number.
pub(crate) fn uastool_uid(mavlink_identity: &str) -> String {
    let uid2 = uid2_from_uuid(mavlink_identity);
    let end = uid2.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    if end == 0 {
        format!("{:X}", uid64_from_uuid(mavlink_identity))
    } else {
        uid2[..end].iter().map(|b| format!("{b:02X}")).collect()
    }
}

pub(crate) fn fixed_string<const N: usize>(value: &str) -> [u8; N] {
    let mut bytes = [0u8; N];
    let raw = value.as_bytes();
    let len = raw.len().min(N.saturating_sub(1));
    bytes[..len].copy_from_slice(&raw[..len]);
    bytes
}

pub(crate) fn should_send_video_stream_information(video_uri: &str) -> bool {
    let trimmed = video_uri.trim().to_ascii_lowercase();
    trimmed.starts_with("rtsp://")
        || trimmed.starts_with("rtp://")
        || trimmed.starts_with("udp://")
        || trimmed.starts_with("mpegts://")
        || trimmed.starts_with("tcp://")
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "00112233-4455-6677-8899-aabbccddeeff";

    /// The ground station's marker UID (from AUTOPILOT_VERSION uid2) and the
    /// UID ATAK's player gives the KLV sensor marker (tag 10 + "_" + tag 3)
    /// never meet: that marker is a second one, not the UAS Tool marker.
    #[test]
    fn uastool_marker_uid_and_klv_marker_uid_differ() {
        // AUTOPILOT_VERSION is built from the callsign identity.
        let identity = stable_mavlink_identity("UAV-1", UUID);
        let uid2 = uid2_from_uuid(&identity);
        assert_eq!(uid2[..16], [0u8; 16], "no hex pairs in the callsign");
        // "UAV-1" sums to 330 = 0x014A, stored low byte first.
        assert_eq!(uastool_uid(&identity), format!("{}4A01", "00".repeat(16)));
        // A hex UUID identity keeps all 16 bytes.
        assert!(uastool_uid(UUID).starts_with("00112233445566778899AABBCCDDEEFF"));
        let klv_uid = format!("{}_{}", "AR-2 Darter", "UAV-1");
        assert!(!uastool_uid(&identity).starts_with(&klv_uid));
        assert_ne!(klv_uid, uastool_uid(&identity));
    }

    #[test]
    fn maps_arma_vehicle_types_to_mavlink_types() {
        assert_eq!(map_vehicle_type(1), MAV_TYPE_FIXED_WING);
        assert_eq!(map_vehicle_type(2), MAV_TYPE_QUADROTOR);
        assert_eq!(map_vehicle_type(3), MAV_TYPE_HELICOPTER);
        assert_eq!(map_vehicle_type(99), 99);
    }

    #[test]
    fn normalizes_headings_to_zero_through_360() {
        assert_eq!(normalize_heading_deg(0.0), 0.0);
        assert_eq!(normalize_heading_deg(370.0), 10.0);
        assert_eq!(normalize_heading_deg(-10.0), 350.0);
        assert_eq!(normalize_heading_deg(720.0), 0.0);
    }

    #[test]
    fn stable_system_id_is_deterministic_and_in_mavlink_range() {
        let first = stable_system_id(UUID);
        let second = stable_system_id(UUID);

        assert_eq!(first, second);
        assert!((1..=250).contains(&first));
        assert!((1..=250).contains(&stable_system_id("")));
    }

    #[test]
    fn stable_identity_trims_runtime_status_suffixes_and_falls_back_to_uuid() {
        assert_eq!(stable_mavlink_identity(" Falcon ", UUID), "Falcon");
        assert_eq!(stable_mavlink_identity("Falcon [ON]", UUID), "Falcon");
        assert_eq!(stable_mavlink_identity("Falcon [OFF]", UUID), "Falcon");
        assert_eq!(stable_mavlink_identity("   ", UUID), UUID);
    }

    #[test]
    fn converts_uuid_to_fixed_binary_identifiers() {
        assert_eq!(
            uid64_from_uuid(UUID),
            u64::from_le_bytes([0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77])
        );

        let uid2 = uid2_from_uuid(UUID);
        assert_eq!(
            &uid2[..16],
            &[
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb,
                0xcc, 0xdd, 0xee, 0xff,
            ]
        );
        let checksum = UUID
            .as_bytes()
            .iter()
            .fold(0u16, |acc, value| acc.wrapping_add(*value as u16));
        assert_eq!(&uid2[16..], &checksum.to_le_bytes());
    }

    /// The pre-fix `uuid16`, for ASCII input only (where slicing by byte
    /// cannot split a character).
    fn uuid16_before_fix(entity_uuid: &str) -> [u8; 16] {
        let hex = entity_uuid.replace('-', "");
        let mut bytes = [0u8; 16];
        for (index, byte) in bytes.iter_mut().enumerate() {
            let start = index * 2;
            if start + 2 <= hex.len() {
                if let Ok(value) = u8::from_str_radix(&hex[start..start + 2], 16) {
                    *byte = value;
                }
            }
        }
        bytes
    }

    /// Accented, Cyrillic and emoji callsigns, with the multi-byte
    /// character at even and odd byte offsets, and the " | João [ON]"
    /// suffix the mod adds for the controlling player.
    pub(crate) const NON_ASCII_CALLSIGNS: &[&str] = &[
        "Ação",
        "João",
        "Joao | João [ON]",
        "Falcon | João [ON]",
        "UAV-1 | João [ON]",
        "a | João [ON]",
        "Águia 1",
        "aÁguia",
        "Coração Valente",
        "Ñandú",
        "Пилот",
        "Дрон-7",
        "aДрон",
        "🚁",
        "a🚁",
        "ab🚁",
        "abc🚁 [OFF]",
        "🚁 Drone | João [ON]",
        "é",
        "aé",
        "abé",
    ];

    #[test]
    fn non_ascii_callsigns_never_panic() {
        for raw in NON_ASCII_CALLSIGNS {
            let identity = stable_mavlink_identity(raw, UUID);
            let result = std::panic::catch_unwind(|| {
                (
                    stable_system_id(&identity),
                    uid64_from_uuid(&identity),
                    uid2_from_uuid(&identity),
                    uastool_uid(&identity),
                    fixed_string::<32>(&identity),
                )
            });
            assert!(result.is_ok(), "panicked on callsign {raw:?}");
            let (system_id, _, _, uid, _) = result.unwrap();
            assert!((1..=250).contains(&system_id), "{raw:?}");
            assert!(!uid.is_empty(), "{raw:?}");
        }
    }

    #[test]
    fn non_ascii_characters_only_zero_their_own_pair() {
        // A hex pair before the character is still read.
        assert_eq!(uuid16("ab🚁")[0], 0xab);
        assert_eq!(uuid16("abé")[0], 0xab);
        // A pair that would split a character, or contains one, is 0.
        assert_eq!(uuid16("aé")[0], 0);
        assert_eq!(uuid16("é")[0], 0);
        assert_eq!(uuid16("a🚁"), [0; 16]);
        // Hyphens are removed first, as before.
        assert_eq!(uuid16("a-b🚁")[0], 0xab);
    }

    #[test]
    fn ascii_callsigns_keep_the_same_uid_as_before() {
        for raw in [
            UUID,
            "UAV-1",
            "Falcon",
            "Falcon | Joao [ON]",
            "Joao | Joao [ON]",
            "ab",
            "a",
            "",
            "abcdef0123456789ABCDEF0123456789",
            "00112233-4455-6677-8899-aabbccddeeff-ffff",
            "+1-2",
            "zz-11",
            "UAV 1 [OFF]",
        ] {
            let identity = stable_mavlink_identity(raw, UUID);
            assert_eq!(uuid16(&identity), uuid16_before_fix(&identity), "{raw:?}");
            assert_eq!(uid2_from_uuid(raw), {
                let mut old = [0u8; 18];
                old[..16].copy_from_slice(&uuid16_before_fix(raw));
                let sum = raw.bytes().fold(0u16, |a, b| a.wrapping_add(b as u16));
                old[16..].copy_from_slice(&sum.to_le_bytes());
                old
            }, "{raw:?}");
        }
        // Pinned values: the ATAK UID of these drones must not change.
        assert_eq!(
            uastool_uid(&stable_mavlink_identity("UAV-1", UUID)),
            format!("{}4A01", "00".repeat(16))
        );
        assert!(uastool_uid(UUID).starts_with("00112233445566778899AABBCCDDEEFF"));
    }

    #[test]
    fn malformed_or_short_uuid_components_are_zero_filled() {
        let invalid = uuid16("gg");
        assert_eq!(invalid, [0; 16]);

        let short = uuid16("01");
        assert_eq!(short[0], 1);
        assert!(short[1..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn fixed_string_reserves_a_nul_terminator_and_handles_zero_length() {
        assert_eq!(fixed_string::<5>("abcdef"), [b'a', b'b', b'c', b'd', 0]);
        assert_eq!(fixed_string::<5>("ab"), [b'a', b'b', 0, 0, 0]);
        assert_eq!(fixed_string::<0>("ab"), [0u8; 0]);
    }

    #[test]
    fn identifies_supported_video_stream_schemes_case_insensitively() {
        for uri in [
            " RTSP://host/live ",
            "rtp://host/live",
            "udp://239.1.1.1:1234",
            "mpegts://host/live",
            "tcp://host:1234",
        ] {
            assert!(should_send_video_stream_information(uri), "{uri}");
        }

        assert!(!should_send_video_stream_information("https://host/live"));
        assert!(!should_send_video_stream_information(""));
    }
}
