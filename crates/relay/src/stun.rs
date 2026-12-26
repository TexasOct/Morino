//! Minimal RFC 5389 STUN Binding reflector and client probe helpers.
//!
//! `is::stun::StunMessage::parse()` only accepts authenticated ICE connectivity
//! checks (requiring `MESSAGE-INTEGRITY`, `USERNAME`, and `PRIORITY`). This
//! module handles plain unauthenticated Binding Requests/Responses used to
//! discover server-reflexive UDP addresses before ICE checks begin.
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

use tokio::{net::UdpSocket, sync::watch, task::JoinHandle};
use url::Url;

pub const STUN_MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];
const STUN_MAGIC_U32: u32 = 0x2112_A442;
const MSG_BINDING_REQUEST: u16 = 0x0001;
const MSG_BINDING_RESPONSE: u16 = 0x0101;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// Returns `true` if `buf` looks like an RFC 5389 STUN packet (RFC 7983 prefix + magic cookie).
pub fn is_stun_bytes(buf: &[u8]) -> bool {
    buf.len() >= 20 && buf[0] <= 3 && buf[4..8] == STUN_MAGIC_COOKIE
}

/// Generate a random 96-bit STUN transaction ID.
pub fn random_tx_id() -> io::Result<[u8; 12]> {
    let mut tx_id = [0u8; 12];
    getrandom::fill(&mut tx_id).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(tx_id)
}

/// Encode an RFC 5389 STUN Binding Request with no attributes.
pub fn encode_binding_request(tx_id: [u8; 12]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[0..2].copy_from_slice(&MSG_BINDING_REQUEST.to_be_bytes());
    out[2..4].copy_from_slice(&0u16.to_be_bytes());
    out[4..8].copy_from_slice(&STUN_MAGIC_COOKIE);
    out[8..20].copy_from_slice(&tx_id);
    out
}

/// Parse a STUN Binding Request and return its transaction ID.
pub fn parse_binding_request(buf: &[u8]) -> Option<[u8; 12]> {
    if !is_stun_bytes(buf) {
        return None;
    }
    let msg_type = u16::from_be_bytes([buf[0], buf[1]]);
    if msg_type != MSG_BINDING_REQUEST {
        return None;
    }
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    if msg_len % 4 != 0 || 20 + msg_len > buf.len() {
        return None;
    }
    let mut tx_id = [0u8; 12];
    tx_id.copy_from_slice(&buf[8..20]);
    Some(tx_id)
}

/// Encode an RFC 5389 STUN Binding Success Response with `XOR-MAPPED-ADDRESS`.
pub fn encode_binding_response(tx_id: [u8; 12], mapped: SocketAddr) -> Vec<u8> {
    let attr_value_len: u16 = match mapped.ip() {
        IpAddr::V4(_) => 8,
        IpAddr::V6(_) => 20,
    };
    let body_len = 4 + attr_value_len;
    let mut out = Vec::with_capacity(20 + body_len as usize);
    out.extend_from_slice(&MSG_BINDING_RESPONSE.to_be_bytes());
    out.extend_from_slice(&body_len.to_be_bytes());
    out.extend_from_slice(&STUN_MAGIC_COOKIE);
    out.extend_from_slice(&tx_id);
    out.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
    out.extend_from_slice(&attr_value_len.to_be_bytes());
    out.push(0); // reserved
    let x_port = mapped.port() ^ ((STUN_MAGIC_U32 >> 16) as u16);
    match mapped.ip() {
        IpAddr::V4(ip) => {
            out.push(0x01);
            out.extend_from_slice(&x_port.to_be_bytes());
            let x_ip = u32::from(ip) ^ STUN_MAGIC_U32;
            out.extend_from_slice(&x_ip.to_be_bytes());
        }
        IpAddr::V6(ip) => {
            out.push(0x02);
            out.extend_from_slice(&x_port.to_be_bytes());
            let mut key = [0u8; 16];
            key[0..4].copy_from_slice(&STUN_MAGIC_COOKIE);
            key[4..16].copy_from_slice(&tx_id);
            let octets = ip.octets();
            for i in 0..16 {
                out.push(octets[i] ^ key[i]);
            }
        }
    }
    out
}

/// Parse a STUN Binding Success Response matching `expected_tx_id`, preferring `XOR-MAPPED-ADDRESS`.
pub fn parse_binding_response(buf: &[u8], expected_tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if !is_stun_bytes(buf) {
        return None;
    }
    let msg_type = u16::from_be_bytes([buf[0], buf[1]]);
    if msg_type != MSG_BINDING_RESPONSE {
        return None;
    }
    if &buf[8..20] != expected_tx_id {
        return None;
    }
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    if msg_len % 4 != 0 || 20 + msg_len > buf.len() {
        return None;
    }
    let mut offset = 20usize;
    let end = 20 + msg_len;
    let mut mapped_fallback = None;
    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([buf[offset], buf[offset + 1]]);
        let attr_len = u16::from_be_bytes([buf[offset + 2], buf[offset + 3]]) as usize;
        offset += 4;
        if offset + attr_len > end {
            return None;
        }
        let val = &buf[offset..offset + attr_len];
        if attr_type == ATTR_XOR_MAPPED_ADDRESS {
            if let Some(addr) = parse_addr_attr(val, true, expected_tx_id) {
                return Some(addr);
            }
        } else if attr_type == ATTR_MAPPED_ADDRESS && mapped_fallback.is_none() {
            mapped_fallback = parse_addr_attr(val, false, expected_tx_id);
        }
        // Attributes are padded to 4-byte boundaries.
        let padded = (attr_len + 3) & !3;
        offset = offset.saturating_add(padded);
    }
    mapped_fallback
}

fn parse_addr_attr(val: &[u8], xor: bool, tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if val.len() < 4 {
        return None;
    }
    let family = val[1];
    let raw_port = u16::from_be_bytes([val[2], val[3]]);
    let port = if xor {
        raw_port ^ ((STUN_MAGIC_U32 >> 16) as u16)
    } else {
        raw_port
    };
    match family {
        0x01 if val.len() >= 8 => {
            let raw_ip = u32::from_be_bytes([val[4], val[5], val[6], val[7]]);
            let ip = if xor { raw_ip ^ STUN_MAGIC_U32 } else { raw_ip };
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port))
        }
        0x02 if val.len() >= 20 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&val[4..20]);
            if xor {
                let mut key = [0u8; 16];
                key[0..4].copy_from_slice(&STUN_MAGIC_COOKIE);
                key[4..16].copy_from_slice(tx_id);
                for i in 0..16 {
                    octets[i] ^= key[i];
                }
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

/// Resolve an advertised STUN endpoint against the relay URL when only `:port` is provided.
pub fn resolve_stun_target(advertised: &str, relay_url: &str) -> Option<String> {
    let trimmed = advertised.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(port_part) = trimmed.strip_prefix(':') {
        let port: u16 = port_part.parse().ok()?;
        let parsed = Url::parse(relay_url.trim()).ok()?;
        let host = parsed.host_str()?;
        let clean_host = host.trim_matches(['[', ']']);
        if clean_host.contains(':') {
            return Some(format!("[{clean_host}]:{port}"));
        }
        return Some(format!("{clean_host}:{port}"));
    }
    Some(trimmed.to_owned())
}

/// Run a minimal RFC 5389 UDP STUN Binding reflector until `stop_rx` turns `true`.
pub fn spawn_stun_server(socket: UdpSocket, mut stop_rx: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        loop {
            tokio::select! {
                biased;
                () = async { let _ = stop_rx.wait_for(|stop| *stop).await; } => break,
                result = socket.recv_from(&mut buf) => {
                    let Ok((len, peer)) = result else {
                        continue;
                    };
                    if let Some(tx_id) = parse_binding_request(&buf[..len]) {
                        let resp = encode_binding_response(tx_id, peer);
                        let _ = socket.send_to(&resp, peer).await;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    use tokio::{net::UdpSocket, sync::watch};

    use super::{
        encode_binding_request, encode_binding_response, parse_binding_request,
        parse_binding_response, resolve_stun_target, spawn_stun_server,
    };

    #[test]
    fn round_trips_ipv4_and_ipv6_binding_messages_and_rejects_wrong_tx_id() {
        let tx_id = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let req = encode_binding_request(tx_id);
        assert_eq!(parse_binding_request(&req), Some(tx_id));

        let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42)), 51234);
        let resp_v4 = encode_binding_response(tx_id, v4);
        assert_eq!(parse_binding_response(&resp_v4, &tx_id), Some(v4));

        let v6 = SocketAddr::new(
            IpAddr::V6(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 7)),
            42000,
        );
        let resp_v6 = encode_binding_response(tx_id, v6);
        assert_eq!(parse_binding_response(&resp_v6, &tx_id), Some(v6));

        let wrong_tx = [9u8; 12];
        assert_eq!(parse_binding_response(&resp_v4, &wrong_tx), None);
        assert_eq!(parse_binding_request(&resp_v4), None);
    }

    #[test]
    fn resolves_port_only_stun_targets_from_relay_url() {
        assert_eq!(
            resolve_stun_target(":8787", "https://relay.example.com:8443").as_deref(),
            Some("relay.example.com:8787")
        );
        assert_eq!(
            resolve_stun_target(":8787", "http://127.0.0.1:9000").as_deref(),
            Some("127.0.0.1:8787")
        );
        assert_eq!(
            resolve_stun_target(":8787", "http://[::1]:9000").as_deref(),
            Some("[::1]:8787")
        );
        assert_eq!(
            resolve_stun_target("stun.example.net:3478", "https://relay.example.com").as_deref(),
            Some("stun.example.net:3478")
        );
    }

    #[tokio::test]
    async fn stun_server_reflects_loopback_peer_address() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = spawn_stun_server(server_sock, stop_rx);

        let client_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let expected_addr = client_sock.local_addr().unwrap();
        let tx_id = [0xAA; 12];
        let req = encode_binding_request(tx_id);
        client_sock.send_to(&req, server_addr).await.unwrap();

        let mut buf = [0u8; 256];
        let (len, from) = client_sock.recv_from(&mut buf).await.unwrap();
        assert_eq!(from, server_addr);
        assert_eq!(
            parse_binding_response(&buf[..len], &tx_id),
            Some(expected_addr)
        );

        stop_tx.send_replace(true);
        task.await.unwrap();
    }
}
