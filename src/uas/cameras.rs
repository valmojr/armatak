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
    /// Where the camera looks: lat, lon, MSL metres.
    pub image: (f64, f64, f32),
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
    flat_image: impl Fn(f32, f32) -> (f64, f64, f32),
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
            .unwrap_or_else(|| flat_image(block.pitch_deg, block.yaw_deg)),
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
            v.image.0,
            v.image.1,
            v.image.2,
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

/// Where a camera at that pitch and yaw meets flat ground `rel_alt_m` below.
pub(crate) fn flat_image_point(
    lat_deg: f64,
    lon_deg: f64,
    alt_msl_m: f32,
    rel_alt_m: f32,
    pitch_deg: f32,
    yaw_deg: f32,
) -> (f64, f64, f32) {
    let pitch_rad = pitch_deg.to_radians();
    let vertical = (-pitch_rad.sin()).max(0.01);
    let slant_m = (rel_alt_m.max(1.0) / vertical).clamp(1.0, 15_000.0);
    let ground_m = slant_m * pitch_rad.cos().abs();
    let yaw_rad = yaw_deg.to_radians();
    let north_m = ground_m * yaw_rad.cos();
    let east_m = ground_m * yaw_rad.sin();
    let lat_rad = lat_deg.to_radians();
    let meters_per_degree_lat = 111_320.0;
    let meters_per_degree_lon = (111_320.0 * lat_rad.cos().abs()).max(1.0);

    (
        lat_deg + north_m as f64 / meters_per_degree_lat,
        lon_deg + east_m as f64 / meters_per_degree_lon,
        alt_msl_m - rel_alt_m,
    )
}

