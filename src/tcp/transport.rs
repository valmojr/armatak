use log::info;
use rustls::{ClientConnection, StreamOwned};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use super::config::ConnectionConfig;
use super::tls::{connect_mtls, enroll_and_connect};

const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(10);

pub enum TransportStream {
    Plain(TcpStream),
    Mtls(StreamOwned<ClientConnection, TcpStream>),
}

impl TransportStream {
    pub fn write_message(&mut self, message: &[u8]) -> Result<(), std::io::Error> {
        match self {
            Self::Plain(stream) => {
                stream.write_all(message)?;
                stream.flush()
            }
            Self::Mtls(stream) => {
                stream.write_all(message)?;
                stream.flush()
            }
        }
    }
}

/// Result of draining whatever the server has sent without blocking.
pub enum ReadStatus {
    /// Connection is still open; carries the number of bytes discarded.
    Open(usize),
    /// Server closed the connection or the socket errored.
    Closed(String),
}

fn drain_nonblocking<R: Read>(reader: &mut R) -> ReadStatus {
    let mut buf = [0u8; 4096];
    let mut total = 0;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return ReadStatus::Closed("server closed the connection (EOF)".to_string()),
            Ok(n) => total += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return ReadStatus::Open(total),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return ReadStatus::Closed(e.to_string()),
        }
    }
}

impl TransportStream {
    /// Reads and discards pending inbound data so a server-side close is noticed
    /// before the next write. Never blocks.
    pub fn poll_inbound(&mut self) -> ReadStatus {
        let socket = match self {
            Self::Plain(stream) => &*stream,
            Self::Mtls(stream) => &stream.sock,
        };
        if let Err(e) = socket.set_nonblocking(true) {
            return ReadStatus::Closed(format!("failed to set non-blocking mode: {}", e));
        }
        let status = match self {
            Self::Plain(stream) => drain_nonblocking(stream),
            Self::Mtls(stream) => drain_nonblocking(stream),
        };
        let socket = match self {
            Self::Plain(stream) => &*stream,
            Self::Mtls(stream) => &stream.sock,
        };
        if let Err(e) = socket.set_nonblocking(false) {
            return ReadStatus::Closed(format!("failed to restore blocking mode: {}", e));
        }
        status
    }
}

fn connect_plain(address: &str) -> Result<TransportStream, String> {
    let socket_addr: SocketAddr = address
        .to_socket_addrs()
        .map_err(|e| format!("failed to resolve {}: {}", address, e))?
        .next()
        .ok_or_else(|| {
            format!(
                "failed to resolve {}: no socket addresses returned",
                address
            )
        })?;

    info!(
        "Opening plain TCP connection to {} (resolved={}) with timeout {:?}",
        address, socket_addr, TCP_CONNECT_TIMEOUT
    );

    let stream = TcpStream::connect_timeout(&socket_addr, TCP_CONNECT_TIMEOUT)
        .map_err(|e| format!("failed to connect to {}: {}", address, e))?;
    stream
        .set_read_timeout(Some(SOCKET_IO_TIMEOUT))
        .map_err(|e| format!("failed to set read timeout on {}: {}", address, e))?;
    stream
        .set_write_timeout(Some(SOCKET_IO_TIMEOUT))
        .map_err(|e| format!("failed to set write timeout on {}: {}", address, e))?;

    Ok(TransportStream::Plain(stream))
}

pub fn connect_stream(config: &ConnectionConfig) -> Result<TransportStream, String> {
    info!("connect_stream invoked for {}", config.describe());
    match config {
        ConnectionConfig::Plain { address } => connect_plain(address),
        ConnectionConfig::Mtls {
            address,
            server_name,
            ca_cert_path,
            client_cert_path,
            client_key_path,
        } => connect_mtls(
            address,
            server_name,
            ca_cert_path,
            client_cert_path,
            client_key_path,
        ),
        ConnectionConfig::EnrollMtls {
            host,
            server_name,
            enroll_port,
            username,
            password,
            client_uid,
        } => enroll_and_connect(
            host,
            server_name,
            enroll_port,
            username,
            password,
            client_uid,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn poll_inbound_detects_server_close_without_blocking() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let mut stream = TransportStream::Plain(client);

        assert!(matches!(stream.poll_inbound(), ReadStatus::Open(0)));

        drop(server);
        std::thread::sleep(Duration::from_millis(100));
        assert!(matches!(stream.poll_inbound(), ReadStatus::Closed(_)));
    }
}
