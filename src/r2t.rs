//! On-demand diagnostic readback of engine render-to-texture (R2T) surfaces.
//!
//! Written against the engine enumeration fixed in Arma 3 2.22.154258
//! (PROFILING branch), where `RVExtensionGGetR2TTexture` returns the live
//! texture. Nothing here runs unless `uas:r2t_list` or `uas:r2t_read` is called.
//! Each call takes the engine graphics lock once, enumerates, and (for a read)
//! copies to a staging texture and maps it with a blocking `D3D11_MAP_READ`
//! before releasing the lock.

use std::time::Instant;

/// Engine sentinel for "never rendered".
pub(crate) const FRAME_NEVER: u32 = u32::MAX;
/// Largest edge accepted for a readback.
pub(crate) const MAX_EDGE: u32 = 8192;
/// Most same-name matches read in one call.
const MAX_MATCHES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    Rgba,
    Bgra,
}

/// Byte layout and the typed format used to resolve MSAA, for supported DXGI formats.
pub(crate) fn classify_format(format: i32) -> Option<(Layout, i32)> {
    match format {
        // R8G8B8A8_TYPELESS resolves as R8G8B8A8_UNORM.
        27 => Some((Layout::Rgba, 28)),
        28 | 29 => Some((Layout::Rgba, format)),
        // B8G8R8A8_TYPELESS / B8G8R8X8_TYPELESS resolve as their UNORM forms.
        90 => Some((Layout::Bgra, 87)),
        92 => Some((Layout::Bgra, 88)),
        87 | 88 | 91 | 93 => Some((Layout::Bgra, format)),
        _ => None,
    }
}

pub(crate) fn format_name(format: i32) -> &'static str {
    match format {
        27 => "R8G8B8A8_TYPELESS",
        28 => "R8G8B8A8_UNORM",
        29 => "R8G8B8A8_UNORM_SRGB",
        87 => "B8G8R8A8_UNORM",
        88 => "B8G8R8X8_UNORM",
        90 => "B8G8R8A8_TYPELESS",
        91 => "B8G8R8A8_UNORM_SRGB",
        92 => "B8G8R8X8_TYPELESS",
        93 => "B8G8R8X8_UNORM_SRGB",
        _ => "UNKNOWN",
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(crate) fn frame_text(frame: u32) -> String {
    if frame == FRAME_NEVER {
        "never".into()
    } else {
        frame.to_string()
    }
}

#[derive(Debug, Default, PartialEq)]
struct Stats {
    /// Mean Rec.601 luma of RGB, 0..255.
    mean: f64,
    max: u8,
    nonblack: u64,
    total: u64,
}

/// Brightness statistics over BGRA pixels.
fn stats(bgra: &[u8]) -> Stats {
    let mut sum = 0u64;
    let mut max = 0u8;
    let mut nonblack = 0u64;
    let mut total = 0u64;
    for p in bgra.chunks_exact(4) {
        let (b, g, r) = (p[0] as u64, p[1] as u64, p[2] as u64);
        // Integer Rec.601 weights scaled by 1000.
        let luma = 299 * r + 587 * g + 114 * b;
        sum += luma;
        max = max.max(p[0]).max(p[1]).max(p[2]);
        if r | g | b != 0 {
            nonblack += 1;
        }
        total += 1;
    }
    Stats {
        mean: if total == 0 {
            0.0
        } else {
            sum as f64 / 1000.0 / total as f64
        },
        max,
        nonblack,
        total,
    }
}

/// 32-bit top-down BMP from BGRA pixels.
fn encode_bmp(width: u32, height: u32, bgra: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(54 + bgra.len());
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54u32 + bgra.len() as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(-(height as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    out.extend_from_slice(bgra);
    out
}

/// Prefer the most recently rendered match; the sentinel counts as oldest.
pub(crate) fn best_match<T>(items: &[(u32, T)]) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .max_by_key(|(i, (frame, _))| {
            let rank = if *frame == FRAME_NEVER {
                0
            } else {
                *frame as u64 + 1
            };
            // Earlier index wins ties.
            (rank, std::cmp::Reverse(*i))
        })
        .map(|(i, _)| i)
}

/// Where `uas:r2t_read` writes: always inside `%TEMP%\armatak-r2t-v2`. An
/// empty path gives `<name>.bmp`; any other path must be relative, made of
/// plain names (no `..`, root or drive), and end in `.bmp`.
fn output_path(name: &str, path: &str) -> Result<std::path::PathBuf, String> {
    use std::path::{Component, Path};
    let dir = std::env::temp_dir().join("armatak-r2t-v2");
    if path.is_empty() {
        return Ok(dir.join(format!("{name}.bmp")));
    }
    let path = Path::new(path);
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err("ERR_PATH_OUTSIDE_TEMP".into());
    }
    let is_bmp = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bmp"));
    if !is_bmp {
        return Err("ERR_PATH_MUST_END_IN_BMP".into());
    }
    Ok(dir.join(path))
}

/// One texture read inside the lock.
pub(crate) struct Readback {
    width: u32,
    height: u32,
    format: i32,
    samples: u32,
    gpu_ms: f64,
    bgra: Vec<u8>,
}

#[cfg(windows)]
pub(crate) mod d3d {
    use super::{classify_format, Layout, Readback, MAX_EDGE, MAX_MATCHES};
    use std::ffi::{c_char, c_void, CStr};
    use std::sync::Mutex;
    use std::time::Instant;
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};

    pub(crate) type OnResult = unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        u32,
        u32,
        u32,
        *const c_char,
    );
    pub(crate) type GetR2T = unsafe extern "system" fn(*const c_char, OnResult);
    pub(crate) type GLock = unsafe extern "system" fn() -> *mut c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    /// Serializes commands so the callback statics have one owner at a time.
    static CALL: Mutex<()> = Mutex::new(());
    static LISTED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    type ReadEntry = (u32, Result<Readback, String>);
    static READS: Mutex<Vec<ReadEntry>> = Mutex::new(Vec::new());
    static SEEN: Mutex<usize> = Mutex::new(0);

    /// Engine graphics lock; vtable slot 0 releases it.
    pub(crate) struct Guard(pub(crate) *mut c_void);
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                let vtable = *(self.0 as *const *const *const c_void);
                let release: unsafe extern "system" fn(*mut c_void) = std::mem::transmute(*vtable);
                release(self.0);
            }
        }
    }

    pub(crate) struct Api {
        pub(crate) get: GetR2T,
        pub(crate) lock: GLock,
    }

    pub(crate) unsafe fn api() -> Result<Api, String> {
        let module = GetModuleHandleA(std::ptr::null());
        let get = GetProcAddress(module, c"RVExtensionGGetR2TTexture".as_ptr());
        let lock = GetProcAddress(module, c"RVExtensionGLock".as_ptr());
        if get.is_null() || lock.is_null() {
            return Err("ERR_R2T_API_UNAVAILABLE".into());
        }
        Ok(Api {
            get: std::mem::transmute::<*mut c_void, GetR2T>(get),
            lock: std::mem::transmute::<*mut c_void, GLock>(lock),
        })
    }

    /// Runs one enumeration under the graphics lock.
    unsafe fn enumerate(name: Option<&CStr>, cb: OnResult) -> Result<(), String> {
        let api = api()?;
        let raw = (api.lock)();
        if raw.is_null() {
            return Err("ERR_GRAPHICS_LOCK_FAILED".into());
        }
        let _guard = Guard(raw);
        (api.get)(name.map_or(std::ptr::null(), CStr::as_ptr), cb);
        Ok(())
    }

    unsafe fn describe(raw: *mut c_void) -> Option<D3D11_TEXTURE2D_DESC> {
        let texture = ID3D11Texture2D::from_raw_borrowed(&raw)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        Some(desc)
    }

    unsafe extern "system" fn on_list(
        texture: *mut c_void,
        _srv: *mut c_void,
        _rtv: *mut c_void,
        width: u32,
        height: u32,
        frame: u32,
        name: *const c_char,
    ) {
        let _ = std::panic::catch_unwind(|| {
            let name = if name.is_null() {
                "<null>".into()
            } else {
                CStr::from_ptr(name).to_string_lossy().into_owned()
            };
            let detail = match describe(texture) {
                Some(d) => format!(
                    " fmt={}({}) samples={} mips={}",
                    d.Format.0,
                    super::format_name(d.Format.0),
                    d.SampleDesc.Count,
                    d.MipLevels
                ),
                None => " tex=null".into(),
            };
            if let Ok(mut listed) = LISTED.lock() {
                if listed.len() < 100 {
                    listed.push(format!(
                        "{name} {width}x{height} frame={}{detail} ptr={texture:p}",
                        super::frame_text(frame)
                    ));
                }
            }
        });
    }

    unsafe extern "system" fn on_read(
        texture: *mut c_void,
        _srv: *mut c_void,
        _rtv: *mut c_void,
        _width: u32,
        _height: u32,
        frame: u32,
        _name: *const c_char,
    ) {
        let _ = std::panic::catch_unwind(|| {
            let Ok(mut seen) = SEEN.lock() else { return };
            *seen += 1;
            if *seen > MAX_MATCHES {
                return;
            }
            drop(seen);
            let result = read(texture);
            if let Ok(mut reads) = READS.lock() {
                reads.push((frame, result));
            }
        });
    }

    /// GetDesc, optional MSAA resolve, staging copy and blocking map.
    unsafe fn read(raw: *mut c_void) -> Result<Readback, String> {
        let start = Instant::now();
        let texture = ID3D11Texture2D::from_raw_borrowed(&raw).ok_or("ERR_NULL_TEXTURE")?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let format = desc.Format.0;
        let samples = desc.SampleDesc.Count;
        let (layout, typed) = classify_format(format)
            .ok_or_else(|| format!("ERR_UNSUPPORTED_FORMAT fmt={format}"))?;
        if desc.Width == 0 || desc.Height == 0 || desc.Width > MAX_EDGE || desc.Height > MAX_EDGE {
            return Err(format!("ERR_BAD_SIZE {}x{}", desc.Width, desc.Height));
        }
        let device = texture
            .GetDevice()
            .map_err(|e| format!("ERR_GET_DEVICE {e}"))?;
        let context = device
            .GetImmediateContext()
            .map_err(|e| format!("ERR_GET_CONTEXT {e}"))?;

        // Resolve multisampled surfaces into a single-sample texture first.
        let mut source = texture.clone();
        if samples > 1 {
            let mut rdesc = desc;
            rdesc.MipLevels = 1;
            rdesc.ArraySize = 1;
            rdesc.SampleDesc = DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            };
            rdesc.Usage = D3D11_USAGE_DEFAULT;
            rdesc.BindFlags = 0;
            rdesc.CPUAccessFlags = 0;
            rdesc.MiscFlags = 0;
            let mut resolved = None;
            device
                .CreateTexture2D(&rdesc, None, Some(&mut resolved))
                .map_err(|e| format!("ERR_CREATE_RESOLVE {e}"))?;
            let resolved = resolved.ok_or("ERR_CREATE_RESOLVE_NULL")?;
            context.ResolveSubresource(&resolved, 0, &source, 0, DXGI_FORMAT(typed));
            source = resolved;
            desc = rdesc;
        }

        let mut sdesc = desc;
        sdesc.Usage = D3D11_USAGE_STAGING;
        sdesc.BindFlags = 0;
        sdesc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        sdesc.MiscFlags = 0;
        let mut staging = None;
        device
            .CreateTexture2D(&sdesc, None, Some(&mut staging))
            .map_err(|e| format!("ERR_CREATE_STAGING {e}"))?;
        let staging = staging.ok_or("ERR_CREATE_STAGING_NULL")?;
        context.CopyResource(&staging, &source);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("ERR_MAP {e}"))?;
        let row = desc.Width as usize * 4;
        let pitch = mapped.RowPitch as usize;
        if mapped.pData.is_null() || pitch < row {
            context.Unmap(&staging, 0);
            return Err(format!("ERR_BAD_MAPPING pitch={pitch}"));
        }
        let mut bgra = Vec::with_capacity(row * desc.Height as usize);
        for y in 0..desc.Height as usize {
            let line = (mapped.pData as *const u8).add(y * pitch);
            bgra.extend_from_slice(std::slice::from_raw_parts(line, row));
        }
        context.Unmap(&staging, 0);
        let gpu_ms = start.elapsed().as_secs_f64() * 1000.0;

        if layout == Layout::Rgba {
            for p in bgra.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
        }
        Ok(Readback {
            width: desc.Width,
            height: desc.Height,
            format,
            samples,
            gpu_ms,
            bgra,
        })
    }

    pub fn list() -> Result<Vec<String>, String> {
        let _call = CALL.lock().map_err(|_| "ERR_BUSY")?;
        LISTED.lock().map_err(|_| "ERR_STATE")?.clear();
        unsafe { enumerate(None, on_list)? };
        Ok(std::mem::take(
            &mut *LISTED.lock().map_err(|_| "ERR_STATE")?,
        ))
    }

    /// All matches read (at most `MAX_MATCHES`) and the total enumerated.
    pub fn read_named(name: &str) -> Result<(Vec<ReadEntry>, usize), String> {
        let _call = CALL.lock().map_err(|_| "ERR_BUSY")?;
        let cname = std::ffi::CString::new(name).map_err(|_| "ERR_INVALID_NAME")?;
        READS.lock().map_err(|_| "ERR_STATE")?.clear();
        *SEEN.lock().map_err(|_| "ERR_STATE")? = 0;
        unsafe { enumerate(Some(&cname), on_read)? };
        let reads = std::mem::take(&mut *READS.lock().map_err(|_| "ERR_STATE")?);
        let seen = *SEEN.lock().map_err(|_| "ERR_STATE")?;
        Ok((reads, seen))
    }
}

/// `uas:r2t_list`: every texture the engine enumerates.
pub fn r2t_list() -> String {
    let result = std::panic::catch_unwind(|| {
        #[cfg(windows)]
        {
            match d3d::list() {
                Ok(list) if list.is_empty() => "OK count=0".to_string(),
                Ok(list) => format!("OK count={} | {}", list.len(), list.join(" | ")),
                Err(e) => e,
            }
        }
        #[cfg(not(windows))]
        {
            "ERR_UNSUPPORTED_PLATFORM".to_string()
        }
    })
    .unwrap_or_else(|_| "ERR_PANIC".into());
    log::info!("uas:r2t_list -> {result}");
    truncate_reply(result)
}

/// Keeps a reply under the engine's output buffer; the log keeps the full text.
fn truncate_reply(mut reply: String) -> String {
    const LIMIT: usize = 8000;
    if reply.len() > LIMIT {
        let mut cut = LIMIT;
        while !reply.is_char_boundary(cut) {
            cut -= 1;
        }
        reply.truncate(cut);
        reply.push_str(" | TRUNCATED (full list in armatak.log)");
    }
    reply
}

/// `uas:r2t_read [name, path]`: read one texture and write a BMP inside
/// `%TEMP%\armatak-r2t-v2`: `<name>.bmp` for an empty path, else the
/// relative path given (see `output_path`).
pub fn r2t_read(name: String, path: String) -> String {
    let result = std::panic::catch_unwind(|| read_command(&name, &path))
        .unwrap_or_else(|_| "ERR_PANIC".into());
    log::info!("uas:r2t_read {name} -> {result}");
    result
}

fn read_command(name: &str, path: &str) -> String {
    if !valid_name(name) {
        return "ERR_INVALID_NAME".into();
    }
    let path = match output_path(name, path) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let start = Instant::now();
    #[cfg(windows)]
    let outcome = d3d::read_named(name);
    #[cfg(not(windows))]
    let outcome: Result<(Vec<(u32, Result<Readback, String>)>, usize), String> =
        Err("ERR_UNSUPPORTED_PLATFORM".into());
    let (reads, seen) = match outcome {
        Ok(v) => v,
        Err(e) => return e,
    };
    let lock_ms = start.elapsed().as_secs_f64() * 1000.0;
    if reads.is_empty() {
        return format!("ERR_TEXTURE_NOT_FOUND name={name}");
    }

    let candidates: Vec<String> = reads
        .iter()
        .map(|(frame, r)| match r {
            Ok(rb) => format!("{}:{:.2}", frame_text(*frame), stats(&rb.bgra).mean),
            Err(e) => format!("{}:{}", frame_text(*frame), e),
        })
        .collect();
    let ok: Vec<(u32, &Readback)> = reads
        .iter()
        .filter_map(|(f, r)| r.as_ref().ok().map(|rb| (*f, rb)))
        .collect();
    let Some(index) = best_match(&ok) else {
        // Every match failed; report the first error.
        let error = reads
            .iter()
            .find_map(|(_, r)| r.as_ref().err())
            .cloned()
            .unwrap_or_default();
        return format!("{error} name={name} matches={seen}");
    };
    let (frame, rb) = ok[index];
    let s = stats(&rb.bgra);

    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let written = std::fs::write(&path, encode_bmp(rb.width, rb.height, &rb.bgra));
    let total_ms = start.elapsed().as_secs_f64() * 1000.0;
    let file = match written {
        Ok(()) => path.display().to_string(),
        Err(e) => format!("WRITE_FAILED({e})"),
    };
    format!(
        "OK name={name} w={} h={} frame={} fmt={}({}) samples={} mean={:.2} max={} nonblack={}/{} gpu_ms={:.2} lock_ms={:.2} total_ms={:.2} matches={} candidates=[{}] file={}",
        rb.width,
        rb.height,
        frame_text(frame),
        rb.format,
        format_name(rb.format),
        rb.samples,
        s.mean,
        s.max,
        s.nonblack,
        s.total,
        rb.gpu_ms,
        lock_ms,
        total_ms,
        seen,
        candidates.join(","),
        file
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_supported_formats() {
        assert_eq!(classify_format(27), Some((Layout::Rgba, 28)));
        assert_eq!(classify_format(28), Some((Layout::Rgba, 28)));
        assert_eq!(classify_format(90), Some((Layout::Bgra, 87)));
        assert_eq!(classify_format(87), Some((Layout::Bgra, 87)));
        assert_eq!(classify_format(10), None);
        assert_eq!(classify_format(24), None);
    }

    #[test]
    fn brightness_of_known_pixels() {
        assert_eq!(stats(&[]).total, 0);
        let black = stats(&[0, 0, 0, 255, 0, 0, 0, 255]);
        assert_eq!((black.mean, black.nonblack, black.max), (0.0, 0, 0));
        let white = stats(&[255, 255, 255, 0]);
        assert!((white.mean - 255.0).abs() < 1e-9);
        // Pure red (BGRA) has Rec.601 luma 0.299 * 255.
        let red = stats(&[0, 0, 255, 255, 0, 0, 0, 255]);
        assert!((red.mean - 0.299 * 255.0 / 2.0).abs() < 1e-9);
        assert_eq!((red.nonblack, red.total, red.max), (1, 2, 255));
    }

    #[test]
    fn prefers_latest_rendered_match() {
        assert_eq!(best_match::<()>(&[]), None);
        assert_eq!(best_match(&[(FRAME_NEVER, ()), (5, ())]), Some(1));
        assert_eq!(best_match(&[(9, ()), (5, ())]), Some(0));
        assert_eq!(best_match(&[(FRAME_NEVER, ()), (FRAME_NEVER, ())]), Some(0));
        assert_eq!(best_match(&[(0, ()), (FRAME_NEVER, ())]), Some(0));
    }

    #[test]
    fn bmp_header_is_top_down_32bit() {
        let bmp = encode_bmp(2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()), 62);
        assert_eq!(i32::from_le_bytes(bmp[22..26].try_into().unwrap()), -1);
        assert_eq!(u16::from_le_bytes(bmp[28..30].try_into().unwrap()), 32);
        assert_eq!(&bmp[54..], &[1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn validates_names_and_paths() {
        assert!(valid_name("avterminalpip0"));
        assert!(!valid_name(""));
        assert!(!valid_name("a b"));
        assert!(!valid_name("..\\x"));
        assert!(output_path("x", "")
            .unwrap()
            .ends_with("armatak-r2t-v2/x.bmp"));
        assert!(output_path("x", "y.bmp").unwrap().ends_with("armatak-r2t-v2/y.bmp"));
        let dir = std::env::temp_dir().join("armatak-r2t-v2");
        assert_eq!(output_path("x", "sub/out.BMP").unwrap(), dir.join("sub").join("out.BMP"));
        assert_eq!(output_path("x", "out.txt").unwrap_err(), "ERR_PATH_MUST_END_IN_BMP");
        let mut outside = vec!["../out.bmp", "sub/../../out.bmp", "./out.bmp", "/t/out.bmp"];
        if cfg!(windows) {
            outside.extend(["C:/t/out.BMP", "C:out.bmp", r"\\host\share\out.bmp", r"..\out.bmp"]);
        }
        for path in outside {
            assert_eq!(output_path("x", path).unwrap_err(), "ERR_PATH_OUTSIDE_TEMP", "{path}");
        }
    }

    #[test]
    fn long_replies_are_truncated() {
        assert_eq!(truncate_reply("OK".into()), "OK");
        let long = truncate_reply("x".repeat(9000));
        assert!(long.len() < 8100 && long.ends_with("armatak.log)"));
    }

    #[test]
    fn invalid_input_is_rejected_before_engine_calls() {
        assert_eq!(read_command("bad name", ""), "ERR_INVALID_NAME");
        assert_eq!(read_command("ok", "x.png"), "ERR_PATH_MUST_END_IN_BMP");
        assert_eq!(read_command("ok", "../x.bmp"), "ERR_PATH_OUTSIDE_TEMP");
    }

    /// Off Windows, or without the game's R2T exports (tests), the commands
    /// answer an error and write nothing.
    #[test]
    fn commands_answer_without_the_engine() {
        let no_engine = if cfg!(windows) {
            "ERR_R2T_API_UNAVAILABLE"
        } else {
            "ERR_UNSUPPORTED_PLATFORM"
        };
        assert_eq!(r2t_list(), no_engine);
        assert_eq!(r2t_read("ok".into(), "probe-none.bmp".into()), no_engine);
        assert!(!output_path("ok", "probe-none.bmp").unwrap().exists());
    }
}
