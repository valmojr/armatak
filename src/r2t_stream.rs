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

/// Kills ffmpeg without taking locks; for DLL detach.
pub fn on_unload() {
    #[cfg(windows)]
    job::terminate_all();
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
