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

