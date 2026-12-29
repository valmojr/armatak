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
    }

}
