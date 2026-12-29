//! What one broadcast puts on the wire, decoded with `wire` and checked
//! against the values the script handed in.

use arma_rs::FromArma;

use super::packets::{autopilot_version_packet, home_position_packet, time_boot_ms};
use super::payload::UasSystemPayload;
use super::send::system_packets;
use super::state::{forget_system, latest_system, record_system};
use super::wire::{decode, find, Frame};
use crate::klv::frame::{FrameMeta, Labels, MapTransform, V3};
use crate::klv::st0601;

/// The script's base fields: address, uuid, callsign, type, lat, lon,
/// alt (MSL), rel_alt (above ground), heading, speed, roll, pitch, yaw,
/// armed, landed, gimbal roll, pitch, yaw, uri, hfov, vfov, image lat, lon,
/// alt, has turret, battery.
fn base(lat: f64, lon: f64, alt: f64, rel: f64, heading: f64, speed: f64, rpy: [f64; 3]) -> String {
    format!(
        r#""10.0.0.1:14550","00112233-4455-6677-8899-aabbccddeeff","Falcon",2,{lat:.9},{lon:.9},{alt},{rel},{heading},{speed},{},{},{},1,0,0,-30,{heading},"rtsp://10.0.0.5:8554/uas1",60,34,{lat:.9},{lon:.9},{},1,80"#,
        rpy[0],
        rpy[1],
        rpy[2],
        alt - rel
    )
}

fn broadcast(system_id: u8, fields: &str) -> Vec<Frame> {
    let payload = UasSystemPayload::from_arma(format!("[{fields}]")).expect("payload");
    forget_system(system_id);
    record_system(system_id, "Falcon", &payload);
    let system = latest_system(system_id).unwrap();
    let frames = system_packets(system_id, "Falcon", &payload, &system)
        .iter()
        .map(|p| decode(p))
        .collect();
    forget_system(system_id);
    frames
}

fn one(frames: &[Frame], id: u32, component: u8) -> &Frame {
    let found = find(frames, id, component);
    assert_eq!(found.len(), 1, "message {id} from component {component}");
    found[0]
}

const NO_CAMERAS: &str = r#",[0,0,0],["",-90,0,0,60,34,0,0,0,0],[]"#;

/// Every frame decodes with the CRC extra and length of its definition.
/// HOME_POSITION and AUTOPILOT_VERSION used to fail this: a wrong CRC extra
/// (85 instead of 104) and fields out of wire order.
#[test]
fn every_broadcast_frame_matches_its_definition() {
    let frames = broadcast(
        231,
        &format!(
            "{}{}",
            base(39.9, 25.24, 1204.0, 239.0, 45.0, 12.0, [0.0, 0.0, 45.0]),
            r#",[1024,576,15],["rtsp://h/uas1_driver",-5,45,0,73.7,45,0,0,0,0],["rtsp://h/uas1_turret",-60,90,0,10.4,5.9,0,0,0,0]"#
        ),
    );
    let mut ids: Vec<u32> = frames.iter().map(|f| f.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        ids,
        vec![0, 1, 24, 30, 33, 74, 148, 158, 242, 245, 259, 265, 269, 270, 271, 280]
    );
    assert!(frames.iter().all(|f| f.system == 231));
    // Component ids: autopilot 1, gimbal 154, driver camera 100, turret 101.
    let mut comps: Vec<u8> = frames.iter().map(|f| f.component).collect();
    comps.sort_unstable();
    comps.dedup();
    assert_eq!(comps, vec![1, 100, 101, 154]);
    decode(&home_position_packet(231, 39.9, 25.24, 965.0));
}

/// alt is above sea level, relative_alt above the ground under the UAV,
/// and the home and the flat image point are that ground, above sea level.
#[test]
fn altitudes_are_msl_and_above_ground() {
    let frames = broadcast(
        232,
        &format!(
            "{}{}",
            base(39.9, 25.24, 1204.0, 239.0, 45.0, 0.0, [0.0, 0.0, 45.0]),
            NO_CAMERAS
        ),
    );
    let gpi = one(&frames, 33, 1);
    assert_eq!(gpi.i32(12), 1_204_000, "alt, mm MSL");
    assert_eq!(gpi.i32(16), 239_000, "relative_alt, mm above ground");
    assert_eq!(one(&frames, 24, 1).i32(16), 1_204_000, "GPS_RAW_INT alt");
    assert_eq!(one(&frames, 74, 1).f32(8), 1204.0, "VFR_HUD alt");
    assert_eq!(one(&frames, 242, 1).i32(8), 965_000, "home: the ground");
    let fov = one(&frames, 271, 100);
    assert_eq!(fov.i32(12), 1_204_000, "alt_camera");
    // Straight down with no measured point: the flat ground below.
    assert_eq!(fov.i32(24), 965_000, "alt_image");
    assert_eq!(fov.i32(16), gpi.i32(4));
}

/// vx north, vy east, vz down (GLOBAL_POSITION_INT), course and speed
/// (GPS_RAW_INT), climb up (VFR_HUD), from the measured velocity.
#[test]
fn velocity_axes_follow_the_spec() {
    // Heading 30, but moving east at 10 m/s and climbing at 2 m/s.
    let frames = broadcast(
        233,
        &format!(
            "{}{},[0,10,-2]",
            base(39.9, 25.24, 1204.0, 239.0, 30.0, 10.0, [0.0, 0.0, 30.0]),
            NO_CAMERAS
        ),
    );
    let gpi = one(&frames, 33, 1);
    assert_eq!((gpi.i16(20), gpi.i16(22), gpi.i16(24)), (0, 1000, -200));
    assert_eq!(gpi.u16(26), 3000, "hdg, cdeg");
    let gps = one(&frames, 24, 1);
    assert_eq!(gps.u16(24), 1000, "vel, cm/s");
    assert_eq!(gps.u16(26), 9000, "cog: direction of movement, not heading");
    assert_eq!(gps.u8(28), 3, "3D fix");
    let hud = one(&frames, 74, 1);
    assert_eq!((hud.f32(4), hud.f32(12), hud.i16(16)), (10.0, 2.0, 30));

    // An older script: only the scalar speed, along the heading. Heading
    // 90 means east, so vy and not vx (they used to be swapped).
    let frames = broadcast(
        234,
        &format!(
            "{}{}",
            base(39.9, 25.24, 1204.0, 239.0, 90.0, 10.0, [0.0, 0.0, 90.0]),
            NO_CAMERAS
        ),
    );
    let gpi = one(&frames, 33, 1);
    assert_eq!((gpi.i16(20), gpi.i16(22), gpi.i16(24)), (0, 1000, 0));
    // Standing still: course unknown.
    let frames = broadcast(
        235,
        &format!(
            "{}{},[0,0,0]",
            base(39.9, 25.24, 1204.0, 239.0, 90.0, 0.0, [0.0, 0.0, 90.0]),
            NO_CAMERAS
        ),
    );
    assert_eq!(one(&frames, 24, 1).u16(26), u16::MAX);
}

/// ATTITUDE in -pi..pi, inverted flight included, and the heading
/// 0..359.99 in centidegrees.
#[test]
fn attitude_ranges() {
    let frames = broadcast(
        236,
        &format!(
            "{}{}",
            base(
                39.9,
                25.24,
                1204.0,
                239.0,
                359.999,
                0.0,
                [170.0, -20.0, 270.0]
            ),
            NO_CAMERAS
        ),
    );
    let att = one(&frames, 30, 1);
    let close = |a: f32, b: f32| (a - b).abs() < 1e-5;
    assert!(close(att.f32(4), 170f32.to_radians()));
    assert!(close(att.f32(8), (-20f32).to_radians()));
    assert!(
        close(att.f32(12), (-90f32).to_radians()),
        "yaw 270 is -pi/2"
    );
    assert_eq!(
        one(&frames, 33, 1).u16(26),
        0,
        "359.999 rounds to 0, not 36000"
    );
    assert_eq!(one(&frames, 74, 1).i16(16), 0);
}

/// Fields the game cannot give are sent as the spec's "unknown".
#[test]
fn unknown_fields_use_the_spec_values() {
    let frames = broadcast(
        237,
        &format!(
            "{}{}",
            base(39.9, 25.24, 1204.0, 239.0, 45.0, 0.0, [0.0, 0.0, 45.0]),
            NO_CAMERAS
        ),
    );
    let sys = one(&frames, 1, 1);
    assert_eq!(sys.u16(14), u16::MAX, "voltage_battery");
    assert_eq!(sys.i16(16), -1, "current_battery");
    assert_eq!(sys.i8(30), 80, "battery_remaining: the fuel");
    let gps = one(&frames, 24, 1);
    assert_eq!((gps.u16(20), gps.u16(22)), (u16::MAX, u16::MAX), "eph, epv");
    assert_eq!(gps.u8(29), u8::MAX, "satellites_visible");
    let cam = one(&frames, 259, 100);
    assert!(cam.f32(8).is_nan() && cam.f32(12).is_nan() && cam.f32(16).is_nan());
    let home = one(&frames, 242, 1);
    assert!((0..4).all(|i| home.f32(24 + 4 * i).is_nan()), "home q");
    // Timestamps: milliseconds since the extension loaded, not the epoch.
    let t = time_boot_ms();
    for (id, comp) in [
        (33, 1),
        (30, 1),
        (271, 100),
        (265, 100),
        (259, 100),
        (280, 154),
    ] {
        let ms = one(&frames, id, comp).u32(0);
        assert!(ms <= t && t - ms < 60_000, "time_boot_ms of {id}");
    }
}

/// A camera looking above the horizon: the image position is INT32_MIN.
#[test]
fn fov_status_without_ground_intersection() {
    let frames = broadcast(
        238,
        &format!(
            "{}{}",
            base(39.9, 25.24, 1204.0, 239.0, 45.0, 0.0, [0.0, 0.0, 45.0]),
            r#",[1024,576,15],["",10,45,0,60,34,0,0,0,0],[]"#
        ),
    );
    let fov = one(&frames, 271, 100);
    assert_eq!(
        (fov.i32(16), fov.i32(20), fov.i32(24)),
        (i32::MIN, i32::MIN, i32::MIN)
    );
    assert_eq!(fov.u8(53), 1, "stream_id extension");
    let info = one(&frames, 269, 100);
    assert_eq!(info.u16(215), 3400, "vfov extension, cdeg");
}

/// AUTOPILOT_VERSION carries the same identity, now at the wire offsets:
/// uid after capabilities, uid2 after the 60 base bytes.
#[test]
fn autopilot_version_identity_at_wire_offsets() {
    let f = decode(&autopilot_version_packet(
        9,
        "00112233-4455-6677-8899-aabbccddeeff",
    ));
    assert_eq!(
        f.u64(8),
        u64::from_le_bytes([0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77])
    );
    assert_eq!(f.u32(16), 0x010100FF, "flight_sw_version");
    assert_eq!((f.u16(32), f.u16(34)), (0x5441, 0x5541), "vendor, product");
    assert_eq!(
        &f.payload[60..76],
        &[
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD,
            0xEE, 0xFF
        ]
    );
}

// ---------------------------------------------------------------------------
// Footprint: a pinhole camera built only from what MAVLink carries, against
// the corners the KLV metadata carries for the same frame.

const ASPECT: f64 = 1024.0 / 576.0;
/// Local metric map: metres per degree, the same for both sides, so only
/// the geometry is compared.
const M_LAT: f64 = 111_320.0;
fn m_lon(lat: f64) -> f64 {
    111_320.0 * lat.to_radians().cos()
}
const LAT0: f64 = 39.9;
const LON0: f64 = 25.24;

fn map() -> MapTransform {
    let size = 10_000.0;
    MapTransform::from_samples(&[
        size,
        LAT0,
        LON0,
        LAT0,
        LON0 + size / m_lon(LAT0),
        LAT0 + size / M_LAT,
        LON0,
    ])
    .unwrap()
}

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, k: f64) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: V3) -> V3 {
    scale(a, 1.0 / dot(a, a).sqrt())
}

/// The game side, world x east, y north, z up: view axis and picture up
/// for a pitch, yaw (from north) and roll (top leaning right).
fn world_view(pitch: f64, yaw: f64, roll: f64) -> (V3, V3) {
    let (p, y, r) = (pitch.to_radians(), yaw.to_radians(), roll.to_radians());
    let dir = [p.cos() * y.sin(), p.cos() * y.cos(), p.sin()];
    // At the nadir the picture top points along yaw.
    let level_right = if p.cos() > 1e-9 {
        unit(cross(dir, [0.0, 0.0, 1.0]))
    } else {
        [y.cos(), -y.sin(), 0.0]
    };
    let level_up = cross(level_right, dir);
    (
        dir,
        add(scale(level_up, r.cos()), scale(level_right, r.sin())),
    )
}

/// Where a ray from `from` meets the plane z = `ground`; none if it does
/// not go down.
fn hit(from: V3, ray: V3, ground: f64) -> Option<V3> {
    (ray[2] < -1e-9).then(|| add(from, scale(ray, (ground - from[2]) / ray[2])))
}

/// The KLV side: the corner rays of the 16:9 picture as the mod casts them
/// (fnc_cameraStreamFrame) on flat ground, through `FrameMeta` and the ST
/// 0601 encoder, read back from tags 82 to 89 (upper left, upper right,
/// lower right, lower left).
fn klv_corners(
    sensor: V3,
    dir: V3,
    up: V3,
    tan_half_v: f64,
    ground: f64,
) -> Option<[(f64, f64); 4]> {
    let right = unit(cross(dir, up));
    let up = cross(right, dir);
    let half_w = tan_half_v * ASPECT;
    let corners: Vec<Option<V3>> = [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)]
        .iter()
        .map(|(sx, sy)| {
            let ray = add(
                add(dir, scale(right, sx * half_w)),
                scale(up, sy * tan_half_v),
            );
            hit(sensor, unit(ray), ground)
        })
        .collect();
    let all = corners.iter().all(|c| c.is_some());
    let meta = FrameMeta {
        utc_us: 1_766_000_000_000_000,
        sensor,
        platform_dir: [0.0, 1.0, 0.0],
        platform_up: [0.0, 0.0, 1.0],
        cam_dir: dir,
        cam_up: up,
        fov: tan_half_v,
        velocity: [0.0; 3],
        vision: 0,
        centre: hit(sensor, dir, ground),
        corners: all.then(|| {
            [
                corners[0].unwrap(),
                corners[1].unwrap(),
                corners[2].unwrap(),
                corners[3].unwrap(),
            ]
        }),
    };
    let packet = st0601::encode(&meta.to_uas(&map(), &Labels::default(), ASPECT));
    let items = klv_items(&packet);
    let read = |tag: u8, limit: f64| {
        items.iter().find(|(t, _)| *t == tag).map(|(_, v)| {
            i32::from_be_bytes(v[..4].try_into().unwrap()) as f64 * limit / i32::MAX as f64
        })
    };
    let mut out = [(0.0, 0.0); 4];
    for (i, corner) in out.iter_mut().enumerate() {
        let tag = 82 + 2 * i as u8;
        *corner = (read(tag, 90.0)?, read(tag + 1, 180.0)?);
    }
    Some(out)
}

/// (tag, value) items of an ST 0601 packet with one-byte tags and lengths.
fn klv_items(packet: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut pos = 16;
    let len_byte = packet[pos];
    pos += if len_byte < 128 {
        1
    } else {
        1 + (len_byte & 0x7F) as usize
    };
    let mut items = Vec::new();
    while pos < packet.len() {
        let (t, l) = (packet[pos], packet[pos + 1] as usize);
        items.push((t, packet[pos + 2..pos + 2 + l].to_vec()));
        pos += 2 + l;
    }
    items
}

