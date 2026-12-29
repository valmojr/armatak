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
}
