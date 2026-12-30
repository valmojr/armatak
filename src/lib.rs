use arma_rs::{arma, Extension, Group};
use rustls::crypto::aws_lc_rs;
mod mdns;
mod r2t;
mod r2t_stream;
mod structs;
mod tcp;
mod tests;
mod uas;
mod udp_socket;
mod video_stream;

mod cot;
mod klv;
mod utils;

#[arma]
pub fn init() -> Extension {
    use log4rs::append::file::FileAppender;
    use log4rs::config::{Appender, Config, Root};
    use log4rs::encode::pattern::PatternEncoder;

    let file_appender = FileAppender::builder()
        .append(true)
        .encoder(Box::new(PatternEncoder::new("{d} {t} - {m}{n}")))
        .build("armatak.log")
        .unwrap();

    let config = Config::builder()
        .appender(Appender::builder().build("file", Box::new(file_appender)))
        .build(
            Root::builder()
                .appender("file")
                .build(log::LevelFilter::Info),
        )
        .unwrap();

    log4rs::init_config(config).unwrap();

    let _ = aws_lc_rs::default_provider().install_default();
    log::info!("Initialized rustls aws-lc crypto provider.");

    Extension::build()
        .command("local_ip", utils::address::get_local_address)
        .command("uuid", utils::uuid::get_uuid)
        .command("log", utils::log::log_info)
        .group(
            "uas",
            Group::new()
                .command("start_endpoint", uas::start_endpoint)
                .command("lan_ip", utils::address::lan_ip)
                .command("r2t_list", r2t::r2t_list)
                .command("r2t_read", r2t::r2t_read)
                .command("r2t_start", r2t_stream::r2t_start)
                .command("r2t_publish", r2t_stream::r2t_publish)
                .command("r2t_publish_klv", r2t_stream::r2t_publish_klv)
                .command("r2t_diag", r2t_stream::r2t_diag)
                .command("r2t_tick", r2t_stream::r2t_tick)
                .command("r2t_tick_klv", r2t_stream::r2t_tick_klv)
                .command("r2t_status", r2t_stream::r2t_status)
                .command("r2t_stop", r2t_stream::r2t_stop)
                .command("r2t_cam_publish", r2t_stream::r2t_cam_publish)
                .command("r2t_cam_mirror", r2t_stream::r2t_cam_mirror)
                .command("r2t_cam_follow", r2t_stream::r2t_cam_follow)
                .command("r2t_cam_tick", r2t_stream::r2t_cam_tick)
                .command("r2t_cam_capture", r2t_stream::r2t_cam_capture)
                .command("r2t_cam_status", r2t_stream::r2t_cam_status)
                .command("r2t_cam_stop", r2t_stream::r2t_cam_stop)
                .command("start_observation", uas::start_observation)
                .command("send_observation", uas::send_observation)
                .command("stop_observation", uas::stop_observation)
                .command("leave_mission", uas::leave_mission)
                .command("stop_endpoint", uas::stop_endpoint)
                .command("send_uas_telemetry", uas::send_uas_telemetry)
                .command("send_uas_system", uas::send_uas_system),
        )
        .group(
            "mdns",
            Group::new()
                .command("start_uas_advertisement", mdns::start_uas_advertisement)
                .command("stop", mdns::stop),
        )
        .group(
            "udp_socket",
            Group::new()
                .command("start", udp_socket::start)
                .command("start_lrf", udp_socket::start_lrf)
                .command("start_cot", udp_socket::start_cot)
                .command("send_payload", udp_socket::send_payload)
                .command("send_gps_cot", udp_socket::send_gps_cot)
                .command("send_eud_cot", udp_socket::send_eud_cot)
                .command("send_lrf", udp_socket::send_lrf)
                .command("clear_lrf", udp_socket::clear_lrf)
                .command(
                    "send_digital_pointer_cot",
                    udp_socket::send_digital_pointer_cot,
                )
                .command("stop", udp_socket::stop),
        )
        .group(
            "tcp_socket",
            Group::new()
                .command("start", tcp::start)
                .command("start_mtls", tcp::start_mtls)
                .command("start_enroll_mtls", tcp::start_enroll_mtls)
                .command("stop", tcp::stop)
                .command("send_payload", tcp::send_payload)
                .group(
                    "cot",
                    Group::new()
                        .command("eud", tcp::cot::send_eud_cot)
                        .command("marker", tcp::cot::send_marker_cot)
                        .command("report_marker", tcp::cot::send_report_marker_cot)
                        .command("digital_pointer", tcp::cot::send_digital_pointer_cot)
                        .command("delete", tcp::cot::send_delete_cot)
                        .command("chat", tcp::cot::send_message_cot)
                        .command("uas_platform", tcp::cot::send_uas_platform_cot)
                        .command("uas_video", tcp::cot::send_uas_video_cot)
                        .command("uas_sensor", tcp::cot::send_uas_sensor_cot),
                )
                .group(
                    "draw",
                    Group::new()
                        .command("circle", tcp::draw::send_circle_cot)
                        .command("ellipse", tcp::draw::send_ellipse_cot)
                        .command("rectangle", tcp::draw::send_rectangle_cot)
                        .command("free", tcp::draw::send_freedraw_cot)
                        .command("vector", tcp::draw::send_vectordraw_cot)
                        .command("route", tcp::draw::send_route_cot)
                        .command("tactical", tcp::draw::send_tactical_cot),
                ),
        )
        .group(
            "video_stream",
            Group::new()
                .command("start", video_stream::start_stream)
                .command("stop", video_stream::stop_stream),
        )
        .finish()
}

/// Kills a running R2T ffmpeg publisher when the DLL is unloaded.
#[cfg(windows)]
#[no_mangle]
extern "system" fn DllMain(
    _module: *mut std::ffi::c_void,
    reason: u32,
    _reserved: *mut std::ffi::c_void,
) -> i32 {
    const DLL_PROCESS_DETACH: u32 = 0;
    if reason == DLL_PROCESS_DETACH {
        r2t_stream::on_unload();
    }
    1
}
