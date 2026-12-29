//! KLV path of the R2T publisher.
//!
//! ffmpeg only encodes: raw BGRA on stdin, H.264 in FLV on stdout. Each
//! access unit is paired with the frame it was encoded from (the writer
//! numbers the frames it hands to ffmpeg, and ffmpeg's constant input rate
//! makes the FLV timestamp give that number back), muxed into MPEG-TS with
//! the frame's ST 0601 packet as synchronous KLV at the same PTS, and sent
//! to MediaMTX over SRT as `publish:<path>`. MediaMTX serves the same path
//! over RTSP with an H.264 track and an RFC 6597 KLV track, which ATAK reads.

use super::flv::FlvReader;
use super::frame::{FrameMeta, Labels, MapTransform};
use super::mpegts::{datagrams, TsFrame, TsMuxer};
use super::srt::{SrtCaller, SrtStats};
use super::st0601;
use std::collections::VecDeque;
use std::io::Read;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// SRT receiver latency asked of MediaMTX, milliseconds.
pub(crate) const SRT_LATENCY_MS: u16 = 120;
/// The peer counts as gone after this long without any packet from it.
pub(crate) const SRT_SILENT: Duration = Duration::from_secs(5);
/// A frame counts as delivered only while the peer answered this recently.
const SRT_ALIVE: Duration = Duration::from_secs(2);
/// PTS lead over the PCR at the frame's hand-off to ffmpeg.
const PTS_DELAY_90K: u64 = 45_000;
/// The least PTS lead over the PCR when a frame is muxed.
const PTS_MIN_LEAD_90K: u64 = 9_000;
const CLOCK_BASE_90K: u64 = 90_000;

/// What the publisher needs to add KLV to a stream.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KlvConfig {
    /// MediaMTX SRT port on the RTSP URL's host.
    pub srt_port: u16,
    pub map: MapTransform,
    pub labels: Labels,
}

/// SRT address and MediaMTX stream id for an RTSP publish URL:
/// `rtsp://[user:pass@]host[:port]/path[?query]` gives `host:srt_port` and
/// `publish:path[:user:pass]`.
pub(crate) fn srt_target(rtsp_url: &str, srt_port: u16) -> Option<(String, u16, String)> {
    let start = rtsp_url.find("://")? + 3;
    let rest = &rtsp_url[start..];
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let path = path.split(['?', '#']).next().unwrap_or("").trim_matches('/');
    if path.is_empty() {
        return None;
    }
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, authority),
    };
    let host = if let Some(v6) = hostport.strip_prefix('[') {
        v6.split(']').next()?
    } else {
        hostport.split(':').next()?
    };
    if host.is_empty() {
        return None;
    }
    let stream_id = match userinfo {
        Some(u) if !u.is_empty() => {
            let (user, pass) = u.split_once(':').unwrap_or((u, ""));
            format!("publish:{path}:{user}:{pass}")
        }
        _ => format!("publish:{path}"),
    };
    Some((host.to_string(), srt_port, stream_id))
}

/// Connects the SRT publisher; on the encoder thread, never the game thread.
pub(crate) fn connect(host: &str, port: u16, stream_id: &str, timeout: Duration) -> Result<SrtCaller, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve failed: {e}"))?
        .collect();
    let mut last = "no address".to_string();
    for addr in addrs {
        match SrtCaller::connect(addr, stream_id, SRT_LATENCY_MS, timeout) {
            Ok(c) => return Ok(c),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

/// ffmpeg arguments: raw BGRA on stdin at a constant `fps` (frame n has
/// timestamp n / fps), the same x264 settings as the RTSP path, FLV on
/// stdout.
pub(crate) fn ffmpeg_args(width: u32, height: u32, fps: u32) -> Vec<String> {
    let gop = (fps * 2).max(2);
    let mut args: Vec<String> = [
        "-hide_banner", "-loglevel", "error", "-nostats", "-nostdin", "-f", "rawvideo", "-pix_fmt",
        "bgra", "-video_size",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(format!("{width}x{height}"));
    args.push("-framerate".into());
    args.push(fps.to_string());
    args.extend(
        [
            "-i", "pipe:0", "-an", "-c:v", "libx264", "-preset", "ultrafast", "-tune",
            "zerolatency", "-pix_fmt", "yuv420p", "-bf", "0", "-g",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.push(gop.to_string());
    args.extend(
        ["-fps_mode", "passthrough", "-flvflags", "no_duration_filesize", "-f", "flv", "pipe:1"]
            .iter()
            .map(|s| s.to_string()),
    );
    args
}

/// A frame handed to ffmpeg, waiting for its access unit.
pub(crate) struct Pending {
    pub index: u64,
    pub sent: Instant,
    pub meta: Option<Arc<FrameMeta>>,
}

/// Frames in ffmpeg, in hand-off order.
#[derive(Default)]
pub(crate) struct PendingQueue {
    queue: Mutex<VecDeque<Pending>>,
    next: Mutex<u64>,
}

impl PendingQueue {
    /// Records the next frame handed to ffmpeg; call before writing it.
    pub(crate) fn push(&self, meta: Option<Arc<FrameMeta>>) {
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        // Never more than a few seconds of frames inside ffmpeg.
        if q.len() >= 256 {
            q.pop_front();
        }
        q.push_back(Pending {
            index: *next,
            sent: Instant::now(),
            meta,
        });
        *next += 1;
    }

    /// The frame with number `index`; older unmatched frames are dropped.
    fn take(&self, index: u64) -> Option<Pending> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        while q.front().is_some_and(|p| p.index < index) {
            q.pop_front();
        }
        if q.front().is_some_and(|p| p.index == index) {
            q.pop_front()
        } else {
            None
        }
    }
}

/// One access unit sent.
pub(crate) struct Delivery {
    /// The peer answered recently, so the frame counts as delivered.
    pub alive: bool,
    pub klv: bool,
    pub stats: SrtStats,
}

/// Reads ffmpeg's FLV, pairs and muxes each access unit, sends it over SRT.
/// Returns at the end of ffmpeg's output, or with the reason the link
/// failed. `aspect` is the published picture's width over height.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pump(
    mut stdout: impl Read,
    mut srt: SrtCaller,
    queue: &PendingQueue,
    fps: u32,
    aspect: f64,
    map: &MapTransform,
    labels: &Labels,
    mut on_delivery: impl FnMut(Delivery),
) -> Result<(), String> {
    let origin = Instant::now();
    let ticks = |t: Instant| t.saturating_duration_since(origin).as_micros() as u64 * 9 / 100;
    let mut flv = FlvReader::default();
    let mut mux = TsMuxer::new();
    let mut ts = Vec::with_capacity(64 * 1024);
    let mut last_pts = 0u64;
    let result = loop {
        let frame = match flv.next_frame(&mut stdout) {
            Ok(Some(f)) => f,
            Ok(None) => break Ok(()),
            Err(e) => break Err(format!("ffmpeg output: {e}")),
        };
        let index = (frame.timestamp_ms as u64 * fps as u64 + 500) / 1000;
        let pending = queue.take(index);
        let now = Instant::now();
        let pcr_90k = CLOCK_BASE_90K + ticks(now);
        let sent = pending.as_ref().map_or(now, |p| p.sent);
        let pts = (CLOCK_BASE_90K + ticks(sent) + PTS_DELAY_90K)
            .max(pcr_90k + PTS_MIN_LEAD_90K)
            .max(last_pts + 1);
        last_pts = pts;
        let klv = pending
            .as_ref()
            .and_then(|p| p.meta.as_ref())
            .map(|m| st0601::encode(&m.to_uas(map, labels, aspect)));
        ts.clear();
        mux.mux(
            &TsFrame {
                access_unit: &frame.annex_b,
                keyframe: frame.keyframe,
                pts_90k: pts,
                pcr_27m: pcr_90k * 300,
                klv: klv.as_deref(),
            },
            &mut ts,
        );
        if let Err(e) = datagrams(&ts).try_for_each(|d| srt.send(d)) {
            break Err(format!("SRT send: {e}"));
        }
        if let Err(e) = srt.poll() {
            break Err(format!("SRT: {e}"));
        }
        if srt.silent_for() > SRT_SILENT {
            break Err(format!(
                "SRT peer silent for {:.1} s",
                srt.silent_for().as_secs_f64()
            ));
        }
        on_delivery(Delivery {
            alive: srt.silent_for() < SRT_ALIVE,
            klv: klv.is_some(),
            stats: srt.stats(),
        });
    };
    srt.close();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_target_from_rtsp_url() {
        assert_eq!(
            srt_target("rtsp://192.168.1.5:8554/uas1", 8890),
            Some(("192.168.1.5".into(), 8890, "publish:uas1".into()))
        );
        assert_eq!(
            srt_target("rtsp://u:p@host/a/b?x=1", 9000),
            Some(("host".into(), 9000, "publish:a/b:u:p".into()))
        );
        assert_eq!(
            srt_target("rtsps://[::1]:8322/cam/", 8890),
            Some(("::1".into(), 8890, "publish:cam".into()))
        );
        assert_eq!(srt_target("rtsp://host:8554/", 8890), None);
        assert_eq!(srt_target("rtsp://:8554/x", 8890), None);
    }

    #[test]
    fn pending_queue_pairs_by_index_and_drops_older() {
        let q = PendingQueue::default();
        for _ in 0..4 {
            q.push(None);
        }
        assert_eq!(q.take(1).map(|p| p.index), Some(1));
        // 0 was skipped by ffmpeg: dropped, never matched.
        assert!(q.take(0).is_none());
        assert_eq!(q.take(3).map(|p| p.index), Some(3));
        assert!(q.take(3).is_none());
    }

    #[test]
    fn ffmpeg_args_encode_to_flv_at_a_constant_rate() {
        let a = ffmpeg_args(1024, 576, 15).join(" ");
        assert!(a.contains("-video_size 1024x576 -framerate 15 -i pipe:0"), "{a}");
        assert!(a.contains("-bf 0 -g 30"), "{a}");
        assert!(a.ends_with("-f flv pipe:1"), "{a}");
        assert!(!a.contains("wallclock"), "{a}");
    }
}
