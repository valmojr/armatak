use arma_rs::{FromArma, FromArmaError, Value};
use crate::utils::args::FromArmaArgs;

pub struct UasTelemetryPayload {
    pub address: String,
    pub system_id: u8,
    pub component_id: u8,
    pub vehicle_type: u8,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_msl_m: f32,
    pub rel_alt_m: f32,
    pub heading_deg: f32,
    pub groundspeed_mps: f32,
    pub roll_deg: f32,
    pub pitch_deg: f32,
    pub yaw_deg: f32,
    pub flying: bool,
    /// Ground velocity north, east, down, m/s; `None`: only the scalar
    /// `groundspeed_mps` along `heading_deg` is known.
    pub velocity_ned: Option<[f32; 3]>,
}

#[allow(dead_code)]
pub struct UasSystemPayload {
    pub address: String,
    pub entity_uuid: String,
    pub callsign: String,
    pub vehicle_type: u8,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_msl_m: f32,
    pub rel_alt_m: f32,
    pub heading_deg: f32,
    pub groundspeed_mps: f32,
    pub roll_deg: f32,
    pub pitch_deg: f32,
    pub yaw_deg: f32,
    pub flying: bool,
    pub landed: bool,
    pub gimbal_roll_deg: f32,
    pub gimbal_pitch_deg: f32,
    pub gimbal_yaw_deg: f32,
    pub video_uri: String,
    pub hfov_deg: f32,
    pub vfov_deg: f32,
    pub image_lat_deg: f64,
    pub image_lon_deg: f64,
    pub image_alt_msl_m: f32,
    pub has_turret_camera: bool,
    pub battery_remaining_pct: i8,
    /// Published size and frame rate, when the mod publishes the cameras.
    pub video_format: Option<VideoFormat>,
    /// What the driver camera shows, measured by the mod.
    pub driver_view: Option<CameraViewBlock>,
    /// What the turret camera shows; `None` without a turret.
    pub turret_view: Option<CameraViewBlock>,
    /// Ground velocity north (true), east, down, m/s, when the script
    /// sends it.
    pub velocity_ned: Option<[f32; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoFormat {
    pub width: u16,
    pub height: u16,
    pub fps: f32,
}

/// One camera as the mod measured it: the URI that shows it and its view.
/// Angles in degrees: pitch above the horizon, yaw from true north
/// clockwise, roll right side down. FOV of the published 16:9 picture.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraViewBlock {
    pub uri: String,
    pub pitch_deg: f32,
    pub yaw_deg: f32,
    pub roll_deg: f32,
    pub hfov_deg: f32,
    pub vfov_deg: f32,
    /// Where the view axis meets the ground: lat, lon, MSL metres.
    pub centre: Option<(f64, f64, f32)>,
}

/// Base fields of `uas:send_uas_system`.
const SYSTEM_FIELDS: usize = 26;

fn parse_format(value: &Value) -> Option<VideoFormat> {
    let (w, h, fps) = <(f64, f64, f64)>::from_arma(value.to_string()).ok()?;
    let ok = |v: f64| v.is_finite() && (1.0..=8192.0).contains(&v);
    (ok(w) && ok(h) && fps.is_finite() && fps > 0.0).then(|| VideoFormat {
        width: w.round() as u16,
        height: h.round() as u16,
        fps: fps as f32,
    })
}

/// `[north, east, down]` in m/s, finite and below 1000 m/s each.
fn parse_velocity(value: &Value) -> Option<[f32; 3]> {
    let (n, e, d) = <(f64, f64, f64)>::from_arma(value.to_string()).ok()?;
    [n, e, d]
        .iter()
        .all(|v| v.is_finite() && v.abs() < 1000.0)
        .then_some([n as f32, e as f32, d as f32])
}

/// `[uri, pitch, yaw, roll, hfov, vfov, hasCentre, lat, lon, alt]`, or `[]`.
fn parse_view(value: &Value) -> Option<CameraViewBlock> {
    let (uri, pitch, yaw, roll, hfov, vfov, has_centre, lat, lon, alt) =
        <(String, f32, f32, f32, f32, f32, i32, f64, f64, f32)>::from_arma(value.to_string())
            .ok()?;
    if ![pitch, yaw, roll, hfov, vfov].iter().all(|v| v.is_finite()) {
        return None;
    }
    let centre = (has_centre != 0 && lat.is_finite() && lon.is_finite() && alt.is_finite())
        .then_some((lat, lon, alt));
    Some(CameraViewBlock {
        uri: uri.trim().to_string(),
        pitch_deg: pitch.clamp(-90.0, 90.0),
        yaw_deg: yaw,
        roll_deg: roll,
        hfov_deg: hfov.clamp(0.1, 179.0),
        vfov_deg: vfov.clamp(0.1, 179.0),
        centre,
    })
}

impl FromArma for UasTelemetryPayload {
    fn from_arma(data: String) -> Result<Self, FromArmaError> {
        let (
            address,
            system_id,
            component_id,
            vehicle_type,
            lat_deg,
            lon_deg,
            alt_msl_m,
            rel_alt_m,
            heading_deg,
            groundspeed_mps,
            roll_deg,
            pitch_deg,
            yaw_deg,
            flying,
        ) = <(
            String,
            i32,
            i32,
            i32,
            f64,
            f64,
            f32,
            f32,
            f32,
            f32,
            f32,
            f32,
            f32,
            i32,
        )>::from_arma_args(data)?;

        Ok(Self {
            address,
            system_id: system_id.clamp(1, 255) as u8,
            component_id: component_id.clamp(1, 255) as u8,
            vehicle_type: vehicle_type.clamp(0, 255) as u8,
            lat_deg,
            lon_deg,
            alt_msl_m,
            rel_alt_m,
            heading_deg,
            groundspeed_mps,
            roll_deg,
            pitch_deg,
            yaw_deg,
            flying: flying != 0,
            velocity_ned: None,
        })
    }
}

impl FromArma for UasSystemPayload {
    /// The 26 base fields, optionally followed by `[width, height, fps]`, the
    /// driver view and the turret view (`[]` without a turret), and then
    /// optionally the velocity `[north, east, down]`.
    fn from_arma(data: String) -> Result<Self, FromArmaError> {
        let values: Vec<Value> = FromArma::from_arma(data)?;
        let extras = values.len().saturating_sub(SYSTEM_FIELDS);
        let (base, extra) = if extras == 3 || extras == 4 {
            let (base, extra) = values.split_at(SYSTEM_FIELDS);
            (base.to_vec(), Some(extra.to_vec()))
        } else {
            (values, None)
        };
        let data = Value::Array(base).to_string();
        let (
            address,
            entity_uuid,
            callsign,
            vehicle_type,
            lat_deg,
            lon_deg,
            alt_msl_m,
            rel_alt_m,
            heading_deg,
            groundspeed_mps,
            roll_deg,
            pitch_deg,
            yaw_deg,
            flying,
            landed,
            gimbal_roll_deg,
            gimbal_pitch_deg,
            gimbal_yaw_deg,
            video_uri,
            hfov_deg,
            vfov_deg,
            image_lat_deg,
            image_lon_deg,
            image_alt_msl_m,
            has_turret_camera,
            battery_remaining_pct,
        ) = <(
            String,
            String,
            String,
            i32,
            f64,
            f64,
            f32,
            f32,
            f32,
            f32,
            f32,
            f32,
            f32,
            i32,
            i32,
            f32,
            f32,
            f32,
            String,
            f32,
            f32,
            f64,
            f64,
            f32,
            i32,
            i32,
        )>::from_arma_args(data)?;

        Ok(Self {
            address,
            entity_uuid,
            callsign,
            vehicle_type: vehicle_type.clamp(0, 255) as u8,
            lat_deg,
            lon_deg,
            alt_msl_m,
            rel_alt_m,
            heading_deg,
            groundspeed_mps,
            roll_deg,
            pitch_deg,
            yaw_deg,
            flying: flying != 0,
            landed: landed != 0,
            gimbal_roll_deg,
            gimbal_pitch_deg,
            gimbal_yaw_deg,
            video_uri,
            hfov_deg,
            vfov_deg,
            image_lat_deg,
            image_lon_deg,
            image_alt_msl_m,
            has_turret_camera: has_turret_camera != 0,
            battery_remaining_pct: battery_remaining_pct.clamp(0, 100) as i8,
            video_format: extra.as_ref().and_then(|e| parse_format(&e[0])),
            driver_view: extra.as_ref().and_then(|e| parse_view(&e[1])),
            turret_view: extra.as_ref().and_then(|e| parse_view(&e[2])),
            velocity_ned: extra
                .as_ref()
                .and_then(|e| e.get(3))
                .and_then(parse_velocity),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{UasSystemPayload, UasTelemetryPayload, VideoFormat};
    use arma_rs::FromArma;

    #[test]
    fn parses_and_clamps_uas_telemetry_payload() {
        let payload = UasTelemetryPayload::from_arma(
            r#"["127.0.0.1:14550",0,999,-1,-30.1,-51.2,100.5,25.25,361.0,12.5,1.0,2.0,3.0,1]"#
                .to_string(),
        )
        .expect("telemetry payload should parse");

        assert_eq!(payload.address, "127.0.0.1:14550");
        assert_eq!(payload.system_id, 1);
        assert_eq!(payload.component_id, 255);
        assert_eq!(payload.vehicle_type, 0);
        assert_eq!(payload.lat_deg, -30.1);
        assert_eq!(payload.lon_deg, -51.2);
        assert_eq!(payload.alt_msl_m, 100.5);
        assert_eq!(payload.rel_alt_m, 25.25);
        assert_eq!(payload.heading_deg, 361.0);
        assert_eq!(payload.groundspeed_mps, 12.5);
        assert_eq!(payload.roll_deg, 1.0);
        assert_eq!(payload.pitch_deg, 2.0);
        assert_eq!(payload.yaw_deg, 3.0);
        assert!(payload.flying);
    }

    #[test]
    fn parses_and_clamps_full_uas_system_payload() {
        let payload = UasSystemPayload::from_arma(
            r#"["10.0.0.1:14550","00112233-4455-6677-8899-aabbccddeeff","Falcon",300,-30.1,-51.2,100.5,25.25,90.0,12.5,1.0,2.0,3.0,0,1,4.0,5.0,6.0,"rtsp://video.example.test:8554/live",60.0,40.0,-30.2,-51.3,50.0,1,200]"#
                .to_string(),
        )
        .expect("system payload should parse");

        assert_eq!(payload.address, "10.0.0.1:14550");
        assert_eq!(payload.entity_uuid, "00112233-4455-6677-8899-aabbccddeeff");
        assert_eq!(payload.callsign, "Falcon");
        assert_eq!(payload.vehicle_type, 255);
        assert_eq!(payload.lat_deg, -30.1);
        assert_eq!(payload.lon_deg, -51.2);
        assert_eq!(payload.alt_msl_m, 100.5);
        assert_eq!(payload.rel_alt_m, 25.25);
        assert_eq!(payload.heading_deg, 90.0);
        assert_eq!(payload.groundspeed_mps, 12.5);
        assert_eq!(payload.roll_deg, 1.0);
        assert_eq!(payload.pitch_deg, 2.0);
        assert_eq!(payload.yaw_deg, 3.0);
        assert!(!payload.flying);
        assert!(payload.landed);
        assert_eq!(payload.gimbal_roll_deg, 4.0);
        assert_eq!(payload.gimbal_pitch_deg, 5.0);
        assert_eq!(payload.gimbal_yaw_deg, 6.0);
        assert_eq!(payload.video_uri, "rtsp://video.example.test:8554/live");
        assert_eq!(payload.hfov_deg, 60.0);
        assert_eq!(payload.vfov_deg, 40.0);
        assert_eq!(payload.image_lat_deg, -30.2);
        assert_eq!(payload.image_lon_deg, -51.3);
        assert_eq!(payload.image_alt_msl_m, 50.0);
        assert!(payload.has_turret_camera);
        assert_eq!(payload.battery_remaining_pct, 100);
        assert!(payload.video_format.is_none());
        assert!(payload.driver_view.is_none());
        assert!(payload.turret_view.is_none());
    }

    #[test]
    fn parses_camera_views_after_the_base_fields() {
        let base = r#""10.0.0.1:14550","00112233-4455-6677-8899-aabbccddeeff","Falcon",2,-30.1,-51.2,100.5,25.25,90.0,12.5,1.0,2.0,3.0,1,0,4.0,5.0,6.0,"rtsp://10.0.0.5:8554/uas1",60.0,40.0,-30.2,-51.3,50.0,1,80"#;
        let payload = UasSystemPayload::from_arma(format!(
            r#"[{base},[1024,576,15],["rtsp://10.0.0.5:8554/uas1_driver",-10.5,91.0,1.5,74.0,45.0,1,-30.25,-51.25,12.5],["rtsp://10.0.0.5:8554/uas1_turret",-45.0,180.0,0,10.0,5.7,0,0,0,0]]"#
        ))
        .expect("system payload with views should parse");
        assert_eq!(payload.battery_remaining_pct, 80);
        assert_eq!(
            payload.video_format,
            Some(VideoFormat { width: 1024, height: 576, fps: 15.0 })
        );
        let driver = payload.driver_view.expect("driver view");
        assert_eq!(driver.uri, "rtsp://10.0.0.5:8554/uas1_driver");
        assert_eq!((driver.pitch_deg, driver.yaw_deg, driver.roll_deg), (-10.5, 91.0, 1.5));
        assert_eq!((driver.hfov_deg, driver.vfov_deg), (74.0, 45.0));
        assert_eq!(driver.centre, Some((-30.25, -51.25, 12.5)));
        let turret = payload.turret_view.expect("turret view");
        assert_eq!(turret.uri, "rtsp://10.0.0.5:8554/uas1_turret");
        assert_eq!(turret.centre, None);

        let no_turret = UasSystemPayload::from_arma(format!(
            r#"[{base},[1024,576,15],["rtsp://10.0.0.5:8554/uas1",0,90,0,74,45,0,0,0,0],[]]"#
        ))
        .expect("system payload without turret should parse");
        assert!(no_turret.driver_view.is_some());
        assert!(no_turret.turret_view.is_none());
    }
}
