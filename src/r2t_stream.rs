//! Continuous publishing of one engine R2T surface to RTSP.
//!
//! Off by default: nothing here runs until `uas:r2t_start` or `uas:r2t_diag`.
//!
//! Capture happens only inside `uas:r2t_tick`, which script calls on the game
//! thread (normally from a per-frame handler); the extension rate-limits it to
//! the requested fps. All engine and D3D access (`RVExtensionGLock`,
//! `RVExtensionGGetR2TTexture`, the immediate context, creating and releasing
//! staging textures) goes through [`Engine`] and is refused from any thread
//! other than the one that started the session. No extension thread touches
//! the engine: an earlier design that captured from its own thread crashed the
//! game ("Rendering command buffer to small") about one second after start.
//!
//! A tick, under one graphics lock, enumerates the texture, tries a
//! `D3D11_MAP_FLAG_DO_NOT_WAIT` map of a staging copy made on an earlier tick,
//! and copies the surface into the other staging texture if its
//! `lastSeenFrameID` is new.
//!
//! Extension threads (publish mode only):
//! * encoder: converts the latest frame and writes it as raw BGRA to an
//!   external ffmpeg's stdin, behind a one-frame mailbox. If ticks stop
//!   arriving it kills ffmpeg and the status says so.
//! * ffmpeg stderr reader: keeps the last diagnostic line, credentials redacted.
//!
//! ffmpeg runs in a kill-on-close Job Object, so it dies with the game, and is
//! also terminated on `uas:r2t_stop` and on DLL detach.

use crate::klv::frame::{FrameMeta, Labels, MapTransform};
use crate::klv::publish::{self, KlvConfig, PendingQueue};
use crate::r2t::{frame_text, valid_name, Layout};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const MAX_FPS: u32 = 30;
/// Output frames are box-downscaled by an integer factor to fit this edge.
const MAX_OUT_EDGE: u32 = 1280;
/// Bounds of an explicit publish size (`uas:r2t_publish`).
const MIN_OUT_EDGE: u32 = 16;
const MAX_PUBLISH_EDGE: u32 = 1920;
const FPS_WINDOW: Duration = Duration::from_secs(5);
/// Without a tick for this long the session counts as stalled and ffmpeg is
/// stopped until ticks resume.
const STALL: Duration = Duration::from_secs(3);
/// Publish mode: how long the stream is held with the last frame while ticks
/// are absent (single-player pause), before ffmpeg is stopped.
const PAUSE_HOLD: Duration = Duration::from_secs(300);

/// What a tick does. The first three are diagnostics with no encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Take and release the graphics lock.
    Lock,
    /// Lock and enumerate the texture.
    Enum,
    /// Lock, enumerate, copy and map; frames are discarded.
    Copy,
    /// Full capture, published through ffmpeg.
    Publish,
}

impl Mode {
    fn parse(s: &str) -> Option<Mode> {
        match s {
            "lock" => Some(Mode::Lock),
            "enum" => Some(Mode::Enum),
            "copy" => Some(Mode::Copy),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Mode::Lock => "lock",
            Mode::Enum => "enum",
            Mode::Copy => "copy",
            Mode::Publish => "publish",
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A captured frame: tight rows of 4-byte pixels.
pub(crate) struct Frame {
    width: u32,
    height: u32,
    layout: Layout,
    frame_id: u32,
    data: Vec<u8>,
    /// What the game measured in the tick that copied this frame.
    meta: Option<Arc<FrameMeta>>,
}

/// One-frame mailbox between capture and encoder.
#[derive(Default)]
struct Mailbox {
    slot: Mutex<Option<Frame>>,
    ready: Condvar,
    /// Set on stop: no frame is kept and `take` returns at once.
    closed: AtomicBool,
}

impl Mailbox {
    /// Stores the frame; returns true when it replaced an unsent one.
    fn put(&self, frame: Frame) -> bool {
        let mut slot = lock(&self.slot);
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        let replaced = slot.replace(frame).is_some();
        drop(slot);
        self.ready.notify_one();
        replaced
    }

    fn take(&self, timeout: Duration) -> Option<Frame> {
        let slot = lock(&self.slot);
        let (mut slot, _) = self
            .ready
            .wait_timeout_while(slot, timeout, |s| {
                s.is_none() && !self.closed.load(Ordering::Relaxed)
            })
            .unwrap_or_else(|e| e.into_inner());
        slot.take()
    }

    /// Stop: drops the unsent frame, refuses new ones and wakes the encoder.
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        lock(&self.slot).take();
        self.ready.notify_all();
    }
}

#[derive(Default)]
struct Status {
    state: &'static str,
    /// Source width, height, DXGI format, sample count.
    src: Option<(u32, u32, i32, u32)>,
    out: Option<(u32, u32)>,
    /// Size of the last frame the encoder converted.
    converted_src: Option<(u32, u32)>,
    last_frame: Option<u32>,
    /// `uas:r2t_tick` calls, including rate-limited ones.
    calls: u64,
    /// Calls skipped by the rate limit.
    skipped: u64,
    /// Ticks that did work.
    ticks: u64,
    /// Frames read back from staging.
    read: u64,
    /// Engine access refused because it came from the wrong thread.
    foreign: u64,
    tick_sum_ms: f64,
    tick_max_ms: f64,
    last_tick: Option<Instant>,
    new: u64,
    repeat: u64,
    dropped: u64,
    /// Last frame re-sent because no new frame arrived (frozen texture),
    /// to keep the RTSP session alive.
    keepalive: u64,
    gpu_busy: u64,
    missing: u64,
    sent: u64,
    size_changes: u64,
    lock_n: u64,
    lock_sum_ms: f64,
    lock_max_ms: f64,
    hold_sum_ms: f64,
    hold_max_ms: f64,
    ffmpeg: &'static str,
    ffmpeg_starts: u64,
    ffmpeg_last: Option<String>,
    /// Frames ffmpeg muxed to the RTSP connection, across restarts.
    delivered: u64,
    delivered_base: u64,
    last_delivery: Option<Instant>,
    /// (time, delivered) samples from ffmpeg progress reports.
    delivery_samples: VecDeque<(Instant, u64)>,
    /// Connection to the RTSP server: idle, unreachable, connecting,
    /// delivering or backoff.
    link: &'static str,
    /// KLV path: off (not configured), srt (publishing with KLV over SRT)
    /// or rtsp_fallback (SRT unreachable, video only over RTSP).
    klv: &'static str,
    /// Access units sent with a KLV packet, across restarts.
    klv_sent: u64,
    /// SRT packets retransmitted on NAK, across restarts.
    srt_rexmit: u64,
    srt_rexmit_base: u64,
    last_error: Option<String>,
}

impl Status {
    fn error(&mut self, error: String) {
        if self.last_error.as_deref() != Some(error.as_str()) {
            log::warn!("uas:r2t stream: {error}");
        }
        self.last_error = Some(error);
    }
}

/// Delivered frames per second over the recent progress samples.
fn delivery_fps(samples: &VecDeque<(Instant, u64)>, now: Instant) -> f64 {
    let mut recent = samples
        .iter()
        .filter(|(t, _)| now.duration_since(*t) <= FPS_WINDOW);
    let Some(first) = recent.next() else {
        return 0.0;
    };
    let last = recent.next_back().unwrap_or(first);
    // Samples arrive every 0.5 s; a silent ffmpeg means nothing is moving.
    if now.duration_since(last.0) > Duration::from_secs(2) {
        return 0.0;
    }
    let span = last.0.duration_since(first.0).as_secs_f64();
    if span <= 0.0 {
        return 0.0;
    }
    (last.1 - first.1) as f64 / span
}

/// Watchdog and retry timings; shortened in tests.
#[derive(Clone, Copy)]
struct Timings {
    /// A single pipe write stuck this long means ffmpeg stopped reading.
    write_stall: Duration,
    /// No muxed frame for this long while frames are offered.
    mux_stall: Duration,
    /// TCP connect timeout of the pre-start check.
    probe: Duration,
    backoff_base: Duration,
    backoff_max: Duration,
    /// "running" needs a delivered frame within this window.
    delivery_recent: Duration,
    /// Re-send the last frame when no new one arrived for this long.
    keepalive: Duration,
    /// Publish mode: while ticks are absent (game paused), keep re-sending
    /// the last frame this long before stopping ffmpeg.
    pause_hold: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Timings {
            write_stall: Duration::from_secs(3),
            mux_stall: Duration::from_secs(6),
            probe: Duration::from_secs(1),
            backoff_base: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
            delivery_recent: Duration::from_secs(2),
            keepalive: Duration::from_millis(400),
            pause_hold: PAUSE_HOLD,
        }
    }
}

struct Shared {
    name: String,
    fps: u32,
    mode: Mode,
    /// Exact published size; `None` keeps the integer box downscale.
    out_size: Option<(u32, u32)>,
    /// KLV over SRT; `None` publishes video only over RTSP.
    klv: Option<KlvConfig>,
    stall_ms: std::sync::atomic::AtomicU64,
    timings: Timings,
    /// Never logged: may carry credentials.
    url: String,
    url_safe: String,
    stop: AtomicBool,
    mailbox: Mailbox,
    status: Mutex<Status>,
    child: Mutex<Option<Child>>,
    started: Instant,
    /// A mirror captures nothing: it publishes the frames of the session
    /// it follows (see `uas:r2t_cam_follow`).
    mirror: bool,
    /// Mirrors fed with each frame this session converts.
    mirrors: Mutex<Vec<Arc<Shared>>>,
}

impl Shared {
    fn new(name: String, fps: u32, mode: Mode, url: String) -> Self {
        let url_safe = redact_url(&url);
        Shared {
            name,
            fps,
            mode,
            out_size: None,
            klv: None,
            stall_ms: std::sync::atomic::AtomicU64::new(STALL.as_millis() as u64),
            timings: Timings::default(),
            url,
            url_safe,
            stop: AtomicBool::new(false),
            mailbox: Mailbox::default(),
            status: Mutex::new(Status {
                state: "starting",
                ffmpeg: "none",
                link: "idle",
                klv: "off",
                ..Status::default()
            }),
            child: Mutex::new(None),
            started: Instant::now(),
            mirror: false,
            mirrors: Mutex::new(Vec::new()),
        }
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn stall(&self) -> Duration {
        Duration::from_millis(self.stall_ms.load(Ordering::Relaxed))
    }

    fn tick_age(&self, s: &Status, now: Instant) -> Duration {
        now.duration_since(s.last_tick.unwrap_or(self.started))
    }

    /// True when the session is live but no tick arrived within `stall`.
    fn stalled(&self, s: &Status, now: Instant) -> bool {
        !self.stopping() && self.tick_age(s, now) > self.stall()
    }

    /// Publish mode, ticks absent but within the hold: the stream is kept
    /// alive with the last frame (single-player pause, loading).
    fn paused(&self, s: &Status, now: Instant) -> bool {
        self.mode == Mode::Publish
            && self.stalled(s, now)
            && self.tick_age(s, now) <= self.stall() + self.timings.pause_hold
    }

    /// Ticks absent for good: stop ffmpeg.
    fn expired(&self, s: &Status, now: Instant) -> bool {
        self.stalled(s, now) && !self.paused(s, now)
    }

    fn render(&self) -> String {
        let now = Instant::now();
        let s = lock(&self.status);
        let src = s.src.map_or("none".into(), |(w, h, f, n)| {
            format!(
                "{w}x{h} fmt={f}({}) samples={n}",
                crate::r2t::format_name(f)
            )
        });
        let out = s.out.map_or("none".into(), |(w, h)| format!("{w}x{h}"));
        // A fixed publish size larger than the source is an upscale: the
        // detail is that of the source (PiP quality sets the texture size).
        let detail = match (self.out_size, s.converted_src) {
            (Some((ow, oh)), Some((w, h))) if w > 0 && h > 0 => {
                let k = (ow as f64 / w as f64).max(oh as f64 / h as f64);
                if k > 1.001 {
                    format!("limited_by_source_upscaled_x{k:.2}")
                } else {
                    "full".into()
                }
            }
            _ => "n/a".into(),
        };
        let lock_avg = if s.lock_n == 0 {
            0.0
        } else {
            s.lock_sum_ms / s.lock_n as f64
        };
        let hold_avg = if s.lock_n == 0 {
            0.0
        } else {
            s.hold_sum_ms / s.lock_n as f64
        };
        let tick_avg = if s.ticks == 0 {
            0.0
        } else {
            s.tick_sum_ms / s.ticks as f64
        };
        let tick_age = s.last_tick.map_or("never".into(), |t| {
            format!("{:.0}", now.duration_since(t).as_secs_f64() * 1000.0)
        });
        let delivering = s
            .last_delivery
            .is_some_and(|d| now.duration_since(d) <= self.timings.delivery_recent);
        let state = if self.paused(&s, now) {
            "paused_no_ticks"
        } else if self.stalled(&s, now) {
            "stalled_no_ticks"
        } else if self.mode == Mode::Publish && matches!(s.state, "running" | "starting") {
            // Publishing counts as running only while ffmpeg delivers frames.
            match (delivering, s.link) {
                (true, _) => "running",
                (false, "idle" | "delivering") => "connecting",
                (false, link) => link,
            }
        } else {
            s.state
        };
        format!(
            "OK state={} mode={} name={} fps_target={} fps_real={:.2} uptime_s={:.1} src={} out={} detail={} last_frame={} calls={} skipped={} ticks={} last_tick_ms_ago={} tick_ms_avg={:.2} tick_ms_max={:.2} read={} foreign={} new={} repeat={} dropped={} keepalive={} gpu_busy={} missing={} sent={} delivered={} size_changes={} lock_ms_avg={:.2} lock_ms_max={:.2} hold_ms_avg={:.2} hold_ms_max={:.2} ffmpeg={} link={} ffmpeg_starts={} klv={} klv_sent={} srt_rexmit={} url={} ffmpeg_last={} last_error={}",
            state,
            self.mode.as_str(),
            self.name,
            self.fps,
            delivery_fps(&s.delivery_samples, now),
            now.duration_since(self.started).as_secs_f64(),
            src,
            out,
            detail,
            s.last_frame.map_or("none".into(), frame_text),
            s.calls,
            s.skipped,
            s.ticks,
            tick_age,
            tick_avg,
            s.tick_max_ms,
            s.read,
            s.foreign,
            s.new,
            s.repeat,
            s.dropped,
            s.keepalive,
            s.gpu_busy,
            s.missing,
            s.sent,
            s.delivered,
            s.size_changes,
            lock_avg,
            s.lock_max_ms,
            hold_avg,
            s.hold_max_ms,
            s.ffmpeg,
            s.link,
            s.ffmpeg_starts,
            s.klv,
            s.klv_sent,
            s.srt_rexmit,
            self.url_safe,
            s.ffmpeg_last.as_deref().unwrap_or("none"),
            s.last_error.as_deref().unwrap_or("none"),
        )
    }

    /// Kills ffmpeg if running and records how it ended.
    fn kill_child(&self) {
        let child = lock(&self.child).take();
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
            lock(&self.status).ffmpeg = "stopped";
        }
    }
}

// ---------------------------------------------------------------- validation

/// Accepts `rtsp://` or `rtsps://` URLs made of printable ASCII, with a host.
fn validate_url(url: &str) -> Result<(), &'static str> {
    if url.is_empty() || url.len() > 512 {
        return Err("ERR_INVALID_URL length");
    }
    if !url
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
    {
        return Err("ERR_INVALID_URL characters");
    }
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("rtsp://") {
        r
    } else if let Some(r) = lower.strip_prefix("rtsps://") {
        r
    } else {
        return Err("ERR_INVALID_URL scheme must be rtsp:// or rtsps://");
    };
    let authority = rest.split('/').next().unwrap_or("");
    let hostport = authority.rsplit('@').next().unwrap_or("");
    let host = if let Some(stripped) = hostport.strip_prefix('[') {
        stripped.split(']').next().unwrap_or("")
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Err("ERR_INVALID_URL host");
    }
    if let Some(port) = hostport.rsplit_once("]:").map(|p| p.1).or_else(|| {
        (!hostport.starts_with('['))
            .then(|| hostport.split_once(':').map(|p| p.1))
            .flatten()
    }) {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err("ERR_INVALID_URL port");
        }
    }
    Ok(())
}

/// Replaces any `user:pass@` with `***@`.
fn redact_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.into();
    };
    let start = scheme_end + 3;
    let authority_end = url[start..].find('/').map_or(url.len(), |i| start + i);
    match url[start..authority_end].rfind('@') {
        Some(at) => format!("{}***{}", &url[..start], &url[start + at..]),
        None => url.into(),
    }
}

/// Removes the URL and its user information from a diagnostic line.
fn redact_line(line: &str, url: &str, url_safe: &str) -> String {
    let mut line = line.replace(url, url_safe);
    if let Some(start) = url.find("://").map(|i| i + 3) {
        let authority_end = url[start..].find('/').map_or(url.len(), |i| start + i);
        if let Some(at) = url[start..authority_end].rfind('@') {
            let userinfo = &url[start..start + at];
            if !userinfo.is_empty() {
                line = line.replace(userinfo, "***");
            }
        }
    }
    line
}

// ------------------------------------------------------------------- ffmpeg

fn ffmpeg_program() -> String {
    std::env::var("ARMATAK_FFMPEG")
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "ffmpeg".into())
}

/// Arguments for raw BGRA on stdin to low-latency H.264 over RTSP/TCP.
/// Each value is its own argument; no shell is involved.
fn ffmpeg_args(width: u32, height: u32, fps: u32, url: &str) -> Vec<String> {
    let gop = (fps * 2).max(2).to_string();
    let mut args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostats",
        "-nostdin",
        "-progress",
        "pipe:1",
        "-stats_period",
        "0.5",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "bgra",
        "-video_size",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(format!("{width}x{height}"));
    args.extend(
        ["-framerate".to_string(), fps.to_string()]
            .into_iter()
            .chain(
                [
                    "-use_wallclock_as_timestamps",
                    "1",
                    "-i",
                    "pipe:0",
                    "-an",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-tune",
                    "zerolatency",
                    "-pix_fmt",
                    "yuv420p",
                    "-bf",
                    "0",
                    "-g",
                ]
                .iter()
                .map(|s| s.to_string()),
            ),
    );
    args.push(gop);
    args.extend(
        [
            "-fps_mode",
            "passthrough",
            "-f",
            "rtsp",
            "-rtsp_transport",
            "tcp",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.push(url.to_string());
    args
}

#[cfg(windows)]
mod job {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::OnceLock;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// Job handle, created once and never closed: the system closes it when
    /// the game exits, which kills every process in it.
    static JOB: OnceLock<usize> = OnceLock::new();

    fn create() -> usize {
        unsafe {
            let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) else {
                return 0;
            };
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if set.is_err() {
                return 0;
            }
            job.0 as usize
        }
    }

    pub fn assign(child: &Child) -> Result<(), String> {
        let job = *JOB.get_or_init(create);
        if job == 0 {
            return Err("job object unavailable".into());
        }
        unsafe {
            AssignProcessToJobObject(
                HANDLE(job as *mut core::ffi::c_void),
                HANDLE(child.as_raw_handle()),
            )
        }
        .map_err(|e| format!("job assign failed: {e}"))
    }

    #[cfg(test)]
    pub fn handle() -> HANDLE {
        HANDLE(JOB.get().copied().unwrap_or(0) as *mut core::ffi::c_void)
    }

    /// Kills every process in the job. Lock-free, safe in DllMain.
    pub fn terminate_all() {
        if let Some(&job) = JOB.get() {
            if job != 0 {
                unsafe {
                    let _ = TerminateJobObject(HANDLE(job as *mut core::ffi::c_void), 1);
                }
            }
        }
    }
}

// --------------------------------------------------------------- conversion

/// Output size: integer box downscale to fit `MAX_OUT_EDGE`, even edges.
fn output_size(width: u32, height: u32) -> (u32, u32, u32) {
    let edge = width.max(height).max(1);
    let k = edge.div_ceil(MAX_OUT_EDGE).max(1);
    ((width / k) & !1, (height / k) & !1, k)
}

/// Converts to BGRA with opaque alpha. Without `target` the frame is
/// box-downscaled by an integer factor (`output_size`); with it, the frame is
/// area-resampled to exactly that size, from any source size and in either
/// direction, so the published size never changes within a session (a
/// change would restart ffmpeg and drop the viewers). A square texture
/// rendered with a 16:9 projection comes out as a 16:9 frame with square
/// pixels.
fn convert(
    frame: &Frame,
    target: Option<(u32, u32)>,
    out: &mut Vec<u8>,
) -> Result<(u32, u32), String> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if frame.data.len() < w * h * 4 {
        return Err("short frame".into());
    }
    if let Some((ow, oh)) = target {
        if w < 2 || h < 2 || ow < 2 || oh < 2 {
            return Err(format!("frame too small {w}x{h}"));
        }
        resample(frame, ow as usize, oh as usize, out);
        return Ok((ow, oh));
    }
    let (ow, oh, k) = output_size(frame.width, frame.height);
    if ow < 2 || oh < 2 {
        return Err(format!("frame too small {w}x{h}"));
    }
    let (ow, oh, k) = (ow as usize, oh as usize, k as usize);
    let (ri, bi) = channels(frame.layout);
    out.clear();
    out.resize(ow * oh * 4, 255);
    let n = (k * k) as u32;
    for y in 0..oh {
        let dst_row = &mut out[y * ow * 4..(y + 1) * ow * 4];
        for x in 0..ow {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for dy in 0..k {
                let row = (y * k + dy) * w * 4;
                for dx in 0..k {
                    let p = row + (x * k + dx) * 4;
                    r += frame.data[p + ri] as u32;
                    g += frame.data[p + 1] as u32;
                    b += frame.data[p + bi] as u32;
                }
            }
            let d = &mut dst_row[x * 4..x * 4 + 4];
            d[0] = (b / n) as u8;
            d[1] = (g / n) as u8;
            d[2] = (r / n) as u8;
        }
    }
    Ok((ow as u32, oh as u32))
}

/// Byte offsets of red and blue in a source pixel.
fn channels(layout: Layout) -> (usize, usize) {
    match layout {
        Layout::Rgba => (0, 2),
        Layout::Bgra => (2, 0),
    }
}

/// Fixed-point scale of one axis' weights.
const W_ONE: u32 = 1 << 10;

/// Per output index, the source span and its weights (sum `W_ONE`): the
/// share of the output cell covered by each source cell (box / area filter).
/// For upscaling a cell covers one or two source cells.
fn axis_weights(src: usize, dst: usize) -> Vec<(usize, Vec<u32>)> {
    let scale = src as f64 / dst as f64;
    (0..dst)
        .map(|i| {
            let (a, b) = (i as f64 * scale, (i + 1) as f64 * scale);
            let first = (a.floor() as usize).min(src - 1);
            let last = ((b.ceil() as usize).max(first + 1)).min(src);
            let span = b - a;
            let mut ws: Vec<u32> = (first..last)
                .map(|s| {
                    let cover = (b.min(s as f64 + 1.0) - a.max(s as f64)).max(0.0);
                    (cover / span * W_ONE as f64).round() as u32
                })
                .collect();
            // Make the weights sum exactly to W_ONE.
            let sum: u32 = ws.iter().sum();
            let big = (0..ws.len()).max_by_key(|&j| ws[j]).unwrap_or(0);
            ws[big] = (ws[big] + W_ONE).saturating_sub(sum);
            (first, ws)
        })
        .collect()
}

/// Separable area resample to `ow`x`oh` BGRA, alpha 255. Row by row: the
/// vertical pass sums the source rows of one output row, then the horizontal
/// pass reduces that row, so no full-frame temporary is needed.
fn resample(frame: &Frame, ow: usize, oh: usize, out: &mut Vec<u8>) {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (ri, bi) = channels(frame.layout);
    let xs = axis_weights(w, ow);
    let ys = axis_weights(h, oh);
    out.clear();
    out.resize(ow * oh * 4, 255);
    let one = W_ONE * W_ONE;
    // Per source column: r, g, b scaled by W_ONE.
    let mut acc = vec![0u32; w * 3];
    for (y, (first, ws)) in ys.iter().enumerate() {
        acc.iter_mut().for_each(|a| *a = 0);
        for (j, &wt) in ws.iter().enumerate() {
            let row = &frame.data[(first + j) * w * 4..(first + j + 1) * w * 4];
            for (a, p) in acc.chunks_exact_mut(3).zip(row.chunks_exact(4)) {
                a[0] += p[ri] as u32 * wt;
                a[1] += p[1] as u32 * wt;
                a[2] += p[bi] as u32 * wt;
            }
        }
        let dst = &mut out[y * ow * 4..(y + 1) * ow * 4];
        for (d, (first, ws)) in dst.chunks_exact_mut(4).zip(&xs) {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for (j, &wt) in ws.iter().enumerate() {
                let a = &acc[(first + j) * 3..(first + j) * 3 + 3];
                r += a[0] * wt;
                g += a[1] * wt;
                b += a[2] * wt;
            }
            d[0] = ((b + one / 2) / one) as u8;
            d[1] = ((g + one / 2) / one) as u8;
            d[2] = ((r + one / 2) / one) as u8;
        }
    }
}

// ------------------------------------------------------------------ encoder

/// `host:port` of an RTSP URL (no credentials), with the scheme default port.
fn rtsp_target(url: &str) -> Option<(String, u16)> {
    let lower = url.to_ascii_lowercase();
    let (rest, default) = if lower.starts_with("rtsps://") {
        (&url[8..], 322)
    } else if lower.starts_with("rtsp://") {
        (&url[7..], 554)
    } else {
        return None;
    };
    let authority = rest.split('/').next()?;
    let hostport = authority.rsplit('@').next()?;
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let (host, tail) = v6.split_once(']')?;
        (host, tail.strip_prefix(':'))
    } else {
        match hostport.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        }
    };
    let port = match port {
        Some(p) => p.parse().ok()?,
        None => default,
    };
    (!host.is_empty()).then(|| (host.to_string(), port))
}

/// Opens and closes a TCP connection to the RTSP server within `timeout` per
/// address. Runs on the encoder thread, never on the game thread.
fn probe_tcp(host: &str, port: u16, timeout: Duration) -> Result<(), String> {
    use std::net::{TcpStream, ToSocketAddrs};
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve failed: {e}"))?
        .collect();
    let mut last = "no address".to_string();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(_) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

/// State shared between the encoder and one ffmpeg instance's writer thread.
#[derive(Default)]
struct PipeState {
    /// Set while a write is in progress.
    busy_since: Mutex<Option<Instant>>,
    failed: Mutex<Option<String>>,
}

/// Counts `n` frames delivered by ffmpeg instance `generation`, for the
/// status and the watchdog. False once a newer instance took over.
fn note_delivered(sh: &Shared, generation: u64, n: u64) -> bool {
    let now = Instant::now();
    let mut s = lock(&sh.status);
    if s.ffmpeg_starts != generation {
        return false;
    }
    let total = s.delivered_base + n;
    if total > s.delivered {
        s.delivered = total;
        s.last_delivery = Some(now);
    }
    let delivered = s.delivered;
    s.delivery_samples.push_back((now, delivered));
    while s
        .delivery_samples
        .front()
        .is_some_and(|(t, _)| now.duration_since(*t) > FPS_WINDOW)
    {
        s.delivery_samples.pop_front();
    }
    true
}

/// A frame for ffmpeg's stdin and the metadata it carries.
type Outgoing = (Vec<u8>, Option<Arc<FrameMeta>>);

/// One running ffmpeg: the writer thread's channel and its health data.
struct Link {
    tx: mpsc::SyncSender<Outgoing>,
    size: (u32, u32),
    started: Instant,
    last_handoff: Instant,
    pipe: Arc<PipeState>,
}

/// Starts ffmpeg. With `srt`, ffmpeg only encodes and the KLV pump muxes
/// and sends over that connection; without, ffmpeg publishes over RTSP.
fn spawn_ffmpeg(
    sh: &Arc<Shared>,
    width: u32,
    height: u32,
    srt: Option<crate::klv::srt::SrtCaller>,
) -> Result<Link, String> {
    if sh.stopping() {
        return Err("stopping".into());
    }
    let args = match srt {
        Some(_) => publish::ffmpeg_args(width, height, sh.fps),
        None => ffmpeg_args(width, height, sh.fps, &sh.url),
    };
    let mut cmd = Command::new(ffmpeg_program());
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("ffmpeg spawn failed: {e}"))?;
    #[cfg(windows)]
    if let Err(e) = job::assign(&child) {
        lock(&sh.status).error(e);
    }
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("ffmpeg pipes unavailable".into());
    };
    let generation = {
        let mut s = lock(&sh.status);
        s.ffmpeg_starts += 1;
        s.delivered_base = s.delivered;
        s.srt_rexmit_base = s.srt_rexmit;
        s.ffmpeg_starts
    };
    if let Some(stderr) = child.stderr.take() {
        let reader = Arc::clone(sh);
        let _ = std::thread::Builder::new()
            .name("armatak-r2t-ffmpeg-log".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    let Ok(line) = line else { break };
                    let line = redact_line(line.trim(), &reader.url, &reader.url_safe);
                    if line.is_empty() {
                        continue;
                    }
                    log::warn!("uas:r2t ffmpeg: {line}");
                    lock(&reader.status).ffmpeg_last = Some(line);
                }
            });
    }
    let pipe = Arc::new(PipeState::default());
    let queue = srt.as_ref().map(|_| Arc::new(PendingQueue::default()));
    let klv_path = queue.is_some();
    match (srt, &queue) {
        (Some(srt), Some(queue)) => {
            // KLV pump: each access unit with its frame's KLV, over SRT.
            let sh2 = Arc::clone(sh);
            let queue = Arc::clone(queue);
            let pipe2 = Arc::clone(&pipe);
            let klv = sh.klv.clone();
            let aspect = width as f64 / height.max(1) as f64;
            let _ = std::thread::Builder::new()
                .name("armatak-r2t-klv-pump".into())
                .spawn(move || {
                    let Some(klv) = klv else { return };
                    let mut n = 0u64;
                    let result = publish::pump(
                        BufReader::new(stdout),
                        srt,
                        &queue,
                        sh2.fps,
                        aspect,
                        &klv.map,
                        &klv.labels,
                        |d| {
                            {
                                let mut s = lock(&sh2.status);
                                if s.ffmpeg_starts == generation {
                                    s.klv_sent += d.klv as u64;
                                    s.srt_rexmit = s.srt_rexmit_base + d.stats.retransmitted;
                                }
                            }
                            if d.alive {
                                n += 1;
                                note_delivered(&sh2, generation, n);
                            }
                        },
                    );
                    if let Err(e) = result {
                        *lock(&pipe2.failed) = Some(e);
                    }
                });
        }
        _ => {
            // `-progress pipe:1`: `frame=N` counts packets ffmpeg has muxed,
            // i.e. handed to the RTSP connection. That is the delivery measure.
            let reader = Arc::clone(sh);
            let _ = std::thread::Builder::new()
                .name("armatak-r2t-ffmpeg-progress".into())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        let Some(n) = line.trim().strip_prefix("frame=") else {
                            continue;
                        };
                        let Ok(n) = n.trim().parse::<u64>() else {
                            continue;
                        };
                        if !note_delivered(&reader, generation, n) {
                            break;
                        }
                    }
                });
        }
    }
    // Writer thread: the only place that blocks on the pipe. A write stuck
    // because the server side stopped reading never blocks the encoder or stop.
    let (tx, rx) = mpsc::sync_channel::<Outgoing>(1);
    {
        let pipe = Arc::clone(&pipe);
        let writer = Arc::clone(sh);
        std::thread::Builder::new()
            .name("armatak-r2t-ffmpeg-writer".into())
            .spawn(move || {
                for (buf, meta) in rx {
                    if let Some(q) = &queue {
                        q.push(meta);
                    }
                    *lock(&pipe.busy_since) = Some(Instant::now());
                    let result = stdin.write_all(&buf);
                    *lock(&pipe.busy_since) = None;
                    match result {
                        Ok(()) => lock(&writer.status).sent += 1,
                        Err(e) => {
                            *lock(&pipe.failed) = Some(e.to_string());
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("writer thread: {e}"))?;
    }
    *lock(&sh.child) = Some(child);
    if sh.stopping() {
        // stop() ran while ffmpeg was starting; do not leave it behind.
        sh.kill_child();
        return Err("stopping".into());
    }
    let mut s = lock(&sh.status);
    s.ffmpeg = "running";
    s.link = "connecting";
    s.out = Some((width, height));
    log::info!(
        "uas:r2t ffmpeg started {width}x{height}@{} -> {} ({})",
        sh.fps,
        sh.url_safe,
        if klv_path { "SRT with KLV" } else { "RTSP" }
    );
    let now = Instant::now();
    Ok(Link {
        tx,
        size: (width, height),
        started: now,
        last_handoff: now,
        pipe,
    })
}

/// Why a running ffmpeg should be replaced, if it should.
fn link_problem(sh: &Shared, link: &Link, now: Instant) -> Option<String> {
    let t = &sh.timings;
    if let Some(e) = lock(&link.pipe.failed).clone() {
        let code = lock(&sh.child)
            .as_mut()
            .and_then(|c| c.try_wait().ok().flatten())
            .map_or("still running".into(), |st| st.to_string());
        return Some(format!("ffmpeg pipe closed: {e} (ffmpeg {code})"));
    }
    if let Some(Some(st)) = lock(&sh.child)
        .as_mut()
        .map(|c| c.try_wait().ok().flatten())
    {
        return Some(format!("ffmpeg exited: {st}"));
    }
    if let Some(since) = *lock(&link.pipe.busy_since) {
        let stuck = now.duration_since(since);
        if stuck > t.write_stall {
            return Some(format!(
                "no write progress to ffmpeg for {:.1} s: RTSP server unreachable, silent or stopped",
                stuck.as_secs_f64()
            ));
        }
    }
    let last = lock(&sh.status)
        .last_delivery
        .filter(|d| *d >= link.started)
        .unwrap_or(link.started);
    let idle = now.duration_since(last);
    let offering = now.duration_since(link.last_handoff) < Duration::from_secs(2);
    if offering && idle > t.mux_stall {
        return Some(format!(
            "ffmpeg delivered no frames for {:.1} s: RTSP server unreachable, silent or stopped",
            idle.as_secs_f64()
        ));
    }
    None
}

/// Hands a converted frame, with the metadata of the frame it came from, to
/// every mirror following this session. Runs on the encoder thread: the
/// game thread pays nothing for a mirror.
fn forward_to_mirrors(sh: &Shared, size: (u32, u32), out: &[u8], frame: &Frame) {
    let mirrors = lock(&sh.mirrors).clone();
    for m in mirrors {
        if m.stopping() {
            continue;
        }
        let copy = Frame {
            width: size.0,
            height: size.1,
            layout: Layout::Bgra,
            frame_id: frame.frame_id,
            data: out.to_vec(),
            meta: frame.meta.clone(),
        };
        let mut s = lock(&m.status);
        s.read += 1;
        s.new += 1;
        s.src = Some((size.0, size.1, 87, 1));
        drop(s);
        if m.mailbox.put(copy) {
            lock(&m.status).dropped += 1;
        }
    }
}

fn encoder_loop(sh: Arc<Shared>) {
    let t = sh.timings;
    let target = rtsp_target(&sh.url);
    let target_text = target
        .as_ref()
        .map_or("unknown".into(), |(h, p)| format!("{h}:{p}"));
    let mut out = Vec::new();
    let mut link: Option<Link> = None;
    let mut backoff = t.backoff_base;
    let mut retry_at: Option<Instant> = None;
    // Copy of the last frame handed to ffmpeg, for keepalive re-sends.
    let mut last_out: Vec<u8> = Vec::new();
    // Its metadata: a re-sent frame keeps the time of the frame it shows.
    let mut last_meta: Option<Arc<FrameMeta>> = None;
    let fail = |s: &mut Status, link_state: &'static str, msg: String, wait: Duration| {
        s.link = link_state;
        s.error(format!("{msg}; retry in {:.1} s", wait.as_secs_f64()));
    };
    while !sh.stopping() {
        let frame = sh.mailbox.take(Duration::from_millis(100));
        let now = Instant::now();

        if let Some(l) = &link {
            if let Some(problem) = link_problem(&sh, l, now) {
                link = None;
                sh.kill_child();
                let mut s = lock(&sh.status);
                s.ffmpeg = "stopped";
                fail(&mut s, "backoff", problem, backoff);
                retry_at = Some(now + backoff);
                backoff = (backoff * 2).min(t.backoff_max);
            } else if lock(&sh.status)
                .last_delivery
                .is_some_and(|d| d >= l.started && now.duration_since(d) < t.delivery_recent)
            {
                backoff = t.backoff_base;
                lock(&sh.status).link = "delivering";
            }
        }

        let Some(frame) = frame else {
            // Ticks absent: in publish mode the last frame keeps going out for
            // `pause_hold` (a paused game must not drop the viewers); after
            // that, or in other modes, ffmpeg is stopped and restarts when
            // frames arrive again.
            let stalled = {
                let s = lock(&sh.status);
                sh.expired(&s, now)
            };
            if stalled && link.is_some() {
                link = None;
                sh.kill_child();
                let mut s = lock(&sh.status);
                s.ffmpeg = "stopped_no_ticks";
                s.link = "idle";
                s.error(format!(
                    "no uas:r2t_tick for over {} ms; ffmpeg stopped",
                    (sh.stall()
                        + if sh.mode == Mode::Publish {
                            t.pause_hold
                        } else {
                            Duration::ZERO
                        })
                    .as_millis()
                ));
            }
            // The texture stopped renewing or ticks are paused: re-send the last
            // frame at 1 / keepalive so the server does not drop the session.
            if !stalled && !last_out.is_empty() {
                if let Some(l) = link.as_mut() {
                    if now.duration_since(l.last_handoff) >= t.keepalive
                        && l.tx.try_send((last_out.clone(), last_meta.clone())).is_ok()
                    {
                        l.last_handoff = now;
                        lock(&sh.status).keepalive += 1;
                    }
                }
            }
            continue;
        };
        let converted = if sh.mirror && sh.out_size == Some((frame.width, frame.height)) {
            // Already converted by the session it follows.
            out.clear();
            out.extend_from_slice(&frame.data);
            Ok((frame.width, frame.height))
        } else {
            convert(&frame, sh.out_size, &mut out)
        };
        let size = match converted {
            Ok(size) => {
                lock(&sh.status).converted_src = Some((frame.width, frame.height));
                size
            }
            Err(e) => {
                lock(&sh.status).error(format!("convert: {e}"));
                continue;
            }
        };
        forward_to_mirrors(&sh, size, &out, &frame);
        if link.as_ref().is_some_and(|l| l.size != size) {
            log::info!("uas:r2t output size changed, restarting ffmpeg");
            link = None;
            sh.kill_child();
        }
        if link.is_none() {
            last_out.clear();
            if retry_at.is_some_and(|r| now < r) {
                lock(&sh.status).dropped += 1;
                continue;
            }
            // KLV first: MPEG-TS with KLV over SRT to the RTSP URL's host
            // and path. Without it, video only, published over RTSP.
            let mut srt = None;
            if let Some(cfg) = &sh.klv {
                let connected = match publish::srt_target(&sh.url, cfg.srt_port) {
                    Some((host, port, sid)) => publish::connect(&host, port, &sid, t.probe)
                        .map_err(|e| format!("SRT with KLV unavailable at {host}:{port}: {e}")),
                    None => Err("SRT with KLV unavailable: no path in the URL".into()),
                };
                let mut s = lock(&sh.status);
                match connected {
                    Ok(c) => {
                        srt = Some(c);
                        s.klv = "srt";
                    }
                    Err(e) => {
                        s.klv = "rtsp_fallback";
                        s.error(format!("{e}; publishing video only over RTSP"));
                    }
                }
            }
            let probed = match (&srt, &target) {
                (Some(_), _) => Ok(()),
                (None, Some((host, port))) => probe_tcp(host, *port, t.probe),
                (None, None) => Err("no host in URL".into()),
            };
            if let Err(e) = probed {
                let mut s = lock(&sh.status);
                s.dropped += 1;
                fail(
                    &mut s,
                    "unreachable",
                    format!("RTSP server unreachable at {target_text}: {e}"),
                    backoff,
                );
                retry_at = Some(Instant::now() + backoff);
                backoff = (backoff * 2).min(t.backoff_max);
                continue;
            }
            match spawn_ffmpeg(&sh, size.0, size.1, srt) {
                Ok(l) => link = Some(l),
                Err(e) => {
                    let mut s = lock(&sh.status);
                    s.ffmpeg = "spawn_failed";
                    s.dropped += 1;
                    fail(&mut s, "backoff", e, backoff);
                    retry_at = Some(Instant::now() + backoff);
                    backoff = (backoff * 2).min(t.backoff_max);
                    continue;
                }
            }
        }
        let Some(l) = link.as_mut() else {
            continue;
        };
        last_out.clone_from(&out);
        last_meta.clone_from(&frame.meta);
        match l.tx.try_send((std::mem::take(&mut out), frame.meta.clone())) {
            Ok(()) => {
                l.last_handoff = now;
                lock(&sh.status).last_frame = Some(frame.frame_id);
            }
            Err(mpsc::TrySendError::Full((buf, _)))
            | Err(mpsc::TrySendError::Disconnected((buf, _))) => {
                // Writer busy (or gone; link_problem handles that next pass).
                out = buf;
                lock(&sh.status).dropped += 1;
            }
        }
    }
    drop(link);
    sh.kill_child();
}

// ------------------------------------------------------------------ capture

#[cfg(windows)]
pub(crate) mod capture {
    use super::Frame;
    use crate::klv::frame::FrameMeta;
    use std::sync::Arc;
    use crate::r2t::{classify_format, Layout, FRAME_NEVER, MAX_EDGE};
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE,
        D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;

    struct Slot {
        tex: ID3D11Texture2D,
        /// Frame id and copy sequence of a copy not yet read back.
        pending: Option<(u32, u64)>,
        /// Metadata measured in the tick that made the pending copy.
        meta: Option<Arc<FrameMeta>>,
    }

    /// Reusable staging state for one surface. Every method must run under
    /// the engine graphics lock.
    #[derive(Default)]
    pub(crate) struct Capture {
        key: Option<(u32, u32, i32, u32)>,
        layout: Option<Layout>,
        typed: i32,
        slots: Vec<Slot>,
        resolve: Option<ID3D11Texture2D>,
        last_copied: Option<u32>,
        seq: u64,
    }

    #[derive(Default)]
    pub(crate) struct TickOut {
        pub frame: Option<Frame>,
        pub copied: bool,
        pub repeat: bool,
        pub gpu_busy: bool,
        pub dropped: u64,
        pub size_changed: bool,
        pub src: (u32, u32, i32, u32),
    }

    impl Capture {
        /// One step: read back an earlier copy if ready, then copy `src` if
        /// its frame id is new.
        ///
        /// # Safety
        /// `src` must be a live texture and the caller must hold the engine
        /// graphics lock (or own the device context exclusively).
        #[cfg(test)]
        pub(crate) unsafe fn tick(
            &mut self,
            src: &ID3D11Texture2D,
            frame_id: u32,
        ) -> Result<TickOut, String> {
            self.tick_meta(src, frame_id, None)
        }

        /// As `tick`; `meta` is what the game measured in this tick and goes
        /// with the copy made now, if one is made.
        ///
        /// # Safety
        /// As `tick`.
        pub(crate) unsafe fn tick_meta(
            &mut self,
            src: &ID3D11Texture2D,
            frame_id: u32,
            meta: Option<Arc<FrameMeta>>,
        ) -> Result<TickOut, String> {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut desc);
            let format = desc.Format.0;
            let samples = desc.SampleDesc.Count;
            let (layout, typed) = classify_format(format).ok_or_else(|| {
                format!(
                    "unsupported format {format}({})",
                    crate::r2t::format_name(format)
                )
            })?;
            if desc.Width < 2 || desc.Height < 2 || desc.Width > MAX_EDGE || desc.Height > MAX_EDGE
            {
                return Err(format!("unsupported size {}x{}", desc.Width, desc.Height));
            }
            let device = src.GetDevice().map_err(|e| format!("GetDevice: {e}"))?;
            let ctx = device
                .GetImmediateContext()
                .map_err(|e| format!("GetImmediateContext: {e}"))?;
            let key = (desc.Width, desc.Height, format, samples);
            let mut out = TickOut {
                src: key,
                ..TickOut::default()
            };

            if self.key != Some(key) {
                out.size_changed = self.key.is_some();
                *self = Capture::default();
                let mut base = desc;
                base.MipLevels = 1;
                base.ArraySize = 1;
                base.MiscFlags = 0;
                if samples > 1 {
                    let mut rdesc = base;
                    rdesc.SampleDesc = DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    };
                    rdesc.Usage = D3D11_USAGE_DEFAULT;
                    rdesc.BindFlags = 0;
                    rdesc.CPUAccessFlags = 0;
                    let mut resolve = None;
                    device
                        .CreateTexture2D(&rdesc, None, Some(&mut resolve))
                        .map_err(|e| format!("create resolve: {e}"))?;
                    self.resolve = resolve;
                    base = rdesc;
                }
                let mut sdesc = base;
                sdesc.Usage = D3D11_USAGE_STAGING;
                sdesc.BindFlags = 0;
                sdesc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                for _ in 0..2 {
                    let mut tex = None;
                    device
                        .CreateTexture2D(&sdesc, None, Some(&mut tex))
                        .map_err(|e| format!("create staging: {e}"))?;
                    let tex = tex.ok_or("create staging returned null")?;
                    self.slots.push(Slot {
                        tex,
                        pending: None,
                        meta: None,
                    });
                }
                self.key = Some(key);
                self.layout = Some(layout);
                self.typed = typed;
            }

            out.frame = self.read_back(&ctx, &mut out)?;

            if frame_id == FRAME_NEVER || self.last_copied == Some(frame_id) {
                out.repeat = true;
            } else {
                let target = match self.slots.iter().position(|s| s.pending.is_none()) {
                    Some(i) => i,
                    None => {
                        // Both copies still in flight: overwrite the oldest.
                        out.dropped += 1;
                        (0..self.slots.len())
                            .min_by_key(|&i| self.slots[i].pending.map_or(0, |p| p.1))
                            .unwrap_or(0)
                    }
                };
                let slot = &mut self.slots[target];
                match &self.resolve {
                    Some(resolve) => {
                        ctx.ResolveSubresource(resolve, 0, src, 0, DXGI_FORMAT(self.typed));
                        ctx.CopySubresourceRegion(&slot.tex, 0, 0, 0, 0, resolve, 0, None);
                    }
                    None => ctx.CopySubresourceRegion(&slot.tex, 0, 0, 0, 0, src, 0, None),
                }
                slot.pending = Some((frame_id, self.seq));
                slot.meta = meta;
                self.seq += 1;
                self.last_copied = Some(frame_id);
                out.copied = true;
            }
            Ok(out)
        }

        /// Maps pending copies oldest first without waiting; keeps the newest.
        unsafe fn read_back(
            &mut self,
            ctx: &ID3D11DeviceContext,
            out: &mut TickOut,
        ) -> Result<Option<Frame>, String> {
            let Some((width, height, _, _)) = self.key else {
                return Ok(None);
            };
            let layout = self.layout.unwrap_or(Layout::Bgra);
            let mut order: Vec<usize> = (0..self.slots.len())
                .filter(|&i| self.slots[i].pending.is_some())
                .collect();
            order.sort_by_key(|&i| self.slots[i].pending.map_or(0, |p| p.1));
            let mut best = None;
            for i in order {
                let slot = &mut self.slots[i];
                let Some((frame_id, _)) = slot.pending else {
                    continue;
                };
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                match ctx.Map(
                    &slot.tex,
                    0,
                    D3D11_MAP_READ,
                    D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                    Some(&mut mapped),
                ) {
                    Ok(()) => {
                        let row = width as usize * 4;
                        let pitch = mapped.RowPitch as usize;
                        let data = if mapped.pData.is_null() || pitch < row {
                            Err(format!("bad mapping pitch={pitch}"))
                        } else {
                            let mut data = Vec::with_capacity(row * height as usize);
                            for y in 0..height as usize {
                                let line = (mapped.pData as *const u8).add(y * pitch);
                                data.extend_from_slice(std::slice::from_raw_parts(line, row));
                            }
                            Ok(data)
                        };
                        ctx.Unmap(&slot.tex, 0);
                        slot.pending = None;
                        let meta = slot.meta.take();
                        let frame = Frame {
                            width,
                            height,
                            layout,
                            frame_id,
                            data: data?,
                            meta,
                        };
                        if best.replace(frame).is_some() {
                            out.dropped += 1;
                        }
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                        out.gpu_busy = true;
                        break;
                    }
                    Err(e) => {
                        slot.pending = None;
                        return Err(format!("map: {e}"));
                    }
                }
            }
            Ok(best)
        }
    }
}

#[cfg(windows)]
pub(crate) mod engine {
    use super::lock;
    use crate::r2t::d3d;
    use std::ffi::{c_char, c_void, CStr};
    use std::sync::Mutex;
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

    /// The only way into the engine's graphics lock and R2T enumeration.
    /// Sessions call it only from their owner thread, inside a tick or stop.
    pub(crate) trait Engine {
        /// Releases the graphics lock when dropped.
        type Guard;

        /// # Safety
        /// Game thread only.
        unsafe fn acquire(&self) -> Result<Self::Guard, String>;

        /// Latest-rendered texture named `name`.
        ///
        /// # Safety
        /// Game thread only, with the guard from `acquire` held.
        unsafe fn find(&self, name: &CStr) -> Result<Option<(ID3D11Texture2D, u32)>, String>;
    }

    /// The real engine, through `RVExtensionGLock` and
    /// `RVExtensionGGetR2TTexture`.
    pub(crate) struct RealEngine;

    /// Owned (AddRef'd) texture pointers and frame ids from one enumeration.
    static FOUND: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());

    unsafe extern "system" fn on_texture(
        texture: *mut c_void,
        _srv: *mut c_void,
        _rtv: *mut c_void,
        _width: u32,
        _height: u32,
        frame: u32,
        _name: *const c_char,
    ) {
        let _ = std::panic::catch_unwind(|| {
            let Some(tex) = ID3D11Texture2D::from_raw_borrowed(&texture) else {
                return;
            };
            let mut found = lock(&FOUND);
            if found.len() < 4 {
                found.push((tex.clone().into_raw() as usize, frame));
            }
        });
    }

    impl Engine for RealEngine {
        type Guard = d3d::Guard;

        unsafe fn acquire(&self) -> Result<d3d::Guard, String> {
            let api = d3d::api()?;
            let raw = (api.lock)();
            if raw.is_null() {
                return Err("graphics lock failed".into());
            }
            Ok(d3d::Guard(raw))
        }

        unsafe fn find(&self, name: &CStr) -> Result<Option<(ID3D11Texture2D, u32)>, String> {
            let api = d3d::api()?;
            lock(&FOUND).clear();
            (api.get)(name.as_ptr(), on_texture);
            let found: Vec<(ID3D11Texture2D, u32)> = std::mem::take(&mut *lock(&FOUND))
                .into_iter()
                .map(|(p, f)| (ID3D11Texture2D::from_raw(p as *mut c_void), f))
                .collect();
            let keyed: Vec<(u32, ())> = found.iter().map(|(_, f)| (*f, ())).collect();
            Ok(crate::r2t::best_match(&keyed).and_then(|i| found.into_iter().nth(i)))
        }
    }
}

#[cfg(windows)]
pub(crate) use engine::Engine;

// ------------------------------------------------------------------ session

fn spawn_worker(
    name: &str,
    sh: &Arc<Shared>,
    f: fn(Arc<Shared>),
) -> Result<mpsc::Receiver<()>, String> {
    let (tx, rx) = mpsc::channel::<()>();
    let sh = Arc::clone(sh);
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _done = tx;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(sh)));
        })
        .map(|_| rx)
        .map_err(|e| format!("ERR_THREAD {e}"))
}

/// An explicit publish size: even edges within bounds (x264 needs even
/// edges for yuv420p).
fn validate_out_size(w: u32, h: u32) -> Result<(), String> {
    let ok = |e: u32| (MIN_OUT_EDGE..=MAX_PUBLISH_EDGE).contains(&e) && e.is_multiple_of(2);
    if ok(w) && ok(h) {
        Ok(())
    } else {
        Err(format!(
            "ERR_INVALID_SIZE even {MIN_OUT_EDGE}..{MAX_PUBLISH_EDGE}"
        ))
    }
}

fn validate_start(name: &str, fps: u32, mode: Mode, url: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err("ERR_INVALID_NAME".into());
    }
    if !(1..=MAX_FPS).contains(&fps) {
        return Err(format!("ERR_INVALID_FPS 1..{MAX_FPS}"));
    }
    if mode == Mode::Publish {
        validate_url(url).map_err(String::from)?;
    }
    Ok(())
}

#[cfg(windows)]
enum Step {
    Locked,
    Found(u32),
    Missing,
    Captured(capture::TickOut),
    Failed(String),
}

/// Answer of `Session::poll`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Poll {
    Due,
    Skip,
    Mirror,
    WrongThread,
}

/// A running session. It owns D3D objects, so after `start` it is used only
/// from the thread that started it (the game thread); other threads are
/// refused before any engine call.
#[cfg(windows)]
pub(crate) struct Session {
    shared: Arc<Shared>,
    owner: std::thread::ThreadId,
    name: std::ffi::CString,
    cap: Option<capture::Capture>,
    interval: Duration,
    next_due: Option<Instant>,
    encoder: Option<mpsc::Receiver<()>>,
}

// SAFETY: the D3D objects inside are used and released only on `owner`
// (checked by `on_owner`); between calls the session only sits in a static.
#[cfg(windows)]
unsafe impl Send for Session {}

#[cfg(windows)]
impl Session {
    /// Publish at the automatic size; tests only.
    #[cfg(test)]
    pub(crate) fn start(
        name: String,
        fps: u32,
        mode: Mode,
        url: String,
    ) -> Result<Session, String> {
        Self::start_sized(name, fps, mode, url, None, None)
    }

    /// `out_size`: exact published size, see `convert`.
    pub(crate) fn start_sized(
        name: String,
        fps: u32,
        mode: Mode,
        url: String,
        out_size: Option<(u32, u32)>,
        klv: Option<KlvConfig>,
    ) -> Result<Session, String> {
        validate_start(&name, fps, mode, &url)?;
        if let Some((w, h)) = out_size {
            validate_out_size(w, h)?;
        }
        let cname = std::ffi::CString::new(name.as_str()).map_err(|_| "ERR_INVALID_NAME")?;
        let mut sh = Shared::new(name, fps, mode, url);
        sh.out_size = out_size;
        sh.klv = klv;
        let shared = Arc::new(sh);
        let encoder = if mode == Mode::Publish {
            Some(spawn_worker("armatak-r2t-encoder", &shared, encoder_loop)?)
        } else {
            None
        };
        log::info!(
            "uas:r2t session start mode={} name={} fps={} out={} url={}",
            mode.as_str(),
            shared.name,
            shared.fps,
            out_size.map_or("auto".into(), |(w, h)| format!("{w}x{h}")),
            shared.url_safe
        );
        Ok(Session {
            shared,
            owner: std::thread::current().id(),
            name: cname,
            cap: None,
            interval: Duration::from_secs_f64(1.0 / fps as f64),
            next_due: None,
            encoder,
        })
    }

    fn on_owner(&self) -> bool {
        let ok = std::thread::current().id() == self.owner;
        if !ok {
            lock(&self.shared.status).foreign += 1;
        }
        ok
    }

    /// A mirror: no capture, no engine call.
    pub(crate) fn start_mirror(
        key: String,
        fps: u32,
        url: String,
        out_size: (u32, u32),
        klv: Option<KlvConfig>,
    ) -> Result<Session, String> {
        validate_start(&key, fps, Mode::Publish, &url)?;
        validate_out_size(out_size.0, out_size.1)?;
        let cname = std::ffi::CString::new(key.as_str()).map_err(|_| "ERR_INVALID_NAME")?;
        let mut sh = Shared::new(key, fps, Mode::Publish, url);
        sh.out_size = Some(out_size);
        sh.klv = klv;
        sh.mirror = true;
        let shared = Arc::new(sh);
        let encoder = Some(spawn_worker("armatak-r2t-mirror", &shared, encoder_loop)?);
        log::info!(
            "uas:r2t mirror start name={} fps={} out={}x{} url={}",
            shared.name,
            shared.fps,
            out_size.0,
            out_size.1,
            shared.url_safe
        );
        Ok(Session {
            shared,
            owner: std::thread::current().id(),
            name: cname,
            cap: None,
            interval: Duration::from_secs_f64(1.0 / fps as f64),
            next_due: None,
            encoder,
        })
    }

    /// True when a capture is due at `now`; `early` lets a call that
    /// follows a due answer in the same frame through.
    fn is_due(&self, now: Instant, early: Duration) -> bool {
        self.next_due.is_none_or(|due| now + early >= due)
    }

    fn advance(&mut self, now: Instant) {
        self.next_due = Some(match self.next_due {
            Some(due) if due + self.interval > now => due + self.interval,
            _ => now + self.interval,
        });
    }

    /// The rate check of `uas:r2t_cam_tick`: a mirror takes the tick (it
    /// keeps its pause detection), a capture session says whether a capture
    /// is due. Never touches the engine.
    pub(crate) fn poll(&mut self) -> Poll {
        if !self.on_owner() {
            return Poll::WrongThread;
        }
        let now = Instant::now();
        let mut s = lock(&self.shared.status);
        s.calls += 1;
        if self.shared.mirror {
            s.last_tick = Some(now);
            s.ticks += 1;
            return Poll::Mirror;
        }
        if self.is_due(now, Duration::ZERO) {
            Poll::Due
        } else {
            s.skipped += 1;
            Poll::Skip
        }
    }

    /// Lock, then do the mode's work, then unlock. Returns the step and the
    /// wait+hold and hold durations of the lock.
    unsafe fn locked_step<E: Engine>(
        &mut self,
        engine: &E,
        meta: Option<Arc<FrameMeta>>,
    ) -> Result<(Step, Duration, Duration), String> {
        let t0 = Instant::now();
        let guard = engine.acquire()?;
        let t1 = Instant::now();
        let step = self.step(engine, meta);
        drop(guard);
        Ok((step, t0.elapsed(), t1.elapsed()))
    }

    /// The mode's work. The caller holds the engine guard.
    unsafe fn step<E: Engine>(&mut self, engine: &E, meta: Option<Arc<FrameMeta>>) -> Step {
        match self.shared.mode {
            Mode::Lock => Step::Locked,
            Mode::Enum => match engine.find(&self.name) {
                Ok(Some((_tex, frame))) => Step::Found(frame),
                Ok(None) => Step::Missing,
                Err(e) => Step::Failed(e),
            },
            Mode::Copy | Mode::Publish => match engine.find(&self.name) {
                Ok(Some((tex, frame))) => {
                    match self
                        .cap
                        .get_or_insert_with(Default::default)
                        .tick_meta(&tex, frame, meta)
                    {
                        Ok(out) => Step::Captured(out),
                        Err(e) => Step::Failed(e),
                    }
                }
                Ok(None) => Step::Missing,
                Err(e) => Step::Failed(e),
            },
        }
    }

    /// One `uas:r2t_tick`: rate-limited to the session fps.
    pub(crate) fn tick_with<E: Engine>(&mut self, engine: &E) -> String {
        self.tick_with_meta(engine, None)
    }

    /// One `uas:r2t_tick_klv`: as `tick_with`, and `meta` goes with the
    /// frame copied in this tick. With KLV a plain tick that is due answers
    /// `OK due` and copies nothing, so script measures the metadata only
    /// then; a call up to half an interval early still counts as due.
    pub(crate) fn tick_with_meta<E: Engine>(&mut self, engine: &E, meta: Option<FrameMeta>) -> String {
        if !self.on_owner() {
            return "ERR_WRONG_THREAD".into();
        }
        let start = Instant::now();
        let early = if meta.is_some() {
            self.interval / 2
        } else {
            Duration::ZERO
        };
        {
            let mut s = lock(&self.shared.status);
            s.calls += 1;
            if self.shared.mirror {
                s.last_tick = Some(start);
                s.ticks += 1;
                return "OK mirror".into();
            }
            if !self.is_due(start, early) {
                s.skipped += 1;
                return "OK skip".into();
            }
            // With KLV every copy carries its metadata: a plain tick that
            // is due only says so, and the game thread follows with
            // uas:r2t_tick_klv in the same frame.
            if meta.is_none() && self.shared.klv.is_some() {
                return "OK due".into();
            }
        }
        self.advance(start);
        let meta = meta.map(Arc::new);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            self.locked_step(engine, meta)
        }));
        self.finish(start, result)
    }

    /// Records the outcome of one capture (begun at `start`) and hands a
    /// copied frame to the encoder.
    fn finish(
        &mut self,
        start: Instant,
        result: std::thread::Result<Result<(Step, Duration, Duration), String>>,
    ) -> String {
        let mode = self.shared.mode;
        let mut s = lock(&self.shared.status);
        s.last_tick = Some(Instant::now());
        let (step, total, hold) = match result {
            Err(_) => {
                s.state = "error";
                s.error("tick panic".into());
                return "ERR_PANIC".into();
            }
            Ok(Err(e)) => {
                s.state = "error";
                s.error(e.clone());
                return format!("ERR {e}");
            }
            Ok(Ok(v)) => v,
        };
        let total_ms = total.as_secs_f64() * 1000.0;
        s.ticks += 1;
        s.lock_n += 1;
        s.lock_sum_ms += total_ms;
        s.lock_max_ms = s.lock_max_ms.max(total_ms);
        s.hold_sum_ms += hold.as_secs_f64() * 1000.0;
        s.hold_max_ms = s.hold_max_ms.max(hold.as_secs_f64() * 1000.0);
        let live = if mode == Mode::Publish && s.sent == 0 {
            "starting"
        } else {
            "running"
        };
        let mut frame = None;
        match step {
            Step::Locked => s.state = live,
            Step::Found(id) => {
                s.state = live;
                s.last_frame = Some(id);
            }
            Step::Missing => {
                s.missing += 1;
                s.state = "waiting_texture";
            }
            Step::Failed(e) => {
                s.state = "error";
                s.error(e);
            }
            Step::Captured(out) => {
                if s.state != "running" {
                    s.state = live;
                }
                s.src = Some(out.src);
                s.new += out.copied as u64;
                s.repeat += out.repeat as u64;
                s.gpu_busy += out.gpu_busy as u64;
                s.dropped += out.dropped;
                s.size_changes += out.size_changed as u64;
                if let Some(f) = out.frame {
                    s.read += 1;
                    if mode == Mode::Publish {
                        frame = Some(f);
                    } else {
                        s.last_frame = Some(f.frame_id);
                    }
                }
            }
        }
        let tick_ms = start.elapsed().as_secs_f64() * 1000.0;
        s.tick_sum_ms += tick_ms;
        s.tick_max_ms = s.tick_max_ms.max(tick_ms);
        drop(s);
        if let Some(f) = frame {
            if self.shared.mailbox.put(f) {
                lock(&self.shared.status).dropped += 1;
            }
        }
        "OK".into()
    }

    /// Stops the encoder and ffmpeg, then releases the D3D objects under the
    /// graphics lock on the owner thread. Waits at most `STOP_WAIT`.
    pub(crate) fn stop_with<E: Engine>(self, engine: &E) -> String {
        stop_all(vec![self], engine).pop().unwrap_or_default()
    }

    /// First step of a stop, without waiting: no new ffmpeg, the running one
    /// killed, the unsent frame dropped and the encoder woken.
    fn signal_stop(&self) {
        let sh = &self.shared;
        sh.stop.store(true, Ordering::Relaxed);
        sh.mailbox.close();
        sh.kill_child();
    }

    /// Last step: waits for the encoder until `deadline`, then releases the
    /// D3D objects. An encoder still in a connect or probe ends by itself.
    fn finish_stop<E: Engine>(mut self, engine: &E, deadline: Instant) -> String {
        let sh = Arc::clone(&self.shared);
        if let Some(rx) = self.encoder.take() {
            let left = deadline.saturating_duration_since(Instant::now());
            if let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(left) {
                lock(&sh.status).error("encoder thread still exiting".into());
            }
        }
        // The stop flag keeps a late encoder from respawning ffmpeg.
        sh.kill_child();
        if let Some(cap) = self.cap.take() {
            if self.on_owner() {
                match unsafe { engine.acquire() } {
                    Ok(guard) => {
                        drop(cap);
                        drop(guard);
                    }
                    Err(e) => {
                        // Never release D3D objects without the lock.
                        std::mem::forget(cap);
                        lock(&sh.status).error(format!("release skipped: {e}"));
                    }
                }
            } else {
                std::mem::forget(cap);
                lock(&sh.status).error("stop off the owner thread; staging not released".into());
            }
        }
        lock(&sh.status).state = "stopped";
        let reply = sh.render();
        log::info!("uas:r2t session stop -> {reply}");
        reply
    }
}

/// Longest wait of a stop for the encoder threads, all sessions together:
/// the game frame that stops the video waits no longer than this.
#[cfg(windows)]
const STOP_WAIT: Duration = Duration::from_millis(100);

/// Stops sessions together: all are signalled, and their ffmpeg killed,
/// before any wait, and one deadline covers every wait. The replies are in
/// the order of `sessions`.
#[cfg(windows)]
fn stop_all<E: Engine>(sessions: Vec<Session>, engine: &E) -> Vec<String> {
    for s in &sessions {
        s.signal_stop();
    }
    let deadline = Instant::now() + STOP_WAIT;
    sessions
        .into_iter()
        .map(|s| s.finish_stop(engine, deadline))
        .collect()
}

// ----------------------------------------------------------------- commands

/// Sessions by key. The old single-session commands use the key "".
/// Several keyed sessions publish the cameras of one UAV at once (see
/// `uas:r2t_cam_publish`).
#[cfg(windows)]
static SESSIONS: Mutex<Vec<(String, Session)>> = Mutex::new(Vec::new());
/// The most recently started session, for `uas:r2t_status`.
static LAST: Mutex<Option<Arc<Shared>>> = Mutex::new(None);
/// The last session of each key, kept after it stops for its final status.
static LAST_BY_KEY: Mutex<Vec<(String, Arc<Shared>)>> = Mutex::new(Vec::new());
const MAX_SESSIONS: usize = 4;
/// Keys kept in `LAST_BY_KEY`; the oldest stopped session goes first.
const MAX_REMEMBERED: usize = 16;
const DEFAULT_KEY: &str = "";

fn valid_key(key: &str) -> bool {
    key.is_empty() || (key.len() <= 32 && valid_name(key))
}

fn remember(key: &str, sh: &Arc<Shared>) {
    *lock(&LAST) = Some(Arc::clone(sh));
    let mut last = lock(&LAST_BY_KEY);
    last.retain(|(k, _)| k != key);
    last.push((key.to_string(), Arc::clone(sh)));
    forget_oldest_stopped(&mut last, MAX_REMEMBERED);
}

/// Drops the oldest stopped sessions until at most `max` remain; running
/// ones are kept (there are at most `MAX_SESSIONS`).
fn forget_oldest_stopped(last: &mut Vec<(String, Arc<Shared>)>, max: usize) {
    while last.len() > max {
        match last.iter().position(|(_, s)| s.stopping()) {
            Some(i) => {
                last.remove(i);
            }
            None => break,
        }
    }
}

fn start_cmd(name: String, fps: u32, mode: Mode, url: String) -> String {
    start_cmd_sized(name, fps, mode, url, None, None)
}

fn start_cmd_sized(
    name: String,
    fps: u32,
    mode: Mode,
    url: String,
    out_size: Option<(u32, u32)>,
    klv: Option<KlvConfig>,
) -> String {
    start_keyed(DEFAULT_KEY.into(), name, fps, mode, url, out_size, klv)
}

fn start_keyed(
    key: String,
    name: String,
    fps: u32,
    mode: Mode,
    url: String,
    out_size: Option<(u32, u32)>,
    klv: Option<KlvConfig>,
) -> String {
    if !valid_key(&key) {
        return "ERR_INVALID_KEY".into();
    }
    if let Err(e) = validate_start(&name, fps, mode, &url) {
        return e;
    }
    if let Some((w, h)) = out_size {
        if let Err(e) = validate_out_size(w, h) {
            return e;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = klv;
        "ERR_UNSUPPORTED_PLATFORM".into()
    }
    #[cfg(windows)]
    {
        if let Err(e) = unsafe { crate::r2t::d3d::api() } {
            return e;
        }
        let mut slots = lock(&SESSIONS);
        if let Some(e) = room_for(&slots, &key) {
            return e;
        }
        match Session::start_sized(name, fps, mode, url, out_size, klv) {
            Ok(session) => {
                let sh = &session.shared;
                let reply = format!(
                    "OK started mode={} name={} fps={} out={} url={}{}",
                    sh.mode.as_str(),
                    sh.name,
                    sh.fps,
                    sh.out_size
                        .map_or("auto".into(), |(w, h)| format!("{w}x{h}")),
                    sh.url_safe,
                    if key.is_empty() { String::new() } else { format!(" key={key}") }
                );
                remember(&key, sh);
                slots.push((key, session));
                reply
            }
            Err(e) => e,
        }
    }
}

#[cfg(windows)]
fn room_for(slots: &[(String, Session)], key: &str) -> Option<String> {
    if slots.iter().any(|(k, _)| k == key) {
        Some("ERR_ALREADY_RUNNING".into())
    } else if slots.len() >= MAX_SESSIONS {
        Some(format!("ERR_TOO_MANY_SESSIONS {MAX_SESSIONS}"))
    } else {
        None
    }
}

fn tick_cmd() -> String {
    #[cfg(not(windows))]
    {
        "ERR_UNSUPPORTED_PLATFORM".into()
    }
    #[cfg(windows)]
    {
        match lock(&SESSIONS).iter_mut().find(|(k, _)| k.is_empty()) {
            Some((_, session)) => session.tick_with(&engine::RealEngine),
            None => "OK idle".into(),
        }
    }
}

fn now_utc_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

fn tick_klv_cmd(values: Vec<f64>) -> String {
    let meta = match FrameMeta::from_tick(&values, now_utc_us()) {
        Ok(m) => m,
        Err(e) => return e,
    };
    #[cfg(not(windows))]
    {
        let _ = meta;
        "ERR_UNSUPPORTED_PLATFORM".into()
    }
    #[cfg(windows)]
    {
        match lock(&SESSIONS).iter_mut().find(|(k, _)| k.is_empty()) {
            Some((_, session)) => session.tick_with_meta(&engine::RealEngine, Some(meta)),
            None => "OK idle".into(),
        }
    }
}

/// Parses the arguments of `uas:r2t_publish_klv`.
fn klv_config(srt_port: u32, transform: &[String], callsign: String, platform: String) -> Result<KlvConfig, String> {
    let port = u16::try_from(srt_port)
        .ok()
        .filter(|p| *p > 0)
        .ok_or("ERR_INVALID_SRT_PORT")?;
    let samples: Vec<f64> = transform
        .iter()
        .map(|s| s.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .map_err(|_| "ERR_INVALID_TRANSFORM".to_string())?;
    let clean = |s: String| s.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(64).collect::<String>();
    Ok(KlvConfig {
        srt_port: port,
        map: MapTransform::from_samples(&samples)?,
        labels: Labels {
            callsign: clean(callsign),
            platform: clean(platform),
        },
    })
}

/// SRT port 0 means video only.
fn optional_klv(
    srt_port: u32,
    transform: &[String],
    callsign: String,
    platform: String,
) -> Result<Option<KlvConfig>, String> {
    if srt_port == 0 {
        Ok(None)
    } else {
        klv_config(srt_port, transform, callsign, platform).map(Some)
    }
}

/// Removes a mirror from every session it might follow.
#[cfg(windows)]
fn unfollow(slots: &[(String, Session)], mirror: &Arc<Shared>) {
    for (_, s) in slots {
        lock(&s.shared.mirrors).retain(|m| !Arc::ptr_eq(m, mirror));
    }
}

/// Takes the session at `index` out of the table; stop it once the table is
/// unlocked, so no wait holds `SESSIONS`.
#[cfg(windows)]
fn take_session(slots: &mut Vec<(String, Session)>, index: usize) -> Session {
    let (_, session) = slots.remove(index);
    if session.shared.mirror {
        unfollow(slots, &session.shared);
    }
    session
}

/// `uas:r2t_stop`: stops every session. The reply is that of the default
/// session if one ran, else of the last one stopped.
fn stop_cmd() -> String {
    #[cfg(not(windows))]
    {
        "OK not_running".into()
    }
    #[cfg(windows)]
    {
        let mut taken = Vec::new();
        {
            let mut slots = lock(&SESSIONS);
            // Mirrors first, so no source feeds a stopped mirror.
            slots.sort_by_key(|(_, s)| !s.shared.mirror);
            while !slots.is_empty() {
                let key = slots[0].0.clone();
                taken.push((key, take_session(&mut slots, 0)));
            }
        }
        let (keys, sessions): (Vec<String>, Vec<Session>) = taken.into_iter().unzip();
        let replies = stop_all(sessions, &engine::RealEngine);
        let default_reply = keys
            .iter()
            .zip(&replies)
            .find(|(k, _)| k.is_empty())
            .map(|(_, r)| r.clone());
        default_reply
            .or_else(|| replies.last().cloned())
            .unwrap_or_else(|| "OK not_running".into())
    }
}

fn status_cmd() -> String {
    match lock(&LAST).as_ref() {
        Some(sh) => sh.render(),
        None => "OK state=idle".into(),
    }
}

fn cam_status_cmd(key: &str) -> String {
    match lock(&LAST_BY_KEY).iter().find(|(k, _)| k == key) {
        Some((_, sh)) => sh.render(),
        None => "OK state=idle".into(),
    }
}

/// `uas:r2t_cam_tick [keys]`: the rate check of several sessions in one
/// call. Mirrors take the tick; capture sessions that are due are listed,
/// and the game thread follows with `uas:r2t_cam_capture` for them in the
/// same frame. Never touches the engine.
fn cam_tick_cmd(keys: Vec<String>) -> String {
    #[cfg(not(windows))]
    {
        let _ = keys;
        "ERR_UNSUPPORTED_PLATFORM".into()
    }
    #[cfg(windows)]
    {
        let mut slots = lock(&SESSIONS);
        let mut due = Vec::new();
        let mut errors = Vec::new();
        for key in keys {
            match slots.iter_mut().find(|(k, _)| *k == key) {
                Some((_, s)) => match s.poll() {
                    Poll::Due => due.push(key),
                    Poll::Skip | Poll::Mirror => {}
                    Poll::WrongThread => errors.push(format!("{key}=ERR_WRONG_THREAD")),
                },
                None => errors.push(format!("{key}=idle")),
            }
        }
        if errors.is_empty() {
            format!("OK due={}", due.join(","))
        } else {
            format!("OK due={} {}", due.join(","), errors.join(" "))
        }
    }
}

/// Captures several sessions under one graphics lock, each with the
/// metadata measured for its own camera in this frame (`[]` for none).
#[cfg(windows)]
pub(crate) fn capture_many<E: Engine>(
    slots: &mut [(String, Session)],
    entries: Vec<(String, Option<FrameMeta>)>,
    engine: &E,
) -> Vec<(String, String)> {
    let start = Instant::now();
    let mut replies = Vec::new();
    let mut jobs: Vec<(usize, Option<Arc<FrameMeta>>)> = Vec::new();
    for (key, meta) in entries {
        let Some(i) = slots.iter().position(|(k, _)| *k == key) else {
            replies.push((key, "OK idle".into()));
            continue;
        };
        let s = &mut slots[i].1;
        if s.shared.mirror {
            replies.push((key, "OK mirror".into()));
        } else if !s.on_owner() {
            replies.push((key, "ERR_WRONG_THREAD".into()));
        } else if !s.is_due(start, Duration::ZERO) {
            lock(&s.shared.status).skipped += 1;
            replies.push((key, "OK skip".into()));
        } else if jobs.iter().any(|(j, _)| *j == i) {
            replies.push((key, "ERR_DUPLICATE".into()));
        } else {
            s.advance(start);
            jobs.push((i, meta.map(Arc::new)));
        }
    }
    if jobs.is_empty() {
        return replies;
    }
    let locked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let t0 = Instant::now();
        let guard = engine.acquire()?;
        let wait = t0.elapsed();
        let mut steps = Vec::with_capacity(jobs.len());
        for (i, meta) in &jobs {
            let t = Instant::now();
            let step = slots[*i].1.step(engine, meta.clone());
            steps.push((step, t.elapsed()));
        }
        drop(guard);
        Ok::<_, String>((wait, steps))
    }));
    match locked {
        Ok(Ok((wait, steps))) => {
            for ((i, _), (step, hold)) in jobs.iter().zip(steps) {
                let (key, s) = &mut slots[*i];
                let reply = s.finish(start, Ok(Ok((step, wait + hold, hold))));
                replies.push((key.clone(), reply));
            }
        }
        Ok(Err(e)) => {
            for (i, _) in &jobs {
                let (key, s) = &mut slots[*i];
                replies.push((key.clone(), s.finish(start, Ok(Err(e.clone())))));
            }
        }
        Err(_) => {
            for (i, _) in &jobs {
                let (key, s) = &mut slots[*i];
                replies.push((key.clone(), s.finish(start, Err(Box::new("tick panic") as Box<dyn std::any::Any + Send>))));
            }
        }
    }
    replies
}

fn cam_capture_cmd(entries: Vec<(String, Vec<f64>)>) -> String {
    let utc_us = now_utc_us();
    let mut parsed = Vec::new();
    let mut errors = Vec::new();
    for (key, values) in entries {
        if values.is_empty() {
            parsed.push((key, None));
            continue;
        }
        match FrameMeta::from_tick(&values, utc_us) {
            Ok(m) => parsed.push((key, Some(m))),
            Err(e) => errors.push(format!("{key}={e}")),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = parsed;
        "ERR_UNSUPPORTED_PLATFORM".into()
    }
    #[cfg(windows)]
    {
        let mut slots = lock(&SESSIONS);
        for (key, reply) in capture_many(&mut slots, parsed, &engine::RealEngine) {
            if reply.starts_with("ERR") {
                errors.push(format!("{key}={reply}"));
            }
        }
        if errors.is_empty() {
            "OK".into()
        } else {
            format!("ERR {}", errors.join(" "))
        }
    }
}

#[cfg(windows)]
fn follow(slots: &[(String, Session)], mirror_key: &str, source_key: &str) -> String {
    let Some((_, mirror)) = slots.iter().find(|(k, _)| k == mirror_key) else {
        return "ERR_NO_MIRROR".into();
    };
    if !mirror.shared.mirror {
        return "ERR_NOT_A_MIRROR".into();
    }
    let source = if source_key.is_empty() {
        None
    } else {
        match slots.iter().find(|(k, _)| k == source_key) {
            Some((_, s)) if !s.shared.mirror && s.shared.mode == Mode::Publish => Some(s),
            Some(_) => return "ERR_NOT_A_SOURCE".into(),
            None => return "ERR_NO_SOURCE".into(),
        }
    };
    unfollow(slots, &mirror.shared);
    if let Some(source) = source {
        lock(&source.shared.mirrors).push(Arc::clone(&mirror.shared));
    }
    log::info!("uas:r2t mirror {mirror_key} follows {}", if source_key.is_empty() { "nothing" } else { source_key });
    format!("OK {mirror_key} follows {source_key}")
}

/// Kills ffmpeg without taking locks; for DLL detach.
pub fn on_unload() {
    #[cfg(windows)]
    job::terminate_all();
}

fn guarded(f: impl FnOnce() -> String + std::panic::UnwindSafe) -> String {
    std::panic::catch_unwind(f).unwrap_or_else(|_| "ERR_PANIC".into())
}

/// `uas:r2t_start [name, fps, url]`: publish mode.
pub fn r2t_start(name: String, fps: u32, url: String) -> String {
    guarded(move || start_cmd(name, fps, Mode::Publish, url))
}

/// `uas:r2t_publish [name, fps, url, width, height]`: publish mode at an
/// exact output size, area-resampled from the texture.
pub fn r2t_publish(name: String, fps: u32, url: String, width: u32, height: u32) -> String {
    guarded(move || start_cmd_sized(name, fps, Mode::Publish, url, Some((width, height)), None))
}

/// `uas:r2t_publish_klv [name, fps, url, width, height, srtPort, transform,
/// callsign, platform]`: as `uas:r2t_publish`, with KLV. The stream goes to
/// MediaMTX over SRT on `srtPort` of the URL's host as `publish:<path>`,
/// and RTSP readers of `url` get the video and a KLV track. `transform` is
/// the map converter sampled as strings: `[size, lat, lon at (0, 0), at
/// (size, 0), at (0, size)]`. If SRT is unreachable the video goes out over
/// RTSP without KLV.
#[allow(clippy::too_many_arguments)]
pub fn r2t_publish_klv(
    name: String,
    fps: u32,
    url: String,
    width: u32,
    height: u32,
    srt_port: u32,
    transform: Vec<String>,
    callsign: String,
    platform: String,
) -> String {
    guarded(move || match klv_config(srt_port, &transform, callsign, platform) {
        Ok(klv) => start_cmd_sized(name, fps, Mode::Publish, url, Some((width, height)), Some(klv)),
        Err(e) => e,
    })
}

/// `uas:r2t_cam_publish [key, name, fps, url, width, height, srtPort,
/// transform, callsign, platform]`: as `uas:r2t_publish_klv`, as one of
/// several sessions, addressed by `key`. `srtPort` 0 publishes video only.
/// Drive it with `uas:r2t_cam_tick` and `uas:r2t_cam_capture`.
#[allow(clippy::too_many_arguments)]
pub fn r2t_cam_publish(
    key: String,
    name: String,
    fps: u32,
    url: String,
    width: u32,
    height: u32,
    srt_port: u32,
    transform: Vec<String>,
    callsign: String,
    platform: String,
) -> String {
    guarded(move || {
        if key.is_empty() {
            return "ERR_INVALID_KEY".into();
        }
        match optional_klv(srt_port, &transform, callsign, platform) {
            Ok(klv) => start_keyed(key, name, fps, Mode::Publish, url, Some((width, height)), klv),
            Err(e) => e,
        }
    })
}

/// `uas:r2t_cam_mirror [key, fps, url, width, height, srtPort, transform,
/// callsign, platform]`: a session that captures nothing and publishes the
/// frames, with their KLV, of the session it follows (`uas:r2t_cam_follow`).
/// Switching what it follows keeps its readers connected: same encoder,
/// same size, same server session.
#[allow(clippy::too_many_arguments)]
pub fn r2t_cam_mirror(
    key: String,
    fps: u32,
    url: String,
    width: u32,
    height: u32,
    srt_port: u32,
    transform: Vec<String>,
    callsign: String,
    platform: String,
) -> String {
    guarded(move || {
        if key.is_empty() || !valid_key(&key) {
            return "ERR_INVALID_KEY".into();
        }
        let klv = match optional_klv(srt_port, &transform, callsign, platform) {
            Ok(klv) => klv,
            Err(e) => return e,
        };
        #[cfg(not(windows))]
        {
            let _ = (fps, url, width, height, klv);
            "ERR_UNSUPPORTED_PLATFORM".into()
        }
        #[cfg(windows)]
        {
            let mut slots = lock(&SESSIONS);
            if let Some(e) = room_for(&slots, &key) {
                return e;
            }
            match Session::start_mirror(key.clone(), fps, url, (width, height), klv) {
                Ok(session) => {
                    let sh = &session.shared;
                    let reply = format!(
                        "OK started mode=mirror name={} fps={} out={width}x{height} url={} key={key}",
                        sh.name, sh.fps, sh.url_safe
                    );
                    remember(&key, sh);
                    slots.push((key, session));
                    reply
                }
                Err(e) => e,
            }
        }
    })
}

/// `uas:r2t_cam_follow [mirrorKey, sourceKey]`: the mirror publishes the
/// frames of `sourceKey` from now on ("" for none).
pub fn r2t_cam_follow(mirror_key: String, source_key: String) -> String {
    guarded(move || {
        #[cfg(not(windows))]
        {
            let _ = (mirror_key, source_key);
            "ERR_UNSUPPORTED_PLATFORM".into()
        }
        #[cfg(windows)]
        {
            follow(&lock(&SESSIONS), &mirror_key, &source_key)
        }
    })
}

/// `uas:r2t_cam_tick [keys]`, see `cam_tick_cmd`.
pub fn r2t_cam_tick(keys: Vec<String>) -> String {
    guarded(move || cam_tick_cmd(keys))
}

/// `uas:r2t_cam_capture [[key, values], ...]`, see `capture_many`. `values`
/// as for `uas:r2t_tick_klv`, or `[]`.
pub fn r2t_cam_capture(entries: Vec<(String, Vec<f64>)>) -> String {
    guarded(move || cam_capture_cmd(entries))
}

/// `uas:r2t_cam_status [key]`: the status of that session, kept after it
/// stops.
pub fn r2t_cam_status(key: String) -> String {
    guarded(move || cam_status_cmd(&key))
}

/// `uas:r2t_cam_stop [key]`.
pub fn r2t_cam_stop(key: String) -> String {
    guarded(move || {
        #[cfg(not(windows))]
        {
            let _ = key;
            "OK not_running".into()
        }
        #[cfg(windows)]
        {
            let taken = {
                let mut slots = lock(&SESSIONS);
                let index = slots.iter().position(|(k, _)| *k == key);
                index.map(|i| take_session(&mut slots, i))
            };
            match taken {
                Some(session) => session.stop_with(&engine::RealEngine),
                None => "OK not_running".into(),
            }
        }
    })
}

/// `uas:r2t_tick_klv [values]`: a tick with the metadata of the frame it
/// copies (see `klv::frame::FrameMeta::from_tick`). Call it in the frame
/// where `uas:r2t_tick` answered `OK due`.
pub fn r2t_tick_klv(values: Vec<f64>) -> String {
    guarded(move || tick_klv_cmd(values))
}

/// `uas:r2t_diag [name, fps, mode]`: `lock`, `enum` or `copy`, no encoder.
pub fn r2t_diag(name: String, fps: u32, mode: String) -> String {
    guarded(move || match Mode::parse(&mode) {
        Some(mode) => start_cmd(name, fps, mode, String::new()),
        None => "ERR_INVALID_MODE lock|enum|copy".into(),
    })
}

/// `uas:r2t_tick`: call every frame from the game thread.
pub fn r2t_tick() -> String {
    guarded(tick_cmd)
}

/// `uas:r2t_status`.
pub fn r2t_status() -> String {
    guarded(status_cmd)
}

/// `uas:r2t_stop`: stops every session.
pub fn r2t_stop() -> String {
    guarded(stop_cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32, layout: Layout, px: [u8; 4]) -> Frame {
        Frame {
            width: w,
            height: h,
            layout,
            frame_id: 1,
            data: px.repeat((w * h) as usize),
                meta: None,
        }
    }

    #[test]
    fn urls_are_validated() {
        assert!(validate_url("rtsp://127.0.0.1:8554/uas1").is_ok());
        assert!(validate_url("rtsps://user:pw@host/path").is_ok());
        assert!(validate_url("RTSP://[::1]:8554/x").is_ok());
        assert!(validate_url("").is_err());
        assert!(validate_url("http://x/y").is_err());
        assert!(validate_url("rtsp:///path").is_err());
        assert!(validate_url("rtsp://host:abc/x").is_err());
        assert!(validate_url("rtsp://host/a b").is_err());
        assert!(validate_url("rtsp://host/a\"b").is_err());
        assert!(validate_url("-i rtsp://host").is_err());
        assert!(validate_url(&format!("rtsp://h/{}", "a".repeat(600))).is_err());
    }

    #[test]
    fn credentials_are_redacted() {
        let url = "rtsp://user:s3cret@host:8554/uas1";
        let safe = redact_url(url);
        assert_eq!(safe, "rtsp://***@host:8554/uas1");
        assert_eq!(redact_url("rtsp://host/x"), "rtsp://host/x");
        let line = redact_line(&format!("[rtsp] {url}: 401 user:s3cret"), url, &safe);
        assert!(!line.contains("s3cret"), "{line}");
    }

    #[test]
    fn ffmpeg_gets_separate_arguments() {
        let url = "rtsp://u:p@h:8554/a";
        let args = ffmpeg_args(1024, 512, 15, url);
        assert_eq!(args.last().map(String::as_str), Some(url));
        assert!(args.windows(2).any(|w| w == ["-video_size", "1024x512"]));
        assert!(args.windows(2).any(|w| w == ["-rtsp_transport", "tcp"]));
        assert!(args.windows(2).any(|w| w == ["-g", "30"]));
        assert!(args.iter().all(|a| !a.contains(' ')));
    }

    #[test]
    fn output_size_downscales_and_stays_even() {
        assert_eq!(output_size(2048, 2048), (1024, 1024, 2));
        assert_eq!(output_size(1280, 720), (1280, 720, 1));
        assert_eq!(output_size(1281, 721), (640, 360, 2));
        assert_eq!(output_size(513, 255), (512, 254, 1));
    }

    #[test]
    fn convert_swaps_rgba_and_averages() {
        let mut out = Vec::new();
        let f = frame(4, 2, Layout::Rgba, [10, 20, 30, 0]);
        assert_eq!(convert(&f, None, &mut out).unwrap(), (4, 2));
        assert_eq!(&out[..4], &[30, 20, 10, 255]);
        let mut big = frame(2560, 4, Layout::Bgra, [0, 0, 0, 0]);
        // One white pixel in each 2x2 block averages to 63.
        for y in (0..4).step_by(2) {
            for x in (0..2560).step_by(2) {
                let p = (y * 2560 + x) * 4;
                big.data[p..p + 3].copy_from_slice(&[255, 255, 255]);
            }
        }
        assert_eq!(convert(&big, None, &mut out).unwrap(), (1280, 2));
        assert_eq!(&out[..4], &[63, 63, 63, 255]);
        assert!(convert(&frame(1, 1, Layout::Bgra, [0; 4]), None, &mut out).is_err());
    }

    /// A white ellipse centred on a black `w`x`h` frame. It is what a 16:9
    /// projection draws for a round object when the texture is not 16:9.
    pub(super) fn ellipse_frame(w: u32, h: u32, rx: f64, ry: f64) -> Frame {
        let mut f = frame(w, h, Layout::Rgba, [0, 0, 0, 255]);
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        for y in 0..h as usize {
            for x in 0..w as usize {
                let (dx, dy) = ((x as f64 + 0.5 - cx) / rx, (y as f64 + 0.5 - cy) / ry);
                if dx * dx + dy * dy <= 1.0 {
                    let p = (y * w as usize + x) * 4;
                    f.data[p..p + 3].copy_from_slice(&[255, 255, 255]);
                }
            }
        }
        f
    }

    /// Width and height of the bright blob in a single-channel image, sub-pixel:
    /// summed brightness of the centre row and centre column.
    pub(super) fn blob_extent(px: &[u8], w: usize, h: usize, stride: usize) -> (f64, f64) {
        let at = |x: usize, y: usize| px[(y * w + x) * stride] as f64 / 255.0;
        let row: f64 = (0..w).map(|x| at(x, h / 2)).sum();
        let col: f64 = (0..h).map(|y| at(w / 2, y)).sum();
        (row, col)
    }

    #[test]
    fn publish_size_is_exact_and_validated() {
        let mut out = Vec::new();
        // The publish size is constant whatever the source size, up or down,
        // so a PiP quality change never changes the stream.
        for (sw, sh) in [
            (1024, 1024),
            (512, 512),
            (256, 256),
            (2048, 2048),
            (2048, 1024),
            (1280, 720),
            (1024, 512),
        ] {
            let (ow, oh) = (1024u32, 576u32);
            let f = frame(sw, sh, Layout::Bgra, [9, 99, 199, 0]);
            assert_eq!(
                convert(&f, Some((1024, 576)), &mut out).unwrap(),
                (ow, oh),
                "{sw}x{sh}"
            );
            assert_eq!(out.len(), (ow * oh * 4) as usize);
            // A flat colour stays exact through the weights.
            assert!(out.chunks(4).all(|p| p == [9, 99, 199, 255]), "{sw}x{sh}");
        }
        assert!(validate_out_size(1024, 576).is_ok());
        assert!(validate_out_size(1920, 1080).is_ok());
        assert!(validate_out_size(1023, 576).is_err());
        assert!(validate_out_size(1024, 8).is_err());
        assert!(validate_out_size(4096, 2304).is_err());
        assert!(convert(
            &frame(1, 1, Layout::Bgra, [0; 4]),
            Some((1024, 576)),
            &mut out
        )
        .is_err());
        for (src, dst) in [(1024, 576), (576, 1024), (1024, 1024), (7, 3), (3, 7)] {
            for (_, ws) in axis_weights(src, dst) {
                assert_eq!(ws.iter().sum::<u32>(), W_ONE, "{src}->{dst}");
            }
        }
    }

    /// A square texture rendered with a 16:9 projection holds a round object as
    /// an ellipse 1024/576 times taller than wide; publishing it at 1024x576
    /// must give a circle again. The old path (no target) keeps it stretched.
    #[test]
    fn circle_stays_round_at_16_9() {
        let r = 150.0;
        let mut out = Vec::new();
        for (tw, th) in [(1024u32, 1024u32), (2048, 2048), (512, 512), (2048, 1024)] {
            // Pixels per output pixel on each axis.
            let (sx, sy) = (tw as f64 / 1024.0, th as f64 / 576.0);
            let src = ellipse_frame(tw, th, r * sx, r * sy);
            let (ow, oh) = convert(&src, Some((1024, 576)), &mut out).unwrap();
            let (bw, bh) = blob_extent(&out, ow as usize, oh as usize, 4);
            assert_eq!((ow, oh), (1024, 576));
            let want = 2.0 * r;
            println!("CIRCLE {tw}x{th} -> {ow}x{oh}: w={bw:.2} h={bh:.2}");
            assert!((bw - want).abs() < 2.0, "{tw}x{th} w={bw}");
            assert!((bh - want).abs() < 2.0, "{tw}x{th} h={bh}");
        }
        let src = ellipse_frame(1024, 1024, r, r * 1024.0 / 576.0);
        convert(&src, None, &mut out).unwrap();
        let (bw, bh) = blob_extent(&out, 1024, 1024, 4);
        assert!(bh / bw > 1.7, "square output is stretched: {bw}x{bh}");
    }

    /// Cost of the conversion per frame, release build:
    /// `cargo test --release --lib convert_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn convert_cost() {
        let mut out = Vec::new();
        let cases: [(u32, Option<(u32, u32)>); 5] = [
            (512, None),
            (512, Some((1024, 576))),
            (1024, None),
            (1024, Some((1024, 576))),
            (2048, Some((1024, 576))),
        ];
        for (edge, target) in cases {
            let src = ellipse_frame(edge, edge, edge as f64 / 4.0, edge as f64 / 3.0);
            convert(&src, target, &mut out).unwrap();
            let n = 30;
            let t = Instant::now();
            for _ in 0..n {
                convert(&src, target, &mut out).unwrap();
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
            println!("COST {edge}x{edge} -> {target:?}: {ms:.2} ms/frame");
        }
    }
    #[test]
    fn mailbox_keeps_only_latest() {
        let m = Mailbox::default();
        assert!(!m.put(frame(2, 2, Layout::Bgra, [1; 4])));
        let mut second = frame(2, 2, Layout::Bgra, [2; 4]);
        second.frame_id = 2;
        assert!(m.put(second));
        assert_eq!(m.take(Duration::ZERO).map(|f| f.frame_id), Some(2));
        assert!(m.take(Duration::from_millis(1)).is_none());
    }


    #[test]
    fn closed_mailbox_keeps_nothing_and_never_waits() {
        let m = Mailbox::default();
        m.put(frame(2, 2, Layout::Bgra, [1; 4]));
        m.close();
        assert!(!m.put(frame(2, 2, Layout::Bgra, [2; 4])));
        let start = Instant::now();
        assert!(m.take(Duration::from_secs(5)).is_none());
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn fps_counts_delivered_frames_only() {
        let now = Instant::now();
        let mut samples = VecDeque::new();
        assert_eq!(delivery_fps(&samples, now), 0.0);
        // Steady 15 fps over 4 s of progress reports every 0.5 s.
        for i in 0..=8u64 {
            samples.push_back((now - Duration::from_millis(4000 - i * 500), i * 15 / 2));
        }
        assert!((delivery_fps(&samples, now) - 15.0).abs() < 0.01);
        // Three frames handed over in a burst and nothing delivered since:
        // the old send-time measure read this as 96 fps.
        let mut burst = VecDeque::new();
        for _ in 0..6 {
            burst.push_back((now - Duration::from_millis(3000), 0));
        }
        burst.push_back((now, 0));
        assert_eq!(delivery_fps(&burst, now), 0.0);
        // Reports stopped (ffmpeg gone): no rate.
        let mut old = VecDeque::new();
        old.push_back((now - Duration::from_millis(4000), 0));
        old.push_back((now - Duration::from_millis(3000), 30));
        assert_eq!(delivery_fps(&old, now), 0.0);
    }

    #[test]
    fn rtsp_target_extracts_host_and_port() {
        assert_eq!(
            rtsp_target("rtsp://u:p@127.0.0.1:8554/uas1"),
            Some(("127.0.0.1".into(), 8554))
        );
        assert_eq!(rtsp_target("rtsp://host/x"), Some(("host".into(), 554)));
        assert_eq!(rtsps_default(), Some(("h".into(), 322)));
        assert_eq!(rtsp_target("rtsp://[::1]:9/x"), Some(("::1".into(), 9)));
        assert_eq!(rtsp_target("rtsp://host:bad/x"), None);
    }

    fn rtsps_default() -> Option<(String, u16)> {
        rtsp_target("rtsps://h/x")
    }
    #[test]
    fn commands_validate_before_starting() {
        assert_eq!(
            r2t_start("bad name".into(), 15, "rtsp://h/x".into()),
            "ERR_INVALID_NAME"
        );
        assert!(r2t_start("ok".into(), 0, "rtsp://h/x".into()).starts_with("ERR_INVALID_FPS"));
        assert!(r2t_start("ok".into(), 15, "file://x".into()).starts_with("ERR_INVALID_URL"));
        assert!(r2t_diag("ok".into(), 15, "bogus".into()).starts_with("ERR_INVALID_MODE"));
        let idle = if cfg!(windows) { "OK idle" } else { "ERR_UNSUPPORTED_PLATFORM" };
        assert_eq!(r2t_tick(), idle);
        assert_eq!(r2t_stop(), "OK not_running");
    }

    /// Valid input reaches the platform: off Windows, or without the game's
    /// R2T exports (tests), nothing starts.
    #[test]
    fn valid_commands_start_nothing_without_the_engine() {
        let no_engine = if cfg!(windows) {
            "ERR_R2T_API_UNAVAILABLE"
        } else {
            "ERR_UNSUPPORTED_PLATFORM"
        };
        assert_eq!(r2t_start("ok".into(), 15, "rtsp://h/x".into()), no_engine);
        assert_eq!(r2t_publish("ok".into(), 15, "rtsp://h/x".into(), 640, 360), no_engine);
        assert!(r2t_publish("ok".into(), 15, "rtsp://h/x".into(), 641, 360).starts_with("ERR_INVALID_SIZE"));
        assert_eq!(r2t_diag("ok".into(), 15, "lock".into()), no_engine);
        assert_eq!(r2t_status(), "OK state=idle");
        on_unload();
    }

    #[test]
    fn stopped_statuses_are_bounded() {
        let session = |stopped: bool| {
            let sh = Arc::new(Shared::new("k".into(), 15, Mode::Publish, String::new()));
            sh.stop.store(stopped, Ordering::Relaxed);
            sh
        };
        let mut last: Vec<(String, Arc<Shared>)> =
            (0..20).map(|i| (format!("k{i}"), session(i != 3))).collect();
        forget_oldest_stopped(&mut last, 16);
        assert_eq!(last.len(), 16);
        assert_eq!(last[0].0, "k3", "a running session stays");
        assert_eq!(last[1].0, "k5");
        assert_eq!(last[15].0, "k19");
        let mut running: Vec<_> = (0..3).map(|i| (format!("r{i}"), session(false))).collect();
        forget_oldest_stopped(&mut running, 1);
        assert_eq!(running.len(), 3);
    }

    #[cfg(windows)]
    mod d3d {
        use super::super::capture::Capture;
        use super::super::*;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        use windows::Win32::Graphics::Direct3D11::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};

        pub(super) fn device() -> (ID3D11Device, ID3D11DeviceContext) {
            let mut dev = None;
            let mut ctx = None;
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_FLAG(0),
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    Some(&mut ctx),
                )
                .expect("WARP device");
            }
            (dev.unwrap(), ctx.unwrap())
        }

        pub(super) struct Surface {
            pub tex: ID3D11Texture2D,
            rtv: ID3D11RenderTargetView,
        }

        impl Surface {
            pub fn new(dev: &ID3D11Device, w: u32, h: u32, format: i32, samples: u32) -> Self {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT(format),
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: samples,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                unsafe {
                    let mut tex = None;
                    dev.CreateTexture2D(&desc, None, Some(&mut tex)).unwrap();
                    let tex = tex.unwrap();
                    let mut rtv = None;
                    dev.CreateRenderTargetView(&tex, None, Some(&mut rtv))
                        .unwrap();
                    Surface {
                        tex,
                        rtv: rtv.unwrap(),
                    }
                }
            }

            /// Fills with gray `v` (0..1).
            pub fn fill(&self, ctx: &ID3D11DeviceContext, v: f32) {
                unsafe { ctx.ClearRenderTargetView(&self.rtv, &[v, v, v, 1.0]) };
            }
        }

        /// Ticks until a frame is read back.
        pub(super) fn tick_until_frame(cap: &mut Capture, s: &Surface, id: u32) -> Frame {
            for _ in 0..200 {
                let out = unsafe { cap.tick(&s.tex, id) }.unwrap();
                if let Some(f) = out.frame {
                    return f;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("no frame read back");
        }

        #[test]
        fn warp_capture_reads_new_frames_and_skips_repeats() {
            let (dev, ctx) = device();
            let s = Surface::new(&dev, 64, 32, 28, 1);
            s.fill(&ctx, 0.5);
            let mut cap = Capture::default();
            let first = unsafe { cap.tick(&s.tex, 7) }.unwrap();
            assert!(first.copied && !first.repeat && first.frame.is_none());
            let f = tick_until_frame(&mut cap, &s, 7);
            assert_eq!((f.width, f.height, f.frame_id), (64, 32, 7));
            assert!(f.data.chunks_exact(4).all(|p| p[0].abs_diff(128) <= 1));
            let again = unsafe { cap.tick(&s.tex, 7) }.unwrap();
            assert!(again.repeat && !again.copied && again.frame.is_none());
            let never = unsafe { cap.tick(&s.tex, crate::r2t::FRAME_NEVER) }.unwrap();
            assert!(never.repeat && !never.copied);
            s.fill(&ctx, 1.0);
            let f = tick_until_frame(&mut cap, &s, 8);
            assert_eq!(f.frame_id, 8);
            assert!(f.data.chunks_exact(4).all(|p| p[..3] == [255, 255, 255]));
        }

        /// The metadata measured in a tick comes back with the picture
        /// copied in that tick, however late the readback is.
        #[test]
        fn warp_capture_keeps_each_frame_with_its_metadata() {
            let (dev, ctx) = device();
            let s = Surface::new(&dev, 32, 32, 28, 1);
            let mut cap = Capture::default();
            let mut back = Vec::new();
            for id in 1..=12u32 {
                s.fill(&ctx, (id * 20) as f32 / 255.0);
                let mut meta = crate::klv::frame::tests::sample();
                meta.utc_us = u64::from(id);
                let out = unsafe { cap.tick_meta(&s.tex, id, Some(Arc::new(meta))) }.unwrap();
                back.extend(out.frame);
                std::thread::sleep(Duration::from_millis(20));
            }
            for _ in 0..50 {
                let out = unsafe { cap.tick(&s.tex, 12) }.unwrap();
                back.extend(out.frame);
            }
            assert!(back.len() >= 6, "frames read {}", back.len());
            for f in &back {
                let meta = f.meta.as_ref().expect("metadata");
                assert_eq!(meta.utc_us, u64::from(f.frame_id));
                let v = (f.frame_id * 20) as u8;
                assert!(f.data.chunks_exact(4).all(|p| p[0].abs_diff(v) <= 1), "frame {}", f.frame_id);
            }
        }

        /// With KLV a plain tick never copies: when due it answers `OK due`
        /// and the tick with metadata does the copy.
        #[test]
        fn klv_session_copies_only_in_ticks_with_metadata() {
            let (dev, ctx) = device();
            let engine = WarpEngine::new(&dev, 64, 64);
            engine.surface.fill(&ctx, 0.5);
            let klv = KlvConfig {
                srt_port: 8890,
                map: crate::klv::frame::tests::altis(),
                labels: Labels {
                    callsign: "UAV-1".into(),
                    platform: "AR-2 Darter".into(),
                },
            };
            let mut s =
                Session::start_sized("klvdue".into(), 15, Mode::Copy, String::new(), None, Some(klv)).unwrap();
            let (mut due, mut copied) = (0, 0);
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(700) {
                engine.bump();
                match s.tick_with(&engine).as_str() {
                    "OK skip" => {}
                    "OK due" => {
                        due += 1;
                        let reply = s.tick_with_meta(&engine, Some(crate::klv::frame::tests::sample()));
                        assert!(reply.starts_with("OK") && reply != "OK skip" && reply != "OK due", "{reply}");
                        copied += 1;
                    }
                    other => panic!("plain tick did work: {other}"),
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let st = s.shared.render();
            assert!((3..=13).contains(&due), "due {due}: {st}");
            assert_eq!(status_field(&st, "ticks"), copied.to_string(), "{st}");
            s.stop_with(&engine);
        }

        /// Two textures by name, each with its own frame ids; records every
        /// lock and the name of every find.
        struct TwoCameraEngine {
            driver: Surface,
            turret: Surface,
            frame: std::sync::atomic::AtomicU32,
            log: Arc<Mutex<Vec<(std::thread::ThreadId, &'static str)>>>,
            found: Mutex<Vec<String>>,
        }

        impl Engine for TwoCameraEngine {
            type Guard = WarpGuard;

            unsafe fn acquire(&self) -> Result<WarpGuard, String> {
                lock(&self.log).push((std::thread::current().id(), "lock"));
                Ok(WarpGuard(Arc::clone(&self.log)))
            }

            unsafe fn find(
                &self,
                name: &std::ffi::CStr,
            ) -> Result<Option<(ID3D11Texture2D, u32)>, String> {
                let name = name.to_string_lossy().to_string();
                lock(&self.found).push(name.clone());
                let f = self.frame.load(Ordering::Relaxed);
                Ok(match name.as_str() {
                    "camdrv" => Some((self.driver.tex.clone(), 10_000 + f)),
                    "camtur" => Some((self.turret.tex.clone(), 50_000 + f)),
                    _ => None,
                })
            }
        }

        /// The per-frame protocol of the mod with two cameras and a mirror:
        /// `poll` for all three, then one `capture_many` for the due ones.
        /// Every capture frame takes the graphics lock once for both
        /// cameras, each session copies its own texture with its own
        /// metadata, and the mirror never reaches the engine.
        #[test]
        fn both_cameras_capture_under_one_lock() {
            let (dev, ctx) = device();
            let engine = TwoCameraEngine {
                driver: Surface::new(&dev, 64, 64, 28, 1),
                turret: Surface::new(&dev, 64, 64, 28, 1),
                frame: std::sync::atomic::AtomicU32::new(1),
                log: Arc::default(),
                found: Mutex::new(Vec::new()),
            };
            engine.driver.fill(&ctx, 0.2);
            engine.turret.fill(&ctx, 0.8);
            let mut slots: Vec<(String, Session)> = vec![
                ("drv".into(), Session::start("camdrv".into(), 15, Mode::Copy, String::new()).unwrap()),
                ("tur".into(), Session::start("camtur".into(), 15, Mode::Copy, String::new()).unwrap()),
                (
                    "base".into(),
                    Session::start_mirror("base".into(), 15, "rtsp://127.0.0.1:1/never".into(), (64, 36), None).unwrap(),
                ),
            ];
            let (mut frames, mut captures) = (0, 0);
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(900) {
                engine.frame.fetch_add(1, Ordering::Relaxed);
                frames += 1;
                let mut due = Vec::new();
                for (key, s) in slots.iter_mut() {
                    match s.poll() {
                        Poll::Due => due.push(key.clone()),
                        Poll::Mirror => assert_eq!(key, "base"),
                        Poll::Skip => {}
                        Poll::WrongThread => panic!("wrong thread"),
                    }
                }
                if !due.is_empty() {
                    captures += 1;
                    let mut meta = crate::klv::frame::tests::sample();
                    let entries = due
                        .iter()
                        .map(|k| {
                            meta.fov = if k == "drv" { 0.75 } else { 0.1 };
                            (k.clone(), Some(meta.clone()))
                        })
                        .collect();
                    for (key, reply) in capture_many(&mut slots, entries, &engine) {
                        assert_eq!(reply, "OK", "{key}");
                    }
                    // A second capture in the same frame is not due.
                    let again = capture_many(&mut slots, vec![("drv".into(), None)], &engine);
                    assert_eq!(again[0].1, "OK skip");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let locks = lock(&engine.log).iter().filter(|(_, op)| *op == "lock").count();
            assert_eq!(locks, captures, "one lock per capture frame");
            let found = lock(&engine.found).clone();
            assert!(found.iter().all(|n| n == "camdrv" || n == "camtur"), "{found:?}");
            let drv = slots[0].1.shared.render();
            let tur = slots[1].1.shared.render();
            let base = slots[2].1.shared.render();
            assert!((10..=16).contains(&captures), "{captures} capture frames: {drv}");
            assert_eq!(status_field(&drv, "ticks"), captures.to_string(), "{drv}");
            assert_eq!(status_field(&tur, "ticks"), captures.to_string(), "{tur}");
            let last = |st: &str| status_field(st, "last_frame").parse::<u32>().unwrap();
            assert!((10_000..50_000).contains(&last(&drv)), "{drv}");
            assert!(last(&tur) >= 50_000, "{tur}");
            assert_eq!(status_field(&base, "ticks"), frames.to_string(), "{base}");
            assert_eq!(status_field(&base, "read"), "0", "{base}");
            let me = std::thread::current().id();
            assert!(lock(&engine.log).iter().all(|(t, _)| *t == me));
            for (_, s) in slots {
                s.stop_with(&engine);
            }
        }

        /// Game-thread cost of a capture tick by texture size, on WARP (a CPU
        /// rasteriser, so only an indication of the mapped-copy part):
        /// `cargo test --release --lib warp_capture_cost -- --ignored --nocapture`.
        #[test]
        #[ignore]
        fn warp_capture_cost() {
            let (dev, ctx) = device();
            for edge in [512u32, 1024, 2048] {
                let s = Surface::new(&dev, edge, edge, 28, 1);
                let mut cap = Capture::default();
                let (mut total, mut worst, mut n) = (Duration::ZERO, Duration::ZERO, 0u32);
                for id in 1..=40u32 {
                    s.fill(&ctx, (id % 10) as f32 / 10.0);
                    let t = Instant::now();
                    let out = unsafe { cap.tick(&s.tex, id) }.unwrap();
                    let dt = t.elapsed();
                    if id > 4 {
                        total += dt;
                        worst = worst.max(dt);
                        n += u32::from(out.frame.is_some());
                    }
                    // A game frame between ticks, as at 15 fps.
                    std::thread::sleep(Duration::from_millis(66));
                }
                let avg = total.as_secs_f64() * 1000.0 / 36.0;
                println!(
                    "WARP_COST {edge}x{edge}: tick avg={avg:.2} ms max={:.2} ms frames_read={n}/36",
                    worst.as_secs_f64() * 1000.0
                );
            }
        }

        #[test]
        fn warp_capture_resolves_msaa_and_handles_size_change() {
            let (dev, ctx) = device();
            let s = Surface::new(&dev, 32, 32, 87, 4);
            s.fill(&ctx, 1.0);
            let mut cap = Capture::default();
            let f = tick_until_frame(&mut cap, &s, 1);
            assert!(f.data.chunks_exact(4).all(|p| p[..3] == [255, 255, 255]));
            let bigger = Surface::new(&dev, 48, 16, 28, 1);
            bigger.fill(&ctx, 0.0);
            let out = unsafe { cap.tick(&bigger.tex, 2) }.unwrap();
            assert!(out.size_changed && out.copied);
            let f = tick_until_frame(&mut cap, &bigger, 2);
            assert_eq!((f.width, f.height), (48, 16));
            let bad = Surface::new(&dev, 16, 16, 10, 1);
            assert!(unsafe { cap.tick(&bad.tex, 3) }.is_err());
        }

        /// Test engine on a WARP surface. Records the thread of every lock,
        /// find and release, so tests can prove who touched the engine.
        pub(super) struct WarpEngine {
            pub surface: Surface,
            pub frame: std::sync::atomic::AtomicU32,
            pub present: AtomicBool,
            pub log: Arc<Mutex<Vec<(std::thread::ThreadId, &'static str)>>>,
        }

        pub(super) struct WarpGuard(Arc<Mutex<Vec<(std::thread::ThreadId, &'static str)>>>);

        impl Drop for WarpGuard {
            fn drop(&mut self) {
                lock(&self.0).push((std::thread::current().id(), "release"));
            }
        }

        impl WarpEngine {
            pub fn new(dev: &ID3D11Device, w: u32, h: u32) -> Self {
                WarpEngine {
                    surface: Surface::new(dev, w, h, 28, 1),
                    frame: std::sync::atomic::AtomicU32::new(1),
                    present: AtomicBool::new(true),
                    log: Arc::default(),
                }
            }

            pub fn bump(&self) {
                self.frame.fetch_add(1, Ordering::Relaxed);
            }

            /// Panics unless every engine call came from `owner`.
            pub fn assert_only(&self, owner: std::thread::ThreadId) -> usize {
                let log = lock(&self.log);
                assert!(
                    log.iter().all(|(t, _)| *t == owner),
                    "foreign engine call: {log:?}"
                );
                log.len()
            }
        }

        impl Engine for WarpEngine {
            type Guard = WarpGuard;

            unsafe fn acquire(&self) -> Result<WarpGuard, String> {
                lock(&self.log).push((std::thread::current().id(), "lock"));
                Ok(WarpGuard(Arc::clone(&self.log)))
            }

            unsafe fn find(
                &self,
                _name: &std::ffi::CStr,
            ) -> Result<Option<(ID3D11Texture2D, u32)>, String> {
                lock(&self.log).push((std::thread::current().id(), "find"));
                Ok(self
                    .present
                    .load(Ordering::Relaxed)
                    .then(|| (self.surface.tex.clone(), self.frame.load(Ordering::Relaxed))))
            }
        }

        /// Fails the test if any call reaches it.
        struct ForbiddenEngine;

        impl Engine for ForbiddenEngine {
            type Guard = ();

            unsafe fn acquire(&self) -> Result<(), String> {
                panic!("engine locked off the owner thread");
            }

            unsafe fn find(
                &self,
                _name: &std::ffi::CStr,
            ) -> Result<Option<(ID3D11Texture2D, u32)>, String> {
                panic!("engine enumerated off the owner thread");
            }
        }

        fn status_field<'a>(status: &'a str, key: &str) -> &'a str {
            status
                .split(' ')
                .find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
                .unwrap_or("")
        }

        /// Calls tick like a per-frame handler at ~200 Hz for `secs`.
        fn tick_for(session: &mut Session, engine: &WarpEngine, secs: f64) {
            let start = Instant::now();
            while start.elapsed().as_secs_f64() < secs {
                engine.bump();
                let reply = session.tick_with(engine);
                assert!(reply.starts_with("OK"), "{reply}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        #[test]
        fn only_the_ticking_thread_touches_the_engine() {
            let (dev, ctx) = device();
            let engine = WarpEngine::new(&dev, 64, 64);
            engine.surface.fill(&ctx, 0.5);
            let me = std::thread::current().id();

            // Lock mode: lock and release only, no enumeration.
            let mut s = Session::start("diag".into(), 30, Mode::Lock, String::new()).unwrap();
            tick_for(&mut s, &engine, 0.3);
            assert!(lock(&engine.log).iter().all(|(_, op)| *op != "find"));
            s.stop_with(&engine);

            // Enum mode: lock, find, release; nothing captured.
            let mut s = Session::start("diag".into(), 30, Mode::Enum, String::new()).unwrap();
            tick_for(&mut s, &engine, 0.3);
            let st = s.shared.render();
            assert_eq!(status_field(&st, "read"), "0", "{st}");
            s.stop_with(&engine);

            // Copy mode with a short stall threshold.
            let mut s = Session::start("diag".into(), 30, Mode::Copy, String::new()).unwrap();
            s.shared.stall_ms.store(200, Ordering::Relaxed);
            tick_for(&mut s, &engine, 1.0);
            let st = s.shared.render();
            let ticks: u64 = status_field(&st, "ticks").parse().unwrap();
            let skipped: u64 = status_field(&st, "skipped").parse().unwrap();
            let read: u64 = status_field(&st, "read").parse().unwrap();
            assert!((20..=40).contains(&ticks), "rate limit: {st}");
            assert!(skipped > ticks, "{st}");
            assert!(read > 10, "{st}");
            assert_eq!(status_field(&st, "state"), "running", "{st}");

            // Another thread is refused before any engine call.
            std::thread::scope(|scope| {
                scope
                    .spawn(|| assert_eq!(s.tick_with(&ForbiddenEngine), "ERR_WRONG_THREAD"))
                    .join()
                    .unwrap();
            });
            assert_eq!(status_field(&s.shared.render(), "foreign"), "1");

            // No ticks: nothing touches the engine and the status says so.
            let calls = engine.assert_only(me);
            std::thread::sleep(Duration::from_millis(400));
            assert_eq!(engine.assert_only(me), calls);
            let st = s.shared.render();
            assert_eq!(status_field(&st, "state"), "stalled_no_ticks", "{st}");

            // The texture vanishing is reported, not fatal.
            engine.present.store(false, Ordering::Relaxed);
            tick_for(&mut s, &engine, 0.2);
            let st = s.shared.render();
            assert_eq!(status_field(&st, "state"), "waiting_texture", "{st}");
            engine.present.store(true, Ordering::Relaxed);

            // Stop releases the staging textures under the lock, on this thread.
            let before = lock(&engine.log).len();
            let st = s.stop_with(&engine);
            assert_eq!(status_field(&st, "state"), "stopped", "{st}");
            let log = lock(&engine.log);
            let ops: Vec<&str> = log[before..].iter().map(|(_, op)| *op).collect();
            assert_eq!(ops, ["lock", "release"]);
            drop(log);
            engine.assert_only(me);
        }

        /// Reads one gray frame from `url` and returns its mean.
        fn read_back_mean(url: &str) -> f64 {
            let out = Command::new(ffmpeg_program())
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-rtsp_transport",
                    "tcp",
                    "-i",
                    url,
                    "-frames:v",
                    "1",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "gray",
                    "pipe:1",
                ])
                .output()
                .expect("ffmpeg reader");
            assert!(
                !out.stdout.is_empty(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout.iter().map(|&b| b as f64).sum::<f64>() / out.stdout.len() as f64
        }

        /// Ticks (game-thread role) -> capture -> mailbox -> encoder thread ->
        /// ffmpeg -> RTSP server -> ffmpeg reader. Needs a server at
        /// ARMATAK_E2E_RTSP_URL.
        #[test]
        #[ignore]
        fn synthetic_frames_round_trip_through_rtsp() {
            let url = std::env::var("ARMATAK_E2E_RTSP_URL").expect("ARMATAK_E2E_RTSP_URL");
            let (dev, ctx) = device();
            let engine = WarpEngine::new(&dev, 2048, 2048);
            let me = std::thread::current().id();
            let mut session =
                Session::start("synthetic".into(), 15, Mode::Publish, url.clone()).unwrap();
            session.shared.stall_ms.store(1000, Ordering::Relaxed);
            let phase = |value: f32, secs: f64, session: &mut Session| {
                engine.surface.fill(&ctx, value);
                let start = Instant::now();
                let reader = {
                    let url = url.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs_f64(secs / 2.0));
                        read_back_mean(&url)
                    })
                };
                // Keep ticking until the reader is done, so the publisher never idles.
                while (start.elapsed().as_secs_f64() < secs || !reader.is_finished())
                    && start.elapsed().as_secs_f64() < secs * 4.0
                {
                    tick_for(session, &engine, 0.05);
                }
                reader.join().unwrap()
            };
            let dark = phase(100.0 / 255.0, 8.0, &mut session);
            let bright = phase(200.0 / 255.0, 8.0, &mut session);
            let running = session.shared.render();

            // Ticks stop: the stream is held with the last frame (paused).
            std::thread::sleep(Duration::from_millis(2000));
            let stalled = session.shared.render();
            let child_gone = lock(&session.shared.child).is_none();

            let stopped = session.stop_with(&engine);
            println!("E2E dark_mean={dark:.2} bright_mean={bright:.2}");
            println!("E2E running: {running}");
            println!("E2E stalled: {stalled}");
            println!("E2E stopped: {stopped}");
            let calls = engine.assert_only(me);
            println!("E2E engine_calls={calls} all_on_ticking_thread=true");
            assert!((dark - 100.0).abs() < 8.0, "dark {dark}");
            assert!((bright - 200.0).abs() < 8.0, "bright {bright}");
            assert_eq!(status_field(&stalled, "state"), "paused_no_ticks");
            assert!(!child_gone);
        }
    }
}

#[cfg(all(test, windows))]
mod job_tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::IsProcessInJob;

    /// ffmpeg is placed in the kill-on-close job and killed by `kill_child`.
    #[test]
    #[ignore]
    fn ffmpeg_runs_in_the_kill_on_close_job() {
        let sh = Arc::new(Shared::new(
            "job".into(),
            15,
            Mode::Publish,
            "rtsp://127.0.0.1:8554/job".into(),
        ));
        let stdin = spawn_ffmpeg(&sh, 64, 64, None).expect("spawn");
        assert_eq!(lock(&sh.status).last_error, None);
        let handle = lock(&sh.child).as_ref().map(|c| c.as_raw_handle()).unwrap();
        let mut in_job = windows::core::BOOL(0);
        unsafe { IsProcessInJob(HANDLE(handle), Some(super::job::handle()), &mut in_job) }.unwrap();
        assert!(in_job.as_bool());
        drop(stdin);
        sh.kill_child();
        assert!(lock(&sh.child).is_none());
        assert_eq!(lock(&sh.status).ffmpeg, "stopped");
        println!("JOB_TEST in_job=true");
    }
}

#[cfg(test)]
mod net_tests {
    use super::*;
    use std::net::TcpListener;

    fn free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn fast_shared(url: String) -> Arc<Shared> {
        let mut sh = Shared::new("net".into(), 15, Mode::Publish, url);
        sh.timings = Timings {
            write_stall: Duration::from_millis(1000),
            mux_stall: Duration::from_millis(2500),
            probe: Duration::from_millis(300),
            backoff_base: Duration::from_millis(300),
            backoff_max: Duration::from_millis(1000),
            delivery_recent: Duration::from_millis(1500),
            keepalive: Duration::from_millis(400),
            pause_hold: PAUSE_HOLD,
        };
        sh.stall_ms.store(600_000, Ordering::Relaxed);
        Arc::new(sh)
    }

    fn start_encoder(sh: &Arc<Shared>) -> std::thread::JoinHandle<()> {
        let sh = Arc::clone(sh);
        std::thread::spawn(move || encoder_loop(sh))
    }

    /// Feeds gray frames at 15 fps, as ticks would.
    fn feed(sh: &Shared, value: u8, secs: f64) {
        let start = Instant::now();
        let mut id = 0;
        while start.elapsed().as_secs_f64() < secs {
            id += 1;
            lock(&sh.status).last_tick = Some(Instant::now());
            sh.mailbox.put(Frame {
                width: 320,
                height: 240,
                layout: Layout::Bgra,
                frame_id: id,
                data: [value, value, value, 255].repeat(320 * 240),
                meta: None,
            });
            std::thread::sleep(Duration::from_millis(66));
        }
    }

    /// Ticks keep coming but no new frame: a frozen texture.
    fn freeze(sh: &Shared, secs: f64) {
        let start = Instant::now();
        while start.elapsed().as_secs_f64() < secs {
            lock(&sh.status).last_tick = Some(Instant::now());
            std::thread::sleep(Duration::from_millis(66));
        }
    }

    /// Stops the encoder and returns how long it took.
    fn stop(sh: &Shared, enc: std::thread::JoinHandle<()>) -> Duration {
        let start = Instant::now();
        sh.stop.store(true, Ordering::Relaxed);
        sh.mailbox.close();
        sh.kill_child();
        enc.join().unwrap();
        start.elapsed()
    }

    fn field<'a>(status: &'a str, key: &str) -> &'a str {
        status
            .split(' ')
            .find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
            .unwrap_or("")
    }

    fn ffmpeg_available() -> bool {
        Command::new(ffmpeg_program())
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[test]
    fn closed_port_is_reported_without_starting_ffmpeg() {
        let port = free_port();
        let sh = fast_shared(format!("rtsp://127.0.0.1:{port}/closed"));
        let enc = start_encoder(&sh);
        feed(&sh, 128, 1.5);
        let st = sh.render();
        assert_eq!(field(&st, "state"), "unreachable", "{st}");
        assert_eq!(field(&st, "ffmpeg_starts"), "0", "{st}");
        assert_eq!(field(&st, "fps_real"), "0.00", "{st}");
        assert!(
            st.contains(&format!("RTSP server unreachable at 127.0.0.1:{port}")),
            "{st}"
        );
        assert!(stop(&sh, enc) < Duration::from_secs(2));
    }

    #[test]
    fn silent_server_is_detected_retried_and_does_not_block_stop() {
        if !ffmpeg_available() {
            eprintln!("ffmpeg not found; skipped");
            return;
        }
        // Accepts TCP and never answers RTSP.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for conn in listener.incoming().flatten() {
                held.push(conn);
            }
        });
        let sh = fast_shared(format!("rtsp://127.0.0.1:{port}/silent"));
        let enc = start_encoder(&sh);
        let mut seen_running = false;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(9) {
            feed(&sh, 128, 0.5);
            seen_running |= field(&sh.render(), "state") == "running";
        }
        let st = sh.render();
        println!("SILENT status: {st}");
        assert!(!seen_running, "{st}");
        assert_eq!(field(&st, "delivered"), "0", "{st}");
        assert_eq!(field(&st, "fps_real"), "0.00", "{st}");
        let starts: u64 = field(&st, "ffmpeg_starts").parse().unwrap();
        assert!(starts >= 2, "{st}");
        assert!(
            st.contains("no write progress") || st.contains("delivered no frames"),
            "{st}"
        );
        let took = stop(&sh, enc);
        println!("SILENT stop_ms={}", took.as_millis());
        assert!(took < Duration::from_secs(3));
        assert!(lock(&sh.child).is_none());
    }

    #[cfg(windows)]
    struct NoEngine;

    #[cfg(windows)]
    impl Engine for NoEngine {
        type Guard = ();
        unsafe fn acquire(&self) -> Result<(), String> {
            Err("no engine in this test".into())
        }
        unsafe fn find(
            &self,
            _name: &std::ffi::CStr,
        ) -> Result<Option<(windows::Win32::Graphics::Direct3D11::ID3D11Texture2D, u32)>, String> {
            Err("no engine in this test".into())
        }
    }

    /// Four sessions whose servers drop every packet: two block in the SRT
    /// handshake, two have ffmpeg running against a server that never
    /// answers. Stopping them all waits once, at most `STOP_WAIT`, kills
    /// every ffmpeg at once, and no ffmpeg starts afterwards. A start on the
    /// same name and URL right after the stop runs on its own.
    #[cfg(windows)]
    #[test]
    fn stopping_sessions_on_dropping_servers_does_not_hold_the_frame() {
        let drop_srt = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let srt_port = drop_srt.local_addr().unwrap().port();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let silent = format!("rtsp://127.0.0.1:{}/silent", listener.local_addr().unwrap().port());
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for conn in listener.incoming().flatten() {
                held.push(conn);
            }
        });
        let with_ffmpeg = ffmpeg_available();
        let poke = |sh: &Shared| {
            lock(&sh.status).last_tick = Some(Instant::now());
            sh.mailbox.put(Frame {
                width: 320,
                height: 240,
                layout: Layout::Bgra,
                frame_id: 1,
                data: vec![128; 320 * 240 * 4],
                meta: None,
            });
        };
        let start = |name: &str, klv: bool| {
            let klv = klv.then(|| KlvConfig {
                srt_port,
                map: crate::klv::frame::tests::altis(),
                labels: Labels {
                    callsign: "UAV-1".into(),
                    platform: "UAV".into(),
                },
            });
            let url = if klv.is_some() {
                format!("rtsp://127.0.0.1:{}/{name}", free_port())
            } else {
                silent.clone()
            };
            let s = Session::start_sized(name.into(), 15, Mode::Publish, url, Some((320, 240)), klv)
                .unwrap();
            poke(&s.shared);
            s
        };
        let mut sessions = vec![start("drop0", true), start("drop1", true)];
        if with_ffmpeg {
            sessions.push(start("quiet0", false));
            sessions.push(start("quiet1", false));
        }
        // Let the encoders reach the handshake and start ffmpeg.
        for _ in 0..10 {
            for s in &sessions {
                poke(&s.shared);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let shared: Vec<Arc<Shared>> = sessions.iter().map(|s| Arc::clone(&s.shared)).collect();
        let t = Instant::now();
        let replies = stop_all(sessions, &NoEngine);
        let took = t.elapsed();
        println!("DROPPING stop of {} sessions: {} ms", shared.len(), took.as_millis());
        assert!(took < STOP_WAIT + Duration::from_millis(250), "{took:?}");
        assert!(replies.iter().all(|r| field(r, "state") == "stopped"), "{replies:?}");
        assert!(shared.iter().all(|sh| lock(&sh.child).is_none()));
        let starts: Vec<String> = shared.iter().map(|sh| field(&sh.render(), "ffmpeg_starts").to_string()).collect();

        // Same name and URL again while the old encoders may still run.
        let again = start("drop0", true);
        poke(&again.shared);

        // The old encoders end by themselves, without a new ffmpeg.
        let up = Instant::now();
        while shared.iter().any(|sh| Arc::strong_count(sh) > 1) {
            assert!(up.elapsed() < Duration::from_secs(10), "an old encoder did not end");
            std::thread::sleep(Duration::from_millis(50));
        }
        for (sh, before) in shared.iter().zip(&starts) {
            assert!(lock(&sh.child).is_none());
            assert_eq!(field(&sh.render(), "ffmpeg_starts"), before);
        }
        // The new session went on alone: its own handshake failed and it
        // fell back to video only.
        while field(&again.shared.render(), "klv") != "rtsp_fallback" {
            assert!(up.elapsed() < Duration::from_secs(10), "the new session did not run");
            poke(&again.shared);
            std::thread::sleep(Duration::from_millis(100));
        }
        let t = Instant::now();
        let reply = again.stop_with(&NoEngine);
        assert!(t.elapsed() < STOP_WAIT + Duration::from_millis(250));
        assert_eq!(field(&reply, "state"), "stopped");
    }

    fn read_back_mean(url: &str) -> Option<f64> {
        let out = Command::new(ffmpeg_program())
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-rtsp_transport",
                "tcp",
                "-i",
                url,
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "gray",
                "pipe:1",
            ])
            .output()
            .ok()?;
        (!out.stdout.is_empty())
            .then(|| out.stdout.iter().map(|&b| b as f64).sum::<f64>() / out.stdout.len() as f64)
    }

    fn start_mediamtx(exe: &str, port: u16, dir: &std::path::Path) -> Child {
        let yml = dir.join("mediamtx-test.yml");
        std::fs::write(
            &yml,
            format!(
                "logLevel: warn\nreadTimeout: 3s\nrtspTransports: [tcp]\nrtspAddress: 127.0.0.1:{port}\nrtmp: false\nhls: false\nwebrtc: false\nsrt: false\nmoq: false\npaths:\n  all_others:\n"
            ),
        )
        .unwrap();
        Command::new(exe)
            .arg(&yml)
            .current_dir(dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("mediamtx")
    }

    /// One decoded frame as 8-bit gray; the caller checks the byte count
    /// against the expected size.
    fn read_back_gray(url: &str) -> Option<Vec<u8>> {
        let out = Command::new(ffmpeg_program())
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-rtsp_transport",
                "tcp",
                "-i",
                url,
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "gray",
                "pipe:1",
            ])
            .output()
            .ok()?;
        (!out.stdout.is_empty()).then_some(out.stdout)
    }

    /// A round object rendered into a square texture with a 16:9 projection,
    /// published at 1024x576, encoded with x264, served and decoded again, is
    /// still round and still 1024x576. Needs ARMATAK_TEST_MEDIAMTX.
    #[test]
    #[ignore]
    fn circle_stays_round_through_rtsp() {
        let exe = std::env::var("ARMATAK_TEST_MEDIAMTX").expect("ARMATAK_TEST_MEDIAMTX");
        let port = free_port();
        let url = format!("rtsp://127.0.0.1:{port}/circle");
        let dir = std::env::temp_dir().join(format!("armatak-mtx-{port}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut server = start_mediamtx(&exe, port, &dir);
        std::thread::sleep(Duration::from_millis(800));
        let mut sh = Shared::new("circle".into(), 15, Mode::Publish, url.clone());
        sh.out_size = Some((1024, 576));
        sh.stall_ms.store(600_000, Ordering::Relaxed);
        let sh = Arc::new(sh);
        let enc = start_encoder(&sh);
        let r = 150.0;
        let src = super::tests::ellipse_frame(1024, 1024, r, r * 1024.0 / 576.0);
        let send = |id: &mut u32| {
            *id += 1;
            lock(&sh.status).last_tick = Some(Instant::now());
            sh.mailbox.put(Frame {
                width: src.width,
                height: src.height,
                layout: Layout::Rgba,
                frame_id: *id,
                data: src.data.clone(),
                meta: None,
            });
            std::thread::sleep(Duration::from_millis(66));
        };
        let mut id = 0;
        let up = Instant::now();
        while field(&sh.render(), "state") != "running" && up.elapsed() < Duration::from_secs(15) {
            send(&mut id);
        }
        let reader = {
            let url = url.clone();
            std::thread::spawn(move || read_back_gray(&url))
        };
        while !reader.is_finished() && up.elapsed() < Duration::from_secs(40) {
            send(&mut id);
        }
        let gray = reader.join().unwrap().expect("read back a frame");
        let st = sh.render();
        stop(&sh, enc);
        let _ = server.kill();
        let _ = server.wait();
        println!("RTSP circle status: {st}");
        assert_eq!(field(&st, "out"), "1024x576", "{st}");
        assert_eq!(gray.len(), 1024 * 576, "decoded frame is not 1024x576");
        let (bw, bh) = super::tests::blob_extent(&gray, 1024, 576, 1);
        println!(
            "RTSP circle decoded 1024x576: w={bw:.2} h={bh:.2} ratio={:.4}",
            bw / bh
        );
        assert!((bw / bh - 1.0).abs() < 0.03, "w={bw} h={bh}");
        assert!(
            (bw - 2.0 * r).abs() < 6.0 && (bh - 2.0 * r).abs() < 6.0,
            "w={bw} h={bh}"
        );
    }

    /// Feeds `w`x`h` gray frames at 15 fps, as ticks would.
    fn feed_sized(sh: &Shared, w: u32, h: u32, value: u8, secs: f64, id: &mut u32) {
        let start = Instant::now();
        while start.elapsed().as_secs_f64() < secs {
            *id += 1;
            lock(&sh.status).last_tick = Some(Instant::now());
            sh.mailbox.put(Frame {
                width: w,
                height: h,
                layout: Layout::Bgra,
                frame_id: *id,
                data: [value, value, value, 255].repeat((w * h) as usize),
                meta: None,
            });
            std::thread::sleep(Duration::from_millis(66));
        }
    }

    /// One RTSP reader for `secs` of stream: (frames, wall seconds, clean
    /// exit). ffmpeg does not reconnect, so a session closed by the server
    /// ends it early.
    fn read_for(url: &str, secs: u32, frame_bytes: usize) -> (usize, f64, bool) {
        let start = Instant::now();
        let out = Command::new(ffmpeg_program())
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-rtsp_transport",
                "tcp",
                "-i",
                url,
                "-t",
                &secs.to_string(),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "gray",
                "pipe:1",
            ])
            .output()
            .expect("ffmpeg reader");
        (
            out.stdout.len() / frame_bytes,
            start.elapsed().as_secs_f64(),
            out.status.success() && out.stdout.len().is_multiple_of(frame_bytes),
        )
    }

    /// Publisher at the mod's fixed 1024x576, real 1 s tick stall, MediaMTX
    /// with a 3 s read timeout on a free port.
    fn publish_rig(path: &str) -> (Child, Arc<Shared>, String) {
        let exe = std::env::var("ARMATAK_TEST_MEDIAMTX").expect("ARMATAK_TEST_MEDIAMTX");
        let port = free_port();
        let url = format!("rtsp://127.0.0.1:{port}/{path}");
        let dir = std::env::temp_dir().join(format!("armatak-mtx-{port}"));
        std::fs::create_dir_all(&dir).unwrap();
        let server = start_mediamtx(&exe, port, &dir);
        std::thread::sleep(Duration::from_millis(800));
        let mut sh = Shared::new(path.into(), 15, Mode::Publish, url.clone());
        sh.out_size = Some((1024, 576));
        sh.stall_ms.store(1000, Ordering::Relaxed);
        (server, Arc::new(sh), url)
    }

    /// The PiP quality option changes the texture size mid-session (21:13:02
    /// in game: ffmpeg restarted and the viewer was lost). The output stays
    /// 1024x576 and one reader keeps receiving through 512, 2048 and 1024
    /// sources with a single ffmpeg.
    #[test]
    #[ignore]
    fn source_size_change_keeps_the_same_reader() {
        let (mut server, sh, url) = publish_rig("sizes");
        let enc = start_encoder(&sh);
        let mut id = 0;
        let up = Instant::now();
        while field(&sh.render(), "state") != "running" && up.elapsed() < Duration::from_secs(15) {
            feed_sized(&sh, 512, 512, 90, 0.5, &mut id);
        }
        let reader = {
            let url = url.clone();
            std::thread::spawn(move || read_for(&url, 12, 1024 * 576))
        };
        feed_sized(&sh, 512, 512, 90, 3.0, &mut id);
        let small = sh.render();
        feed_sized(&sh, 2048, 2048, 150, 3.0, &mut id);
        let large = sh.render();
        let t = Instant::now();
        while !reader.is_finished() && t.elapsed() < Duration::from_secs(30) {
            feed_sized(&sh, 1024, 1024, 200, 0.5, &mut id);
        }
        let (frames, wall, clean) = reader.join().unwrap();
        let end = sh.render();
        stop(&sh, enc);
        let _ = server.kill();
        let _ = server.wait();
        println!("SIZES small: {small}");
        println!("SIZES large: {large}");
        println!("SIZES end: {end}");
        println!("SIZES reader frames={frames} wall_s={wall:.1} clean={clean}");
        assert_eq!(
            field(&small, "detail"),
            "limited_by_source_upscaled_x2.00",
            "{small}"
        );
        assert_eq!(field(&large, "detail"), "full", "{large}");
        for st in [&small, &large, &end] {
            assert_eq!(field(st, "out"), "1024x576", "{st}");
        }
        assert_eq!(field(&end, "ffmpeg_starts"), "1", "{end}");
        assert!(
            clean && wall >= 11.0,
            "reader ended early: {wall:.1} s clean={clean}"
        );
        assert!(frames >= 140, "frames {frames}");
    }

    /// Ticks stop for longer than the server's 3 s read timeout (the
    /// single-player pause): the last frame keeps going out, the state says
    /// so, and the same reader keeps receiving until ticks come back.
    #[test]
    #[ignore]
    fn paused_ticks_keep_the_same_reader() {
        let (mut server, sh, url) = publish_rig("pause");
        let enc = start_encoder(&sh);
        let mut id = 0;
        let up = Instant::now();
        while field(&sh.render(), "state") != "running" && up.elapsed() < Duration::from_secs(15) {
            feed_sized(&sh, 1024, 1024, 120, 0.5, &mut id);
        }
        let reader = {
            let url = url.clone();
            std::thread::spawn(move || read_for(&url, 14, 1024 * 576))
        };
        feed_sized(&sh, 1024, 1024, 120, 3.0, &mut id);
        let before = sh.render();
        std::thread::sleep(Duration::from_secs(4));
        let paused = sh.render();
        std::thread::sleep(Duration::from_secs(3));
        let paused_late = sh.render();
        let t = Instant::now();
        while !reader.is_finished() && t.elapsed() < Duration::from_secs(30) {
            feed_sized(&sh, 1024, 1024, 120, 0.5, &mut id);
        }
        let (frames, wall, clean) = reader.join().unwrap();
        let end = sh.render();
        let took = stop(&sh, enc);
        let _ = server.kill();
        let _ = server.wait();
        println!("PAUSE before: {before}");
        println!("PAUSE paused 4 s: {paused}");
        println!("PAUSE paused 7 s: {paused_late}");
        println!("PAUSE end: {end}");
        println!(
            "PAUSE reader frames={frames} wall_s={wall:.1} clean={clean} stop_ms={}",
            took.as_millis()
        );
        assert_eq!(field(&paused, "state"), "paused_no_ticks", "{paused}");
        assert_eq!(
            field(&paused_late, "state"),
            "paused_no_ticks",
            "{paused_late}"
        );
        assert_eq!(field(&paused_late, "ffmpeg"), "running", "{paused_late}");
        let ka0: u64 = field(&before, "keepalive").parse().unwrap();
        let ka1: u64 = field(&paused_late, "keepalive").parse().unwrap();
        assert!(ka1 >= ka0 + 12, "keepalive {ka0}->{ka1}");
        assert_eq!(field(&end, "ffmpeg_starts"), "1", "{end}");
        assert_eq!(field(&end, "state"), "running", "{end}");
        assert!(
            clean && wall >= 13.0,
            "reader ended early: {wall:.1} s clean={clean}"
        );
        assert!(took < Duration::from_secs(3));
    }
    /// Server absent at start, comes up, then stops. Needs
    /// ARMATAK_TEST_MEDIAMTX pointing at a mediamtx executable.
    #[test]
    #[ignore]
    fn server_coming_back_is_picked_up_and_losing_it_is_reported() {
        let exe = std::env::var("ARMATAK_TEST_MEDIAMTX").expect("ARMATAK_TEST_MEDIAMTX");
        let port = free_port();
        let url = format!("rtsp://127.0.0.1:{port}/back");
        let dir = std::env::temp_dir().join(format!("armatak-mtx-{port}"));
        std::fs::create_dir_all(&dir).unwrap();
        let sh = fast_shared(url.clone());
        let enc = start_encoder(&sh);

        feed(&sh, 100, 1.5);
        let before = sh.render();
        assert_eq!(field(&before, "state"), "unreachable", "{before}");

        let mut server = start_mediamtx(&exe, port, &dir);
        let up = Instant::now();
        while field(&sh.render(), "state") != "running" && up.elapsed() < Duration::from_secs(15) {
            feed(&sh, 100, 0.5);
        }
        let recovered_s = up.elapsed().as_secs_f64();
        let reader = {
            let url = url.clone();
            std::thread::spawn(move || read_back_mean(&url))
        };
        while !reader.is_finished() && up.elapsed() < Duration::from_secs(40) {
            feed(&sh, 100, 0.5);
        }
        let mean = reader.join().unwrap();
        feed(&sh, 100, 1.0);
        let running = sh.render();

        // Frozen texture for twice the server read timeout: keepalive must
        // hold the session, with no ffmpeg restart.
        freeze(&sh, 6.0);
        let frozen = sh.render();
        feed(&sh, 100, 1.0);

        let _ = server.kill();
        let _ = server.wait();
        let down = Instant::now();
        while field(&sh.render(), "state") == "running" && down.elapsed() < Duration::from_secs(15)
        {
            feed(&sh, 100, 0.5);
        }
        let lost_s = down.elapsed().as_secs_f64();
        feed(&sh, 100, 1.0);
        let after = sh.render();
        let took = stop(&sh, enc);

        println!("BACK before: {before}");
        println!("BACK running (recovered after {recovered_s:.1} s, mean={mean:?}): {running}");
        println!("BACK frozen 6 s: {frozen}");
        println!("BACK after server stop (detected after {lost_s:.1} s): {after}");
        println!("BACK stop_ms={}", took.as_millis());
        assert_eq!(field(&running, "state"), "running", "{running}");
        let fps: f64 = field(&running, "fps_real").parse().unwrap();
        assert!(fps > 8.0, "{running}");
        let mean = mean.expect("read back a frame");
        assert!((mean - 100.0).abs() < 8.0, "mean {mean}");
        assert_ne!(field(&after, "state"), "running", "{after}");
        let ka_before: u64 = field(&running, "keepalive").parse().unwrap();
        let ka_after: u64 = field(&frozen, "keepalive").parse().unwrap();
        assert!(
            ka_after - ka_before >= 12,
            "keepalive {ka_before}->{ka_after}"
        );
        assert_eq!(field(&frozen, "state"), "running", "{frozen}");
        assert_eq!(field(&frozen, "ffmpeg_starts"), "1", "{frozen}");
        let d0: u64 = field(&running, "delivered").parse().unwrap();
        let d1: u64 = field(&frozen, "delivered").parse().unwrap();
        assert!(d1 > d0 + 10, "delivered {d0}->{d1}");
        assert!(took < Duration::from_secs(3));
    }
}

/// The KLV path end to end through a MediaMTX of our own: frames with
/// metadata in, SRT out, RTSP and SRT readers. Needs ARMATAK_TEST_MEDIAMTX;
/// ARMATAK_KLV_OUT keeps the files (readback, KLV units, expected values).
#[cfg(test)]
mod klv_net_tests {
    use super::*;
    use crate::klv::experiment::tests::demux;
    use crate::klv::experiment::{csv_line, CSV_HEADER};
    use crate::klv::st0601;
    use std::collections::HashMap;
    use std::io::Read;
    use std::net::{TcpListener, TcpStream, UdpSocket};
    use std::path::{Path, PathBuf};

    const W: u32 = 1024;
    const H: u32 = 576;

    fn free_tcp() -> u16 {
        TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn free_udp() -> u16 {
        UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn field<'a>(status: &'a str, key: &str) -> &'a str {
        status
            .split(' ')
            .find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
            .unwrap_or("")
    }

    fn labels() -> Labels {
        Labels {
            callsign: "UAV-1".into(),
            platform: "AR-2 Darter".into(),
        }
    }

    fn utc_now_us() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros() as u64
    }

    /// Frame `i`: gray level and platform heading both give `i % 8`, so a
    /// decoded picture and its KLV can be checked to be the same frame.
    fn gray_for(i: u32) -> u8 {
        40 + (i % 8) as u8 * 25
    }

    fn meta_for(i: u32) -> Arc<FrameMeta> {
        let mut m = crate::klv::frame::tests::sample();
        let h = ((i % 8) as f64 * 45.0).to_radians();
        m.platform_dir = [h.sin(), h.cos(), 0.0];
        m.utc_us = utc_now_us();
        m.corners = Some([
            [14800.0, 16500.0, 100.0],
            [15200.0, 16500.0, 100.0],
            [15150.0, 16150.0, 100.0],
            [14850.0, 16150.0, 100.0],
        ]);
        Arc::new(m)
    }

    struct Rig {
        server: Child,
        sh: Arc<Shared>,
        rtsp: u16,
        srt: u16,
        path: String,
        dir: PathBuf,
    }

    impl Rig {
        fn new(path: &str) -> Rig {
            let exe = std::env::var("ARMATAK_TEST_MEDIAMTX").expect("ARMATAK_TEST_MEDIAMTX");
            let (rtsp, srt) = (free_tcp(), free_udp());
            let dir = std::env::var("ARMATAK_KLV_OUT")
                .map(|d| PathBuf::from(d).join(path))
                .unwrap_or_else(|_| std::env::temp_dir().join(format!("armatak-klv-{path}-{rtsp}")));
            std::fs::create_dir_all(&dir).unwrap();
            let yml = dir.join("mediamtx.yml");
            std::fs::write(
                &yml,
                format!(
                    "logLevel: warn\nreadTimeout: 3s\nrtspTransports: [tcp]\nrtspAddress: 127.0.0.1:{rtsp}\nrtmp: false\nhls: false\nwebrtc: false\nmoq: false\nsrt: true\nsrtAddress: 127.0.0.1:{srt}\napi: false\npaths:\n  all_others:\n"
                ),
            )
            .unwrap();
            let server = Command::new(exe)
                .arg(&yml)
                .current_dir(&dir)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("mediamtx");
            let up = Instant::now();
            while TcpStream::connect(("127.0.0.1", rtsp)).is_err() {
                assert!(up.elapsed() < Duration::from_secs(5), "mediamtx did not start");
                std::thread::sleep(Duration::from_millis(100));
            }
            let mut sh = Shared::new(
                path.into(),
                15,
                Mode::Publish,
                format!("rtsp://127.0.0.1:{rtsp}/{path}"),
            );
            sh.out_size = Some((W, H));
            sh.stall_ms.store(1000, Ordering::Relaxed);
            sh.klv = Some(KlvConfig {
                srt_port: srt,
                map: crate::klv::frame::tests::altis(),
                labels: labels(),
            });
            Rig {
                server,
                sh: Arc::new(sh),
                rtsp,
                srt,
                path: path.into(),
                dir,
            }
        }

        fn url(&self) -> String {
            format!("rtsp://127.0.0.1:{}/{}", self.rtsp, self.path)
        }

        /// Starts copying `read:<path>` over SRT, raw TS, to `file`.
        fn srt_reader(&self, file: &Path) -> Child {
            let url = format!(
                "srt://127.0.0.1:{}?streamid=read:{}&mode=caller&latency=120000",
                self.srt, self.path
            );
            Command::new(ffmpeg_program())
                .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "data", "-i", &url])
                .args(["-map", "0", "-c", "copy", "-f", "data"])
                .arg(file)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("ffmpeg SRT reader")
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = self.server.kill();
            let _ = self.server.wait();
        }
    }

    fn start_encoder(sh: &Arc<Shared>) -> std::thread::JoinHandle<()> {
        let sh = Arc::clone(sh);
        std::thread::spawn(move || encoder_loop(sh))
    }

    fn stop(sh: &Shared, enc: std::thread::JoinHandle<()>) -> Duration {
        let start = Instant::now();
        sh.stop.store(true, Ordering::Relaxed);
        sh.mailbox.close();
        sh.kill_child();
        enc.join().unwrap();
        start.elapsed()
    }

    /// Frames of `w`x`h` at 15 fps with gray and metadata of their number;
    /// the metadata given is kept for the expected values.
    fn feed(sh: &Shared, w: u32, h: u32, secs: f64, id: &mut u32, sent: &mut Vec<Arc<FrameMeta>>) {
        let start = Instant::now();
        while start.elapsed().as_secs_f64() < secs {
            *id += 1;
            let v = gray_for(*id);
            let meta = meta_for(*id);
            sent.push(Arc::clone(&meta));
            lock(&sh.status).last_tick = Some(Instant::now());
            sh.mailbox.put(Frame {
                width: w,
                height: h,
                layout: Layout::Bgra,
                frame_id: *id,
                data: [v, v, v, 255].repeat((w * h) as usize),
                meta: Some(meta),
            });
            std::thread::sleep(Duration::from_millis(66));
        }
    }

    /// One RTSP reader that decodes the video for `secs`: (frames, wall
    /// seconds, clean exit).
    fn read_for(url: &str, secs: u32) -> (usize, f64, bool) {
        let start = Instant::now();
        let out = Command::new(ffmpeg_program())
            .args(["-hide_banner", "-loglevel", "error", "-rtsp_transport", "tcp", "-i", url])
            .args(["-t", &secs.to_string(), "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"])
            .output()
            .expect("ffmpeg reader");
        let frame = (W * H) as usize;
        (
            out.stdout.len() / frame,
            start.elapsed().as_secs_f64(),
            out.status.success() && out.stdout.len().is_multiple_of(frame),
        )
    }

    /// Tags of one ST 0601 packet whose checksum is right, else `None`.
    fn tags(unit: &[u8]) -> Option<HashMap<u8, Vec<u8>>> {
        if unit.len() < 19 || unit[..16] != st0601::UAS_LS_KEY {
            return None;
        }
        let (len, mut p) = match unit[16] {
            n if n < 0x80 => (n as usize, 17),
            0x81 => (unit[17] as usize, 18),
            0x82 => (u16::from_be_bytes([unit[17], unit[18]]) as usize, 19),
            _ => return None,
        };
        if p + len != unit.len() {
            return None;
        }
        let sum = u16::from_be_bytes([unit[unit.len() - 2], unit[unit.len() - 1]]);
        if st0601::checksum(&unit[..unit.len() - 2]) != sum {
            return None;
        }
        let mut out = HashMap::new();
        while p + 2 <= unit.len() {
            let (t, l) = (unit[p], unit[p + 1] as usize);
            out.insert(t, unit.get(p + 2..p + 2 + l)?.to_vec());
            p += 2 + l;
        }
        Some(out)
    }

    fn timestamp(t: &HashMap<u8, Vec<u8>>) -> u64 {
        u64::from_be_bytes(t[&2].as_slice().try_into().unwrap())
    }

    /// Heading class 0..7 from tag 5.
    fn heading_class(t: &HashMap<u8, Vec<u8>>) -> u32 {
        let v = u16::from_be_bytes([t[&5][0], t[&5][1]]) as f64 * 360.0 / 65535.0;
        ((v / 45.0).round() as u32) % 8
    }

    /// What an RTSP client like ATAK's receives: DESCRIBE, SETUP of every
    /// track over TCP, PLAY, then for `secs` the RTP packets of each track:
    /// (SDP, PLAY response, per track media name and (timestamp, marker,
    /// payload)).
    #[allow(clippy::type_complexity)]
    fn rtsp_rtp(port: u16, path: &str, secs: f64) -> (String, String, Vec<(String, Vec<(u32, bool, Vec<u8>)>)>) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let base = format!("rtsp://127.0.0.1:{port}/{path}");
        let mut cseq = 0;
        let mut buf: Vec<u8> = Vec::new();
        let mut request = |s: &mut TcpStream, buf: &mut Vec<u8>, line: String, extra: &str| -> (String, String) {
            cseq += 1;
            s.write_all(format!("{line} RTSP/1.0\r\nCSeq: {cseq}\r\n{extra}\r\n").as_bytes())
                .unwrap();
            loop {
                if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..end]).to_string();
                    let clen = head
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                        .unwrap_or(0);
                    if buf.len() >= end + 4 + clen {
                        let body = String::from_utf8_lossy(&buf[end + 4..end + 4 + clen]).to_string();
                        buf.drain(..end + 4 + clen);
                        return (head, body);
                    }
                }
                let mut chunk = [0u8; 4096];
                let n = s.read(&mut chunk).unwrap();
                assert!(n > 0, "RTSP connection closed");
                buf.extend_from_slice(&chunk[..n]);
            }
        };
        let (_, sdp) = request(&mut s, &mut buf, format!("DESCRIBE {base}"), "Accept: application/sdp\r\n");
        let mut medias: Vec<(String, String)> = Vec::new();
        for l in sdp.lines() {
            if let Some(m) = l.strip_prefix("m=") {
                medias.push((m.split(' ').next().unwrap_or("").to_string(), String::new()));
            } else if let (Some(c), Some(last)) = (l.strip_prefix("a=control:"), medias.last_mut()) {
                last.1 = c.trim().to_string();
            }
        }
        let mut session = String::new();
        for (i, (_, control)) in medias.iter().enumerate() {
            let url = if control.starts_with("rtsp://") {
                control.clone()
            } else {
                format!("{base}/{control}")
            };
            let extra = format!(
                "Transport: RTP/AVP/TCP;unicast;interleaved={}-{}\r\n{}",
                2 * i,
                2 * i + 1,
                if session.is_empty() { String::new() } else { format!("Session: {session}\r\n") }
            );
            let (head, _) = request(&mut s, &mut buf, format!("SETUP {url}"), &extra);
            if let Some(v) = head.lines().find_map(|l| l.strip_prefix("Session:")) {
                session = v.trim().split(';').next().unwrap().to_string();
            }
        }
        let (play, _) = request(&mut s, &mut buf, format!("PLAY {base}"), &format!("Session: {session}\r\nRange: npt=0.000-\r\n"));
        let mut tracks: Vec<(String, Vec<(u32, bool, Vec<u8>)>)> =
            medias.iter().map(|(m, _)| (m.clone(), Vec::new())).collect();
        let start = Instant::now();
        while start.elapsed().as_secs_f64() < secs {
            while buf.len() >= 4 && buf[0] == b'$' {
                let ch = buf[1] as usize;
                let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
                if buf.len() < 4 + len {
                    break;
                }
                let pkt = buf[4..4 + len].to_vec();
                buf.drain(..4 + len);
                if ch % 2 == 0 && ch / 2 < tracks.len() && pkt.len() >= 12 {
                    let cc = (pkt[0] & 0x0F) as usize;
                    let marker = pkt[1] & 0x80 != 0;
                    let ts = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
                    tracks[ch / 2].1.push((ts, marker, pkt[12 + 4 * cc..].to_vec()));
                }
            }
            let mut chunk = [0u8; 65536];
            match s.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
        (sdp, play, tracks)
    }

    /// Frames with metadata go in; an SRT reader and an ATAK-like RTSP
    /// reader come out. Every KLV unit is a whole, valid ST 0601 packet in
    /// one RTP packet, at a video timestamp; the SRT readback has each
    /// access unit with the KLV of the same frame at the same PTS (picture
    /// gray level and KLV heading agree); jmisb input is written.
    #[test]
    #[ignore]
    fn klv_frames_pair_through_own_mediamtx() {
        let rig = Rig::new("klvpair");
        let enc = start_encoder(&rig.sh);
        let mut id = 0;
        let mut sent = Vec::new();
        let up = Instant::now();
        while field(&rig.sh.render(), "state") != "running" && up.elapsed() < Duration::from_secs(15) {
            feed(&rig.sh, W, H, 0.5, &mut id, &mut sent);
        }
        let back_ts = rig.dir.join("srt-readback.ts");
        let mut srt_reader = rig.srt_reader(&back_ts);
        let rtsp = {
            let (port, path) = (rig.rtsp, rig.path.clone());
            std::thread::spawn(move || rtsp_rtp(port, &path, 8.0))
        };
        feed(&rig.sh, W, H, 10.0, &mut id, &mut sent);
        let st = rig.sh.render();
        let (sdp, play, tracks) = rtsp.join().unwrap();
        let _ = srt_reader.kill();
        let _ = srt_reader.wait();
        stop(&rig.sh, enc);
        println!("KLV status: {st}");
        assert_eq!(field(&st, "klv"), "srt", "{st}");
        assert_eq!(field(&st, "out"), "1024x576", "{st}");
        assert_eq!(field(&st, "ffmpeg_starts"), "1", "{st}");

        // ATAK's side: RTSP.
        let media: Vec<&str> = sdp.lines().filter(|l| l.starts_with("m=") || l.starts_with("a=rtpmap")).collect();
        println!("RTSP SDP media: {media:?}");
        println!("RTSP PLAY: {}", play.replace("\r\n", " | "));
        assert!(sdp.to_ascii_lowercase().contains("smpte336m/90000"), "{sdp}");
        let video = &tracks.iter().find(|t| t.0 == "video").expect("video track").1;
        let klv = &tracks.iter().find(|t| t.0 == "application").expect("KLV track").1;
        let video_ts: std::collections::BTreeSet<u32> = video.iter().map(|p| p.0).collect();
        let whole = klv.iter().filter(|p| tags(&p.2).is_some()).count();
        println!(
            "RTSP: {} video RTP packets in {} access units, {} KLV RTP packets, {} of them a whole ST 0601 packet with a valid checksum, markers set {}",
            video.len(),
            video_ts.len(),
            klv.len(),
            whole,
            klv.iter().filter(|p| p.1).count()
        );
        assert!(klv.len() >= 80, "KLV packets {}", klv.len());
        assert_eq!(whole, klv.len(), "a KLV unit was split or damaged");
        // Same clock: the KLV timestamps are video timestamps, up to the
        // per-track random offset.
        let mut offsets: HashMap<u32, usize> = HashMap::new();
        for k in klv {
            for v in &video_ts {
                *offsets.entry(k.0.wrapping_sub(*v)).or_default() += 1;
            }
        }
        let (offset, _) = offsets.into_iter().max_by_key(|(_, n)| *n).unwrap();
        let aligned = klv.iter().filter(|k| video_ts.contains(&k.0.wrapping_sub(offset))).count();
        println!("RTSP: {aligned} of {} KLV units at a video access unit timestamp (track offset {offset})", klv.len());
        assert!(aligned * 100 >= klv.len() * 95, "{aligned} of {}", klv.len());

        // Pairing: SRT readback, PTS by PTS, picture against KLV.
        let ts = std::fs::read(&back_ts).expect("SRT readback");
        let d = demux(&ts);
        let decoded = Command::new(ffmpeg_program())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&back_ts)
            .args(["-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"])
            .output()
            .unwrap()
            .stdout;
        let frames: Vec<f64> = decoded
            .chunks_exact((W * H) as usize)
            .map(|f| f.iter().map(|&b| b as f64).sum::<f64>() / f.len() as f64)
            .collect();
        println!(
            "SRT readback: stream_type {:?} KLVA {}, {} video PTS, {} decoded pictures, {} KLV units",
            d.klv_stream_type,
            d.klva_descriptor,
            d.video_pts.len(),
            frames.len(),
            d.klv.len()
        );
        assert_eq!(d.klv_stream_type, Some(0x15));
        assert!(d.klva_descriptor);
        assert_eq!(frames.len(), d.video_pts.len(), "decoded pictures vs access units");
        // A new reader gets video from the next IDR and KLV at once: extra
        // units only before the first picture, none missing after it.
        let first = *d.video_pts.iter().min().unwrap();
        let last = *d.video_pts.iter().max().unwrap();
        let early = d.klv.iter().filter(|(p, _)| *p < first).count();
        let inside = d.klv.iter().filter(|(p, _)| (first..=last).contains(p)).count();
        println!("SRT readback: {early} KLV units before the first picture, {inside} within the pictures");
        assert_eq!(inside, d.video_pts.len());
        let by_pts: HashMap<u64, &Vec<u8>> = d.klv.iter().map(|(p, u)| (*p, u)).collect();
        let (mut matched, mut agree, mut worst) = (0, 0, 0.0f64);
        for (pts, gray) in d.video_pts.iter().zip(&frames) {
            let Some(t) = by_pts.get(pts).and_then(|u| tags(u)) else { continue };
            matched += 1;
            let class = ((gray - 40.0) / 25.0).round() as u32 % 8;
            worst = worst.max((gray - (40.0 + 25.0 * class as f64)).abs());
            agree += (class == heading_class(&t)) as usize;
        }
        println!(
            "SRT readback: {matched} of {} pictures have a KLV unit at their PTS; picture and KLV agree on {agree} of them (largest gray error {worst:.2})",
            frames.len()
        );
        assert!(matched * 100 >= frames.len() * 95, "{matched} of {}", frames.len());
        assert_eq!(agree, matched);

        // jmisb input: the units read back and the values sent.
        let mut bin = Vec::new();
        for (_, u) in &d.klv {
            bin.extend_from_slice(u);
        }
        std::fs::write(rig.dir.join("back-klv.bin"), bin).unwrap();
        let aspect = W as f64 / H as f64;
        let map = crate::klv::frame::tests::altis();
        let mut csv = String::from(CSV_HEADER);
        csv.push('\n');
        for (n, m) in sent.iter().enumerate() {
            csv.push_str(&csv_line(n as u64, 0, m.utc_us, &m.to_uas(&map, &labels(), aspect)));
            csv.push('\n');
        }
        std::fs::write(rig.dir.join("expected.csv"), csv).unwrap();
        println!("files in {}", rig.dir.display());
    }

    /// `source_size_change_keeps_the_same_reader` on the KLV path: one RTSP
    /// reader through 512, 2048 and 1024 sources, one ffmpeg, KLV all along.
    #[test]
    #[ignore]
    fn source_size_change_keeps_the_same_reader_with_klv() {
        let rig = Rig::new("klvsizes");
        let enc = start_encoder(&rig.sh);
        let (mut id, mut sent) = (0, Vec::new());
        let up = Instant::now();
        while field(&rig.sh.render(), "state") != "running" && up.elapsed() < Duration::from_secs(15) {
            feed(&rig.sh, 512, 512, 0.5, &mut id, &mut sent);
        }
        let reader = {
            let url = rig.url();
            std::thread::spawn(move || read_for(&url, 12))
        };
        feed(&rig.sh, 512, 512, 3.0, &mut id, &mut sent);
        let small = rig.sh.render();
        feed(&rig.sh, 2048, 2048, 3.0, &mut id, &mut sent);
        let large = rig.sh.render();
        let t = Instant::now();
        while !reader.is_finished() && t.elapsed() < Duration::from_secs(30) {
            feed(&rig.sh, 1024, 1024, 0.5, &mut id, &mut sent);
        }
        let (frames, wall, clean) = reader.join().unwrap();
        let end = rig.sh.render();
        stop(&rig.sh, enc);
        println!("KLV SIZES small: {small}");
        println!("KLV SIZES large: {large}");
        println!("KLV SIZES end: {end}");
        println!("KLV SIZES reader frames={frames} wall_s={wall:.1} clean={clean}");
        for st in [&small, &large, &end] {
            assert_eq!(field(st, "out"), "1024x576", "{st}");
            assert_eq!(field(st, "klv"), "srt", "{st}");
        }
        assert_eq!(field(&end, "ffmpeg_starts"), "1", "{end}");
        let klv_sent: u64 = field(&end, "klv_sent").parse().unwrap();
        let delivered: u64 = field(&end, "delivered").parse().unwrap();
        assert!(klv_sent >= delivered && delivered > 150, "{end}");
        assert!(clean && wall >= 11.0, "reader ended early: {wall:.1} s clean={clean}");
        assert!(frames >= 140, "frames {frames}");
    }

    /// `paused_ticks_keep_the_same_reader` on the KLV path. During the
    /// pause the re-sent frame keeps the KLV of the frame it shows: its
    /// time does not advance.
    #[test]
    #[ignore]
    fn paused_ticks_keep_the_same_reader_with_klv() {
        let rig = Rig::new("klvpause");
        let enc = start_encoder(&rig.sh);
        let (mut id, mut sent) = (0, Vec::new());
        let up = Instant::now();
        while field(&rig.sh.render(), "state") != "running" && up.elapsed() < Duration::from_secs(15) {
            feed(&rig.sh, 1024, 1024, 0.5, &mut id, &mut sent);
        }
        let back_ts = rig.dir.join("pause-readback.ts");
        let mut srt_reader = rig.srt_reader(&back_ts);
        let reader = {
            let url = rig.url();
            std::thread::spawn(move || read_for(&url, 14))
        };
        feed(&rig.sh, 1024, 1024, 3.0, &mut id, &mut sent);
        let before = rig.sh.render();
        let last_before_pause = sent.last().unwrap().utc_us;
        std::thread::sleep(Duration::from_secs(4));
        let paused = rig.sh.render();
        std::thread::sleep(Duration::from_secs(3));
        let paused_late = rig.sh.render();
        let t = Instant::now();
        while !reader.is_finished() && t.elapsed() < Duration::from_secs(30) {
            feed(&rig.sh, 1024, 1024, 0.5, &mut id, &mut sent);
        }
        let (frames, wall, clean) = reader.join().unwrap();
        let _ = srt_reader.kill();
        let _ = srt_reader.wait();
        let end = rig.sh.render();
        let took = stop(&rig.sh, enc);
        println!("KLV PAUSE before: {before}");
        println!("KLV PAUSE paused 4 s: {paused}");
        println!("KLV PAUSE paused 7 s: {paused_late}");
        println!("KLV PAUSE end: {end}");
        println!("KLV PAUSE reader frames={frames} wall_s={wall:.1} clean={clean} stop_ms={}", took.as_millis());
        assert_eq!(field(&paused, "state"), "paused_no_ticks", "{paused}");
        assert_eq!(field(&paused_late, "state"), "paused_no_ticks", "{paused_late}");
        assert_eq!(field(&paused_late, "ffmpeg"), "running", "{paused_late}");
        let ka0: u64 = field(&before, "keepalive").parse().unwrap();
        let ka1: u64 = field(&paused_late, "keepalive").parse().unwrap();
        assert!(ka1 >= ka0 + 12, "keepalive {ka0}->{ka1}");
        assert_eq!(field(&end, "ffmpeg_starts"), "1", "{end}");
        assert_eq!(field(&end, "state"), "running", "{end}");
        assert_eq!(field(&end, "klv"), "srt", "{end}");
        assert!(clean && wall >= 13.0, "reader ended early: {wall:.1} s clean={clean}");
        assert!(took < Duration::from_secs(3));

        // KLV during the pause: the frame shown, with its own time.
        let d = demux(&std::fs::read(&back_ts).expect("SRT readback"));
        let units: Vec<(u64, u64)> = d
            .klv
            .iter()
            .filter_map(|(pts, u)| tags(u).map(|t| (*pts, timestamp(&t))))
            .collect();
        let held: Vec<&(u64, u64)> = units.iter().filter(|u| u.1 == last_before_pause).collect();
        let spread_s = held.last().map_or(0.0, |l| (l.0 - held[0].0) as f64 / 90_000.0);
        println!(
            "KLV PAUSE readback: {} KLV units, {} of them carry the last frame's time {} over {spread_s:.1} s of PTS",
            units.len(),
            held.len(),
            last_before_pause
        );
        assert!(held.len() >= 12, "held {}", held.len());
        assert!(spread_s >= 5.0, "spread {spread_s}");
        assert!(units.windows(2).all(|w| w[1].0 > w[0].0), "PTS not increasing");
        assert!(units.iter().all(|u| u.1 <= utc_now_us()));
    }

    /// A second publisher on the rig's server, at `path`.
    fn session_on(rig: &Rig, path: &str, mirror: bool) -> Arc<Shared> {
        let mut sh = Shared::new(
            path.into(),
            15,
            Mode::Publish,
            format!("rtsp://127.0.0.1:{}/{path}", rig.rtsp),
        );
        sh.out_size = Some((W, H));
        sh.stall_ms.store(1000, Ordering::Relaxed);
        sh.mirror = mirror;
        sh.klv = Some(KlvConfig {
            srt_port: rig.srt,
            map: crate::klv::frame::tests::altis(),
            labels: labels(),
        });
        Arc::new(sh)
    }

    /// Waits until the server answers DESCRIBE for `path` with 200: the
    /// session reports running when ffmpeg is up, a moment before the
    /// server has the path.
    fn wait_path(port: u16, path: &str, limit: Duration) {
        let up = Instant::now();
        loop {
            let ok = TcpStream::connect(("127.0.0.1", port)).ok().and_then(|mut s| {
                s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
                s.write_all(format!("DESCRIBE rtsp://127.0.0.1:{port}/{path} RTSP/1.0\r\nCSeq: 1\r\n\r\n").as_bytes())
                    .ok()?;
                let mut head = [0u8; 64];
                let n = s.read(&mut head).ok()?;
                Some(String::from_utf8_lossy(&head[..n]).starts_with("RTSP/1.0 200"))
            });
            if ok == Some(true) {
                return;
            }
            assert!(up.elapsed() < limit, "path {path} not published");
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Metadata whose heading tells the camera: class 1 driver, 5 turret.
    fn camera_meta(class: u32) -> Arc<FrameMeta> {
        let mut m = crate::klv::frame::tests::sample();
        let h = (class as f64 * 45.0).to_radians();
        m.platform_dir = [h.sin(), h.cos(), 0.0];
        m.utc_us = utc_now_us();
        Arc::new(m)
    }

    /// A reader that decodes `secs` of the stream and records, per frame,
    /// its mean gray level and when it arrived. It never reconnects: a
    /// dropped session ends it early. The handle gives whether it ended
    /// cleanly.
    #[allow(clippy::type_complexity)]
    fn gray_reader(url: String, secs: u32) -> (Arc<Mutex<Vec<(Instant, f64)>>>, std::thread::JoinHandle<bool>) {
        let grays: Arc<Mutex<Vec<(Instant, f64)>>> = Arc::default();
        let out = Arc::clone(&grays);
        let handle = std::thread::spawn(move || {
            let mut child = Command::new(ffmpeg_program())
                .args(["-hide_banner", "-loglevel", "error", "-rtsp_transport", "tcp", "-i", &url])
                .args(["-t", &secs.to_string(), "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("ffmpeg reader");
            let mut stdout = child.stdout.take().unwrap();
            let frame = (W * H) as usize;
            let mut buf = vec![0u8; frame];
            // Ends at the end of the stream; a whole stream ends between frames.
            let whole = loop {
                match stdout.read_exact(&mut buf) {
                    Ok(()) => {
                        let mean = buf.iter().map(|&b| b as f64).sum::<f64>() / frame as f64;
                        lock(&out).push((Instant::now(), mean));
                    }
                    Err(e) => break e.kind() == std::io::ErrorKind::UnexpectedEof,
                }
            };
            child.wait().map(|s| s.success()).unwrap_or(false) && whole
        });
        (grays, handle)
    }

    /// The mod's layout for a UAV with a turret: a driver and a turret
    /// session, each on its own path, and the old path as a mirror that
    /// follows the player's seat. One reader on each path; halfway through,
    /// the mirror switches from the driver to the turret.
    /// - The driver and turret readers see only their own camera, picture
    ///   and KLV, and are not disturbed by the switch.
    /// - The mirror's reader stays connected and changes from the driver's
    ///   picture and KLV to the turret's.
    /// - Every path keeps one ffmpeg; each KLV unit is valid and its camera
    ///   matches the picture of its path at that time.
    #[test]
    #[ignore]
    fn mirror_switch_keeps_every_reader() {
        let rig = Rig::new("camdrv");
        let drv = Arc::clone(&rig.sh);
        let tur = session_on(&rig, "camtur", false);
        let base = session_on(&rig, "cambase", true);
        let encoders: Vec<_> = [&drv, &tur, &base].iter().map(|s| start_encoder(s)).collect();
        lock(&drv.mirrors).push(Arc::clone(&base));

        // The game: both cameras at 15 fps, the mirror ticked every frame.
        let feeding = Arc::new(AtomicBool::new(true));
        let feeder = {
            let (drv, tur, base, feeding) = (Arc::clone(&drv), Arc::clone(&tur), Arc::clone(&base), Arc::clone(&feeding));
            std::thread::spawn(move || {
                let mut id = 0u32;
                let pics: Vec<Vec<u8>> = [60u8, 200u8].iter().map(|&g| [g, g, g, 255].repeat((W * H) as usize)).collect();
                while feeding.load(Ordering::Relaxed) {
                    id += 1;
                    for (sh, pic, class) in [(&drv, &pics[0], 1u32), (&tur, &pics[1], 5u32)] {
                        lock(&sh.status).last_tick = Some(Instant::now());
                        sh.mailbox.put(Frame {
                            width: W,
                            height: H,
                            layout: Layout::Bgra,
                            frame_id: id,
                            data: pic.clone(),
                            meta: Some(camera_meta(class)),
                        });
                    }
                    lock(&base.status).last_tick = Some(Instant::now());
                    std::thread::sleep(Duration::from_millis(66));
                }
            })
        };
        let up = Instant::now();
        while [&drv, &tur, &base].iter().any(|s| field(&s.render(), "state") != "running") {
            assert!(up.elapsed() < Duration::from_secs(20), "not running: {} | {} | {}", drv.render(), tur.render(), base.render());
            std::thread::sleep(Duration::from_millis(200));
        }
        for path in ["camdrv", "camtur", "cambase"] {
            wait_path(rig.rtsp, path, Duration::from_secs(20));
        }

        let opened = Instant::now();
        let reader = |path: &str| gray_reader(format!("rtsp://127.0.0.1:{}/{path}", rig.rtsp), 12);
        let ((s_drv, r_drv), (s_tur, r_tur), (s_base, r_base)) = (reader("camdrv"), reader("camtur"), reader("cambase"));
        // Every reader is receiving before the switch.
        while [&s_drv, &s_tur, &s_base].iter().any(|s| lock(s).len() < 45) {
            assert!(
                opened.elapsed() < Duration::from_secs(30),
                "readers did not start: {} {} {} frames\n{}\n{}\n{}",
                lock(&s_drv).len(),
                lock(&s_tur).len(),
                lock(&s_base).len(),
                drv.render(),
                tur.render(),
                base.render()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let first_frame = |s: &Arc<Mutex<Vec<(Instant, f64)>>>| lock(s)[0].0.duration_since(opened).as_secs_f64();
        eprintln!(
            "first frames after {:.1} / {:.1} / {:.1} s",
            first_frame(&s_drv),
            first_frame(&s_tur),
            first_frame(&s_base)
        );
        let klv_base = {
            let port = rig.rtsp;
            std::thread::spawn(move || rtsp_rtp(port, "cambase", 8.0))
        };
        std::thread::sleep(Duration::from_secs(2));
        // The player changes seat: what the mod's follow command does.
        lock(&drv.mirrors).retain(|m| !Arc::ptr_eq(m, &base));
        lock(&tur.mirrors).push(Arc::clone(&base));
        let switched_at = Instant::now();
        let ok_drv = r_drv.join().unwrap();
        let ok_tur = r_tur.join().unwrap();
        let ok_base = r_base.join().unwrap();
        let (sdp, _, tracks) = klv_base.join().unwrap();
        let grays = |s: &Arc<Mutex<Vec<(Instant, f64)>>>| lock(s).iter().map(|(_, g)| *g).collect::<Vec<f64>>();
        let (g_drv, g_tur, g_base) = (grays(&s_drv), grays(&s_tur), grays(&s_base));
        let base_after_switch = lock(&s_base).iter().filter(|(t, _)| *t > switched_at).count();
        eprintln!("mirror reader: {base_after_switch} frames after the switch");
        feeding.store(false, Ordering::Relaxed);
        feeder.join().unwrap();
        let finals: Vec<String> = [&drv, &tur, &base].iter().map(|s| s.render()).collect();
        for (s, enc) in [&drv, &tur, &base].iter().zip(encoders) {
            stop(s, enc);
        }

        eprintln!(
            "frames drv={} tur={} base={}; switch {:.1} s before the end; base grays first {:.1} last {:.1}",
            g_drv.len(),
            g_tur.len(),
            g_base.len(),
            switched_at.elapsed().as_secs_f64(),
            g_base.first().copied().unwrap_or(-1.0),
            g_base.last().copied().unwrap_or(-1.0)
        );
        for f in &finals {
            eprintln!("final: {f}");
        }
        for (name, g, ok) in [("drv", &g_drv, ok_drv), ("tur", &g_tur, ok_tur), ("base", &g_base, ok_base)] {
            assert!(ok, "{name} reader did not end cleanly");
            assert!(g.len() >= 140, "{name} reader got {} frames in 12 s", g.len());
        }
        assert!(g_drv.iter().all(|g| (g - 60.0).abs() < 6.0), "driver path showed another camera");
        assert!(g_tur.iter().all(|g| (g - 200.0).abs() < 6.0), "turret path showed another camera");
        let first = g_base.iter().position(|g| (g - 200.0).abs() < 6.0).expect("mirror never switched");
        assert!(first > 30, "mirror switched too early, at frame {first}");
        assert!(g_base[..first].iter().all(|g| (g - 60.0).abs() < 6.0), "mirror mixed pictures before the switch");
        // A frame or two of decoder blend at the cut is allowed.
        let after = &g_base[first..];
        let off = after.iter().filter(|g| (*g - 200.0).abs() >= 6.0).count();
        assert!(off <= 2, "{off} mixed frames after the switch");
        for f in &finals {
            assert_eq!(field(f, "ffmpeg_starts"), "1", "{f}");
            assert_eq!(field(f, "klv"), "srt", "{f}");
        }

        // KLV on the mirror's RTSP path: valid units, driver then turret.
        assert!(sdp.to_ascii_uppercase().contains("SMPTE336M"), "{sdp}");
        let klv: Vec<u32> = tracks
            .iter()
            .filter(|(m, _)| m == "application")
            .flat_map(|(_, pkts)| pkts.iter())
            .map(|(_, _, p)| heading_class(&tags(p).expect("valid ST 0601 unit")))
            .collect();
        // 8 s of capture at 15 fps is at most 120 units.
        assert!(klv.len() >= 90, "{} KLV units in 8 s", klv.len());
        let cut = klv.iter().position(|c| *c == 5).expect("no turret KLV after the switch");
        assert!(klv[..cut].iter().all(|c| *c == 1), "turret KLV before the switch");
        assert!(klv[cut..].iter().all(|c| *c == 5), "driver KLV after the switch: {:?}", &klv[cut..]);
        eprintln!("mirror KLV: {} driver units, then {} turret units", cut, klv.len() - cut);
    }
}
