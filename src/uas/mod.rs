mod callbacks;
mod cameras;
mod constants;
mod crc;
mod endpoint;
mod identity;
mod observation;
mod packets;
mod payload;
mod send;
mod state;
#[cfg(test)]
mod telemetry_tests;
#[cfg(test)]
mod wire;

pub use endpoint::{start_endpoint, stop_endpoint};
#[allow(unused_imports)]
pub use payload::{UasSystemPayload, UasTelemetryPayload};
pub use send::{send_uas_system, send_uas_telemetry};

pub use observation::{send_observation, start_observation, stop_observation};

/// `uas:leave_mission`: stops what the mission set up for the EUD (the UDP
/// clients, the mDNS advertisement, the MAVLink endpoint and the observation
/// session) without callbacks and without waiting for any thread. The TAK TCP
/// link and the video are left alone. Replies `OK not_running` or
/// `OK released <what ran>`.
pub fn leave_mission() -> String {
    guarded("leave_mission", || {
        let released: Vec<&str> = [
            ("udp", crate::udp_socket::release()),
            ("mdns", crate::mdns::release()),
            ("endpoint", endpoint::release()),
            ("observation", observation::release()),
        ]
        .into_iter()
        .filter_map(|(name, ran)| ran.then_some(name))
        .collect();
        if released.is_empty() {
            "OK not_running".into()
        } else {
            format!("OK released {}", released.join(","))
        }
    })
}

/// Runs a `uas:` command and turns a panic into the reply `ERR_PANIC`: a
/// panic must never unwind into the game, which would close it.
pub(crate) fn guarded<R: From<&'static str>>(command: &str, f: impl FnOnce() -> R) -> R {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| {
        log::error!("uas:{command} panicked; replied ERR_PANIC");
        R::from("ERR_PANIC")
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_panicking_command_replies_an_error() {
        let reply: &str = super::guarded("test", || panic!("test panic"));
        assert_eq!(reply, "ERR_PANIC");
        assert_eq!(super::guarded("test", || String::from("OK")), "OK");
    }
}
