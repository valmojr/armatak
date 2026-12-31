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

/// One access unit with its metadata, as handed to the muxer.
pub(crate) struct TsFrame<'a> {
    /// H.264 Annex B access unit; it should start with an access unit delimiter.
    pub access_unit: &'a [u8],
    pub keyframe: bool,
    /// Presentation time, 90 kHz, 33 bits used.
    pub pts_90k: u64,
    /// Program clock at the moment of sending, 27 MHz.
    pub pcr_27m: u64,
    /// One ST 0601 packet for this frame, sent with the same PTS.
    pub klv: Option<&'a [u8]>,
}

#[derive(Default)]
pub(crate) struct TsMuxer {
    cc_pat: u8,
    cc_pmt: u8,
    cc_video: u8,
    cc_klv: u8,
    frames_since_psi: u32,
    psi_sent: bool,
}

impl TsMuxer {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Appends the TS packets of one frame to `out`. The output is always a
    /// whole number of 188-byte packets.
    pub(crate) fn mux(&mut self, frame: &TsFrame, out: &mut Vec<u8>) {
        if frame.keyframe || !self.psi_sent || self.frames_since_psi >= PSI_INTERVAL_FRAMES {
            self.write_psi(out);
            self.frames_since_psi = 0;
            self.psi_sent = true;
        }
        self.frames_since_psi += 1;

        let mut pes = pes_header(STREAM_ID_VIDEO, frame.pts_90k, None);
        pes.extend_from_slice(frame.access_unit);
        write_pes(
            out,
            VIDEO_PID,
            &mut self.cc_video,
            &pes,
            Some(frame.pcr_27m),
            frame.keyframe,
        );

        if let Some(klv) = frame.klv {
            let cell = metadata_au_cell(klv);
            let mut pes = pes_header(STREAM_ID_METADATA, frame.pts_90k, Some(cell.len()));
            pes.extend_from_slice(&cell);
            write_pes(out, KLV_PID, &mut self.cc_klv, &pes, None, false);
        }
    }

    fn write_psi(&mut self, out: &mut Vec<u8>) {
        // PAT: one program.
        let mut pat = vec![0x00, 0xB0, 0, 0x00, 0x01, 0xC1, 0x00, 0x00];
        pat.extend_from_slice(&PROGRAM_NUMBER.to_be_bytes());
        pat.extend_from_slice(&(0xE000 | PMT_PID).to_be_bytes());
        finish_section(&mut pat);
        write_section(out, 0x0000, &mut self.cc_pat, &pat);

        // PMT: PCR on the video PID, video and KLV streams.
        let mut pmt = vec![0x02, 0xB0, 0];
        pmt.extend_from_slice(&PROGRAM_NUMBER.to_be_bytes());
        pmt.extend_from_slice(&[0xC1, 0x00, 0x00]);
        pmt.extend_from_slice(&(0xE000 | VIDEO_PID).to_be_bytes());
        pmt.extend_from_slice(&0xF000u16.to_be_bytes()); // program_info_length 0
        pmt.push(STREAM_TYPE_H264);
        pmt.extend_from_slice(&(0xE000 | VIDEO_PID).to_be_bytes());
        pmt.extend_from_slice(&0xF000u16.to_be_bytes());
        pmt.push(STREAM_TYPE_METADATA);
        pmt.extend_from_slice(&(0xE000 | KLV_PID).to_be_bytes());
        let es_info_len = (METADATA_DESCRIPTOR.len() + METADATA_STD_DESCRIPTOR.len()) as u16;
        pmt.extend_from_slice(&(0xF000 | es_info_len).to_be_bytes());
        pmt.extend_from_slice(&METADATA_DESCRIPTOR);
        pmt.extend_from_slice(&METADATA_STD_DESCRIPTOR);
        finish_section(&mut pmt);
        write_section(out, PMT_PID, &mut self.cc_pmt, &pmt);
    }
}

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

/// Splits a TS byte stream into datagrams of at most
/// `TS_PACKETS_PER_DATAGRAM` packets.
pub(crate) fn datagrams(ts: &[u8]) -> impl Iterator<Item = &[u8]> {
    ts.chunks(TS_PACKET_SIZE * TS_PACKETS_PER_DATAGRAM)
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

    fn packets(ts: &[u8]) -> Vec<&[u8]> {
        assert_eq!(ts.len() % TS_PACKET_SIZE, 0);
        ts.chunks(TS_PACKET_SIZE).collect()
    }

    fn pid(p: &[u8]) -> u16 {
        (u16::from(p[1] & 0x1F) << 8) | u16::from(p[2])
    }

    fn payload(p: &[u8]) -> &[u8] {
        // Every packet written has a payload: control 01, or 11 with an
        // adaptation field first.
        assert_eq!(p[3] & 0x10, 0x10, "payload flag");
        if p[3] & 0x20 == 0 {
            &p[4..]
        } else {
            &p[5 + p[4] as usize..]
        }
    }

    #[test]
    fn frame_layout_psi_pes_and_cell() {
        let au: Vec<u8> = [0, 0, 0, 1, 9, 0xF0]
            .into_iter()
            .chain((0..1000).map(|i| (i % 251) as u8))
            .collect();
        let klv = super::super::st0601::encode(&Default::default());
        let mut m = TsMuxer::new();
        let mut out = Vec::new();
        for (n, size) in [(0u64, au.len()), (1, 183), (2, 184), (3, 182)] {
            m.mux(
                &TsFrame {
                    access_unit: &au[..size],
                    keyframe: n == 0,
                    pts_90k: 90_000 + n * 6000,
                    pcr_27m: 27_000_000 + n * 1_800_000,
                    klv: Some(&klv),
                },
                &mut out,
            );
        }
        let pkts = packets(&out);
        assert!(pkts.iter().all(|p| p[0] == 0x47));
        assert_eq!(pid(pkts[0]), 0);
        assert_eq!(pid(pkts[1]), PMT_PID);
        // Section CRCs verify to zero remainder.
        for p in &pkts[..2] {
            let sec = &payload(p)[1..];
            let len = (((sec[1] & 0x0F) as usize) << 8 | sec[2] as usize) + 3;
            assert_eq!(crc32_mpeg2(&sec[..len]), 0);
        }
        // PMT advertises 0x15 with the KLVA metadata descriptor.
        let pmt = payload(pkts[1]);
        assert!(pmt.windows(METADATA_DESCRIPTOR.len()).any(|w| w == METADATA_DESCRIPTOR));
        // Video PES reassembles to the access unit; KLV PES has PTS and cell.
        let mut video = Vec::new();
        let mut klv_pes = Vec::new();
        for p in &pkts {
            match pid(p) {
                VIDEO_PID => {
                    if p[1] & 0x40 != 0 {
                        assert_eq!(p[3] & 0x20, 0x20, "PCR adaptation field");
                        assert_eq!(p[5] & 0x10, 0x10);
                    }
                    video.extend_from_slice(payload(p));
                }
                KLV_PID => klv_pes.extend_from_slice(payload(p)),
                _ => {}
            }
        }
        assert_eq!(&video[..4], &[0, 0, 1, STREAM_ID_VIDEO]);
        assert_eq!(&video[14..14 + au.len()], au.as_slice());
        let first_klv_len = 6 + u16::from_be_bytes([klv_pes[4], klv_pes[5]]) as usize;
        let first = &klv_pes[..first_klv_len];
        assert_eq!(first[3], STREAM_ID_METADATA);
        assert_eq!(&first[9..14], &video[9..14], "same PTS as the frame");
        assert_eq!(&first[14..17], &[0x00, 0x00, 0xDF]);
        assert_eq!(u16::from_be_bytes([first[17], first[18]]) as usize, klv.len());
        assert_eq!(&first[19..], klv.as_slice());
        // Continuity counters increase per PID.
        let ccs: Vec<u8> = pkts.iter().filter(|p| pid(p) == VIDEO_PID).map(|p| p[3] & 0x0F).collect();
        for w in ccs.windows(2) {
            assert_eq!(w[1], (w[0] + 1) & 0x0F);
        }
    }

    #[test]
    fn datagrams_stay_under_1200_bytes() {
        let ts = vec![0x47u8; TS_PACKET_SIZE * 20];
        let sizes: Vec<usize> = datagrams(&ts).map(|d| d.len()).collect();
        assert_eq!(sizes, [1128, 1128, 1128, 376]);
    }

    /// A frame without KLV writes video packets only.
    #[test]
    fn frame_without_klv_has_only_video_packets() {
        let mut m = TsMuxer::new();
        let mut out = Vec::new();
        let au = [0, 0, 0, 1, 9, 0xF0];
        let frame = TsFrame { access_unit: &au, keyframe: false, pts_90k: 0, pcr_27m: 0, klv: None };
        m.mux(&frame, &mut out);
        let pids: Vec<u16> = packets(&out).iter().map(|p| pid(p)).collect();
        assert_eq!(pids, [0, PMT_PID, VIDEO_PID]);
    }

    /// Stuffing, packet by packet: 183 bytes of payload leave one byte, an
    /// adaptation field of length 0; a short payload after a PCR pads the
    /// field with 0xFF; random access without PCR sets only its flag.
    #[test]
    fn short_payloads_are_stuffed_to_188_bytes() {
        let mut cc = 0;
        let mut out = Vec::new();
        write_pes(&mut out, KLV_PID, &mut cc, &[0xAB; 183], None, false);
        assert_eq!(out.len(), TS_PACKET_SIZE);
        assert_eq!(out[3], 0x30);
        assert_eq!(out[4], 0, "one-byte adaptation field");
        assert_eq!(payload(&out), &[0xAB; 183][..]);

        let mut out = Vec::new();
        write_pes(&mut out, VIDEO_PID, &mut cc, &[0xCD; 10], Some(27_000_000), false);
        assert_eq!(out.len(), TS_PACKET_SIZE);
        assert_eq!(out[3], 0x31, "adaptation field and payload, cc 1");
        assert_eq!(out[4] as usize, TS_PACKET_SIZE - 5 - 10);
        assert_eq!(out[5], 0x10, "PCR flag only");
        assert!(out[12..TS_PACKET_SIZE - 10].iter().all(|b| *b == 0xFF));
        assert_eq!(payload(&out), &[0xCD; 10][..]);

        let mut out = Vec::new();
        write_pes(&mut out, VIDEO_PID, &mut cc, &[0xEF; 300], None, true);
        let pkts = packets(&out);
        assert_eq!(pkts.len(), 2);
        assert_eq!(pkts[0][5], 0x40, "random access flag only");
        assert_eq!(pkts[0][4], 1, "flags byte, no PCR");
        let data: Vec<u8> = pkts.iter().flat_map(|p| payload(p).to_vec()).collect();
        assert_eq!(data, vec![0xEF; 300]);
    }
}
