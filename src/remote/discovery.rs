use super::protocol::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiscoveryQuery {
    pub magic: String,
    pub version: u32,
    pub client_id: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiscoveryResponse {
    pub magic: String,
    pub version: u32,
    pub remote_id: String,
    pub remote_name: String,
    pub control_port: u16,
    pub busy: bool,
}
#[derive(Clone, Debug)]
pub struct RawDiscovery {
    pub remote_id: String,
    pub remote_name: String,
    pub addr: SocketAddr,
    pub busy: bool,
}

pub fn encode_query(client_id: &str) -> Vec<u8> {
    serde_json::to_vec(&DiscoveryQuery {
        magic: DISCOVERY_MAGIC.into(),
        version: PROTOCOL_VERSION,
        client_id: client_id.to_owned(),
    })
    .unwrap_or_default()
}
pub fn decode_query(data: &[u8]) -> Option<DiscoveryQuery> {
    let q: DiscoveryQuery = serde_json::from_slice(data).ok()?;
    if q.magic == DISCOVERY_MAGIC && q.version == PROTOCOL_VERSION {
        Some(q)
    } else {
        None
    }
}
pub fn encode_response(resp: &DiscoveryResponse) -> Vec<u8> {
    serde_json::to_vec(resp).unwrap_or_default()
}
pub fn decode_response(data: &[u8]) -> Option<DiscoveryResponse> {
    let r: DiscoveryResponse = serde_json::from_slice(data).ok()?;
    if r.magic == DISCOVERY_MAGIC
        && r.version == PROTOCOL_VERSION
        && is_hex_id(&r.remote_id)
        && r.control_port > 0
        && r.remote_name.len() <= 200
    {
        Some(r)
    } else {
        None
    }
}

fn broadcast_targets(port: u16) -> Vec<SocketAddr> {
    let mut targets = vec![SocketAddr::from(([255, 255, 255, 255], port))];
    if let Ok(addrs) = if_addrs::get_if_addrs() {
        for iface in addrs {
            if iface.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                let bcast = v4
                    .broadcast
                    .unwrap_or_else(|| Ipv4Addr::from(u32::from(v4.ip) | !u32::from(v4.netmask)));
                let addr = SocketAddr::from((bcast, port));
                if !targets.contains(&addr) {
                    targets.push(addr);
                }
            }
        }
    }
    targets
}

pub fn scan(client_id: &str, timeout: Duration) -> Vec<RawDiscovery> {
    let socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let _ = socket.set_broadcast(true);
    let _ = socket.set_read_timeout(Some(Duration::from_millis(200)));
    let query = encode_query(client_id);
    for target in broadcast_targets(DISCOVERY_PORT) {
        let _ = socket.send_to(&query, target);
    }
    let deadline = Instant::now() + timeout;
    let mut found: HashMap<String, RawDiscovery> = HashMap::new();
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline {
        match socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                if let Some(resp) = decode_response(&buf[..n]) {
                    found.entry(resp.remote_id.clone()).or_insert(RawDiscovery {
                        remote_id: resp.remote_id,
                        remote_name: resp.remote_name,
                        addr: SocketAddr::from((from.ip(), resp.control_port)),
                        busy: resp.busy,
                    });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
    }
    found.into_values().collect()
}

/// Candidate `IP:port` strings other machines can use to reach a remote
/// listening on `bind_addr` (e.g. `0.0.0.0:47822`). Used to show a usable
/// manual-connect address instead of the wildcard bind address.
pub fn lan_addresses(bind_addr: &str) -> Vec<String> {
    let Some((host, port_str)) = bind_addr.rsplit_once(':') else {
        return Vec::new();
    };
    let Ok(port) = port_str.parse::<u16>() else {
        return Vec::new();
    };
    if port == 0 {
        return Vec::new();
    }
    if !(host.is_empty() || host == "0.0.0.0" || host == "::" || host == "[::]") {
        return vec![bind_addr.to_owned()];
    }
    let mut out = Vec::new();
    if let Ok(addrs) = if_addrs::get_if_addrs() {
        for iface in addrs {
            if iface.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                let s = format!("{}:{port}", v4.ip);
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    out.sort();
    out
}

/// Host IP part of `IP:port` (no DNS resolution).
fn host_ip(addr: &str) -> Option<IpAddr> {
    let host = if let Some(rest) = addr.strip_prefix('[') {
        rest.split_once(']').map(|(h, _)| h)?
    } else {
        addr.rsplit_once(':').map(|(h, _)| h)?
    };
    host.parse().ok()
}

fn probe_remote(
    client_id: &str,
    remote_id: &str,
    ip: IpAddr,
    timeout: Duration,
) -> Option<RawDiscovery> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    let step = Duration::from_millis(200).min(timeout);
    let _ = socket.set_read_timeout(Some(step));
    let query = encode_query(client_id);
    let _ = socket.send_to(&query, SocketAddr::new(ip, DISCOVERY_PORT));
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline {
        match socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                if let Some(resp) = decode_response(&buf[..n])
                    && resp.remote_id == remote_id
                {
                    return Some(RawDiscovery {
                        remote_id: resp.remote_id,
                        remote_name: resp.remote_name,
                        addr: SocketAddr::from((from.ip(), resp.control_port)),
                        busy: resp.busy,
                    });
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }
    }
    None
}

/// Find a specific remote's current address: first ask its last known host
/// directly (cheap, works when broadcast is blocked), then fall back to a
/// LAN broadcast scan (handles IP changes). Used when auto-reconnect fails
/// because the remote restarted on a different port/address.
pub fn find_remote(
    client_id: &str,
    remote_id: &str,
    addr_hint: &str,
    timeout: Duration,
) -> Option<RawDiscovery> {
    if let Some(ip) = host_ip(addr_hint) {
        let probe_timeout = timeout.min(Duration::from_millis(600));
        if let Some(found) = probe_remote(client_id, remote_id, ip, probe_timeout) {
            return Some(found);
        }
    }
    scan(client_id, timeout)
        .into_iter()
        .find(|r| r.remote_id == remote_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_roundtrips() {
        let q = decode_query(&encode_query("abc")).unwrap();
        assert_eq!(q.client_id, "abc");
        assert!(decode_query(b"{\"magic\":\"nope\"}").is_none());
        let resp = DiscoveryResponse {
            magic: DISCOVERY_MAGIC.into(),
            version: PROTOCOL_VERSION,
            remote_id: random_id(),
            remote_name: "laptop".into(),
            control_port: 1234,
            busy: false,
        };
        let back = decode_response(&encode_response(&resp)).unwrap();
        assert_eq!(back.remote_name, "laptop");
        assert_eq!(back.control_port, 1234);
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;

    #[test]
    fn response_rejections() {
        let mut bad = DiscoveryResponse {
            magic: DISCOVERY_MAGIC.into(),
            version: PROTOCOL_VERSION,
            remote_id: random_id(),
            remote_name: "ok".into(),
            control_port: 1234,
            busy: false,
        };
        bad.remote_id = "not-hex".into();
        assert!(decode_response(&encode_response(&bad)).is_none());
        let mut bad = bad.clone();
        bad.remote_id = random_id();
        bad.control_port = 0;
        assert!(decode_response(&encode_response(&bad)).is_none());
        let mut bad = bad.clone();
        bad.control_port = 1234;
        bad.version = 99;
        assert!(decode_response(&encode_response(&bad)).is_none());
        let mut bad = bad.clone();
        bad.version = PROTOCOL_VERSION;
        bad.remote_name = "x".repeat(201);
        assert!(decode_response(&encode_response(&bad)).is_none());
        assert!(decode_response(b"garbage").is_none());
    }

    #[test]
    fn lan_addresses_handles_wildcard_and_specific_binds() {
        assert!(lan_addresses("0.0.0.0:0").is_empty());
        assert_eq!(
            lan_addresses("127.0.0.1:47822"),
            vec!["127.0.0.1:47822".to_string()]
        );
        // 0.0.0.0 lists only real non-loopback IPv4 addresses with the port.
        for addr in lan_addresses("0.0.0.0:47822") {
            assert!(addr.ends_with(":47822"));
            assert!(!addr.starts_with("127."));
        }
    }
}
