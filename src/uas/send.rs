use arma_rs::Context;
use log::info;
use std::net::UdpSocket;

use super::cameras::CameraSet;
use super::constants::{AUTOPILOT_COMPONENT_ID, GIMBAL_COMPONENT_ID, MAV_TYPE_GIMBAL};
use super::endpoint::socket_for_send;
use super::identity::{map_vehicle_type, stable_mavlink_identity, stable_system_id, uastool_uid};
use super::packets::{
    attitude_packet, autopilot_version_packet, component_heartbeat_packet,
    extended_sys_state_packet, gimbal_manager_information_packet, global_position_int_packet,
    gps_raw_int_packet, heartbeat_packet, home_position_packet, system_status_packet,
    vfr_hud_packet,
};
use super::payload::{UasSystemPayload, UasTelemetryPayload};
use super::state::{latest_system, record_system, LatestUasSystem};

fn sending_socket(ctx: &Context, error_prefix: &str) -> Result<UdpSocket, &'static str> {
    if let Some(socket) = socket_for_send() {
        return Ok(socket);
    }

    match UdpSocket::bind("0.0.0.0:0") {
        Ok(socket) => Ok(socket),
        Err(error) => {
            let _ = ctx.callback_data(
                "MAVLINK MOCK ERROR",
                "Failed to bind UDP socket",
                error.to_string(),
            );
            info!("{} failed to bind UDP socket: {}", error_prefix, error);
            Err("Failed to bind MAVLink mock socket")
        }
    }
}

pub fn send_uas_telemetry(ctx: Context, payload: UasTelemetryPayload) -> &'static str {
    super::guarded("send_uas_telemetry", || send_uas_telemetry_inner(ctx, payload))
}

fn send_uas_telemetry_inner(ctx: Context, payload: UasTelemetryPayload) -> &'static str {
    info!(
        "MAVLink mock send requested to {} sysid={} compid={} lat={} lon={} alt_msl={} rel_alt={} heading={} speed={} flying={}",
        payload.address,
        payload.system_id,
        payload.component_id,
        payload.lat_deg,
        payload.lon_deg,
        payload.alt_msl_m,
        payload.rel_alt_m,
        payload.heading_deg,
        payload.groundspeed_mps,
        payload.flying
    );

    let socket = match sending_socket(&ctx, "MAVLink mock") {
        Ok(socket) => socket,
        Err(message) => return message,
    };

    let packets = [
        heartbeat_packet(&payload),
        gps_raw_int_packet(&payload),
        global_position_int_packet(&payload),
        attitude_packet(&payload),
        vfr_hud_packet(&payload),
    ];

    for (index, packet) in packets.iter().enumerate() {
        if let Err(error) = socket.send_to(packet, &payload.address) {
            let _ = ctx.callback_data(
                "MAVLINK MOCK ERROR",
                "Failed to send MAVLink packet",
                error.to_string(),
            );
            info!(
                "MAVLink mock failed sending packet {} to {}: {}",
                index, payload.address, error
            );
            return "Failed to send MAVLink mock telemetry";
        }
    }

    info!(
        "MAVLink mock sent {} packets to {}",
        packets.len(),
        payload.address
    );
    "Sent MAVLink mock telemetry"
}

pub fn send_uas_system(ctx: Context, payload: UasSystemPayload) -> &'static str {
    super::guarded("send_uas_system", || send_uas_system_inner(ctx, payload))
}

fn send_uas_system_inner(ctx: Context, payload: UasSystemPayload) -> &'static str {
    let mavlink_identity = stable_mavlink_identity(&payload.callsign, &payload.entity_uuid);
    let system_id = stable_system_id(&mavlink_identity);
    record_system(system_id, &mavlink_identity, &payload);
    let Some(system) = latest_system(system_id) else {
        return "Failed to record MAVLink system";
    };

    info!(
        "MAVLink system send requested to {} entity_uuid={} mavlink_identity={} uastool_uid={}.<transport> sysid={} callsign={} lat={} lon={} alt_msl={} rel_alt={} heading={} video_uri={} cameras={}",
        payload.address,
        payload.entity_uuid,
        mavlink_identity,
        uastool_uid(&mavlink_identity),
        system_id,
        payload.callsign,
        payload.lat_deg,
        payload.lon_deg,
        payload.alt_msl_m,
        payload.rel_alt_m,
        payload.heading_deg,
        payload.video_uri,
        camera_summary(&system.cameras)
    );

    let socket = match sending_socket(&ctx, "MAVLink system") {
        Ok(socket) => socket,
        Err(message) => return message,
    };
    let packets = system_packets(system_id, &mavlink_identity, &payload, &system);

    for (index, packet) in packets.iter().enumerate() {
        if let Err(error) = socket.send_to(packet, &payload.address) {
            let _ = ctx.callback_data(
                "MAVLINK MOCK ERROR",
                "Failed to send MAVLink packet",
                error.to_string(),
            );
            info!(
                "MAVLink system failed sending packet {} to {}: {}",
                index, payload.address, error
            );
            return "Failed to send MAVLink system telemetry";
        }
    }

    info!(
        "MAVLink system sent {} packets to {} for sysid={} (camera comps={:?}, gimbal comp={})",
        packets.len(),
        payload.address,
        system_id,
        system
            .cameras
            .views
            .iter()
            .map(|v| v.component)
            .collect::<Vec<_>>(),
        GIMBAL_COMPONENT_ID
    );
    "Sent MAVLink system telemetry"
}

fn camera_summary(cameras: &CameraSet) -> String {
    cameras
        .views
        .iter()
        .map(|v| {
            format!(
                "{}:{} uri={} pitch={:.1} yaw={:.1} hfov={:.1}",
                v.component, v.name, v.uri, v.pitch_deg, v.yaw_deg, v.hfov_deg
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// One broadcast: the autopilot, then each camera component with its own
/// URI and view (see `cameras`).
pub(crate) fn system_packets(
    system_id: u8,
    mavlink_identity: &str,
    payload: &UasSystemPayload,
    system: &LatestUasSystem,
) -> Vec<Vec<u8>> {
    let autopilot_payload = UasTelemetryPayload {
        address: payload.address.clone(),
        system_id,
        component_id: AUTOPILOT_COMPONENT_ID,
        vehicle_type: map_vehicle_type(payload.vehicle_type),
        lat_deg: payload.lat_deg,
        lon_deg: payload.lon_deg,
        alt_msl_m: payload.alt_msl_m,
        rel_alt_m: payload.rel_alt_m,
        heading_deg: payload.heading_deg,
        groundspeed_mps: payload.groundspeed_mps,
        roll_deg: payload.roll_deg,
        pitch_deg: payload.pitch_deg,
        yaw_deg: payload.yaw_deg,
        flying: payload.flying,
        velocity_ned: payload.velocity_ned,
    };

    let mut packets = vec![
        heartbeat_packet(&autopilot_payload),
        gps_raw_int_packet(&autopilot_payload),
        global_position_int_packet(&autopilot_payload),
        attitude_packet(&autopilot_payload),
        vfr_hud_packet(&autopilot_payload),
        system_status_packet(system_id, payload.battery_remaining_pct),
        extended_sys_state_packet(system_id, payload.landed),
        autopilot_version_packet(system_id, mavlink_identity),
        home_position_packet(
            system_id,
            system.home_lat_deg,
            system.home_lon_deg,
            system.home_alt_msl_m,
        ),
        component_heartbeat_packet(system_id, GIMBAL_COMPONENT_ID, MAV_TYPE_GIMBAL),
        gimbal_manager_information_packet(system_id),
    ];
    packets.extend(system.cameras.broadcast(system_id));
    packets
}
