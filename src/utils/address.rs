use std::net::{IpAddr, UdpSocket};

pub fn get_local_address() -> String {
    fn get_local_ip() -> Result<IpAddr, String> {
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
        socket.connect("8.8.8.8:80").map_err(|e| e.to_string())?;
        socket
            .local_addr()
            .map(|addr| addr.ip())
            .map_err(|e| e.to_string())
    }

    let parsed_data = get_local_ip();

    match parsed_data {
        Ok(ip) => {
            return format!("ws://{}:4152", ip.to_string());
        }
        Err(_) => {
            return "not provided".to_string();
        }
    }
}

/// Local IPv4 of the interface that routes to `peer`: no packet is sent,
/// the socket is only connected so the OS picks the route.
fn route_ipv4(peer: std::net::Ipv4Addr) -> Option<std::net::Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect((peer, 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// Host part of `host`, `host:port` or `[v6]:port`, if it is an IPv4
/// literal. Names are not resolved, so the call never blocks on DNS.
fn peer_ipv4(peer: &str) -> Option<std::net::Ipv4Addr> {
    let host = peer.trim();
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    host.parse().ok()
}

/// `uas:lan_ip [peer]`: `OK <ipv4>` of this machine as seen from the LAN.
/// Prefers the route to `peer` (the EUD address), then the default route.
pub fn lan_ip(peer: String) -> String {
    crate::uas::guarded("lan_ip", || lan_ip_inner(peer))
}

fn lan_ip_inner(peer: String) -> String {
    let routed = peer_ipv4(&peer)
        .filter(|p| !p.is_loopback() && !p.is_unspecified())
        .and_then(route_ipv4)
        .or_else(|| route_ipv4(std::net::Ipv4Addr::new(8, 8, 8, 8)));
    match routed {
        Some(ip) => format!("OK {ip}"),
        None => "ERR_NO_LAN_ADDRESS".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_host_is_parsed_without_dns() {
        assert_eq!(
            peer_ipv4("192.168.1.20:14550"),
            Some([192, 168, 1, 20].into())
        );
        assert_eq!(peer_ipv4(" 10.0.0.5 "), Some([10, 0, 0, 5].into()));
        assert_eq!(peer_ipv4("phone.local:14550"), None);
        assert_eq!(peer_ipv4(""), None);
    }

    #[test]
    fn lan_ip_is_never_loopback() {
        for peer in ["127.0.0.1:14550", "", "garbage", "0.0.0.0"] {
            let r = lan_ip(peer.into());
            assert!(r == "ERR_NO_LAN_ADDRESS" || r.starts_with("OK "), "{r}");
            assert!(!r.contains("127."), "{r}");
        }
    }
}
