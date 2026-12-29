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
}
