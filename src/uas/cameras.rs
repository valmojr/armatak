//! The camera components of a UAV, one per camera.
//!
//! Each component announces its own URI, name and published format, and its
//! MOUNT_ORIENTATION and CAMERA_FOV_STATUS describe that camera only: the
//! driver component (100) the driver view, the turret component (101) the
//! turret view. A UAV without a turret has only component 100.
//!
//! Observed: switching cameras in the ground station sends
//! VIDEO_STOP_STREAMING to the old component and VIDEO_START_STREAMING to
//! the new one, and the picture changes only when the two components
//! announce different URIs. So each camera announces its own URI, and only
//! 2502 is a selection: the discovery requests (521, 2504, 2505,
//! REQUEST_MESSAGE 269) are answered, not obeyed.

use super::constants::{
    CAMERA_COMPONENT_ID, GIMBAL_COMPONENT_ID, MAV_TYPE_CAMERA, TURRET_CAMERA_COMPONENT_ID,
};
use super::packets::{
    camera_fov_status_packet_for_component, camera_information_packet_for_component,
    component_heartbeat_packet, mount_orientation_packet_for_component, mount_status_packet,
    video_stream_information_packet_for_component, video_stream_status_packet_for_component,
    StreamFormat,
};
use super::payload::{CameraViewBlock, UasSystemPayload};

/// One stream per camera component.
pub(crate) const STREAM_ID: u8 = 1;

/// What one camera component announces.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CameraView {
    pub component: u8,
    pub name: String,
    pub uri: String,
    /// The gimbal device the camera sits on (0 for a camera fixed to the
    /// body).
    pub gimbal_device: u8,
    pub pitch_deg: f32,
    /// From true north.
    pub yaw_deg: f32,
    pub roll_deg: f32,
    pub hfov_deg: f32,
    pub vfov_deg: f32,
    /// Where the camera looks: lat, lon, MSL metres; `None` when the view
    /// axis does not meet the ground.
    pub image: Option<(f64, f64, f32)>,
}

/// Where the cameras are and how they are published.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CameraSet {
    pub views: Vec<CameraView>,
    pub format: StreamFormat,
    /// Camera position (the aircraft): lat, lon, MSL metres.
    pub position: (f64, f64, f32),
    /// Aircraft heading, for yaw relative to the vehicle.
    pub heading_deg: f32,
}

fn view(
    component: u8,
    name: String,
    fallback_uri: &str,
    gimbal_device: u8,
    block: &CameraViewBlock,
    flat_image: impl Fn(f32, f32) -> Option<(f64, f64, f32)>,
) -> CameraView {
    CameraView {
        component,
        name,
        uri: if block.uri.is_empty() {
            fallback_uri.to_string()
        } else {
            block.uri.clone()
        },
        gimbal_device,
        pitch_deg: block.pitch_deg,
        yaw_deg: block.yaw_deg,
        roll_deg: block.roll_deg,
        hfov_deg: block.hfov_deg,
        vfov_deg: block.vfov_deg,
        image: block
            .centre
            .or_else(|| flat_image(block.pitch_deg, block.yaw_deg)),
    }
}

impl CameraSet {
    /// The cameras of one `uas:send_uas_system`. With the mod's measured
    /// views each component gets its own; without them (an older script),
    /// the driver component falls back to the body attitude and the turret
    /// component to the gimbal values, both with the shared URI.
    pub(crate) fn from_payload(p: &UasSystemPayload) -> CameraSet {
        let flat = |pitch: f32, yaw: f32| {
            flat_image_point(p.lat_deg, p.lon_deg, p.alt_msl_m, p.rel_alt_m, pitch, yaw)
        };
        let legacy_driver = CameraViewBlock {
            uri: String::new(),
            pitch_deg: p.pitch_deg,
            yaw_deg: p.yaw_deg,
            roll_deg: p.roll_deg,
            hfov_deg: p.hfov_deg,
            vfov_deg: p.vfov_deg,
            centre: None,
        };
        let legacy_turret = CameraViewBlock {
            uri: String::new(),
            pitch_deg: p.gimbal_pitch_deg,
            yaw_deg: p.gimbal_yaw_deg,
            roll_deg: p.gimbal_roll_deg,
            hfov_deg: p.hfov_deg,
            vfov_deg: p.vfov_deg,
            centre: Some((p.image_lat_deg, p.image_lon_deg, p.image_alt_msl_m)),
        };
        let measured = p.driver_view.is_some();
        let mut views = vec![view(
            CAMERA_COMPONENT_ID,
            format!("{} Driver", p.callsign),
            &p.video_uri,
            0,
            p.driver_view.as_ref().unwrap_or(&legacy_driver),
            flat,
        )];
        let turret = match (&p.turret_view, measured) {
            (Some(block), _) => Some(block),
            // Measured views without a turret view: the UAV has none.
            (None, true) => None,
            (None, false) => p.has_turret_camera.then_some(&legacy_turret),
        };
        if let Some(block) = turret {
            views.push(view(
                TURRET_CAMERA_COMPONENT_ID,
                format!("{} Turret", p.callsign),
                &p.video_uri,
                GIMBAL_COMPONENT_ID,
                block,
                flat,
            ));
        }
        CameraSet {
            views,
            format: p
                .video_format
                .map(|f| StreamFormat {
                    width: f.width,
                    height: f.height,
                    fps: f.fps,
                })
                .unwrap_or_default(),
            position: (p.lat_deg, p.lon_deg, p.alt_msl_m),
            heading_deg: p.yaw_deg,
        }
    }

    pub(crate) fn get(&self, component: u8) -> Option<&CameraView> {
        self.views.iter().find(|v| v.component == component)
    }

    /// The view a request addressed to `component` is about: that camera,
    /// else (component 0, the autopilot, or an unknown one) none.
    pub(crate) fn target(&self, component: u8) -> Vec<&CameraView> {
        match component {
            0 | 1 => self.views.iter().collect(),
            c => self.get(c).into_iter().collect(),
        }
    }

    pub(crate) fn information(&self, system_id: u8, v: &CameraView) -> Vec<u8> {
        camera_information_packet_for_component(
            system_id,
            v.component,
            &v.name,
            v.gimbal_device,
            self.format,
        )
    }

    /// VIDEO_STREAM_INFORMATION, if the URI is one ATAK can open.
    pub(crate) fn stream_information(&self, system_id: u8, v: &CameraView) -> Option<Vec<u8>> {
        super::identity::should_send_video_stream_information(&v.uri).then(|| {
            video_stream_information_packet_for_component(
                system_id,
                v.component,
                &v.name,
                &v.uri,
                v.hfov_deg,
                v.vfov_deg,
                STREAM_ID,
                1,
                false,
                self.format,
            )
        })
    }

    pub(crate) fn stream_status(&self, system_id: u8, v: &CameraView) -> Vec<u8> {
        video_stream_status_packet_for_component(
            system_id,
            v.component,
            v.hfov_deg,
            v.vfov_deg,
            STREAM_ID,
            false,
            self.format,
        )
    }

    pub(crate) fn orientation(&self, system_id: u8, v: &CameraView) -> Vec<u8> {
        mount_orientation_packet_for_component(
            system_id,
            v.component,
            v.roll_deg,
            v.pitch_deg,
            normalize_signed_deg(v.yaw_deg - self.heading_deg),
            v.yaw_deg,
        )
    }

    pub(crate) fn fov_status(&self, system_id: u8, v: &CameraView) -> Vec<u8> {
        camera_fov_status_packet_for_component(
            system_id,
            v.component,
            self.position.0,
            self.position.1,
            self.position.2,
            v.image,
            v.roll_deg,
            v.pitch_deg,
            v.yaw_deg,
            v.hfov_deg,
            v.vfov_deg,
        )
    }

    /// MOUNT_STATUS describes the gimbal: the turret when there is one,
    /// else the driver camera fixed to the body.
    pub(crate) fn mount_status(&self, system_id: u8) -> Vec<u8> {
        let v = self
            .get(TURRET_CAMERA_COMPONENT_ID)
            .or_else(|| self.views.first());
        match v {
            Some(v) => mount_status_packet(
                system_id,
                v.pitch_deg,
                v.roll_deg,
                normalize_signed_deg(v.yaw_deg - self.heading_deg),
            ),
            None => mount_status_packet(system_id, 0.0, 0.0, 0.0),
        }
    }

    /// Everything one broadcast says about the cameras, per component.
    pub(crate) fn broadcast(&self, system_id: u8) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        for v in &self.views {
            packets.push(component_heartbeat_packet(system_id, v.component, MAV_TYPE_CAMERA));
            packets.push(self.information(system_id, v));
            packets.push(self.orientation(system_id, v));
            packets.push(self.fov_status(system_id, v));
            if let Some(info) = self.stream_information(system_id, v) {
                packets.push(info);
                packets.push(self.stream_status(system_id, v));
            }
        }
        packets.push(self.mount_status(system_id));
        packets
    }
}

pub(crate) fn normalize_signed_deg(value: f32) -> f32 {
    let normalized = ((value % 360.0) + 360.0) % 360.0;
    if normalized > 180.0 {
        normalized - 360.0
    } else {
        normalized
    }
}

/// Where a camera at that pitch and yaw meets flat ground `rel_alt_m` below;
/// `None` when the view axis does not point down.
pub(crate) fn flat_image_point(
    lat_deg: f64,
    lon_deg: f64,
    alt_msl_m: f32,
    rel_alt_m: f32,
    pitch_deg: f32,
    yaw_deg: f32,
) -> Option<(f64, f64, f32)> {
    let pitch_rad = pitch_deg.to_radians();
    let vertical = -pitch_rad.sin();
    if vertical <= 1e-4 {
        return None;
    }
    let ground_m = rel_alt_m.max(0.0) * pitch_rad.cos().abs() / vertical;
    let yaw_rad = yaw_deg.to_radians();
    let north_m = ground_m * yaw_rad.cos();
    let east_m = ground_m * yaw_rad.sin();
    let lat_rad = lat_deg.to_radians();
    let meters_per_degree_lat = 111_320.0;
    let meters_per_degree_lon = (111_320.0 * lat_rad.cos().abs()).max(1.0);

    Some((
        lat_deg + north_m as f64 / meters_per_degree_lat,
        lon_deg + east_m as f64 / meters_per_degree_lon,
        alt_msl_m - rel_alt_m,
    ))
}

#[cfg(test)]
mod tests {
    use super::super::callbacks::mavlink_response_packets;
    use super::super::crc::build_v2_packet;
    use super::super::payload::UasSystemPayload;
    use super::super::state::{forget_system, latest_system, record_system};
    use super::*;
    use arma_rs::FromArma;

    const BASE: &str = r#""10.0.0.1:14550","00112233-4455-6677-8899-aabbccddeeff","Falcon",2,40.0,25.0,300.0,200.0,90.0,12.5,2.0,1.0,90.0,1,0,0,-30.0,200.0,"rtsp://10.0.0.5:8554/uas1",60.0,34.0,39.99,25.01,100.0,1,80"#;
    const DRIVER: &str = r#"["rtsp://10.0.0.5:8554/uas1_driver",-5.0,90.0,2.0,73.7,45.0,1,40.0,25.03,99.0]"#;
    const TURRET: &str = r#"["rtsp://10.0.0.5:8554/uas1_turret",-60.0,200.0,0,10.4,5.9,1,39.995,24.998,101.0]"#;

    fn record(system_id: u8, views: &str) {
        let payload = UasSystemPayload::from_arma(format!("[{BASE}{views}]")).expect("payload");
        forget_system(system_id);
        record_system(system_id, "test", &payload);
    }

    /// A COMMAND_LONG from the ground station (255/190).
    fn command(system_id: u8, component: u8, command: u16, params: [f32; 7]) -> Vec<u8> {
        let mut msg = Vec::with_capacity(33);
        for p in params {
            msg.extend_from_slice(&p.to_le_bytes());
        }
        msg.extend_from_slice(&command.to_le_bytes());
        msg.push(system_id);
        msg.push(component);
        msg.push(0);
        build_v2_packet(255, 190, 76, &msg, 152)
    }

    /// (sender component, message id, payload) of a v2 packet; the payload
    /// is padded back with the zeros MAVLink 2 may trim.
    fn parse(packet: &[u8]) -> (u8, u32, Vec<u8>) {
        let len = packet[1] as usize;
        let id = packet[7] as u32 | (packet[8] as u32) << 8 | (packet[9] as u32) << 16;
        let mut payload = packet[10..10 + len].to_vec();
        payload.resize(256, 0);
        (packet[6], id, payload)
    }

    fn f32_at(p: &[u8], at: usize) -> f32 {
        f32::from_le_bytes(p[at..at + 4].try_into().unwrap())
    }
    fn u16_at(p: &[u8], at: usize) -> u16 {
        u16::from_le_bytes(p[at..at + 2].try_into().unwrap())
    }
    fn i32_at(p: &[u8], at: usize) -> i32 {
        i32::from_le_bytes(p[at..at + 4].try_into().unwrap())
    }
    fn text(p: &[u8], at: usize, len: usize) -> String {
        let s = &p[at..at + len];
        String::from_utf8_lossy(&s[..s.iter().position(|b| *b == 0).unwrap_or(len)]).into()
    }

    /// Stream information by sender component: (name, uri, w, h, fps, hfov).
    fn streams(packets: &[Vec<u8>]) -> Vec<(u8, String, String, u16, u16, f32, u16)> {
        packets
            .iter()
            .map(|p| parse(p))
            .filter(|(_, id, _)| *id == 269)
            .map(|(c, _, p)| {
                (c, text(&p, 21, 32), text(&p, 53, 160), u16_at(&p, 10), u16_at(&p, 12), f32_at(&p, 0), u16_at(&p, 16))
            })
            .collect()
    }

    fn answer(system_id: u8, component: u8, cmd: u16, params: [f32; 7]) -> Vec<Vec<u8>> {
        mavlink_response_packets(&command(system_id, component, cmd, params))
    }

    #[test]
    fn each_component_announces_its_own_uri_and_format() {
        record(211, &format!(",[1024,576,15],{DRIVER},{TURRET}"));
        let system = latest_system(211).unwrap();
        let s = streams(&system.cameras.broadcast(211));
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].0, 100);
        assert_eq!(s[0].1, "Falcon Driver");
        assert_eq!(s[0].2, "rtsp://10.0.0.5:8554/uas1_driver");
        assert_eq!((s[0].3, s[0].4, s[0].5, s[0].6), (1024, 576, 15.0, 74));
        assert_eq!(s[1].0, 101);
        assert_eq!(s[1].1, "Falcon Turret");
        assert_eq!(s[1].2, "rtsp://10.0.0.5:8554/uas1_turret");
        assert_eq!((s[1].3, s[1].4, s[1].5, s[1].6), (1024, 576, 15.0, 10));

        // The same answers to the discovery requests UAS Tool sends.
        let by_component = |c: u8| streams(&answer(211, c, 2504, [0.0; 7]));
        assert_eq!(by_component(100)[0].2, "rtsp://10.0.0.5:8554/uas1_driver");
        assert_eq!(by_component(101)[0].2, "rtsp://10.0.0.5:8554/uas1_turret");
        let all = streams(&answer(211, 1, 512, [269.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]));
        assert_eq!(all.iter().map(|s| (s.0, s.2.as_str())).collect::<Vec<_>>(), vec![
            (100, "rtsp://10.0.0.5:8554/uas1_driver"),
            (101, "rtsp://10.0.0.5:8554/uas1_turret"),
        ]);
        // CAMERA_INFORMATION carries the real resolution too.
        let info: Vec<_> = answer(211, 101, 521, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
            .iter()
            .map(|p| parse(p))
            .filter(|(_, id, _)| *id == 259)
            .collect();
        assert_eq!(info.len(), 1);
        assert_eq!(info[0].0, 101);
        assert_eq!((u16_at(&info[0].2, 24), u16_at(&info[0].2, 26)), (1024, 576));
        assert_eq!(text(&info[0].2, 62, 32), "Falcon Turret");
        assert_eq!(info[0].2[235], GIMBAL_COMPONENT_ID);
        forget_system(211);
    }

    #[test]
    fn driver_component_reports_the_driver_view_never_the_turret() {
        record(212, &format!(",[1024,576,15],{DRIVER},{TURRET}"));
        let system = latest_system(212).unwrap();
        let packets: Vec<_> = system.cameras.broadcast(212).iter().map(|p| parse(p)).collect();
        let fov = |c: u8| packets.iter().find(|(pc, id, _)| *pc == c && *id == 271).unwrap().2.clone();
        let orient = |c: u8| packets.iter().find(|(pc, id, _)| *pc == c && *id == 265).unwrap().2.clone();

        let d = fov(100);
        assert_eq!((f32_at(&d, 44), f32_at(&d, 48)), (73.7, 45.0));
        assert_eq!((i32_at(&d, 16), i32_at(&d, 20), i32_at(&d, 24)), (400_000_000, 250_300_000, 99_000));
        let t = fov(101);
        assert_eq!((f32_at(&t, 44), f32_at(&t, 48)), (10.4, 5.9));
        assert_eq!((i32_at(&t, 16), i32_at(&t, 20)), (399_950_000, 249_980_000));

        // MOUNT_ORIENTATION: roll, pitch, yaw relative to the nose (90),
        // yaw from north.
        let d = orient(100);
        assert_eq!((f32_at(&d, 4), f32_at(&d, 8), f32_at(&d, 12), f32_at(&d, 16)), (2.0, -5.0, 0.0, 90.0));
        let t = orient(101);
        assert_eq!((f32_at(&t, 8), f32_at(&t, 12), f32_at(&t, 16)), (-60.0, 110.0, 200.0));

        // Discovery on the turret and a selection of the turret change
        // nothing in what the driver component says.
        answer(212, 101, 521, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        answer(212, 101, 2502, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let again = answer(212, 100, 512, [271.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let (c, id, d) = parse(again.iter().find(|p| parse(p).1 == 271).unwrap());
        assert_eq!((c, id), (100, 271));
        assert_eq!((f32_at(&d, 44), f32_at(&d, 48)), (73.7, 45.0));
        let orient100 = answer(212, 100, 512, [265.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let (_, _, d) = parse(orient100.iter().find(|p| parse(p).1 == 265).unwrap());
        assert_eq!(f32_at(&d, 8), -5.0);
        // MOUNT_STATUS is the gimbal: the turret, relative to the nose.
        let mount = answer(212, 1, 512, [158.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let (_, _, m) = parse(mount.iter().find(|p| parse(p).1 == 158).unwrap());
        assert_eq!((i32_at(&m, 0), i32_at(&m, 8)), (-6000, 11000));
        forget_system(212);
    }

    #[test]
    fn discovery_never_counts_as_a_selection() {
        record(213, &format!(",[1024,576,15],{DRIVER},{TURRET}"));
        // UAS Tool's discovery, as seen in the game log: 521 and 2504 to
        // 100, then to 101, then REQUEST_MESSAGE 269 to the autopilot.
        for (component, cmd, p1) in [(100, 521, 1.0), (100, 2504, 0.0), (101, 521, 1.0), (101, 2504, 0.0), (101, 2505, 1.0)] {
            answer(213, component, cmd, [p1, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        }
        answer(213, 1, 512, [269.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(latest_system(213).unwrap().selected_camera_component, None);

        // Switch Camera: STOP to 100, START to 101.
        answer(213, 100, 2503, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let started = answer(213, 101, 2502, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(latest_system(213).unwrap().selected_camera_component, Some(101));
        // ACK from 101, then the status of the selected stream.
        let parsed: Vec<_> = started.iter().map(|p| parse(p)).collect();
        assert_eq!((parsed[0].0, parsed[0].1, u16_at(&parsed[0].2, 0)), (101, 77, 2502));
        assert_eq!((parsed[1].0, parsed[1].1), (101, 270));
        // A record of the next broadcast keeps the selection.
        record_system(213, "test", &UasSystemPayload::from_arma(format!("[{BASE},[1024,576,15],{DRIVER},{TURRET}]")).unwrap());
        assert_eq!(latest_system(213).unwrap().selected_camera_component, Some(101));
        forget_system(213);
    }

    #[test]
    fn uav_without_turret_announces_only_the_driver() {
        let driver = r#"["rtsp://10.0.0.5:8554/uas1",-5.0,90.0,2.0,73.7,45.0,0,0,0,0]"#;
        record(214, &format!(",[1024,576,15],{driver},[]"));
        let system = latest_system(214).unwrap();
        let packets: Vec<_> = system.cameras.broadcast(214).iter().map(|p| parse(p)).collect();
        assert!(packets.iter().all(|(c, _, _)| *c != TURRET_CAMERA_COMPONENT_ID));
        let s = streams(&system.cameras.broadcast(214));
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].0, s[0].2.as_str()), (100, "rtsp://10.0.0.5:8554/uas1"));
        // Asking the turret component for streams gets only the ACK.
        let turret = answer(214, 101, 2504, [0.0; 7]);
        assert_eq!(turret.len(), 1);
        assert_eq!(parse(&turret[0]).1, 77);
        // No ground point: the flat-ground estimate along the view.
        let fov = packets.iter().find(|(c, id, _)| *c == 100 && *id == 271).unwrap();
        assert!(i32_at(&fov.2, 20) > 250_000_000);
        forget_system(214);
    }

    #[test]
    fn older_script_keeps_one_shared_uri() {
        record(215, "");
        let system = latest_system(215).unwrap();
        let s = streams(&system.cameras.broadcast(215));
        assert_eq!(s.iter().map(|s| (s.0, s.2.as_str())).collect::<Vec<_>>(), vec![
            (100, "rtsp://10.0.0.5:8554/uas1"),
            (101, "rtsp://10.0.0.5:8554/uas1"),
        ]);
        // Unknown format: zeros, not a made-up 1280x720.
        assert_eq!((s[0].3, s[0].4, s[0].5), (0, 0, 0.0));
        forget_system(215);
    }

    /// A view whose URI is not a stream (here http://) is announced as a
    /// camera, without VIDEO_STREAM_INFORMATION or STATUS.
    #[test]
    fn view_without_a_stream_uri_sends_no_stream_messages() {
        let web = DRIVER.replace("rtsp://10.0.0.5:8554/uas1_driver", "http://10.0.0.5/uas1");
        record(216, &format!(",[1024,576,15],{web},[]"));
        let system = latest_system(216).unwrap();
        let ids: Vec<(u8, u32)> = system.cameras.broadcast(216).iter().map(|p| {
            let (c, id, _) = parse(p);
            (c, id)
        }).collect();
        assert_eq!(ids, vec![(100, 0), (100, 259), (100, 265), (100, 271), (1, 158)]);
        forget_system(216);
    }

    /// With no camera at all the gimbal reports level and straight ahead.
    #[test]
    fn empty_camera_set_reports_a_level_gimbal() {
        let set = CameraSet {
            views: Vec::new(),
            format: StreamFormat::default(),
            position: (40.0, 25.0, 300.0),
            heading_deg: 90.0,
        };
        let (c, id, m) = parse(&set.mount_status(217));
        assert_eq!((c, id), (1, 158));
        assert_eq!((i32_at(&m, 0), i32_at(&m, 4), i32_at(&m, 8)), (0, 0, 0));
        assert_eq!(set.broadcast(217).len(), 1, "only MOUNT_STATUS");
    }
}
