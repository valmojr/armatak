//! Test-only MAVLink reader: frames, checksums and field access, written
//! from the MAVLink 1/2 serialisation rules, so the tests check what goes
//! on the wire rather than the values handed to the encoders.

use super::crc::{calculate_crc_extra, mavlink_crc, FieldSpec};

/// One decoded frame. `payload` is padded with zeros to 255 bytes, which
/// undoes the MAVLink 2 trailing-zero truncation.
pub(crate) struct Frame {
    pub system: u8,
    pub component: u8,
    pub id: u32,
    pub payload: Vec<u8>,
}

fn f(ty: &'static str, name: &'static str) -> FieldSpec {
    FieldSpec {
        ty,
        name,
        array_len: 0,
    }
}

fn a(ty: &'static str, name: &'static str, array_len: usize) -> FieldSpec {
    FieldSpec {
        ty,
        name,
        array_len,
    }
}

/// The base (non-extension) fields of each message the mod sends, in wire
/// order (sorted by type size, as the MAVLink generator does), as in
/// common.xml and ardupilotmega.xml. The CRC extra is computed from them,
/// not copied.
pub(crate) fn base_fields(id: u32) -> (&'static str, Vec<FieldSpec>) {
    match id {
        0 => (
            "HEARTBEAT",
            vec![
                f("uint32_t", "custom_mode"),
                f("uint8_t", "type"),
                f("uint8_t", "autopilot"),
                f("uint8_t", "base_mode"),
                f("uint8_t", "system_status"),
                f("uint8_t", "mavlink_version"),
            ],
        ),
        1 => (
            "SYS_STATUS",
            vec![
                f("uint32_t", "onboard_control_sensors_present"),
                f("uint32_t", "onboard_control_sensors_enabled"),
                f("uint32_t", "onboard_control_sensors_health"),
                f("uint16_t", "load"),
                f("uint16_t", "voltage_battery"),
                f("int16_t", "current_battery"),
                f("uint16_t", "drop_rate_comm"),
                f("uint16_t", "errors_comm"),
                f("uint16_t", "errors_count1"),
                f("uint16_t", "errors_count2"),
                f("uint16_t", "errors_count3"),
                f("uint16_t", "errors_count4"),
                f("int8_t", "battery_remaining"),
            ],
        ),
        24 => (
            "GPS_RAW_INT",
            vec![
                f("uint64_t", "time_usec"),
                f("int32_t", "lat"),
                f("int32_t", "lon"),
                f("int32_t", "alt"),
                f("uint16_t", "eph"),
                f("uint16_t", "epv"),
                f("uint16_t", "vel"),
                f("uint16_t", "cog"),
                f("uint8_t", "fix_type"),
                f("uint8_t", "satellites_visible"),
            ],
        ),
        30 => (
            "ATTITUDE",
            vec![
                f("uint32_t", "time_boot_ms"),
                f("float", "roll"),
                f("float", "pitch"),
                f("float", "yaw"),
                f("float", "rollspeed"),
                f("float", "pitchspeed"),
                f("float", "yawspeed"),
            ],
        ),
        33 => (
            "GLOBAL_POSITION_INT",
            vec![
                f("uint32_t", "time_boot_ms"),
                f("int32_t", "lat"),
                f("int32_t", "lon"),
                f("int32_t", "alt"),
                f("int32_t", "relative_alt"),
                f("int16_t", "vx"),
                f("int16_t", "vy"),
                f("int16_t", "vz"),
                f("uint16_t", "hdg"),
            ],
        ),
        74 => (
            "VFR_HUD",
            vec![
                f("float", "airspeed"),
                f("float", "groundspeed"),
                f("float", "alt"),
                f("float", "climb"),
                f("int16_t", "heading"),
                f("uint16_t", "throttle"),
            ],
        ),
        77 => (
            "COMMAND_ACK",
            vec![f("uint16_t", "command"), f("uint8_t", "result")],
        ),
        148 => (
            "AUTOPILOT_VERSION",
            vec![
                f("uint64_t", "capabilities"),
                f("uint64_t", "uid"),
                f("uint32_t", "flight_sw_version"),
                f("uint32_t", "middleware_sw_version"),
                f("uint32_t", "os_sw_version"),
                f("uint32_t", "board_version"),
                f("uint16_t", "vendor_id"),
                f("uint16_t", "product_id"),
                a("uint8_t", "flight_custom_version", 8),
                a("uint8_t", "middleware_custom_version", 8),
                a("uint8_t", "os_custom_version", 8),
            ],
        ),
        158 => (
            "MOUNT_STATUS",
            vec![
                f("int32_t", "pointing_a"),
                f("int32_t", "pointing_b"),
                f("int32_t", "pointing_c"),
                f("uint8_t", "target_system"),
                f("uint8_t", "target_component"),
            ],
        ),
        242 => (
            "HOME_POSITION",
            vec![
                f("int32_t", "latitude"),
                f("int32_t", "longitude"),
                f("int32_t", "altitude"),
                f("float", "x"),
                f("float", "y"),
                f("float", "z"),
                a("float", "q", 4),
                f("float", "approach_x"),
                f("float", "approach_y"),
                f("float", "approach_z"),
            ],
        ),
        245 => (
            "EXTENDED_SYS_STATE",
            vec![f("uint8_t", "vtol_state"), f("uint8_t", "landed_state")],
        ),
        259 => (
            "CAMERA_INFORMATION",
            vec![
                f("uint32_t", "time_boot_ms"),
                f("uint32_t", "firmware_version"),
                f("float", "focal_length"),
                f("float", "sensor_size_h"),
                f("float", "sensor_size_v"),
                f("uint32_t", "flags"),
                f("uint16_t", "resolution_h"),
                f("uint16_t", "resolution_v"),
                f("uint16_t", "cam_definition_version"),
                a("uint8_t", "vendor_name", 32),
                a("uint8_t", "model_name", 32),
                f("uint8_t", "lens_id"),
                a("char", "cam_definition_uri", 140),
            ],
        ),
        265 => (
            "MOUNT_ORIENTATION",
            vec![
                f("uint32_t", "time_boot_ms"),
                f("float", "roll"),
                f("float", "pitch"),
                f("float", "yaw"),
            ],
        ),
        269 => (
            "VIDEO_STREAM_INFORMATION",
            vec![
                f("float", "framerate"),
                f("uint32_t", "bitrate"),
                f("uint16_t", "flags"),
                f("uint16_t", "resolution_h"),
                f("uint16_t", "resolution_v"),
                f("uint16_t", "rotation"),
                f("uint16_t", "hfov"),
                f("uint8_t", "stream_id"),
                f("uint8_t", "count"),
                f("uint8_t", "type"),
                a("char", "name", 32),
                a("char", "uri", 160),
            ],
        ),
        270 => (
            "VIDEO_STREAM_STATUS",
            vec![
                f("float", "framerate"),
                f("uint32_t", "bitrate"),
                f("uint16_t", "flags"),
                f("uint16_t", "resolution_h"),
                f("uint16_t", "resolution_v"),
                f("uint16_t", "rotation"),
                f("uint16_t", "hfov"),
                f("uint8_t", "stream_id"),
            ],
        ),
        271 => (
            "CAMERA_FOV_STATUS",
            vec![
                f("uint32_t", "time_boot_ms"),
                f("int32_t", "lat_camera"),
                f("int32_t", "lon_camera"),
                f("int32_t", "alt_camera"),
                f("int32_t", "lat_image"),
                f("int32_t", "lon_image"),
                f("int32_t", "alt_image"),
                a("float", "q", 4),
                f("float", "hfov"),
                f("float", "vfov"),
            ],
        ),
        280 => (
            "GIMBAL_MANAGER_INFORMATION",
            vec![
                f("uint32_t", "time_boot_ms"),
                f("uint32_t", "cap_flags"),
                f("float", "roll_min"),
                f("float", "roll_max"),
                f("float", "pitch_min"),
                f("float", "pitch_max"),
                f("float", "yaw_min"),
                f("float", "yaw_max"),
                f("uint8_t", "gimbal_device_id"),
            ],
        ),
        other => panic!("message {other} not described"),
    }
}

pub(crate) fn crc_extra(id: u32) -> u8 {
    let (name, fields) = base_fields(id);
    calculate_crc_extra(name, &fields)
}

/// Decodes one frame, checking its length and checksum against the
/// message's CRC extra.
pub(crate) fn decode(packet: &[u8]) -> Frame {
    let (header, id, system, component) = match packet[0] {
        0xFE => (6, packet[5] as u32, packet[3], packet[4]),
        0xFD => (
            10,
            packet[7] as u32 | (packet[8] as u32) << 8 | (packet[9] as u32) << 16,
            packet[5],
            packet[6],
        ),
        other => panic!("not a MAVLink frame: {other:#x}"),
    };
    let len = packet[1] as usize;
    assert_eq!(
        packet.len(),
        header + len + 2,
        "frame length of message {id}"
    );
    let crc = mavlink_crc(&packet[1..header + len], crc_extra(id));
    assert_eq!(
        u16::from_le_bytes([packet[header + len], packet[header + len + 1]]),
        crc,
        "checksum of message {id}"
    );
    let mut payload = packet[header..header + len].to_vec();
    payload.resize(255, 0);
    Frame {
        system,
        component,
        id,
        payload,
    }
}

impl Frame {
    pub fn u8(&self, at: usize) -> u8 {
        self.payload[at]
    }
    pub fn i8(&self, at: usize) -> i8 {
        self.payload[at] as i8
    }
    pub fn u16(&self, at: usize) -> u16 {
        u16::from_le_bytes(self.payload[at..at + 2].try_into().unwrap())
    }
    pub fn i16(&self, at: usize) -> i16 {
        i16::from_le_bytes(self.payload[at..at + 2].try_into().unwrap())
    }
    pub fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.payload[at..at + 4].try_into().unwrap())
    }
    pub fn i32(&self, at: usize) -> i32 {
        i32::from_le_bytes(self.payload[at..at + 4].try_into().unwrap())
    }
    pub fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.payload[at..at + 8].try_into().unwrap())
    }
    pub fn f32(&self, at: usize) -> f32 {
        f32::from_le_bytes(self.payload[at..at + 4].try_into().unwrap())
    }
}

/// The frames of one broadcast with that id and sender component.
pub(crate) fn find(frames: &[Frame], id: u32, component: u8) -> Vec<&Frame> {
    frames
        .iter()
        .filter(|fr| fr.id == id && fr.component == component)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// COMMAND_ACK decodes with the CRC extra of its definition (143).
    #[test]
    fn command_ack_decodes_against_its_definition() {
        assert_eq!(crc_extra(77), 143);
        let ack = decode(&crate::uas::packets::command_ack_packet(7, 100, 2504, 4));
        assert_eq!((ack.system, ack.component, ack.id), (7, 100, 77));
        assert_eq!((ack.u16(0), ack.u8(2)), (2504, 4));
    }

    #[test]
    #[should_panic(expected = "message 9999 not described")]
    fn an_undescribed_message_is_refused() {
        base_fields(9999);
    }

    #[test]
    #[should_panic(expected = "not a MAVLink frame: 0x55")]
    fn a_frame_without_a_start_byte_is_refused() {
        decode(&[0x55, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
}
