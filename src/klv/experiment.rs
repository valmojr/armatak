//! KLV transport experiment: a synthetic UAV video with consistent ST 0601
//! metadata, muxed as MPEG-TS with synchronous KLV and sent live.
//!
//! The picture is 1024x576 at 15 fps, a scrolling ground pattern with the
//! UTC clock and the frame counter drawn on it. The simulated aircraft
//! circles a target point at a fixed radius and height. Its camera stares
//! at the target, so the frame centre is the target. The geometry uses a
//! flat local tangent plane centred on the target, which is accurate to
//! centimetres over the orbit's extent.
//!
//! Frames go through an external ffmpeg (libx264, no B-frames, FLV on
//! stdout so every access unit arrives framed and with its frame index).
//! Each access unit is muxed with the ST 0601 packet of the instant the
//! frame was drawn, with the same PTS, and the TS is sent in datagrams of
//! six TS packets to every configured output at once.
//!
//! Run (see `docs/development/uas-observation.md`, KLV section):
//! `cargo test --lib klv::experiment::tests::klv_experiment -- --ignored --nocapture`
//! with `ARMATAK_KLV_*` variables set.

use super::flv::FlvReader;
use super::mpegts::{datagrams, TsFrame, TsMuxer};
use super::srt::SrtCaller;
use super::st0601::{self, LatLon, UasMetadata};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WIDTH: usize = 1024;
const HEIGHT: usize = 576;
const FPS: u64 = 15;
/// PTS lead over the program clock, in 90 kHz ticks (100 ms).
const PTS_DELAY_90K: u64 = 9_000;
/// Offset added to both clocks so they never start at zero (1 s).
const CLOCK_BASE_90K: u64 = 90_000;

// ---------------------------------------------------------------------------
// Orbit geometry
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct Orbit {
    pub target_lat_deg: f64,
    pub target_lon_deg: f64,
    /// Ground height at the target, metres MSL.
    pub ground_msl_m: f64,
    pub radius_m: f64,
    /// Height above the target's ground.
    pub height_agl_m: f64,
    pub speed_mps: f64,
    pub hfov_deg: f64,
}

impl Default for Orbit {
    fn default() -> Self {
        Self {
            target_lat_deg: 39.9,
            target_lon_deg: 25.1,
            ground_msl_m: 100.0,
            radius_m: 600.0,
            height_agl_m: 300.0,
            speed_mps: 30.0,
            hfov_deg: 30.0,
        }
    }
}

type V3 = [f64; 3];
type M3 = [[f64; 3]; 3];

fn mul(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

fn apply(m: &M3, v: V3) -> V3 {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn transpose(m: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for (i, row) in m.iter().enumerate() {
        for (j, v) in row.iter().enumerate() {
            r[j][i] = *v;
        }
    }
    r
}

fn rz(a: f64) -> M3 {
    let (s, c) = a.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

/// Rotation about y; a positive angle raises the x axis (NED, z down).
fn ry(a: f64) -> M3 {
    let (s, c) = a.sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

fn rx(a: f64) -> M3 {
    let (s, c) = a.sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}

/// Metres per degree of latitude and longitude on WGS84 at `lat_deg`.
fn metres_per_degree(lat_deg: f64) -> (f64, f64) {
    let p = lat_deg.to_radians();
    let lat = 111_132.92 - 559.82 * (2.0 * p).cos() + 1.175 * (4.0 * p).cos()
        - 0.0023 * (6.0 * p).cos();
    let lon = 111_412.84 * p.cos() - 93.5 * (3.0 * p).cos() + 0.118 * (5.0 * p).cos();
    (lat, lon)
}

/// The aircraft and camera state at one instant.
#[derive(Clone, Debug)]
pub(crate) struct Sample {
    pub meta: UasMetadata,
    /// Camera axes in NED: line of sight, image right, image down.
    pub axes: [V3; 3],
    /// Aircraft position relative to the target, NED metres.
    pub position_ned: V3,
}

impl Orbit {
    pub(crate) fn vfov_deg(&self) -> f64 {
        let h = (self.hfov_deg / 2.0).to_radians();
        2.0 * (h.tan() * HEIGHT as f64 / WIDTH as f64).atan().to_degrees()
    }

    fn to_latlon(&self, north: f64, east: f64) -> LatLon {
        let (m_lat, m_lon) = metres_per_degree(self.target_lat_deg);
        LatLon {
            lat_deg: self.target_lat_deg + north / m_lat,
            lon_deg: self.target_lon_deg + east / m_lon,
        }
    }

    /// State `t` seconds into the orbit. The orbit is flown clockwise seen
    /// from above (north towards east), so the target is on the right.
    pub(crate) fn sample(&self, t: f64) -> Sample {
        let theta = self.speed_mps / self.radius_m * t;
        let d = [
            self.radius_m * theta.cos(),
            self.radius_m * theta.sin(),
            -self.height_agl_m,
        ];
        let heading = (theta + std::f64::consts::FRAC_PI_2).rem_euclid(std::f64::consts::TAU);
        let roll = (self.speed_mps.powi(2) / (9.80665 * self.radius_m)).atan();
        let pitch = 0.0f64;
        let r_p = mul(&mul(&rz(heading), &ry(pitch)), &rx(roll));

        let los_ned = {
            let v = [-d[0], -d[1], -d[2]];
            let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            [v[0] / n, v[1] / n, v[2] / n]
        };
        let los_body = apply(&transpose(&r_p), los_ned);
        let rel_az = los_body[1].atan2(los_body[0]);
        let rel_el = (-los_body[2]).atan2(los_body[0].hypot(los_body[1]));
        let m0 = mul(&mul(&r_p, &rz(rel_az)), &ry(rel_el));
        // Sensor roll that keeps the image's right axis horizontal and its
        // down axis pointing down.
        let mut rel_roll = (-m0[2][1]).atan2(m0[2][2]);
        let m = mul(&m0, &rx(rel_roll));
        if apply(&m, [0.0, 0.0, 1.0])[2] < 0.0 {
            rel_roll += std::f64::consts::PI;
        }
        let m = mul(&m0, &rx(rel_roll));
        let axes = [
            apply(&m, [1.0, 0.0, 0.0]),
            apply(&m, [0.0, 1.0, 0.0]),
            apply(&m, [0.0, 0.0, 1.0]),
        ];

        let th = (self.hfov_deg / 2.0).to_radians().tan();
        let tv = (self.vfov_deg() / 2.0).to_radians().tan();
        // Upper left, upper right, lower right, lower left.
        let signs = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
        let corners = signs.map(|(sx, sy)| {
            let dir: V3 =
                std::array::from_fn(|i| axes[0][i] + sx * th * axes[1][i] + sy * tv * axes[2][i]);
            let k = -d[2] / dir[2];
            self.to_latlon(d[0] + k * dir[0], d[1] + k * dir[1])
        });

        let slant = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let meta = UasMetadata {
            timestamp_us: 0,
            mission_id: Some("KLV EXPERIMENT".into()),
            platform_tail_number: None,
            platform_heading_deg: Some(heading.to_degrees()),
            platform_pitch_deg: Some(pitch.to_degrees()),
            platform_roll_deg: Some(roll.to_degrees()),
            platform_designation: Some("SIMULATED UAV".into()),
            image_source_sensor: Some("EO".into()),
            sensor_position: Some(self.to_latlon(d[0], d[1])),
            sensor_alt_msl_m: Some(self.ground_msl_m + self.height_agl_m),
            sensor_hfov_deg: Some(self.hfov_deg),
            sensor_vfov_deg: Some(self.vfov_deg()),
            sensor_rel_azimuth_deg: Some(rel_az.to_degrees().rem_euclid(360.0)),
            sensor_rel_elevation_deg: Some(rel_el.to_degrees()),
            sensor_rel_roll_deg: Some(rel_roll.to_degrees().rem_euclid(360.0)),
            slant_range_m: Some(slant),
            target_width_m: Some(2.0 * slant * th),
            frame_center: Some(LatLon {
                lat_deg: self.target_lat_deg,
                lon_deg: self.target_lon_deg,
            }),
            frame_center_elevation_msl_m: Some(self.ground_msl_m),
            corners: Some(corners),
            platform_ground_speed_mps: Some(self.speed_mps),
            platform_call_sign: Some("SIM1".into()),
        };
        Sample {
            meta,
            axes,
            position_ned: d,
        }
    }
}

// ---------------------------------------------------------------------------
// Synthetic picture
// ---------------------------------------------------------------------------

fn glyph(c: char) -> [u8; 7] {
    match c {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        _ => [0; 7],
    }
}

fn draw_text(y_plane: &mut [u8], text: &str, x0: usize, y0: usize, scale: usize) {
    let w = text.chars().count() * 6 * scale + 2 * scale;
    let h = 9 * scale;
    for y in y0..(y0 + h).min(HEIGHT) {
        for x in x0..(x0 + w).min(WIDTH) {
            y_plane[y * WIDTH + x] = 16;
        }
    }
    for (i, c) in text.chars().enumerate() {
        let rows = glyph(c);
        for (r, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (0x10 >> col) != 0 {
                    let px = x0 + scale + (i * 6 + col) * scale;
                    let py = y0 + scale + r * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            if py + dy < HEIGHT && px + dx < WIDTH {
                                y_plane[(py + dy) * WIDTH + px + dx] = 235;
                            }
                        }
                    }
                }
            }
        }
    }
}

fn utc_clock(utc_us: u64) -> String {
    let secs = utc_us / 1_000_000;
    let ms = (utc_us / 1000) % 1000;
    let day = secs % 86_400;
    format!("{:02}:{:02}:{:02}.{:03}", day / 3600, (day / 60) % 60, day % 60, ms)
}

/// One yuv420p frame: a ground pattern that turns with the orbit, a centre
/// mark, the UTC clock and the frame counter.
fn draw_frame(n: u64, utc_us: u64, heading_deg: f64) -> Vec<u8> {
    let mut frame = vec![128u8; WIDTH * HEIGHT * 3 / 2];
    let (y_plane, _) = frame.split_at_mut(WIDTH * HEIGHT);
    let (s, c) = heading_deg.to_radians().sin_cos();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let fx = x as f64 - WIDTH as f64 / 2.0;
            let fy = y as f64 - HEIGHT as f64 / 2.0;
            let u = (fx * c - fy * s) / 64.0;
            let v = (fx * s + fy * c) / 64.0;
            let checker = (u.floor() as i64 + v.floor() as i64).rem_euclid(2);
            y_plane[y * WIDTH + x] = if checker == 0 { 70 } else { 110 };
        }
    }
    for i in 0..40 {
        for t in 0..3 {
            let (cx, cy) = (WIDTH / 2, HEIGHT / 2);
            y_plane[(cy - 1 + t) * WIDTH + cx - 20 + i] = 235;
            y_plane[(cy - 20 + i) * WIDTH + cx - 1 + t] = 235;
        }
    }
    draw_text(y_plane, &utc_clock(utc_us), 24, 24, 6);
    draw_text(y_plane, &format!("#{n:06}"), 24, 24 + 66, 6);
    frame
}

// ---------------------------------------------------------------------------
// The experiment run
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(crate) struct Outputs {
    /// SRT listener and stream id, e.g. MediaMTX and `publish:klvtest`.
    pub srt: Option<(SocketAddr, String)>,
    /// MPEG-TS over UDP to a server (a MediaMTX `udp+mpegts` source).
    pub udp_server: Option<SocketAddr>,
    /// MPEG-TS over UDP straight to an end-user device.
    pub eud: Option<SocketAddr>,
    /// A copy of the TS on disk.
    pub record: Option<PathBuf>,
    /// One CSV line of expected values per frame.
    pub expect_csv: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub(crate) struct RunReport {
    pub frames: u64,
    pub keyframes: u64,
    pub datagrams: u64,
    pub max_datagram: usize,
    pub late_frames: u64,
    pub max_encode_ms: f64,
    pub srt_sent: u64,
    pub srt_retransmitted: u64,
}

struct Captured {
    at: Instant,
    utc_us: u64,
    meta: UasMetadata,
}

fn ffmpeg_program() -> String {
    std::env::var("ARMATAK_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_string())
}

pub(crate) fn run(orbit: &Orbit, seconds: f64, outputs: &Outputs) -> io::Result<RunReport> {
    let mut child = Command::new(ffmpeg_program())
        .args([
            "-hide_banner", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p",
            "-video_size", "1024x576", "-framerate", "15", "-i", "pipe:0", "-an", "-c:v",
            "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-pix_fmt", "yuv420p",
            "-bf", "0", "-g", "30", "-flush_packets", "1", "-f", "flv", "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");

    let captured: Arc<Mutex<HashMap<u64, Captured>>> = Arc::default();
    let start = Instant::now();
    let total = (seconds * FPS as f64).round() as u64;
    let writer = {
        let captured = captured.clone();
        let orbit = orbit.clone();
        std::thread::spawn(move || -> io::Result<()> {
            for n in 0..total {
                let due = start + Duration::from_micros(n * 1_000_000 / FPS);
                if let Some(wait) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
                let at = Instant::now();
                let utc_us = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_micros() as u64)
                    .unwrap_or(0);
                let sample = orbit.sample(at.duration_since(start).as_secs_f64());
                let mut meta = sample.meta;
                meta.timestamp_us = utc_us;
                let frame = draw_frame(n, utc_us, meta.platform_heading_deg.unwrap_or(0.0));
                captured.lock().unwrap().insert(n, Captured { at, utc_us, meta });
                stdin.write_all(&frame)?;
            }
            Ok(())
        })
    };

    let mut srt = match &outputs.srt {
        Some((addr, sid)) => Some(SrtCaller::connect(*addr, sid, 120, Duration::from_secs(5))?),
        None => None,
    };
    let udp = UdpSocket::bind("0.0.0.0:0")?;
    let mut record = outputs.record.as_ref().map(File::create).transpose()?;
    let mut expect = outputs.expect_csv.as_ref().map(File::create).transpose()?;
    if let Some(f) = expect.as_mut() {
        writeln!(f, "{}", CSV_HEADER)?;
    }

    let mut reader = BufReader::new(stdout);
    let mut flv = FlvReader::default();
    let mut muxer = TsMuxer::new();
    let mut report = RunReport::default();
    let mut ts = Vec::with_capacity(64 * 1024);
    while let Some(frame) = flv.next_frame(&mut reader)? {
        let n = (u64::from(frame.timestamp_ms) * FPS + 500) / 1000;
        let Some(cap) = captured.lock().unwrap().remove(&n) else {
            continue;
        };
        let now = Instant::now();
        report.max_encode_ms = report
            .max_encode_ms
            .max(now.duration_since(cap.at).as_secs_f64() * 1000.0);
        let pts = CLOCK_BASE_90K
            + (cap.at.duration_since(start).as_micros() as u64 * 9 / 100)
            + PTS_DELAY_90K;
        let pcr = CLOCK_BASE_90K * 300 + now.duration_since(start).as_micros() as u64 * 27;
        if pcr / 300 > pts {
            report.late_frames += 1;
        }
        let klv = st0601::encode(&cap.meta);
        ts.clear();
        muxer.mux(
            &TsFrame {
                access_unit: &frame.annex_b,
                keyframe: frame.keyframe,
                pts_90k: pts,
                pcr_27m: pcr,
                klv: Some(&klv),
            },
            &mut ts,
        );
        for d in datagrams(&ts) {
            if let Some(s) = srt.as_mut() {
                s.send(d)?;
            }
            if let Some(a) = outputs.udp_server {
                udp.send_to(d, a)?;
            }
            if let Some(a) = outputs.eud {
                udp.send_to(d, a)?;
            }
            if let Some(f) = record.as_mut() {
                f.write_all(d)?;
            }
            report.datagrams += 1;
            report.max_datagram = report.max_datagram.max(d.len());
        }
        if let Some(f) = expect.as_mut() {
            writeln!(f, "{}", csv_line(n, pts, cap.utc_us, &cap.meta))?;
        }
        report.frames += 1;
        report.keyframes += u64::from(frame.keyframe);
    }
    writer.join().expect("writer thread")?;
    let _ = child.wait();
    if let Some(s) = srt {
        let stats = s.stats();
        report.srt_sent = stats.sent;
        report.srt_retransmitted = stats.retransmitted;
        s.close();
    }
    Ok(report)
}

pub(crate) const CSV_HEADER: &str = "frame,pts,timestamp_us,heading,pitch,roll,sensor_lat,sensor_lon,sensor_alt,hfov,vfov,rel_az,rel_el,rel_roll,slant,width,fc_lat,fc_lon,fc_elev,c1_lat,c1_lon,c2_lat,c2_lon,c3_lat,c3_lon,c4_lat,c4_lon,speed";

pub(crate) fn csv_line(n: u64, pts: u64, utc_us: u64, m: &UasMetadata) -> String {
    let o = |v: Option<f64>| v.map(|v| format!("{v:.9}")).unwrap_or_default();
    let s = m.sensor_position.unwrap();
    let c = m.frame_center.unwrap();
    let k = m.corners.unwrap();
    let mut parts = vec![
        n.to_string(),
        pts.to_string(),
        utc_us.to_string(),
        o(m.platform_heading_deg),
        o(m.platform_pitch_deg),
        o(m.platform_roll_deg),
        format!("{:.9}", s.lat_deg),
        format!("{:.9}", s.lon_deg),
        o(m.sensor_alt_msl_m),
        o(m.sensor_hfov_deg),
        o(m.sensor_vfov_deg),
        o(m.sensor_rel_azimuth_deg),
        o(m.sensor_rel_elevation_deg),
        o(m.sensor_rel_roll_deg),
        o(m.slant_range_m),
        o(m.target_width_m),
        format!("{:.9}", c.lat_deg),
        format!("{:.9}", c.lon_deg),
        o(m.frame_center_elevation_msl_m),
    ];
    for p in k {
        parts.push(format!("{:.9}", p.lat_deg));
        parts.push(format!("{:.9}", p.lon_deg));
    }
    parts.push(o(m.platform_ground_speed_mps));
    parts.join(",")
}

fn resolve(var: &str) -> Option<SocketAddr> {
    let v = std::env::var(var).ok().filter(|v| !v.trim().is_empty())?;
    Some(
        v.to_socket_addrs()
            .unwrap_or_else(|e| panic!("{var}={v}: {e}"))
            .next()
            .unwrap_or_else(|| panic!("{var}={v}: no address")),
    )
}

fn env_f64(var: &str) -> Option<f64> {
    std::env::var(var).ok().map(|v| v.trim().parse().unwrap_or_else(|_| panic!("{var}")))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn dot(a: V3, b: V3) -> f64 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    #[test]
    fn orbit_geometry_is_consistent() {
        let orbit = Orbit::default();
        for t in [0.0, 7.3, 31.0, 95.5] {
            let s = orbit.sample(t);
            let d = s.position_ned;
            // The line of sight hits the target (the frame centre).
            let k = -d[2] / s.axes[0][2];
            assert!((d[0] + k * s.axes[0][0]).abs() < 1e-6);
            assert!((d[1] + k * s.axes[0][1]).abs() < 1e-6);
            // The image's right axis is level; its down axis points down.
            assert!(s.axes[1][2].abs() < 1e-9);
            assert!(s.axes[2][2] > 0.0);
            assert!(dot(s.axes[0], s.axes[1]).abs() < 1e-9);
            // The target is on the right: relative azimuth near 90 degrees.
            let az = s.meta.sensor_rel_azimuth_deg.unwrap();
            assert!((az - 90.0).abs() < 10.0, "rel az {az}");
            assert!(s.meta.sensor_rel_elevation_deg.unwrap() < 0.0);
            // Reconstructing the line of sight from the encoded angles and the
            // attitude gives the same vector.
            let m = &s.meta;
            let r_p = mul(
                &mul(&rz(m.platform_heading_deg.unwrap().to_radians()), &ry(0.0)),
                &rx(m.platform_roll_deg.unwrap().to_radians()),
            );
            let cam = mul(
                &mul(&mul(&r_p, &rz(az.to_radians())), &ry(m.sensor_rel_elevation_deg.unwrap().to_radians())),
                &rx(m.sensor_rel_roll_deg.unwrap().to_radians()),
            );
            for (i, axis) in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].iter().enumerate() {
                let v = apply(&cam, *axis);
                assert!(dot(v, s.axes[i]) > 1.0 - 1e-9);
            }
            // Corners: upper ones are farther than the lower ones, and the
            // frame centre lies inside the quadrilateral's bounding box.
            let c = m.corners.unwrap();
            let fc = m.frame_center.unwrap();
            let sp = m.sensor_position.unwrap();
            let dist = |p: LatLon| (p.lat_deg - sp.lat_deg).hypot(p.lon_deg - sp.lon_deg);
            assert!(dist(c[0]) > dist(c[3]) && dist(c[1]) > dist(c[2]));
            let lats = c.map(|p| p.lat_deg);
            let lons = c.map(|p| p.lon_deg);
            assert!(lats.iter().cloned().fold(f64::MAX, f64::min) < fc.lat_deg);
            assert!(lats.iter().cloned().fold(f64::MIN, f64::max) > fc.lat_deg);
            assert!(lons.iter().cloned().fold(f64::MAX, f64::min) < fc.lon_deg);
            assert!(lons.iter().cloned().fold(f64::MIN, f64::max) > fc.lon_deg);
        }
        let s = orbit.sample(0.0);
        assert!((s.meta.slant_range_m.unwrap() - 600f64.hypot(300.0)).abs() < 1e-6);
        assert!((orbit.vfov_deg() - 17.14).abs() < 0.01);
    }

    #[test]
    fn flv_reader_builds_annex_b() {
        let mut flv = b"FLV\x01\x01\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        let tag = |kind: u8, ts: u32, data: &[u8], flv: &mut Vec<u8>| {
            flv.push(kind);
            flv.extend_from_slice(&(data.len() as u32).to_be_bytes()[1..]);
            flv.extend_from_slice(&ts.to_be_bytes()[1..]);
            flv.push((ts >> 24) as u8);
            flv.extend_from_slice(&[0, 0, 0]);
            flv.extend_from_slice(data);
            flv.extend_from_slice(&(data.len() as u32 + 11).to_be_bytes());
        };
        tag(18, 0, b"meta", &mut flv);
        let config = [0x17, 0, 0, 0, 0, 1, 0x64, 0, 0x1F, 0xFF, 0xE1, 0, 2, 0x67, 0xAA, 1, 0, 2, 0x68, 0xBB];
        tag(9, 0, &config, &mut flv);
        let key = [0x17, 1, 0, 0, 0, 0, 0, 0, 3, 0x65, 1, 2];
        tag(9, 0, &key, &mut flv);
        let inter = [0x27, 1, 0, 0, 0, 0, 0, 0, 2, 0x41, 9];
        tag(9, 67, &inter, &mut flv);
        let mut r = &flv[..];
        let mut reader = FlvReader::default();
        let f = reader.next_frame(&mut r).unwrap().unwrap();
        assert!(f.keyframe);
        assert_eq!(
            f.annex_b,
            [0, 0, 0, 1, 9, 0xF0, 0, 0, 0, 1, 0x67, 0xAA, 0, 0, 0, 1, 0x68, 0xBB, 0, 0, 0, 1, 0x65, 1, 2]
        );
        let f = reader.next_frame(&mut r).unwrap().unwrap();
        assert!(!f.keyframe);
        assert_eq!(f.timestamp_ms, 67);
        assert_eq!(f.annex_b, [0, 0, 0, 1, 9, 0xF0, 0, 0, 0, 1, 0x41, 9]);
        assert!(reader.next_frame(&mut r).unwrap().is_none());
    }

    #[test]
    fn clock_text_format() {
        assert_eq!(utc_clock(3_723_456_789), "01:02:03.456");
        let frame = draw_frame(12, 3_723_456_789, 45.0);
        assert_eq!(frame.len(), WIDTH * HEIGHT * 3 / 2);
    }

    fn orbit_from_env() -> Orbit {
        let mut orbit = Orbit::default();
        if let Ok(t) = std::env::var("ARMATAK_KLV_TARGET") {
            let v: Vec<f64> = t
                .split(',')
                .map(|p| p.trim().parse().expect("ARMATAK_KLV_TARGET=lat,lon,ground_msl"))
                .collect();
            assert_eq!(v.len(), 3, "ARMATAK_KLV_TARGET=lat,lon,ground_msl");
            orbit.target_lat_deg = v[0];
            orbit.target_lon_deg = v[1];
            orbit.ground_msl_m = v[2];
        }
        if let Some(v) = env_f64("ARMATAK_KLV_RADIUS") {
            orbit.radius_m = v;
        }
        if let Some(v) = env_f64("ARMATAK_KLV_HEIGHT") {
            orbit.height_agl_m = v;
        }
        orbit
    }

    /// The experiment tool. Outputs, all optional and all fed at once:
    /// - `ARMATAK_KLV_SRT=host:port` with `ARMATAK_KLV_PATH=<path>`: SRT publish
    ///   with stream id `publish:<path>` (MediaMTX's SRT listener);
    /// - `ARMATAK_KLV_UDP=host:port`: MPEG-TS over UDP to a server;
    /// - `ARMATAK_KLV_EUD=ip:port`: MPEG-TS over UDP straight to a device;
    /// - `ARMATAK_KLV_RECORD=file.ts`, `ARMATAK_KLV_EXPECT=file.csv`.
    ///
    /// Geometry: `ARMATAK_KLV_TARGET=lat,lon,ground_msl`, `ARMATAK_KLV_RADIUS`,
    /// `ARMATAK_KLV_HEIGHT`; duration `ARMATAK_KLV_SECONDS` (default 60).
    #[test]
    #[ignore]
    fn klv_experiment() {
        let srt = resolve("ARMATAK_KLV_SRT").map(|a| {
            let path = std::env::var("ARMATAK_KLV_PATH").unwrap_or_else(|_| "klvtest".into());
            (a, format!("publish:{path}"))
        });
        let outputs = Outputs {
            srt,
            udp_server: resolve("ARMATAK_KLV_UDP"),
            eud: resolve("ARMATAK_KLV_EUD"),
            record: std::env::var("ARMATAK_KLV_RECORD").ok().map(PathBuf::from),
            expect_csv: std::env::var("ARMATAK_KLV_EXPECT").ok().map(PathBuf::from),
        };
        let seconds = env_f64("ARMATAK_KLV_SECONDS").unwrap_or(60.0);
        let orbit = orbit_from_env();
        println!("orbit {orbit:?}, {seconds} s, outputs {outputs:?}");
        let report = run(&orbit, seconds, &outputs).expect("experiment run");
        println!("{report:?}");
        assert!(report.frames > 0);
        assert!(report.max_datagram <= 1128);
    }

    // -----------------------------------------------------------------------
    // Round trip through a MediaMTX of our own
    // -----------------------------------------------------------------------

    #[derive(Default, Debug)]
    pub(crate) struct Demuxed {
        pub(crate) klv_stream_type: Option<u8>,
        pub(crate) klva_descriptor: bool,
        pub(crate) video_pts: Vec<u64>,
        pub(crate) klv: Vec<(u64, Vec<u8>)>,
    }

    fn pes_pts(pes: &[u8]) -> Option<u64> {
        if pes.len() < 14 || pes[7] & 0x80 == 0 {
            return None;
        }
        let b = &pes[9..14];
        Some(
            ((u64::from(b[0]) >> 1) & 0x07) << 30
                | u64::from(b[1]) << 22
                | (u64::from(b[2]) >> 1) << 15
                | u64::from(b[3]) << 7
                | u64::from(b[4]) >> 1,
        )
    }

    /// A small TS demuxer: PAT, PMT, H.264 PTS and synchronous KLV units.
    pub(crate) fn demux(ts: &[u8]) -> Demuxed {
        let mut out = Demuxed::default();
        let mut pmt_pid = None;
        let mut video_pid = None;
        let mut klv_pid = None;
        let mut buffers: HashMap<u16, Vec<u8>> = HashMap::new();
        let finish = |pid: u16, pes: Vec<u8>, out: &mut Demuxed, video: Option<u16>, klv: Option<u16>| {
            let Some(pts) = pes_pts(&pes) else { return };
            if Some(pid) == video {
                out.video_pts.push(pts);
            } else if Some(pid) == klv {
                let body = &pes[9 + pes[8] as usize..];
                let mut p = body;
                let mut unit = Vec::new();
                while p.len() >= 5 {
                    let len = u16::from_be_bytes([p[3], p[4]]) as usize;
                    unit.extend_from_slice(&p[5..5 + len.min(p.len() - 5)]);
                    p = &p[(5 + len).min(p.len())..];
                }
                out.klv.push((pts, unit));
            }
        };
        for pkt in ts.chunks_exact(188) {
            if pkt[0] != 0x47 {
                continue;
            }
            let pid = (u16::from(pkt[1] & 0x1F) << 8) | u16::from(pkt[2]);
            let pusi = pkt[1] & 0x40 != 0;
            let payload = match (pkt[3] >> 4) & 3 {
                1 => &pkt[4..],
                3 => &pkt[(5 + pkt[4] as usize).min(188)..],
                _ => continue,
            };
            if pid == 0 && pusi {
                let s = &payload[1 + payload[0] as usize..];
                pmt_pid = Some((u16::from(s[10] & 0x1F) << 8) | u16::from(s[11]));
                continue;
            }
            if Some(pid) == pmt_pid && pusi {
                let s = &payload[1 + payload[0] as usize..];
                let len = ((usize::from(s[1] & 0x0F)) << 8 | usize::from(s[2])) + 3;
                let pil = ((usize::from(s[10] & 0x0F)) << 8) | usize::from(s[11]);
                let mut p = 12 + pil;
                while p + 5 <= len - 4 {
                    let st = s[p];
                    let epid = (u16::from(s[p + 1] & 0x1F) << 8) | u16::from(s[p + 2]);
                    let il = ((usize::from(s[p + 3] & 0x0F)) << 8) | usize::from(s[p + 4]);
                    let info = &s[p + 5..p + 5 + il];
                    match st {
                        0x1B => video_pid = Some(epid),
                        0x15 => {
                            klv_pid = Some(epid);
                            out.klv_stream_type = Some(st);
                            out.klva_descriptor = info.windows(4).any(|w| w == b"KLVA");
                        }
                        _ => {}
                    }
                    p += 5 + il;
                }
                continue;
            }
            if Some(pid) == video_pid || Some(pid) == klv_pid {
                if pusi {
                    if let Some(prev) = buffers.remove(&pid) {
                        finish(pid, prev, &mut out, video_pid, klv_pid);
                    }
                    buffers.insert(pid, payload.to_vec());
                } else if let Some(b) = buffers.get_mut(&pid) {
                    b.extend_from_slice(payload);
                }
            }
        }
        for (pid, b) in buffers {
            finish(pid, b, &mut out, video_pid, klv_pid);
        }
        out
    }

    fn free_tcp_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn free_udp_port() -> u16 {
        UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn rtsp_describe(port: u16, path: &str) -> String {
        use std::net::TcpStream;
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(
            s,
            "DESCRIBE rtsp://127.0.0.1:{port}/{path} RTSP/1.0\r\nCSeq: 1\r\nAccept: application/sdp\r\n\r\n"
        )
        .unwrap();
        let mut buf = vec![0u8; 8192];
        let mut text = String::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    text.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if text.contains("a=control") && text.matches("m=").count() >= 2 {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        text
    }

    /// Publishes the experiment over SRT to a MediaMTX started here on free
    /// ports, reads the path back over SRT with ffmpeg as raw bytes, and
    /// over RTSP with a DESCRIBE. Needs `ARMATAK_TEST_MEDIAMTX` (the
    /// executable) and ffmpeg. `ARMATAK_KLV_OUT` keeps the files.
    #[test]
    #[ignore]
    fn klv_roundtrip_own_mediamtx() {
        let exe = std::env::var("ARMATAK_TEST_MEDIAMTX").expect("ARMATAK_TEST_MEDIAMTX");
        let dir = std::env::var("ARMATAK_KLV_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join(format!("armatak-klv-{}", std::process::id())));
        std::fs::create_dir_all(&dir).unwrap();
        let rtsp = free_tcp_port();
        let srt = free_udp_port();
        let yml = dir.join("mediamtx-klv.yml");
        std::fs::write(
            &yml,
            format!(
                "logLevel: warn\nreadTimeout: 5s\nrtspTransports: [tcp]\nrtspAddress: 127.0.0.1:{rtsp}\nrtmp: false\nhls: false\nwebrtc: false\nmoq: false\nsrt: true\nsrtAddress: 127.0.0.1:{srt}\napi: false\npaths:\n  all_others:\n"
            ),
        )
        .unwrap();
        let mut server = Command::new(&exe)
            .arg(&yml)
            .current_dir(&dir)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("mediamtx");
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::net::TcpStream::connect(("127.0.0.1", rtsp)).is_err() {
            assert!(Instant::now() < deadline, "mediamtx did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("own MediaMTX: rtsp 127.0.0.1:{rtsp}, srt 127.0.0.1:{srt}, dir {}", dir.display());

        let sent_ts = dir.join("sent.ts");
        let back_ts = dir.join("srt-readback.ts");
        let outputs = Outputs {
            srt: Some((format!("127.0.0.1:{srt}").parse().unwrap(), "publish:klvtest".into())),
            record: Some(sent_ts.clone()),
            expect_csv: Some(dir.join("expected.csv")),
            ..Default::default()
        };
        let orbit = Orbit::default();
        let publisher = std::thread::spawn(move || run(&orbit, 10.0, &outputs));

        std::thread::sleep(Duration::from_secs(2));
        let url = format!("srt://127.0.0.1:{srt}?streamid=read:klvtest&mode=caller&latency=120000");
        let mut reader = Command::new(ffmpeg_program())
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "data", "-i", &url, "-map", "0", "-c", "copy", "-f", "data"])
            .arg(&back_ts)
            .stdin(Stdio::null())
            .spawn()
            .expect("ffmpeg reader");
        std::thread::sleep(Duration::from_secs(2));
        let sdp = rtsp_describe(rtsp, "klvtest");
        let report = publisher.join().unwrap().expect("publisher");
        std::thread::sleep(Duration::from_millis(500));
        let _ = reader.kill();
        let _ = reader.wait();
        let _ = server.kill();
        let _ = server.wait();

        println!("publisher: {report:?}");
        let sdp_media: Vec<&str> = sdp.lines().filter(|l| l.starts_with("m=") || l.starts_with("a=rtpmap")).collect();
        println!("RTSP DESCRIBE media: {sdp_media:?}");
        assert!(sdp.to_ascii_lowercase().contains("smpte336m"), "RTSP offers the KLV track");

        let sent = demux(&std::fs::read(&sent_ts).unwrap());
        let back = demux(&std::fs::read(&back_ts).unwrap());
        println!(
            "sent: {} video, {} KLV; read back over SRT: {} video, {} KLV, stream_type {:?}, KLVA {}",
            sent.video_pts.len(),
            sent.klv.len(),
            back.video_pts.len(),
            back.klv.len(),
            back.klv_stream_type.map(|t| format!("0x{t:02X}")),
            back.klva_descriptor
        );
        assert_eq!(sent.video_pts.len(), sent.klv.len());
        assert!(sent.klv.iter().zip(&sent.video_pts).all(|((p, _), v)| p == v));
        assert_eq!(back.klv_stream_type, Some(0x15));
        assert!(back.klva_descriptor);
        assert!(back.klv.len() >= 60, "at least 4 s of KLV came back");
        // Every unit read back is byte-identical to one sent, in order.
        let first = sent
            .klv
            .iter()
            .position(|(_, k)| *k == back.klv[0].1)
            .expect("first unit read back was sent");
        for (i, (_, k)) in back.klv.iter().enumerate() {
            assert_eq!(*k, sent.klv[first + i].1, "unit {i} identical");
        }
        // Each KLV unit shares its PTS with a video frame. The reader's video
        // starts at the first keyframe and its last frame may be cut when the
        // reader stops, so only units inside the video's PTS range count.
        let video: std::collections::HashSet<u64> = back.video_pts.iter().copied().collect();
        let (lo, hi) = (
            *back.video_pts.iter().min().unwrap(),
            *back.video_pts.iter().max().unwrap(),
        );
        let inside: Vec<u64> = back
            .klv
            .iter()
            .map(|(p, _)| *p)
            .filter(|p| (lo..=hi).contains(p))
            .collect();
        let matched = inside.iter().filter(|p| video.contains(p)).count();
        println!(
            "read back: {matched} of {} KLV PTS inside the video range equal a video PTS ({} outside it, at the edges)",
            inside.len(),
            back.klv.len() - inside.len()
        );
        assert_eq!(matched, inside.len());
        assert!(inside.len() >= 60);
    }
}
