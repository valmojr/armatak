//! MPEG-TS muxer for one program: H.264 video plus synchronous KLV.
//!
//! - Video: stream_type 0x1B on PID 0x100, one PES per access unit, PTS only
//!   (the encoder runs without B-frames, so DTS equals PTS). PCR is carried on
//!   the video PID in the first packet of every access unit.
//! - KLV: stream_type 0x15 (metadata in PES) on PID 0x101, as MISB ST 1402
//!   synchronous carriage. The PMT has a metadata_descriptor with format
//!   identifier `KLVA` and a metadata_STD_descriptor. Each KLV PES has stream_id
//!   0xFC, one metadata AU cell and the same PTS as the frame it describes.
//! - PAT and PMT are repeated before every keyframe and at least every
//!   `PSI_INTERVAL_FRAMES` frames.

pub(crate) const TS_PACKET_SIZE: usize = 188;
/// TS packets per UDP or SRT datagram: 6 * 188 = 1128 bytes, which keeps an
/// SRT packet (16-byte header) or a plain UDP datagram under 1200 bytes.
pub(crate) const TS_PACKETS_PER_DATAGRAM: usize = 6;

pub(crate) const PMT_PID: u16 = 0x1000;
pub(crate) const VIDEO_PID: u16 = 0x0100;
pub(crate) const KLV_PID: u16 = 0x0101;
const PROGRAM_NUMBER: u16 = 1;
const PSI_INTERVAL_FRAMES: u32 = 15;

const STREAM_TYPE_H264: u8 = 0x1B;
const STREAM_TYPE_METADATA: u8 = 0x15;
const STREAM_ID_VIDEO: u8 = 0xE0;
const STREAM_ID_METADATA: u8 = 0xFC;

/// metadata_descriptor (tag 0x26): application format 0x0100 (general),
/// metadata_format 0xFF with identifier "KLVA", service id 0,
/// decoder_config_flags 000, DSM-CC flag 0, reserved 1111.
const METADATA_DESCRIPTOR: [u8; 11] = [
    0x26, 9, 0x01, 0x00, 0xFF, b'K', b'L', b'V', b'A', 0x00, 0x0F,
];
/// metadata_STD_descriptor (tag 0x27): leak rates and buffer size of 0.
const METADATA_STD_DESCRIPTOR: [u8; 11] = [0x27, 9, 0xC0, 0, 0, 0xC0, 0, 0, 0xC0, 0, 0];


/// Fills in section_length and appends the CRC32. `section` starts at table_id.
fn finish_section(section: &mut Vec<u8>) {
    let section_length = (section.len() - 3 + 4) as u16;
    section[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    section[2] = section_length as u8;
    let crc = crc32_mpeg2(section);
    section.extend_from_slice(&crc.to_be_bytes());
}

fn write_section(out: &mut Vec<u8>, pid: u16, cc: &mut u8, section: &[u8]) {
    let mut payload = Vec::with_capacity(section.len() + 1);
    payload.push(0); // pointer_field
    payload.extend_from_slice(section);
    assert!(payload.len() <= 184, "PSI section fits one packet");
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = 0x40 | ((pid >> 8) as u8 & 0x1F);
    pkt[2] = pid as u8;
    pkt[3] = 0x10 | (*cc & 0x0F);
    *cc = cc.wrapping_add(1) & 0x0F;
    pkt[4..4 + payload.len()].copy_from_slice(&payload);
    out.extend_from_slice(&pkt);
}

/// PES header with a PTS. `payload_len` is given for bounded PES packets
/// (metadata); video uses an unbounded length of 0.
fn pes_header(stream_id: u8, pts_90k: u64, payload_len: Option<usize>) -> Vec<u8> {
    let mut h = vec![0x00, 0x00, 0x01, stream_id];
    let length = payload_len.map(|l| l + 8).filter(|&l| l <= 0xFFFF).unwrap_or(0);
    h.extend_from_slice(&(length as u16).to_be_bytes());
    h.push(0x84); // '10', data_alignment_indicator
    h.push(0x80); // PTS only
    h.push(5);
    push_timestamp(&mut h, 0b0010, pts_90k);
    h
}

fn push_timestamp(out: &mut Vec<u8>, prefix: u8, ts: u64) {
    let ts = ts & 0x1_FFFF_FFFF;
    out.push((prefix << 4) | (((ts >> 30) as u8 & 0x07) << 1) | 1);
    out.push((ts >> 22) as u8);
    out.push((((ts >> 15) as u8 & 0x7F) << 1) | 1);
    out.push((ts >> 7) as u8);
    out.push(((ts as u8 & 0x7F) << 1) | 1);
}

/// MISB ST 1402 / ISO 13818-1 metadata AU cell: service id 0, a sequence number
/// of 0, cell_fragment_indication 11 (complete), decoder_config_flag 0,
/// random_access_indicator 1, then a 16-bit length.
fn metadata_au_cell(klv: &[u8]) -> Vec<u8> {
    let len = klv.len().min(0xFFFF);
    let mut cell = vec![0x00, 0x00, 0xDF];
    cell.extend_from_slice(&(len as u16).to_be_bytes());
    cell.extend_from_slice(&klv[..len]);
    cell
}

fn write_pes(
    out: &mut Vec<u8>,
    pid: u16,
    cc: &mut u8,
    pes: &[u8],
    pcr_27m: Option<u64>,
    random_access: bool,
) {
    let mut rest = pes;
    let mut first = true;
    while !rest.is_empty() {
        let mut pkt = Vec::with_capacity(TS_PACKET_SIZE);
        pkt.push(0x47);
        pkt.push(if first { 0x40 } else { 0x00 } | ((pid >> 8) as u8 & 0x1F));
        pkt.push(pid as u8);

        // Adaptation field content, without its length byte.
        let mut af = Vec::new();
        if first && (pcr_27m.is_some() || random_access) {
            let mut flags = 0u8;
            if random_access {
                flags |= 0x40;
            }
            if pcr_27m.is_some() {
                flags |= 0x10;
            }
            af.push(flags);
            if let Some(pcr) = pcr_27m {
                push_pcr(&mut af, pcr);
            }
        }
        let header_len = 4 + if af.is_empty() { 0 } else { 1 + af.len() };
        let room = TS_PACKET_SIZE - header_len;
        let take = rest.len().min(room);
        if take < room {
            // Stuff the adaptation field so the packet is exactly 188 bytes.
            let missing = room - take;
            if af.is_empty() {
                if missing == 1 {
                    // A one-byte adaptation field: only its length (0).
                    af = Vec::new();
                } else {
                    af.push(0x00);
                    af.resize(missing - 1, 0xFF);
                }
            } else {
                af.resize(af.len() + missing, 0xFF);
            }
            pkt.push(0x30 | (*cc & 0x0F));
            pkt.push(af.len() as u8);
            pkt.extend_from_slice(&af);
        } else if af.is_empty() {
            pkt.push(0x10 | (*cc & 0x0F));
        } else {
            pkt.push(0x30 | (*cc & 0x0F));
            pkt.push(af.len() as u8);
            pkt.extend_from_slice(&af);
        }
        *cc = cc.wrapping_add(1) & 0x0F;
        pkt.extend_from_slice(&rest[..take]);
        debug_assert_eq!(pkt.len(), TS_PACKET_SIZE);
        out.extend_from_slice(&pkt);
        rest = &rest[take..];
        first = false;
    }
}

fn push_pcr(out: &mut Vec<u8>, pcr_27m: u64) {
    let base = (pcr_27m / 300) & 0x1_FFFF_FFFF;
    let ext = (pcr_27m % 300) as u16;
    out.push((base >> 25) as u8);
    out.push((base >> 17) as u8);
    out.push((base >> 9) as u8);
    out.push((base >> 1) as u8);
    out.push((((base & 1) as u8) << 7) | 0x7E | ((ext >> 8) as u8 & 0x01));
    out.push(ext as u8);
}

/// CRC-32/MPEG-2: polynomial 0x04C11DB7, initial value 0xFFFFFFFF, no
/// reflection, no final XOR.
pub(crate) fn crc32_mpeg2(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_mpeg2_check_value() {
        // The catalogued check value of CRC-32/MPEG-2 for "123456789".
        assert_eq!(crc32_mpeg2(b"123456789"), 0x0376_E6E7);
    }

    #[test]
    fn timestamps_and_pcr_encode() {
        let mut v = Vec::new();
        push_timestamp(&mut v, 0b0010, 0x1_2345_6789);
        // Decode back.
        let ts = ((u64::from(v[0]) >> 1) & 0x07) << 30
            | u64::from(v[1]) << 22
            | (u64::from(v[2]) >> 1) << 15
            | u64::from(v[3]) << 7
            | u64::from(v[4]) >> 1;
        assert_eq!(ts, 0x1_2345_6789);
        assert_eq!(v[0] >> 4, 0b0010);
        let mut p = Vec::new();
        push_pcr(&mut p, 27_000_000 * 5 + 123);
        let base = u64::from(p[0]) << 25
            | u64::from(p[1]) << 17
            | u64::from(p[2]) << 9
            | u64::from(p[3]) << 1
            | u64::from(p[4]) >> 7;
        let ext = (u64::from(p[4] & 1) << 8) | u64::from(p[5]);
        assert_eq!(base * 300 + ext, 27_000_000 * 5 + 123);
    }
}
