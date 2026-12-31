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

/// The MAVLink side. The camera sits at the GLOBAL_POSITION_INT position,
/// relative_alt above flat ground, oriented by the CAMERA_FOV_STATUS
/// quaternion: NED earth frame, the camera looking along its x axis, y to
/// the right of the picture, z down the picture. A corner ray is
/// x + tan(hfov/2) y + tan(vfov/2) z with the signs of that corner.
fn pinhole_corners(gpi: &Frame, fov: &Frame) -> Option<[(f64, f64); 4]> {
    let lat = gpi.i32(4) as f64 / 1e7;
    let lon = gpi.i32(8) as f64 / 1e7;
    let height = gpi.i32(16) as f64 / 1000.0;
    let q: Vec<f64> = (0..4).map(|i| fov.f32(28 + 4 * i) as f64).collect();
    let (w, x, y, z) = (q[0], q[1], q[2], q[3]);
    // Rotation from the camera frame to NED.
    let rot = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - w * z),
            2.0 * (x * z + w * y),
        ],
        [
            2.0 * (x * y + w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - w * x),
        ],
        [
            2.0 * (x * z - w * y),
            2.0 * (y * z + w * x),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    let th = (fov.f32(44) as f64 / 2.0).to_radians().tan();
    let tv = (fov.f32(48) as f64 / 2.0).to_radians().tan();
    let mut out = [(0.0, 0.0); 4];
    // Upper left, upper right, lower right, lower left: up is -z.
    for (i, (sx, sy)) in [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)]
        .iter()
        .enumerate()
    {
        let cam = [1.0, sx * th, -sy * tv];
        let ned: Vec<f64> = rot.iter().map(|row| dot(*row, cam)).collect();
        if ned[2] <= 1e-9 {
            return None;
        }
        let t = height / ned[2];
        out[i] = (lat + t * ned[0] / M_LAT, lon + t * ned[1] / m_lon(LAT0));
    }
    Some(out)
}

/// What fnc_cameraMavlink reports for a world view: pitch from the axis,
/// yaw from north (from the picture top at the nadir), roll of the top
/// against the level picture.
fn mavlink_view(dir: V3, up: V3) -> (f64, f64, f64) {
    let pitch = dir[2].clamp(-1.0, 1.0).asin().to_degrees();
    let level_right = cross(dir, [0.0, 0.0, 1.0]);
    if dot(level_right, level_right).sqrt() <= 0.01 {
        let yaw = up[0].atan2(up[1]).to_degrees().rem_euclid(360.0);
        return (pitch, yaw, 0.0);
    }
    let yaw = dir[0].atan2(dir[1]).to_degrees().rem_euclid(360.0);
    let level_right = unit(level_right);
    let level_up = cross(level_right, dir);
    (
        pitch,
        yaw,
        dot(up, level_right).atan2(dot(up, level_up)).to_degrees(),
    )
}

#[test]
fn pinhole_footprint_from_mavlink_matches_the_klv_corners() {
    // A UAV 239 m above flat ground at 965 m MSL.
    let sensor: V3 = [5000.0, 6000.0, 1204.0];
    let ground = 965.0;
    let at = map().apply(sensor[0], sensor[1]);
    // (pitch, yaw, roll, vfov) of the turret view.
    let cases = [
        (-90.0, 45.0, 0.0, 73.7),
        (-89.0, 45.0, 0.0, 28.1),
        (-60.0, 45.0, 0.0, 73.7),
        (-30.0, 45.0, 0.0, 28.1),
        (-45.0, 200.0, 10.0, 40.0),
        (-50.0, 300.0, -25.0, 60.0),
        // The top of the picture is sky: neither side has corners.
        (-30.0, 45.0, 0.0, 73.7),
    ];
    for (n, (pitch, yaw, roll, vfov)) in cases.iter().enumerate() {
        let tv = (vfov / 2.0f64).to_radians().tan();
        let (dir, up) = world_view(*pitch, *yaw, *roll);
        let klv = klv_corners(sensor, dir, up, tv, ground);

        let (p, y, r) = mavlink_view(dir, up);
        let hfov = 2.0 * (tv * ASPECT).atan().to_degrees();
        let block = format!(r#"["rtsp://h/t",{p:.6},{y:.6},{r:.6},{hfov:.6},{vfov},0,0,0,0]"#);
        let fields = format!(
            "{},[1024,576,15],[\"rtsp://h/d\",-5,45,0,73.7,45,0,0,0,0],{block}",
            base(
                at.lat_deg,
                at.lon_deg,
                sensor[2],
                sensor[2] - ground,
                45.0,
                0.0,
                [0.0, 0.0, 45.0]
            )
        );
        let frames = broadcast(239, &fields);
        let pinhole = pinhole_corners(one(&frames, 33, 1), one(&frames, 271, 101));

        match (klv, pinhole) {
            (Some(k), Some(m)) => {
                let worst = k
                    .iter()
                    .zip(m.iter())
                    .map(|(a, b)| ((a.0 - b.0) * M_LAT).hypot((a.1 - b.1) * m_lon(LAT0)))
                    .fold(0.0, f64::max);
                let reach = k
                    .iter()
                    .map(|c| ((c.0 - at.lat_deg) * M_LAT).hypot((c.1 - at.lon_deg) * m_lon(LAT0)))
                    .fold(0.0, f64::max);
                println!(
                    "case {n}: corners up to {reach:.0} m away, worst difference {worst:.3} m"
                );
                assert!(worst < 0.05 + reach * 1e-5, "case {n}: {worst} m");
            }
            (None, None) => println!("case {n}: no corners on either side"),
            (k, m) => panic!("case {n}: KLV {k:?}, MAVLink {m:?}"),
        }
    }
}

/// A whole broadcast, and the replies to the ground station's discovery
/// requests, with the callsign and the controlling player's name the mod
/// sends: no field may slice the text by byte and panic.
#[test]
fn non_ascii_callsign_builds_every_packet() {
    use super::identity::{stable_mavlink_identity, stable_system_id, uastool_uid};
    let views = r#",[1024,576,15],["rtsp://h/uas1_driver",-5,45,0,73.7,45,0,0,0,0],["rtsp://h/uas1_turret",-60,90,0,10.4,5.9,0,0,0,0]"#;
    for callsign in [
        "João | João [ON]",
        "Ação | João [ON]",
        "aÁguia-1 | João [ON]",
        "Дрон-7 | Пилот [ON]",
        "a🚁 | João [OFF]",
        "🚁🚁🚁🚁🚁🚁🚁🚁🚁🚁 Coração Valente Ñandú",
    ] {
        let fields = base(39.9, 25.24, 1204.0, 239.0, 45.0, 12.0, [0.0, 0.0, 45.0]).replacen(
            r#""Falcon""#,
            &format!("{callsign:?}"),
            1,
        );
        let payload = UasSystemPayload::from_arma(format!("[{fields}{views}]")).expect("payload");
        assert_eq!(payload.callsign, callsign);
        let result = std::panic::catch_unwind(|| {
            let identity = stable_mavlink_identity(&payload.callsign, &payload.entity_uuid);
            let system_id = stable_system_id(&identity);
            forget_system(system_id);
            record_system(system_id, &identity, &payload);
            let system = latest_system(system_id).unwrap();
            let _ = uastool_uid(&identity);
            let packets = system_packets(system_id, &identity, &payload, &system);
            let frames: Vec<Frame> = packets.iter().map(|p| decode(p)).collect();
            let mut replies = Vec::new();
            for request in [148u32, 242, 259, 269, 270, 265, 271, 158, 280] {
                let mut msg = Vec::new();
                for param in [request as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0] {
                    msg.extend_from_slice(&param.to_le_bytes());
                }
                msg.extend_from_slice(&512u16.to_le_bytes());
                msg.extend_from_slice(&[system_id, 0, 0]);
                let packet = super::crc::build_v2_packet(255, 190, 76, &msg, 152);
                replies.extend(super::callbacks::mavlink_response_packets(&packet));
            }
            forget_system(system_id);
            (frames.len(), replies.len())
        });
        let (frames, _) = result.unwrap_or_else(|_| panic!("panicked on callsign {callsign:?}"));
        assert!(frames > 10, "{callsign:?}");
    }
}
