//! Metadata of one captured video frame.
//!
//! The game thread measures it in the same tick that copies the frame
//! (`uas:r2t_tick_klv`), in the game's own world coordinates: x east, y
//! north, z above sea level, metres. It travels with the frame through the
//! capture, the encoder and the muxer, and is turned into ST 0601 values
//! only when its access unit is muxed.
//!
//! Positions go through [`MapTransform`], sampled once per stream from the
//! mod's per-map converter (the one CoT and MAVLink use). Every converter is
//! linear in x and y, so three samples reproduce it exactly, and the
//! conversion itself runs in double precision here instead of in script.

use super::st0601::{LatLon, UasMetadata};

pub(crate) type V3 = [f64; 3];

/// Number of values in the `uas:r2t_tick_klv` array.
pub(crate) const TICK_VALUES: usize = 37;

/// World (x east, y north, metres) to latitude and longitude.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MapTransform {
    lat0: f64,
    lon0: f64,
    /// Degrees per metre east.
    lat_e: f64,
    lon_e: f64,
    /// Degrees per metre north.
    lat_n: f64,
    lon_n: f64,
}

impl MapTransform {
    /// From the converter's output at three points: `[size, lat, lon at
    /// (0, 0), lat, lon at (size, 0), lat, lon at (0, size)]`.
    pub(crate) fn from_samples(v: &[f64]) -> Result<Self, String> {
        let [size, lat0, lon0, lat_x, lon_x, lat_y, lon_y] = <[f64; 7]>::try_from(v)
            .map_err(|_| format!("ERR_INVALID_TRANSFORM expected 7 values, got {}", v.len()))?;
        if size.is_nan() || size <= 0.0 || v.iter().any(|x| !x.is_finite()) {
            return Err("ERR_INVALID_TRANSFORM".into());
        }
        let t = MapTransform {
            lat0,
            lon0,
            lat_e: (lat_x - lat0) / size,
            lon_e: (lon_x - lon0) / size,
            lat_n: (lat_y - lat0) / size,
            lon_n: (lon_y - lon0) / size,
        };
        // A converter that failed returns zeros: no area, no transform.
        let det = t.lat_e * t.lon_n - t.lon_e * t.lat_n;
        if det.abs() < 1e-18 || !(-90.0..=90.0).contains(&lat0) {
            return Err("ERR_INVALID_TRANSFORM degenerate".into());
        }
        Ok(t)
    }

    pub(crate) fn apply(&self, x: f64, y: f64) -> LatLon {
        LatLon {
            lat_deg: self.lat0 + self.lat_e * x + self.lat_n * y,
            lon_deg: self.lon0 + self.lon_e * x + self.lon_n * y,
        }
    }
}

/// Texts that do not change during a stream.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Labels {
    /// Tags 3, 4 and 59: the callsign shown on the map.
    pub callsign: String,
    /// Tag 10: the platform type, for example "AR-2 Darter".
    pub platform: String,
}

/// What the game thread measured for one frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameMeta {
    /// Capture instant, microseconds since 1970 UTC.
    pub utc_us: u64,
    /// Camera position, world, z above sea level.
    pub sensor: V3,
    /// Platform forward and up axes, world.
    pub platform_dir: V3,
    pub platform_up: V3,
    /// Camera direction and up in the platform's model frame (x right,
    /// y forward, z up).
    pub cam_dir: V3,
    pub cam_up: V3,
    /// `camSetFov` value: tan(vfov / 2) of the published picture.
    pub fov: f64,
    /// Platform velocity, world, m/s.
    pub velocity: V3,
    /// 0 normal, 1 night vision, 2 thermal.
    pub vision: u8,
    /// Terrain point at the picture centre, world, z above sea level.
    pub centre: Option<V3>,
    /// Terrain points of the picture corners: upper left, upper right,
    /// lower right, lower left. Only when all four rays hit the terrain.
    pub corners: Option<[V3; 4]>,
}

fn v3(v: &[f64], at: usize) -> V3 {
    [v[at], v[at + 1], v[at + 2]]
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

fn norm(a: V3) -> Option<V3> {
    let m = dot(a, a).sqrt();
    (m > 1e-9).then(|| [a[0] / m, a[1] / m, a[2] / m])
}

fn wrap_360(deg: f64) -> f64 {
    deg.rem_euclid(360.0)
}

impl FrameMeta {
    /// Parses the `uas:r2t_tick_klv` values (see `fnc_cameraStreamFrame`):
    /// sensor[3], platform dir[3], platform up[3], camera dir[3], camera
    /// up[3], fov, velocity[3], vision, has centre, centre[3], has corners,
    /// corners[4][3]. `utc_us` is the tick's own clock.
    pub(crate) fn from_tick(v: &[f64], utc_us: u64) -> Result<Self, String> {
        if v.len() != TICK_VALUES {
            return Err(format!(
                "ERR_INVALID_KLV expected {TICK_VALUES} values, got {}",
                v.len()
            ));
        }
        if v.iter().any(|x| !x.is_finite()) {
            return Err("ERR_INVALID_KLV non-finite value".into());
        }
        let centre = (v[20] != 0.0).then(|| v3(v, 21));
        let corners = (v[24] != 0.0)
            .then(|| [v3(v, 25), v3(v, 28), v3(v, 31), v3(v, 34)]);
        Ok(FrameMeta {
            utc_us,
            sensor: v3(v, 0),
            platform_dir: v3(v, 3),
            platform_up: v3(v, 6),
            cam_dir: v3(v, 9),
            cam_up: v3(v, 12),
            fov: v[15],
            velocity: v3(v, 16),
            vision: v[19].clamp(0.0, 2.0) as u8,
            centre,
            corners,
        })
    }

    /// Platform heading (0..360, grid north), pitch and roll, degrees.
    pub(crate) fn platform_attitude(&self) -> Option<(f64, f64, f64)> {
        let d = norm(self.platform_dir)?;
        let u = norm(self.platform_up)?;
        let heading = wrap_360(d[0].atan2(d[1]).to_degrees());
        let pitch = d[2].clamp(-1.0, 1.0).asin().to_degrees();
        // Right wing down is positive.
        let r = cross(d, u);
        let roll = (-r[2]).atan2(u[2]).to_degrees();
        Some((heading, pitch, roll))
    }

    /// Sensor azimuth (0..360, clockwise from the nose), elevation (up
    /// positive) and roll (0..360, clockwise looking along the line of
    /// sight), relative to the platform, in ST 0601's order: azimuth, then
    /// elevation, then roll.
    pub(crate) fn sensor_relative(&self) -> Option<(f64, f64, f64)> {
        let d = norm(self.cam_dir)?;
        let u = norm(self.cam_up)?;
        let az = d[0].atan2(d[1]);
        let el = d[2].clamp(-1.0, 1.0).asin();
        // Camera up after azimuth and elevation, before roll.
        let u0 = [-az.sin() * el.sin(), -az.cos() * el.sin(), el.cos()];
        let r0 = cross(d, u0);
        let roll = dot(u, r0).atan2(dot(u, u0));
        Some((
            wrap_360(az.to_degrees()),
            el.to_degrees(),
            wrap_360(roll.to_degrees()),
        ))
    }

    /// Horizontal and vertical field of view of a picture of `aspect`
    /// (width over height), degrees.
    pub(crate) fn fovs(&self, aspect: f64) -> (f64, f64) {
        let t = self.fov.max(0.0);
        (
            2.0 * (t * aspect).atan().to_degrees(),
            2.0 * t.atan().to_degrees(),
        )
    }

    /// ST 0601 values for this frame. No HAE tags: altitudes are above sea
    /// level, as the game gives them.
    pub(crate) fn to_uas(&self, map: &MapTransform, labels: &Labels, aspect: f64) -> UasMetadata {
        let at = |p: V3| map.apply(p[0], p[1]);
        let (hfov, vfov) = self.fovs(aspect);
        let attitude = self.platform_attitude();
        let relative = self.sensor_relative();
        let slant = self.centre.map(|c| {
            let d = [c[0] - self.sensor[0], c[1] - self.sensor[1], c[2] - self.sensor[2]];
            dot(d, d).sqrt()
        });
        let text = |s: &str| (!s.is_empty()).then(|| s.to_string());
        UasMetadata {
            timestamp_us: self.utc_us,
            mission_id: text(&labels.callsign),
            platform_tail_number: text(&labels.callsign),
            platform_heading_deg: attitude.map(|a| a.0),
            platform_pitch_deg: attitude.map(|a| a.1),
            platform_roll_deg: attitude.map(|a| a.2),
            platform_designation: text(&labels.platform),
            image_source_sensor: Some(["EO", "EO NV", "IR"][self.vision.min(2) as usize].into()),
            sensor_position: Some(at(self.sensor)),
            sensor_alt_msl_m: Some(self.sensor[2]),
            sensor_hfov_deg: Some(hfov),
            sensor_vfov_deg: Some(vfov),
            sensor_rel_azimuth_deg: relative.map(|r| r.0),
            sensor_rel_elevation_deg: relative.map(|r| r.1),
            sensor_rel_roll_deg: relative.map(|r| r.2),
            slant_range_m: slant,
            target_width_m: slant.map(|s| 2.0 * s * (hfov / 2.0).to_radians().tan()),
            frame_center: self.centre.map(at),
            frame_center_elevation_msl_m: self.centre.map(|c| c[2]),
            corners: self.corners.map(|c| [at(c[0]), at(c[1]), at(c[2]), at(c[3])]),
            platform_ground_speed_mps: Some(
                (self.velocity[0].powi(2) + self.velocity[1].powi(2)).sqrt(),
            ),
            platform_call_sign: text(&labels.callsign),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Altis as the mod's converter gives it: corners SW, SE, NW.
    pub(crate) fn altis() -> MapTransform {
        MapTransform::from_samples(&[
            30720.0, 39.718557, 25.011662, 39.726301, 25.490585, 40.087176, 25.001550,
        ])
        .unwrap()
    }

    pub(crate) fn sample() -> FrameMeta {
        FrameMeta {
            utc_us: 1_766_000_000_000_000,
            sensor: [15000.0, 16000.0, 400.0],
            platform_dir: [0.0, 1.0, 0.0],
            platform_up: [0.0, 0.0, 1.0],
            cam_dir: [0.0, 0.70710678, -0.70710678],
            cam_up: [0.0, 0.70710678, 0.70710678],
            fov: 0.5,
            velocity: [3.0, 4.0, 0.0],
            vision: 2,
            centre: Some([15000.0, 16300.0, 100.0]),
            corners: None,
        }
    }

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn transform_matches_the_altis_converter() {
        let t = altis();
        // fn_convert_to_altis at three points, computed by hand.
        let sw = t.apply(0.0, 0.0);
        assert!(close(sw.lat_deg, 39.718557, 1e-12) && close(sw.lon_deg, 25.011662, 1e-12));
        let mid = t.apply(15360.0, 15360.0);
        let lat = 39.718557 + 0.5 * (39.726301 - 39.718557) + 0.5 * (40.087176 - 39.718557);
        let lon = 25.011662 + 0.5 * (25.490585 - 25.011662) + 0.5 * (25.001550 - 25.011662);
        assert!(close(mid.lat_deg, lat, 1e-12) && close(mid.lon_deg, lon, 1e-12));
        assert!(MapTransform::from_samples(&[30720.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).is_err());
        assert!(MapTransform::from_samples(&[1.0, 2.0]).is_err());
        // A size that is not positive, or a value that is not finite.
        let good = [30720.0, 39.7, 25.0, 39.7, 25.5, 40.1, 25.0];
        for (i, bad) in [(0, 0.0), (0, -1.0), (0, f64::NAN), (3, f64::INFINITY), (6, f64::NAN)] {
            let mut v = good;
            v[i] = bad;
            assert_eq!(MapTransform::from_samples(&v).err().as_deref(), Some("ERR_INVALID_TRANSFORM"), "{v:?}");
        }
        assert!(MapTransform::from_samples(&good).is_ok());
    }

    #[test]
    fn platform_attitude_heading_pitch_roll() {
        let mut m = sample();
        assert_eq!(m.platform_attitude().map(|a| a.0.round()), Some(0.0));
        // Heading east, nose 10 degrees up, right wing 20 degrees down.
        let (p, r) = (10f64.to_radians(), 20f64.to_radians());
        let d = [p.cos(), 0.0, p.sin()];
        // Level right vector for heading east is south: (0, -1, 0).
        let right_level = [0.0, -1.0, 0.0];
        let up_level = cross(right_level, d);
        let right = [
            right_level[0] * r.cos() - up_level[0] * r.sin(),
            right_level[1] * r.cos() - up_level[1] * r.sin(),
            right_level[2] * r.cos() - up_level[2] * r.sin(),
        ];
        let up = cross(right, d);
        m.platform_dir = d;
        m.platform_up = up;
        let (h, pi, ro) = m.platform_attitude().unwrap();
        assert!(close(h, 90.0, 1e-9), "{h}");
        assert!(close(pi, 10.0, 1e-9), "{pi}");
        assert!(close(ro, 20.0, 1e-9), "{ro}");
    }

    #[test]
    fn sensor_relative_angles() {
        let mut m = sample();
        let (az, el, roll) = m.sensor_relative().unwrap();
        assert!(close(az, 0.0, 1e-6) && close(el, -45.0, 1e-6) && close(roll, 0.0, 1e-6));
        // Looking right and 30 down, image rolled 10 degrees clockwise.
        let (a, e, r) = (90f64.to_radians(), (-30f64).to_radians(), 10f64.to_radians());
        let d = [a.sin() * e.cos(), a.cos() * e.cos(), e.sin()];
        let u0 = [-a.sin() * e.sin(), -a.cos() * e.sin(), e.cos()];
        let r0 = cross(d, u0);
        m.cam_dir = d;
        m.cam_up = [
            u0[0] * r.cos() + r0[0] * r.sin(),
            u0[1] * r.cos() + r0[1] * r.sin(),
            u0[2] * r.cos() + r0[2] * r.sin(),
        ];
        let (az, el, roll) = m.sensor_relative().unwrap();
        assert!(close(az, 90.0, 1e-6), "{az}");
        assert!(close(el, -30.0, 1e-6), "{el}");
        assert!(close(roll, 10.0, 1e-6), "{roll}");
        // Straight down with the nose at the top of the picture: no roll.
        m.cam_dir = [0.0, 0.0, -1.0];
        m.cam_up = [0.0, 1.0, 0.0];
        let (_, el, roll) = m.sensor_relative().unwrap();
        assert!(close(el, -90.0, 1e-6) && close(roll.min(360.0 - roll), 0.0, 1e-6), "{roll}");
    }

    #[test]
    fn values_for_st0601() {
        let m = sample();
        let u = m.to_uas(
            &altis(),
            &Labels {
                callsign: "UAV-1".into(),
                platform: "AR-2 Darter".into(),
            },
            1024.0 / 576.0,
        );
        let (hfov, vfov) = (u.sensor_hfov_deg.unwrap(), u.sensor_vfov_deg.unwrap());
        assert!(close(vfov, 2.0 * 0.5f64.atan().to_degrees(), 1e-9));
        assert!(close(hfov, 2.0 * (0.5f64 * 1024.0 / 576.0).atan().to_degrees(), 1e-9));
        assert!(close(u.slant_range_m.unwrap(), (300f64.powi(2) * 2.0).sqrt(), 1e-9));
        assert_eq!(u.sensor_alt_msl_m, Some(400.0));
        assert_eq!(u.frame_center_elevation_msl_m, Some(100.0));
        assert_eq!(u.platform_ground_speed_mps, Some(5.0));
        assert_eq!(u.image_source_sensor.as_deref(), Some("IR"));
        assert_eq!(u.platform_tail_number.as_deref(), Some("UAV-1"));
        assert_eq!(u.platform_designation.as_deref(), Some("AR-2 Darter"));
        assert_eq!(u.timestamp_us, m.utc_us);
        assert!(u.corners.is_none());
    }

    #[test]
    fn tick_values_parse() {
        let mut v = vec![0.0; TICK_VALUES];
        v[0] = 1.0;
        v[15] = 0.5;
        v[19] = 1.0;
        v[20] = 1.0;
        v[23] = 7.0;
        let m = FrameMeta::from_tick(&v, 5).unwrap();
        assert_eq!(m.sensor, [1.0, 0.0, 0.0]);
        assert_eq!(m.centre, Some([0.0, 0.0, 7.0]));
        assert!(m.corners.is_none());
        assert_eq!((m.vision, m.utc_us, m.fov), (1, 5, 0.5));
        v[24] = 1.0;
        v[36] = 9.0;
        assert_eq!(FrameMeta::from_tick(&v, 5).unwrap().corners.unwrap()[3], [0.0, 0.0, 9.0]);
        assert!(FrameMeta::from_tick(&v[..10], 5).is_err());
        v[3] = f64::NAN;
        assert!(FrameMeta::from_tick(&v, 5).is_err());
    }
}
