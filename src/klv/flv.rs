//! ffmpeg's FLV output (H.264 in AVCC) to Annex B access units, one per
//! coded frame, with an access unit delimiter and, on keyframes, the SPS
//! and PPS in front.

use std::io::{self, Read};

pub(crate) struct EncodedFrame {
    pub timestamp_ms: u32,
    pub keyframe: bool,
    pub annex_b: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct FlvReader {
    sps_pps: Vec<Vec<u8>>,
    length_size: usize,
    header_done: bool,
}

impl FlvReader {
    /// Reads tags until the next coded video frame, or `None` at the end.
    pub(crate) fn next_frame(&mut self, r: &mut impl Read) -> io::Result<Option<EncodedFrame>> {
        if !self.header_done {
            let mut header = [0u8; 9];
            r.read_exact(&mut header)?;
            if &header[..3] != b"FLV" {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not FLV"));
            }
            let skip = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) as usize;
            let mut rest = vec![0u8; skip.saturating_sub(9) + 4];
            r.read_exact(&mut rest)?;
            self.header_done = true;
            self.length_size = 4;
        }
        loop {
            let mut tag = [0u8; 11];
            match r.read_exact(&mut tag) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e),
            }
            let size = u32::from_be_bytes([0, tag[1], tag[2], tag[3]]) as usize;
            let ts = u32::from_be_bytes([tag[7], tag[4], tag[5], tag[6]]);
            let mut data = vec![0u8; size + 4];
            r.read_exact(&mut data)?;
            data.truncate(size);
            if tag[0] != 9 || data.len() < 5 || data[0] & 0x0F != 7 {
                continue;
            }
            let keyframe = data[0] >> 4 == 1;
            match data[1] {
                0 => self.read_config(&data[5..])?,
                1 => {
                    let mut annex_b = vec![0, 0, 0, 1, 0x09, 0xF0];
                    if keyframe {
                        for nal in &self.sps_pps {
                            annex_b.extend_from_slice(&[0, 0, 0, 1]);
                            annex_b.extend_from_slice(nal);
                        }
                    }
                    let mut p = &data[5..];
                    while p.len() >= self.length_size {
                        let len = p[..self.length_size]
                            .iter()
                            .fold(0usize, |a, &b| (a << 8) | b as usize);
                        p = &p[self.length_size..];
                        let nal = &p[..len.min(p.len())];
                        // Skip delimiters and parameter sets already placed.
                        if !nal.is_empty() && !matches!(nal[0] & 0x1F, 7..=9) {
                            annex_b.extend_from_slice(&[0, 0, 0, 1]);
                            annex_b.extend_from_slice(nal);
                        }
                        p = &p[len.min(p.len())..];
                    }
                    return Ok(Some(EncodedFrame {
                        timestamp_ms: ts,
                        keyframe,
                        annex_b,
                    }));
                }
                _ => {}
            }
        }
    }

    fn read_config(&mut self, c: &[u8]) -> io::Result<()> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad AVC configuration");
        if c.len() < 7 {
            return Err(bad());
        }
        self.length_size = (c[4] & 0x03) as usize + 1;
        self.sps_pps.clear();
        let mut p = 5;
        for _ in 0..2 {
            let n = *c.get(p).ok_or_else(bad)?;
            let count = if self.sps_pps.is_empty() {
                (n & 0x1F) as usize
            } else {
                n as usize
            };
            p += 1;
            for _ in 0..count {
                let len = u16::from_be_bytes([*c.get(p).ok_or_else(bad)?, *c.get(p + 1).ok_or_else(bad)?]) as usize;
                p += 2;
                self.sps_pps.push(c.get(p..p + len).ok_or_else(bad)?.to_vec());
                p += len;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(kind: u8, ts: u32, data: &[u8]) -> Vec<u8> {
        let n = data.len() as u32;
        let [_, n2, n1, n0] = n.to_be_bytes();
        let [t3, t2, t1, t0] = ts.to_be_bytes();
        let mut t = vec![kind, n2, n1, n0, t2, t1, t0, t3, 0, 0, 0];
        t.extend_from_slice(data);
        t.extend_from_slice(&(n + 11).to_be_bytes());
        t
    }

    fn stream(tags: &[Vec<u8>]) -> Vec<u8> {
        let mut s = b"FLV\x01\x01\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        for t in tags {
            s.extend_from_slice(t);
        }
        s
    }

    /// AVCDecoderConfigurationRecord with 4-byte lengths, one SPS, one PPS.
    const CONFIG: [u8; 15] = [1, 0x64, 0, 0x1F, 0xFF, 0xE1, 0, 2, 0x67, 0xAA, 1, 0, 2, 0x68, 0xBB];

    /// Every test reads through `dyn Read`, so one instantiation of
    /// `next_frame` takes every path.
    fn next(flv: &mut FlvReader, mut r: &mut dyn Read) -> io::Result<Option<EncodedFrame>> {
        flv.next_frame(&mut r)
    }

    /// A keyframe gets the delimiter, the SPS and PPS of the configuration,
    /// then its own NAL units, its delimiter dropped; the fourth timestamp
    /// byte is the high one; audio is skipped.
    #[test]
    fn avcc_frames_become_annex_b_units() {
        let mut config = vec![0x17, 0, 0, 0, 0];
        config.extend_from_slice(&CONFIG);
        let key = [0x17, 1, 0, 0, 0, 0, 0, 0, 2, 0x65, 0xCC, 0, 0, 0, 2, 0x09, 0xF0];
        let inter = [0x27, 1, 0, 0, 0, 0, 0, 0, 1, 0x41];
        let bytes = stream(&[
            tag(9, 0, &config),
            tag(8, 5, &[0xAF, 1, 0]),
            tag(9, 0x0100_0010, &key),
            tag(9, 33, &inter),
        ]);
        let mut r = &bytes[..];
        let mut flv = FlvReader::default();
        let first = next(&mut flv, &mut r).unwrap().unwrap();
        assert!(first.keyframe);
        assert_eq!(first.timestamp_ms, 0x0100_0010);
        assert_eq!(
            first.annex_b,
            [0, 0, 0, 1, 0x09, 0xF0, 0, 0, 0, 1, 0x67, 0xAA, 0, 0, 0, 1, 0x68, 0xBB, 0, 0, 0, 1, 0x65, 0xCC]
        );
        let second = next(&mut flv, &mut r).unwrap().unwrap();
        assert!(!second.keyframe);
        assert_eq!(second.timestamp_ms, 33);
        assert_eq!(second.annex_b, [0, 0, 0, 1, 0x09, 0xF0, 0, 0, 0, 1, 0x41]);
        assert!(next(&mut flv, &mut r).unwrap().is_none());
    }

    /// A configuration cut anywhere is an error, not a panic.
    #[test]
    fn truncated_config_is_an_error_not_a_panic() {
        let mut flv = FlvReader::default();
        assert!(flv.read_config(&CONFIG).is_ok());
        for cut in 0..CONFIG.len() {
            assert!(flv.read_config(&CONFIG[..cut]).is_err(), "cut at {cut}");
        }
        let not_flv = b"FLX\x01\x01\x00\x00\x00\x09\x00\x00\x00\x00";
        assert!(next(&mut FlvReader::default(), &mut &not_flv[..]).is_err());
    }

    /// An end-of-sequence tag (AVC packet type 2) is skipped.
    #[test]
    fn end_of_sequence_tags_are_skipped() {
        let inter = [0x27, 1, 0, 0, 0, 0, 0, 0, 1, 0x41];
        let bytes = stream(&[tag(9, 10, &[0x17, 2, 0, 0, 0]), tag(9, 20, &inter)]);
        let frame = next(&mut FlvReader::default(), &mut &bytes[..]).unwrap().unwrap();
        assert_eq!(frame.timestamp_ms, 20);
        assert_eq!(frame.annex_b, [0, 0, 0, 1, 0x09, 0xF0, 0, 0, 0, 1, 0x41]);
    }

    /// A read error other than the end of the stream is passed on.
    #[test]
    fn read_errors_are_passed_on() {
        struct Broken(Vec<u8>);
        impl Read for Broken {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Err(io::Error::new(io::ErrorKind::ConnectionReset, "pipe closed"));
                }
                let n = buf.len().min(self.0.len());
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0.drain(..n);
                Ok(n)
            }
        }
        let mut r = Broken(stream(&[]));
        let e = next(&mut FlvReader::default(), &mut r).err().expect("error");
        assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
    }
}
