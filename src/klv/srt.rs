//! Minimal SRT caller for publishing live MPEG-TS (SRT 1.4 live mode, HSv5,
//! no encryption).
//!
//! It does what a live publisher needs and nothing more:
//! - the induction and conclusion handshake with an `HSREQ` extension and a
//!   stream id (for example `publish:<path>` on MediaMTX);
//! - data packets carrying whole messages (one datagram each), with
//!   timestamps in microseconds since the connection started;
//! - ACKACK replies to full ACKs, retransmission of packets reported lost
//!   by NAK, keepalives when idle, and a shutdown on close.
//!
//! The negotiated MSS is 1228 bytes, so no SRT datagram is larger than
//! 1200 bytes of UDP payload in either direction.

use std::collections::VecDeque;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const SRT_VERSION: u32 = 0x0001_0402;
/// MSS including the 28 bytes of IPv4 and UDP headers: 1200 bytes of payload.
const MSS: u32 = 1228;
pub(crate) const MAX_PAYLOAD: usize = 1200 - 16;
const FLOW_WINDOW: u32 = 8192;
const HISTORY: usize = 2048;

const CTRL_HANDSHAKE: u16 = 0x0000;
const CTRL_KEEPALIVE: u16 = 0x0001;
const CTRL_ACK: u16 = 0x0002;
const CTRL_NAK: u16 = 0x0003;
const CTRL_SHUTDOWN: u16 = 0x0005;
const CTRL_ACKACK: u16 = 0x0006;

const HS_INDUCTION: u32 = 1;
const HS_CONCLUSION: u32 = 0xFFFF_FFFF;
const EXT_HSREQ: u16 = 1;
const EXT_SID: u16 = 5;

/// TSBPDSND, TSBPDRCV, CRYPT, TLPKTDROP, PERIODICNAK, REXMITFLG.
const SRT_FLAGS: u32 = 0x01 | 0x02 | 0x04 | 0x08 | 0x10 | 0x20;

#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct SrtStats {
    pub sent: u64,
    pub retransmitted: u64,
    pub naks: u64,
    pub acks: u64,
}

pub(crate) struct SrtCaller {
    socket: UdpSocket,
    peer_id: u32,
    next_seq: u32,
    next_msg: u32,
    start: Instant,
    last_send: Instant,
    /// Last packet of any kind from the peer.
    last_heard: Instant,
    history: VecDeque<(u32, Vec<u8>)>,
    stats: SrtStats,
    closed: bool,
}

impl SrtCaller {
    /// Connects to `addr` with `stream_id` and a TSBPD latency in milliseconds.
    pub(crate) fn connect(
        addr: SocketAddr,
        stream_id: &str,
        latency_ms: u16,
        timeout: Duration,
    ) -> io::Result<Self> {
        let bind = if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        let socket = UdpSocket::bind(bind)?;
        socket.connect(addr)?;
        let start = Instant::now();
        let own_id = random_u32() & 0x3FFF_FFFF | 1;
        let isn = random_u32() & 0x7FFF_FFFF;
        socket.set_read_timeout(Some(Duration::from_millis(250)))?;

        // Induction.
        let induction = handshake_cif(4, 0, 2, isn, HS_INDUCTION, own_id, 0);
        let reply = exchange(&socket, start, 0, &induction, timeout)?;
        let cookie = be32(&reply, 28);
        if be32(&reply, 0) != 5 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "SRT peer did not offer HSv5",
            ));
        }

        // Conclusion with HSREQ and the stream id.
        let mut conclusion = handshake_cif(5, 0, 0x1 | 0x4, isn, HS_CONCLUSION, own_id, cookie);
        conclusion.extend_from_slice(&EXT_HSREQ.to_be_bytes());
        conclusion.extend_from_slice(&3u16.to_be_bytes());
        conclusion.extend_from_slice(&SRT_VERSION.to_be_bytes());
        conclusion.extend_from_slice(&SRT_FLAGS.to_be_bytes());
        conclusion.extend_from_slice(&latency_ms.to_be_bytes()); // receiver delay
        conclusion.extend_from_slice(&latency_ms.to_be_bytes()); // sender delay
        let mut sid = stream_id.as_bytes().to_vec();
        while !sid.len().is_multiple_of(4) {
            sid.push(0);
        }
        conclusion.extend_from_slice(&EXT_SID.to_be_bytes());
        conclusion.extend_from_slice(&((sid.len() / 4) as u16).to_be_bytes());
        for word in sid.chunks(4) {
            conclusion.extend_from_slice(&[word[3], word[2], word[1], word[0]]);
        }
        let reply = exchange(&socket, start, 0, &conclusion, timeout)?;
        let hs_type = be32(&reply, 20);
        if hs_type != HS_CONCLUSION {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!("SRT connection rejected (code {hs_type})"),
            ));
        }
        let peer_id = be32(&reply, 24);
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            peer_id,
            next_seq: isn,
            next_msg: 1,
            start,
            last_send: Instant::now(),
            last_heard: Instant::now(),
            history: VecDeque::with_capacity(HISTORY),
            stats: SrtStats::default(),
            closed: false,
        })
    }

    pub(crate) fn stats(&self) -> SrtStats {
        self.stats
    }

    /// Time since the peer last sent anything (ACKs arrive every 10 ms
    /// while data flows, keepalives every second when idle).
    pub(crate) fn silent_for(&self) -> Duration {
        self.last_heard.elapsed()
    }

    /// Sends one message (at most `MAX_PAYLOAD` bytes) as one data packet.
    pub(crate) fn send(&mut self, payload: &[u8]) -> io::Result<()> {
        if self.closed {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "SRT peer closed"));
        }
        if payload.len() > MAX_PAYLOAD {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "SRT payload too large"));
        }
        self.poll()?;
        let seq = self.next_seq;
        self.next_seq = (self.next_seq + 1) & 0x7FFF_FFFF;
        let msg = self.next_msg;
        self.next_msg = (self.next_msg % 0x03FF_FFFF) + 1;
        let mut pkt = Vec::with_capacity(16 + payload.len());
        pkt.extend_from_slice(&seq.to_be_bytes());
        // PP = 11 (solo message), O = 0, KK = 00, R = 0, message number.
        pkt.extend_from_slice(&((0b11 << 30) | msg).to_be_bytes());
        pkt.extend_from_slice(&self.timestamp().to_be_bytes());
        pkt.extend_from_slice(&self.peer_id.to_be_bytes());
        pkt.extend_from_slice(payload);
        self.send_raw(&pkt)?;
        self.stats.sent += 1;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back((seq, pkt));
        Ok(())
    }

    /// Handles control packets from the peer; also sends a keepalive when idle.
    pub(crate) fn poll(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 1500];
        loop {
            match self.socket.recv(&mut buf) {
                Ok(n) if n >= 16 && buf[0] & 0x80 != 0 => {
                    self.last_heard = Instant::now();
                    self.on_control(&buf[..n])?
                }
                Ok(_) => self.last_heard = Instant::now(),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                // An ICMP port-unreachable shows up as a reset on Windows.
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {
                    self.closed = true;
                    return Err(e);
                }
                Err(e) => return Err(e),
            }
        }
        if self.closed {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "SRT peer closed"));
        }
        if self.last_send.elapsed() > Duration::from_secs(1) {
            self.control(CTRL_KEEPALIVE, 0, &[])?;
        }
        Ok(())
    }

    /// Sends a shutdown to the peer.
    pub(crate) fn close(mut self) {
        let _ = self.control(CTRL_SHUTDOWN, 0, &[0, 0, 0, 0]);
    }

    fn on_control(&mut self, pkt: &[u8]) -> io::Result<()> {
        let kind = u16::from_be_bytes([pkt[0] & 0x7F, pkt[1]]);
        let type_specific = be32(pkt, 4);
        match kind {
            CTRL_ACK => {
                self.stats.acks += 1;
                if type_specific != 0 {
                    self.control(CTRL_ACKACK, type_specific, &[0, 0, 0, 0])?;
                }
            }
            CTRL_NAK => {
                self.stats.naks += 1;
                let words: Vec<u32> = pkt[16..].chunks_exact(4).map(|w| be32(w, 0)).collect();
                let mut i = 0;
                while i < words.len() {
                    let (from, to) = if words[i] & 0x8000_0000 != 0 && i + 1 < words.len() {
                        i += 2;
                        (words[i - 2] & 0x7FFF_FFFF, words[i - 1] & 0x7FFF_FFFF)
                    } else {
                        i += 1;
                        (words[i - 1] & 0x7FFF_FFFF, words[i - 1] & 0x7FFF_FFFF)
                    };
                    self.retransmit(from, to)?;
                }
            }
            CTRL_KEEPALIVE => self.control(CTRL_KEEPALIVE, 0, &[])?,
            CTRL_SHUTDOWN => self.closed = true,
            _ => {}
        }
        Ok(())
    }

    fn retransmit(&mut self, from: u32, to: u32) -> io::Result<()> {
        let span = to.wrapping_sub(from) & 0x7FFF_FFFF;
        if span as usize > HISTORY {
            return Ok(());
        }
        let packets: Vec<Vec<u8>> = self
            .history
            .iter()
            .filter(|(seq, _)| (seq.wrapping_sub(from) & 0x7FFF_FFFF) <= span)
            .map(|(_, p)| {
                let mut p = p.clone();
                p[4] |= 0b0000_0100; // R: retransmitted
                p
            })
            .collect();
        for p in packets {
            self.send_raw(&p)?;
            self.stats.retransmitted += 1;
        }
        Ok(())
    }

    fn control(&mut self, kind: u16, type_specific: u32, cif: &[u8]) -> io::Result<()> {
        let pkt = control_packet(kind, type_specific, self.timestamp(), self.peer_id, cif);
        self.send_raw(&pkt)
    }

    fn send_raw(&mut self, pkt: &[u8]) -> io::Result<()> {
        loop {
            match self.socket.send(pkt) {
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(e) => return Err(e),
            }
        }
        self.last_send = Instant::now();
        Ok(())
    }

    fn timestamp(&self) -> u32 {
        self.start.elapsed().as_micros() as u32
    }
}

fn handshake_cif(
    version: u32,
    encryption: u16,
    extension: u16,
    isn: u32,
    hs_type: u32,
    socket_id: u32,
    cookie: u32,
) -> Vec<u8> {
    let mut cif = Vec::with_capacity(96);
    cif.extend_from_slice(&version.to_be_bytes());
    cif.extend_from_slice(&encryption.to_be_bytes());
    cif.extend_from_slice(&extension.to_be_bytes());
    cif.extend_from_slice(&isn.to_be_bytes());
    cif.extend_from_slice(&MSS.to_be_bytes());
    cif.extend_from_slice(&FLOW_WINDOW.to_be_bytes());
    cif.extend_from_slice(&hs_type.to_be_bytes());
    cif.extend_from_slice(&socket_id.to_be_bytes());
    cif.extend_from_slice(&cookie.to_be_bytes());
    cif.extend_from_slice(&[0u8; 16]); // peer IP, not used by listeners
    cif
}

fn control_packet(kind: u16, type_specific: u32, timestamp: u32, dest: u32, cif: &[u8]) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(16 + cif.len());
    pkt.extend_from_slice(&(0x8000 | kind).to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&type_specific.to_be_bytes());
    pkt.extend_from_slice(&timestamp.to_be_bytes());
    pkt.extend_from_slice(&dest.to_be_bytes());
    pkt.extend_from_slice(cif);
    pkt
}

/// Sends a handshake and waits for the handshake reply, resending every 250 ms.
/// Returns the reply's CIF.
fn exchange(
    socket: &UdpSocket,
    start: Instant,
    dest: u32,
    cif: &[u8],
    timeout: Duration,
) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 1500];
    while Instant::now() < deadline {
        let pkt = control_packet(
            CTRL_HANDSHAKE,
            0,
            start.elapsed().as_micros() as u32,
            dest,
            cif,
        );
        socket.send(&pkt)?;
        let resend = Instant::now() + Duration::from_millis(250);
        while Instant::now() < resend {
            match socket.recv(&mut buf) {
                Ok(n) if n >= 16 + 48 && buf[0] == 0x80 && buf[1] == 0x00 => {
                    return Ok(buf[16..n].to_vec())
                }
                Ok(_) => {}
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    break
                }
                Err(e) => return Err(e),
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "SRT handshake timed out"))
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn random_u32() -> u32 {
    let bytes = *uuid::Uuid::new_v4().as_bytes();
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake listener that answers the handshake like an SRT 1.4 listener and
    /// records the data and control packets it receives.
    #[test]
    fn handshake_data_nak_and_shutdown_against_fake_listener() {
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut buf = [0u8; 1500];
            // Induction.
            let (n, from) = listener.recv_from(&mut buf).unwrap();
            let cif = &buf[16..n];
            assert_eq!(be32(cif, 0), 4);
            assert_eq!(be32(cif, 20), HS_INDUCTION);
            let caller_id = be32(cif, 24);
            let mut reply = cif.to_vec();
            reply[0..4].copy_from_slice(&5u32.to_be_bytes());
            reply[6..8].copy_from_slice(&0x4A17u16.to_be_bytes());
            reply[28..32].copy_from_slice(&0xC00C1Eu32.to_be_bytes());
            listener
                .send_to(&control_packet(CTRL_HANDSHAKE, 0, 0, caller_id, &reply), from)
                .unwrap();
            // Conclusion.
            let (n, _) = listener.recv_from(&mut buf).unwrap();
            let cif = buf[16..n].to_vec();
            assert_eq!(be32(&cif, 0), 5);
            assert_eq!(be32(&cif, 20), HS_CONCLUSION);
            assert_eq!(be32(&cif, 28), 0xC00C1E);
            assert_eq!(be32(&cif, 12), MSS);
            // HSREQ: type 1, 3 words, flags, latencies.
            assert_eq!(&cif[48..52], &[0, 1, 0, 3]);
            assert_eq!(be32(&cif, 56), SRT_FLAGS);
            // SID: "publish:klvtest" in byte-swapped words.
            assert_eq!(&cif[64..66], &[0, 5]);
            let words = u16::from_be_bytes([cif[66], cif[67]]) as usize;
            let mut sid = Vec::new();
            for w in cif[68..68 + 4 * words].chunks(4) {
                sid.extend_from_slice(&[w[3], w[2], w[1], w[0]]);
            }
            assert_eq!(String::from_utf8_lossy(&sid).trim_end_matches('\0'), "publish:klvtest");
            let mut reply = cif.clone();
            reply[24..28].copy_from_slice(&0x1234_5678u32.to_be_bytes());
            listener
                .send_to(&control_packet(CTRL_HANDSHAKE, 0, 0, caller_id, &reply), from)
                .unwrap();
            // Two data packets, then NAK the first and expect a retransmission.
            let mut seqs = Vec::new();
            for _ in 0..2 {
                let (n, _) = listener.recv_from(&mut buf).unwrap();
                assert_eq!(buf[0] & 0x80, 0);
                assert_eq!(be32(&buf, 12), 0x1234_5678);
                assert_eq!(buf[4] >> 6, 0b11);
                assert_eq!(n, 16 + 1128);
                seqs.push(be32(&buf, 0));
            }
            assert_eq!(seqs[1], seqs[0] + 1);
            let nak = control_packet(CTRL_NAK, 0, 0, caller_id, &seqs[0].to_be_bytes());
            listener.send_to(&nak, from).unwrap();
            let ack = control_packet(CTRL_ACK, 7, 0, caller_id, &[0; 28]);
            listener.send_to(&ack, from).unwrap();
            let mut got_rexmit = false;
            let mut got_ackack = false;
            let mut got_shutdown = false;
            while !(got_rexmit && got_ackack && got_shutdown) {
                let (n, _) = listener.recv_from(&mut buf).unwrap();
                if buf[0] & 0x80 == 0 {
                    if be32(&buf, 0) == seqs[0] {
                        assert_eq!(buf[4] & 0b100, 0b100, "R flag");
                        got_rexmit = true;
                    }
                } else {
                    match u16::from_be_bytes([buf[0] & 0x7F, buf[1]]) {
                        CTRL_ACKACK => {
                            assert_eq!(be32(&buf, 4), 7);
                            got_ackack = true;
                        }
                        CTRL_SHUTDOWN => got_shutdown = true,
                        _ => {}
                    }
                }
                assert!(n >= 16);
            }
        });

        let mut caller =
            SrtCaller::connect(addr, "publish:klvtest", 120, Duration::from_secs(3)).unwrap();
        caller.send(&[0x47; 1128]).unwrap();
        caller.send(&[0x47; 1128]).unwrap();
        assert!(caller.send(&[0x47; MAX_PAYLOAD + 1]).is_err());
        let deadline = Instant::now() + Duration::from_secs(2);
        while caller.stats().retransmitted == 0 || caller.stats().acks == 0 {
            caller.poll().unwrap();
            assert!(Instant::now() < deadline, "NAK and ACK handled");
            std::thread::sleep(Duration::from_millis(5));
        }
        caller.close();
        server.join().unwrap();
    }
}
