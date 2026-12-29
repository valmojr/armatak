//! KLV transport experiment: a synthetic UAV video with consistent ST 0601
//! metadata, muxed as MPEG-TS with synchronous KLV and sent live.
//!
//! The picture is 1024x576 at 15 fps, a scrolling ground pattern with the
//! UTC clock and the frame counter drawn on it. The simulated aircraft
//! circles a target point at a fixed radius and height. Its camera stares
//! at the target, so the frame centre is the target. The geometry uses a
//! flat local tangent plane centred on the target, which is accurate to
//! centimetres over the orbit's extent.
//!
//! Frames go through an external ffmpeg (libx264, no B-frames, FLV on
//! stdout so every access unit arrives framed and with its frame index).
//! Each access unit is muxed with the ST 0601 packet of the instant the
//! frame was drawn, with the same PTS, and the TS is sent in datagrams of
//! six TS packets to every configured output at once.
//!
//! Run (see `docs/development/uas-observation.md`, KLV section):
//! `cargo test --lib klv::experiment::tests::klv_experiment -- --ignored --nocapture`
//! with `ARMATAK_KLV_*` variables set.

use super::flv::FlvReader;
use super::mpegts::{datagrams, TsFrame, TsMuxer};
use super::srt::SrtCaller;
use super::st0601::{self, LatLon, UasMetadata};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WIDTH: usize = 1024;
const HEIGHT: usize = 576;
const FPS: u64 = 15;

// ---------------------------------------------------------------------------
// Synthetic picture
// ---------------------------------------------------------------------------

fn glyph(c: char) -> [u8; 7] {
    match c {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        _ => [0; 7],
    }
}

fn draw_text(y_plane: &mut [u8], text: &str, x0: usize, y0: usize, scale: usize) {
    let w = text.chars().count() * 6 * scale + 2 * scale;
    let h = 9 * scale;
    for y in y0..(y0 + h).min(HEIGHT) {
        for x in x0..(x0 + w).min(WIDTH) {
            y_plane[y * WIDTH + x] = 16;
        }
    }
    for (i, c) in text.chars().enumerate() {
        let rows = glyph(c);
        for (r, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (0x10 >> col) != 0 {
                    let px = x0 + scale + (i * 6 + col) * scale;
                    let py = y0 + scale + r * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            if py + dy < HEIGHT && px + dx < WIDTH {
                                y_plane[(py + dy) * WIDTH + px + dx] = 235;
                            }
                        }
                    }
                }
            }
        }
    }
}

fn utc_clock(utc_us: u64) -> String {
    let secs = utc_us / 1_000_000;
    let ms = (utc_us / 1000) % 1000;
    let day = secs % 86_400;
    format!("{:02}:{:02}:{:02}.{:03}", day / 3600, (day / 60) % 60, day % 60, ms)
}

/// One yuv420p frame: a ground pattern that turns with the orbit, a centre
/// mark, the UTC clock and the frame counter.
fn draw_frame(n: u64, utc_us: u64, heading_deg: f64) -> Vec<u8> {
    let mut frame = vec![128u8; WIDTH * HEIGHT * 3 / 2];
    let (y_plane, _) = frame.split_at_mut(WIDTH * HEIGHT);
    let (s, c) = heading_deg.to_radians().sin_cos();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let fx = x as f64 - WIDTH as f64 / 2.0;
            let fy = y as f64 - HEIGHT as f64 / 2.0;
            let u = (fx * c - fy * s) / 64.0;
            let v = (fx * s + fy * c) / 64.0;
            let checker = (u.floor() as i64 + v.floor() as i64).rem_euclid(2);
            y_plane[y * WIDTH + x] = if checker == 0 { 70 } else { 110 };
        }
    }
    for i in 0..40 {
        for t in 0..3 {
            let (cx, cy) = (WIDTH / 2, HEIGHT / 2);
            y_plane[(cy - 1 + t) * WIDTH + cx - 20 + i] = 235;
            y_plane[(cy - 20 + i) * WIDTH + cx - 1 + t] = 235;
        }
    }
    draw_text(y_plane, &utc_clock(utc_us), 24, 24, 6);
    draw_text(y_plane, &format!("#{n:06}"), 24, 24 + 66, 6);
    frame
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn clock_text_format() {
        assert_eq!(utc_clock(3_723_456_789), "01:02:03.456");
        let frame = draw_frame(12, 3_723_456_789, 45.0);
        assert_eq!(frame.len(), WIDTH * HEIGHT * 3 / 2);
    }

}
