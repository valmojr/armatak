use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Mutex;

use arma_rs::{FromArma, FromArmaError};
use crate::utils::args::FromArmaArgs;
use uuid::Uuid;

use super::constants::{AUTOPILOT_COMPONENT_ID, CAMERA_COMPONENT_ID, MAV_TYPE_CAMERA};
use super::crc::mavlink_crc;
use super::identity::{fixed_string, map_vehicle_type, normalize_heading_deg};

static OBSERVATION: Mutex<Option<Observation>> = Mutex::new(None);

pub struct ObservationSample {
    uuid: Uuid,
    generation: u32,
    time_ms: u32,
    system: u8,
    vehicle_type: u8,
    camera: String,
    position: Option<[f64; 7]>,
    attitude: Option<[f64; 3]>,
    home: Option<[f64; 3]>,
}

impl FromArma for ObservationSample {
    fn from_arma(data: String) -> Result<Self, FromArmaError> {
        let (version, uuid, generation, time_ms, system, kind, camera, position, attitude, home) =
            <(
                u8,
                String,
                u32,
                u32,
                u8,
                u8,
                String,
                Vec<f64>,
                Vec<f64>,
                Vec<f64>,
            )>::from_arma_args(data)?;
        let uuid = Uuid::parse_str(&uuid).map_err(|_| invalid_sample())?;
        if version != 1
            || uuid.is_nil()
            || generation == 0
            || !(1..=250).contains(&system)
            || !(1..=3).contains(&kind)
            || camera.is_empty()
            || camera.len() > 31
            || !camera
                .bytes()
                .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        {
            return Err(invalid_sample());
        }

        let position = optional_array(position)?;
        let home = optional_array(home)?;
        if position.as_ref().is_some_and(|p| {
            !valid_geo(&p[..3])
                || p[3].abs() > 100_000.0
                || p[4..].iter().any(|speed| speed.abs() > 327.67)
        }) || home.as_ref().is_some_and(|p| !valid_geo(p))
        {
            return Err(invalid_sample());
        }
        let attitude = optional_array(attitude)?;
        if attitude
            .as_ref()
            .is_some_and(|angles| angles.iter().any(|angle| angle.abs() > 360.0))
        {
            return Err(invalid_sample());
        }

        Ok(Self {
            uuid,
            generation,
            time_ms,
            system,
            vehicle_type: map_vehicle_type(kind),
            camera,
            position,
            attitude,
            home,
        })
    }
}

fn invalid_sample() -> FromArmaError {
    FromArmaError::InvalidValue("Invalid UAS observation sample".into())
}

fn optional_array<const N: usize>(values: Vec<f64>) -> Result<Option<[f64; N]>, FromArmaError> {
    if values.is_empty() {
        return Ok(None);
    }
    if values.iter().any(|value| !value.is_finite()) {
        return Err(invalid_sample());
    }
    values.try_into().map(Some).map_err(|_| invalid_sample())
}

fn valid_geo(position: &[f64]) -> bool {
    position[0].abs() <= 90.0 && position[1].abs() <= 180.0 && position[2].abs() <= 100_000.0
}

struct Observation {
    socket: UdpSocket,
    peer: SocketAddr,
    current: Option<ObservationSample>,
    identities: [Option<Uuid>; 251],
    sequences: [[u8; 2]; 251],
}

pub fn start_observation(bind: String, peer: String) -> &'static str {
    super::guarded("start_observation", || start_observation_inner(bind, peer))
}

fn start_observation_inner(bind: String, peer: String) -> &'static str {
    let (Ok(bind), Ok(peer)) = (bind.parse::<SocketAddr>(), peer.parse::<SocketAddr>()) else {
        return "INVALID_ADDRESS";
    };
    if peer.ip().is_unspecified()
        || peer.ip().is_multicast()
        || peer.port() == 0
        || bind.is_ipv4() != peer.is_ipv4()
        || peer.ip() == std::net::Ipv4Addr::BROADCAST
    {
        return "INVALID_PEER";
    }
    let mut state = OBSERVATION.lock().unwrap();
    if state.is_some() {
        return "ALREADY_STARTED";
    }
    let Ok(socket) = UdpSocket::bind(bind) else {
        return "BIND_FAILED";
    };
    if socket.connect(peer).is_err() || socket.set_nonblocking(true).is_err() {
        return "SOCKET_SETUP_FAILED";
    }
    *state = Some(Observation {
        socket,
        peer,
        current: None,
        identities: [None; 251],
        sequences: [[0; 2]; 251],
    });
    "OK"
}

pub fn stop_observation() -> &'static str {
    super::guarded("stop_observation", stop_observation_inner)
}

fn stop_observation_inner() -> &'static str {
    release();
    "OK"
}

/// Ends the session, if any; true if one was running.
pub(crate) fn release() -> bool {
    OBSERVATION.lock().unwrap().take().is_some()
}

pub fn send_observation(sample: ObservationSample) -> &'static str {
    super::guarded("send_observation", || send_observation_inner(sample))
}

fn send_observation_inner(sample: ObservationSample) -> &'static str {
    let mut state = OBSERVATION.lock().unwrap();
    let Some(session) = state.as_mut() else {
        return "NOT_STARTED";
    };
    session.send(sample)
}

impl Observation {
    fn send(&mut self, sample: ObservationSample) -> &'static str {
        let index = usize::from(sample.system);
        if self.identities[index].is_some_and(|uuid| uuid != sample.uuid)
            || self
                .identities
                .iter()
                .position(|id| *id == Some(sample.uuid))
                .is_some_and(|assigned| assigned != index)
        {
            return "SYSTEM_ID_CONFLICT";
        }
        if self.current.as_ref().is_some_and(|previous| {
            sample.generation < previous.generation
                || (sample.generation == previous.generation
                    && (sample.uuid != previous.uuid
                        || sample.camera != previous.camera
                        || sample.time_ms <= previous.time_ms))
        }) {
            return "STALE_SAMPLE";
        }

        let switched = self
            .current
            .as_ref()
            .is_some_and(|s| sample.generation != s.generation);
        self.identities[index] = Some(sample.uuid);
        self.current = Some(sample);
        let sample = self.current.as_ref().unwrap();
        let seq = &mut self.sequences[index];
        let socket = &self.socket;

        let result = send_telemetry(socket, seq, sample)
            .and_then(|()| poll_queries(socket, self.peer, seq, sample, switched));
        match result {
            Ok(()) => "OK",
            Err(_) => "SOCKET_IO_FAILED",
        }
    }
}

fn frame(seq: &mut u8, system: u8, component: u8, id: u32, extra: u8, payload: &[u8]) -> Vec<u8> {
    let end = payload
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(1, |index| index + 1);
    let mut bytes = vec![
        0xfd,
        end as u8,
        0,
        0,
        *seq,
        system,
        component,
        id as u8,
        (id >> 8) as u8,
        (id >> 16) as u8,
    ];
    *seq = seq.wrapping_add(1);
    bytes.extend_from_slice(&payload[..end]);
    bytes.extend_from_slice(&mavlink_crc(&bytes[1..], extra).to_le_bytes());
    bytes
}

fn send_telemetry(socket: &UdpSocket, seq: &mut [u8; 2], s: &ObservationSample) -> io::Result<()> {
    let system = s.system;
    let mut send = |id, extra, payload: &[u8]| {
        socket.send(&frame(
            &mut seq[0],
            system,
            AUTOPILOT_COMPONENT_ID,
            id,
            extra,
            payload,
        ))
    };
    send(0, 50, &[0, 0, 0, 0, s.vehicle_type, 0, 0, 4, 3])?;
    let mut status = [0; 31];
    status[14..16].copy_from_slice(&u16::MAX.to_le_bytes());
    status[16..18].copy_from_slice(&(-1i16).to_le_bytes());
    status[30] = u8::MAX;
    send(1, 124, &status)?;
    if let Some([lat, lon, msl, relative, north, east, down]) = s.position {
        let mut payload = s.time_ms.to_le_bytes().to_vec();
        for value in [lat * 1e7, lon * 1e7, msl * 1e3, relative * 1e3] {
            payload.extend_from_slice(&(value.round() as i32).to_le_bytes());
        }
        for value in [north, east, down] {
            payload.extend_from_slice(&((value * 100.0).round() as i16).to_le_bytes());
        }
        let heading = s.attitude.map_or(u16::MAX, |a| {
            (normalize_heading_deg(a[2] as f32) * 100.0).round() as u16 % 36000
        });
        payload.extend_from_slice(&heading.to_le_bytes());
        send(33, 104, &payload)?;
    }
    if let Some(angles) = s.attitude {
        let mut payload = s.time_ms.to_le_bytes().to_vec();
        for angle in angles {
            payload.extend_from_slice(&(angle.to_radians() as f32).to_le_bytes());
        }
        send(30, 39, &payload)?;
    }
    if let Some(home) = s.home {
        send(242, 104, &home_payload(home))?;
    }
    socket.send(&frame(
        &mut seq[1],
        system,
        CAMERA_COMPONENT_ID,
        0,
        50,
        &[0, 0, 0, 0, MAV_TYPE_CAMERA, 8, 0, 4, 3],
    ))?;
    Ok(())
}

fn home_payload([lat, lon, msl]: [f64; 3]) -> Vec<u8> {
    let mut payload = vec![0; 52];
    for (field, value) in payload
        .chunks_exact_mut(4)
        .zip([lat * 1e7, lon * 1e7, msl * 1e3])
    {
        field.copy_from_slice(&(value.round() as i32).to_le_bytes());
    }
    payload[24..28].copy_from_slice(&f32::NAN.to_le_bytes());
    payload
}

fn poll_queries(
    socket: &UdpSocket,
    peer: SocketAddr,
    seq: &mut [u8; 2],
    sample: &ObservationSample,
    switched: bool,
) -> io::Result<()> {
    let mut buffer = [0; 2048];
    for _ in 0..16 {
        match socket.recv_from(&mut buffer) {
            Ok((size, from)) if from == peer && !switched => {
                if let Some(query) = read_query(&buffer[..size]) {
                    for packet in answer(seq, sample, query) {
                        socket.send(&packet)?;
                    }
                }
            }
            Ok(_) => {}
            // Nothing left to read ends the poll; any other error is returned.
            Err(error) => match error.kind() { io::ErrorKind::WouldBlock => break, _ => return Err(error) },
        }
    }
    Ok(())
}

struct Query {
    command: u16,
    target_system: u8,
    component: u8,
    requested_message: f32,
}

fn read_query(bytes: &[u8]) -> Option<Query> {
    let header = match bytes {
        [0xfe, 33, _, _, _, 76, ..] => 6,
        [0xfd, 1..=33, 0, _, _, _, _, 76, 0, 0, ..] => 10,
        _ => return None,
    };
    let end = header + usize::from(bytes[1]);
    if bytes.len() != end + 2 || mavlink_crc(&bytes[1..end], 152).to_le_bytes() != bytes[end..] {
        return None;
    }
    let mut payload = [0; 33];
    payload[..end - header].copy_from_slice(&bytes[header..end]);
    Some(Query {
        command: u16::from_le_bytes([payload[28], payload[29]]),
        target_system: payload[30],
        component: payload[31],
        requested_message: f32::from_le_bytes(payload[..4].try_into().unwrap()),
    })
}

fn answer(seq: &mut [u8; 2], s: &ObservationSample, q: Query) -> Vec<Vec<u8>> {
    if q.target_system != s.system {
        return Vec::new();
    }
    let requested = match q.command {
        512 => q.requested_message,
        520 => 148.0,
        521 => 259.0,
        _ => return Vec::new(),
    };
    let (component, id, extra, payload) = match (q.component, requested) {
        (0 | AUTOPILOT_COMPONENT_ID, 148.0) => {
            let mut payload = vec![0; 78];
            payload[..8].copy_from_slice(&8192u64.to_le_bytes());
            payload[60..76].copy_from_slice(s.uuid.as_bytes());
            (AUTOPILOT_COMPONENT_ID, 148, 178, payload)
        }
        (0 | AUTOPILOT_COMPONENT_ID, 242.0) => {
            let Some(home) = s.home else {
                return Vec::new();
            };
            (AUTOPILOT_COMPONENT_ID, 242, 104, home_payload(home))
        }
        (0 | CAMERA_COMPONENT_ID, 259.0) => {
            let mut payload = vec![0; 235];
            payload[..4].copy_from_slice(&s.time_ms.to_le_bytes());
            for field in payload[8..20].chunks_exact_mut(4) {
                field.copy_from_slice(&f32::NAN.to_le_bytes());
            }
            payload[30..62].copy_from_slice(&fixed_string::<32>("ArmaTAK"));
            payload[62..94].copy_from_slice(&fixed_string::<32>(&s.camera));
            (CAMERA_COMPONENT_ID, 259, 92, payload)
        }
        _ => return Vec::new(),
    };
    let sequence = &mut seq[usize::from(component == CAMERA_COMPONENT_ID)];
    let [low, high] = q.command.to_le_bytes();
    vec![
        frame(sequence, s.system, component, 77, 143, &[low, high, 0]),
        frame(sequence, s.system, component, id, extra, &payload),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "00112233-4455-4677-8899-aabbccddeeff";
    const SAMPLE: &str = r#"[1,"00112233-4455-4677-8899-aabbccddeeff",2,250,7,1,"FPV",[0,0,120,20,1,2,-3],[0,10,90],[0,0,100]]"#;

    #[test]
    fn parses_versioned_sqf_sample_with_real_zero_coordinates() {
        let sample = ObservationSample::from_arma(SAMPLE.into()).unwrap();
        assert_eq!(sample.uuid, Uuid::parse_str(UUID).unwrap());
        assert_eq!(sample.generation, 2);
        assert_eq!(sample.position.unwrap(), [0., 0., 120., 20., 1., 2., -3.]);
        assert_eq!(sample.home.unwrap(), [0., 0., 100.]);
        let empty = SAMPLE.replace("[0,0,120,20,1,2,-3],[0,10,90],[0,0,100]", "[],[],[]");
        let sample = ObservationSample::from_arma(empty).unwrap();
        assert!(sample.position.is_none() && sample.attitude.is_none() && sample.home.is_none());
    }

    #[test]
    fn rejects_invalid_identity_coordinates_and_array_shape() {
        for bad in [
            SAMPLE.replacen("[1,", "[2,", 1),
            SAMPLE.replace(UUID, "bad"),
            SAMPLE.replace(",7,1,", ",0,1,"),
            SAMPLE.replace("[0,0,100]", "[91,0,100]"),
            SAMPLE.replace("[0,10,90]", "[0,10,361]"),
            SAMPLE.replace("[0,10,90]", "[0,10]"),
        ] {
            assert!(ObservationSample::from_arma(bad).is_err());
        }
        assert!(optional_array::<3>(vec![0.0, f64::NAN, 0.0]).is_err());
    }

    #[test]
    fn handles_truncated_queries_and_rejects_bad_crc_and_mutation() {
        let mut payload = [0; 33];
        payload[..4].copy_from_slice(&259f32.to_le_bytes());
        payload[28..30].copy_from_slice(&512u16.to_le_bytes());
        payload[30] = 7;
        let mut sequence = 255;
        let query = frame(&mut sequence, 255, 190, 76, 152, &payload);
        assert_eq!(query[1], 31);
        assert_eq!(sequence, 0);
        let parsed = read_query(&query).unwrap();
        assert_eq!(parsed.command, 512);
        assert_eq!(parsed.component, 0);
        let sample = ObservationSample::from_arma(SAMPLE.into()).unwrap();
        let mut sequences = [0, 0];
        let reply = answer(&mut sequences, &sample, parsed);
        assert_eq!(reply[0][4..8], [0, 7, 100, 77]);
        assert_eq!(reply[1][4..10], [1, 7, 100, 3, 1, 0]);
        assert_eq!(&reply[1][72..75], b"FPV");

        let mut damaged = query.clone();
        damaged[10] ^= 1;
        assert!(read_query(&damaged).is_none());
        assert!(read_query(&query[..query.len() - 1]).is_none());
        payload[28..30].copy_from_slice(&400u16.to_le_bytes());
        let command = frame(&mut sequence, 255, 190, 76, 152, &payload);
        assert!(answer(&mut sequences, &sample, read_query(&command).unwrap()).is_empty());
    }

    #[test]
    fn loopback_delivers_telemetry_and_rejects_stale_or_conflicting_sources() {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(peer.local_addr().unwrap()).unwrap();
        socket.set_nonblocking(true).unwrap();
        let mut session = Observation {
            socket,
            peer: peer.local_addr().unwrap(),
            current: None,
            identities: [None; 251],
            sequences: [[0; 2]; 251],
        };
        let sample = ObservationSample::from_arma(SAMPLE.into()).unwrap();
        assert_eq!(session.send(sample), "OK");
        let mut packets = Vec::new();
        let mut buffer = [0; 256];
        for _ in 0..6 {
            let size = peer.recv(&mut buffer).unwrap();
            packets.push(buffer[..size].to_vec());
        }
        assert_eq!(
            packets.iter().map(|p| p[7]).collect::<Vec<_>>(),
            [0, 1, 33, 30, 242, 0]
        );
        assert_eq!(packets[2][10..14], 250u32.to_le_bytes());
        assert_eq!(packets[2][30..36], [100, 0, 200, 0, 212, 254]);
        assert_eq!(packets[5][4..7], [0, 7, CAMERA_COMPONENT_ID]);

        let sample = ObservationSample::from_arma(SAMPLE.into()).unwrap();
        assert_eq!(session.send(sample), "STALE_SAMPLE");
        let other = SAMPLE.replace(UUID, "12345678-aaaa-bbbb-cccc-000000000001");
        let sample = ObservationSample::from_arma(other).unwrap();
        assert_eq!(session.send(sample), "SYSTEM_ID_CONFLICT");
        let next = SAMPLE
            .replace(",2,250,", ",3,251,")
            .replace("FPV", "Turret");
        let sample = ObservationSample::from_arma(next).unwrap();
        assert_eq!(session.send(sample), "OK");
    }

    /// COMMAND_LONG from the ground station (255/190) as MAVLink 2.
    fn query_v2(command: u16, target: u8, component: u8, param1: f32) -> Vec<u8> {
        let mut payload = [0; 33];
        payload[..4].copy_from_slice(&param1.to_le_bytes());
        payload[28..30].copy_from_slice(&command.to_le_bytes());
        payload[30] = target;
        payload[31] = component;
        frame(&mut 0, 255, 190, 76, 152, &payload)
    }

    /// The same query as MAVLink 1.
    fn query_v1(command: u16, target: u8, component: u8, param1: f32) -> Vec<u8> {
        let mut bytes = vec![0xfe, 33, 0, 255, 190, 76];
        let mut payload = [0; 33];
        payload[..4].copy_from_slice(&param1.to_le_bytes());
        payload[28..30].copy_from_slice(&command.to_le_bytes());
        payload[30] = target;
        payload[31] = component;
        bytes.extend_from_slice(&payload);
        let crc = mavlink_crc(&bytes[1..], 152);
        bytes.extend_from_slice(&crc.to_le_bytes());
        bytes
    }

    fn sample(text: &str) -> ObservationSample {
        ObservationSample::from_arma(text.into()).unwrap()
    }

    fn reply_ids(reply: &[Vec<u8>]) -> Vec<(u8, u32)> {
        reply
            .iter()
            .map(|p| (p[6], u32::from(p[7]) | u32::from(p[8]) << 8 | u32::from(p[9]) << 16))
            .collect()
    }

    /// Each discovery request gets an ACK and its message; requests for
    /// another system, an unknown component, or a home that was not sent
    /// get nothing. MAVLink 1 queries are read too.
    #[test]
    fn answers_each_discovery_request() {
        let s = sample(SAMPLE);
        let mut seq = [0, 0];
        let ask = |seq: &mut [u8; 2], q: Vec<u8>| answer(seq, &s, read_query(&q).unwrap());
        let version = ask(&mut seq, query_v2(520, 7, 1, 0.0));
        assert_eq!(reply_ids(&version), [(1, 77), (1, 148)]);
        assert_eq!(&version[1][10 + 60..10 + 76], s.uuid.as_bytes());
        assert_eq!(reply_ids(&ask(&mut seq, query_v2(521, 7, 100, 0.0))), [(100, 77), (100, 259)]);
        let home = ask(&mut seq, query_v1(512, 7, 0, 242.0));
        assert_eq!(reply_ids(&home), [(1, 77), (1, 242)]);
        assert_eq!(home[1][10 + 8..10 + 12], 100_000i32.to_le_bytes(), "home MSL in mm");
        assert!(ask(&mut seq, query_v2(520, 8, 1, 0.0)).is_empty(), "another system");
        assert!(ask(&mut seq, query_v2(520, 7, 50, 0.0)).is_empty(), "unknown component");
        let no_home = sample(&SAMPLE.replace("[0,0,100]]", "[]]"));
        assert!(answer(&mut seq, &no_home, read_query(&query_v2(512, 7, 1, 242.0)).unwrap()).is_empty());
        assert!(read_query(&[0x55; 20]).is_none());
    }

    fn session(peer: SocketAddr) -> Observation {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(peer).unwrap();
        socket.set_nonblocking(true).unwrap();
        Observation {
            socket,
            peer,
            current: None,
            identities: [None; 251],
            sequences: [[0; 2]; 251],
        }
    }

    fn receive_all(peer: &UdpSocket) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        let mut buffer = [0; 512];
        while let Ok(size) = peer.recv(&mut buffer) {
            packets.push(buffer[..size].to_vec());
        }
        packets
    }

    /// Queries waiting from the peer are answered after the telemetry;
    /// junk and datagrams from elsewhere are ignored, and so are queries
    /// that arrive with a new generation (the source switched).
    #[test]
    fn loopback_answers_queued_queries_only_from_the_peer() {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(std::time::Duration::from_millis(300))).unwrap();
        let mut session = session(peer.local_addr().unwrap());
        let ours = session.socket.local_addr().unwrap();
        let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
        stranger.send_to(&query_v2(520, 7, 1, 0.0), ours).unwrap();
        peer.send_to(&[0x55; 12], ours).unwrap();
        peer.send_to(&query_v2(520, 7, 1, 0.0), ours).unwrap();
        // Telemetry without position, attitude or home: heartbeats and status.
        let bare = SAMPLE.replace("[0,0,120,20,1,2,-3],[0,10,90],[0,0,100]", "[],[],[]");
        assert_eq!(session.send(sample(&bare)), "OK");
        let ids: Vec<u8> = receive_all(&peer).iter().map(|p| p[7]).collect();
        assert_eq!(ids, [0, 1, 0, 77, 148], "telemetry, then one answer");

        // A new generation: the pending query belongs to the old source.
        peer.send_to(&query_v2(520, 7, 1, 0.0), ours).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(session.send(sample(&bare.replace(",2,250,", ",3,10,"))), "OK");
        let ids: Vec<u8> = receive_all(&peer).iter().map(|p| p[7]).collect();
        assert_eq!(ids, [0, 1, 0]);
    }

    /// A peer that is gone (closed port) makes the send fail.
    #[test]
    fn closed_peer_reports_a_socket_error() {
        let closed = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let mut session = session(closed);
        assert_eq!(session.send(sample(SAMPLE)), "SOCKET_IO_FAILED");
    }

    /// The `uas:` commands around one session; the only test that uses
    /// the shared session.
    #[test]
    fn commands_start_send_and_stop_one_session() {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer_addr = peer.local_addr().unwrap().to_string();
        assert_eq!(start_observation("nope".into(), peer_addr.clone()), "INVALID_ADDRESS");
        assert_eq!(start_observation("127.0.0.1:0".into(), "0.0.0.0:9".into()), "INVALID_PEER");
        assert_eq!(start_observation("127.0.0.1:0".into(), "[::1]:9".into()), "INVALID_PEER");
        // The port is held by `peer`.
        assert_eq!(start_observation(peer_addr.clone(), peer_addr.clone()), "BIND_FAILED");
        // Link-local without an interface cannot be connected to.
        #[cfg(target_os = "linux")]
        assert_eq!(start_observation("[::]:0".into(), "[fe80::1]:9".into()), "SOCKET_SETUP_FAILED");
        assert_eq!(stop_observation(), "OK");
        assert_eq!(send_observation(sample(SAMPLE)), "NOT_STARTED");
        assert_eq!(start_observation("127.0.0.1:0".into(), peer_addr.clone()), "OK");
        assert_eq!(start_observation("127.0.0.1:0".into(), peer_addr.clone()), "ALREADY_STARTED");
        assert_eq!(send_observation(sample(SAMPLE)), "OK");
        assert_eq!(stop_observation(), "OK");
        assert_eq!(send_observation(sample(SAMPLE)), "NOT_STARTED");
        // Leaving the mission releases a session left running, once.
        assert_eq!(start_observation("127.0.0.1:0".into(), peer_addr), "OK");
        assert!(release());
        assert!(!release());
        assert_eq!(send_observation(sample(SAMPLE)), "NOT_STARTED");
    }
}
