use std::collections::HashMap;
use std::sync::Mutex;

use lazy_static::lazy_static;

use super::cameras::CameraSet;
use super::payload::UasSystemPayload;

#[derive(Clone)]
pub(crate) struct LatestUasSystem {
    pub mavlink_identity: String,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_msl_m: f32,
    pub rel_alt_m: f32,
    pub heading_deg: f32,
    pub cameras: CameraSet,
    /// The camera component a ground station last asked to stream
    /// (VIDEO_START_STREAMING); logged only. Each camera has its own URI,
    /// so nothing depends on it.
    pub selected_camera_component: Option<u8>,
    pub home_lat_deg: f64,
    pub home_lon_deg: f64,
    pub home_alt_msl_m: f32,
}

lazy_static! {
    static ref LATEST_UAS_SYSTEMS: Mutex<HashMap<u8, LatestUasSystem>> = Mutex::new(HashMap::new());
}

pub(crate) fn record_system(system_id: u8, mavlink_identity: &str, payload: &UasSystemPayload) {
    if let Ok(mut systems) = LATEST_UAS_SYSTEMS.lock() {
        let selected_camera_component = systems
            .get(&system_id)
            .and_then(|system| system.selected_camera_component);
        let home = systems
            .get(&system_id)
            .map(|system| {
                (
                    system.home_lat_deg,
                    system.home_lon_deg,
                    system.home_alt_msl_m,
                )
            })
            .unwrap_or((
                payload.lat_deg,
                payload.lon_deg,
                payload.alt_msl_m - payload.rel_alt_m,
            ));

        systems.insert(
            system_id,
            LatestUasSystem {
                mavlink_identity: mavlink_identity.to_string(),
                lat_deg: payload.lat_deg,
                lon_deg: payload.lon_deg,
                alt_msl_m: payload.alt_msl_m,
                rel_alt_m: payload.rel_alt_m,
                heading_deg: payload.heading_deg,
                cameras: CameraSet::from_payload(payload),
                selected_camera_component,
                home_lat_deg: home.0,
                home_lon_deg: home.1,
                home_alt_msl_m: home.2,
            },
        );
    }
}

pub(crate) fn set_home(system_id: u8, lat_deg: f64, lon_deg: f64, alt_msl_m: f32) {
    if let Ok(mut systems) = LATEST_UAS_SYSTEMS.lock() {
        if let Some(system) = systems.get_mut(&system_id) {
            system.home_lat_deg = lat_deg;
            system.home_lon_deg = lon_deg;
            system.home_alt_msl_m = alt_msl_m;
        }
    }
}

pub(crate) fn latest_system(system_id: u8) -> Option<LatestUasSystem> {
    LATEST_UAS_SYSTEMS
        .lock()
        .ok()
        .and_then(|systems| systems.get(&system_id).cloned())
}

pub(crate) fn set_selected_camera(system_id: u8, component_id: u8) {
    if let Ok(mut systems) = LATEST_UAS_SYSTEMS.lock() {
        if let Some(system) = systems.get_mut(&system_id) {
            system.selected_camera_component = Some(component_id);
        }
    }
}

#[cfg(test)]
pub(crate) fn forget_system(system_id: u8) {
    if let Ok(mut systems) = LATEST_UAS_SYSTEMS.lock() {
        systems.remove(&system_id);
    }
}
