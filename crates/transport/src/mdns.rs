//! Pure-Rust RFC 6762 / RFC 6763 mDNS responder and browser for `_morino._tcp.local.`.
//!
//! Advertises only non-secret discovery metadata (`v`, `name`, `pin`, `pairing`, `backend`).
//! Tokens, pairing codes, and certificates never traverse mDNS.
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use socket2::{Domain, Protocol, Socket, Type};

pub const MDNS_SERVICE_TYPE: &str = "_morino._tcp.local";
pub const MDNS_MULTICAST_V4: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const MDNS_PORT: u16 = 5353;

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;
const CLASS_FLUSH: u16 = 0x8001;
const DEFAULT_TTL: u32 = 120;

/// Non-secret discovery metadata published via `_morino._tcp.local.` TXT/SRV/A records.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MdnsServiceRecord {
    pub instance_name: String,
    pub host_name: String,
    pub port: u16,
    pub pin: String,
    pub pairing_active: bool,
    pub backend_id_short: Option<String>,
    pub ipv4_addrs: Vec<Ipv4Addr>,
}

impl MdnsServiceRecord {
    pub fn fq_instance(&self) -> String {
        format!(
            "{}.{}",
            sanitize_label(&self.instance_name),
            MDNS_SERVICE_TYPE
        )
    }

    pub fn fq_host(&self) -> String {
        let base = sanitize_label(&self.host_name);
        if base.to_ascii_lowercase().ends_with(".local") {
            base
        } else {
            format!("{base}.local")
        }
    }

    pub fn txt_entries(&self) -> Vec<String> {
        let mut out = vec![
            "v=1".to_owned(),
            format!("name={}", self.instance_name.trim()),
            format!("pin={}", self.pin.trim()),
            format!("pairing={}", if self.pairing_active { "1" } else { "0" }),
        ];
        if let Some(backend) = self
            .backend_id_short
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            out.push(format!("backend={backend}"));
        }
        out
    }
}

fn sanitize_label(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ' '))
        .take(48)
        .collect();
    if cleaned.trim().is_empty() {
        "morino-host".to_owned()
    } else {
        cleaned.trim().replace(' ', "-")
    }
}

/// Event emitted incrementally by [`MdnsBrowser`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MdnsPeerEvent {
    Upserted(MdnsServiceRecord),
}

fn is_virtual_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "docker", "virbr", "br-", "bridge", "veth", "podman", "cni", "flannel", "feth", "awdl",
        "llw", "anpi", "ap",
    ];
    PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn is_fake_ip(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

/// Enumerate active physical non-virtual IPv4 interface addresses.
pub fn physical_ipv4_addrs() -> Vec<Ipv4Addr> {
    let mut addrs = Vec::new();
    #[cfg(unix)]
    {
        use std::ffi::CStr;
        unsafe {
            let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
            if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
                let mut cur = ifap;
                while !cur.is_null() {
                    let entry = &*cur;
                    cur = entry.ifa_next;
                    if entry.ifa_addr.is_null()
                        || (*entry.ifa_addr).sa_family as i32 != libc::AF_INET
                    {
                        continue;
                    }
                    let flags = entry.ifa_flags as i32;
                    if (flags & libc::IFF_UP) == 0 || (flags & libc::IFF_LOOPBACK) != 0 {
                        continue;
                    }
                    let name = if entry.ifa_name.is_null() {
                        ""
                    } else {
                        CStr::from_ptr(entry.ifa_name).to_str().unwrap_or("")
                    };
                    if is_virtual_interface(name) {
                        continue;
                    }
                    let sin = &*(entry.ifa_addr.cast::<libc::sockaddr_in>());
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    if !ip.is_unspecified()
                        && !ip.is_loopback()
                        && !ip.is_link_local()
                        && !is_fake_ip(ip)
                        && !addrs.contains(&ip)
                    {
                        addrs.push(ip);
                    }
                }
                libc::freeifaddrs(ifap);
            }
        }
    }
    addrs
}

fn bind_mdns_socket() -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT).into())?;
    let std_sock: UdpSocket = socket.into();
    let ifaces = physical_ipv4_addrs();
    if ifaces.is_empty() {
        let _ = std_sock.join_multicast_v4(&MDNS_MULTICAST_V4, &Ipv4Addr::UNSPECIFIED);
    } else {
        for ip in ifaces {
            let _ = std_sock.join_multicast_v4(&MDNS_MULTICAST_V4, &ip);
        }
    }
    let _ = std_sock.set_multicast_loop_v4(true);
    std_sock.set_read_timeout(Some(Duration::from_millis(250)))?;
    Ok(std_sock)
}

/// Active mDNS responder handle; dropping broadcasts a goodbye (`TTL = 0`) and stops its thread.
pub struct MdnsResponder {
    record: Arc<Mutex<MdnsServiceRecord>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MdnsResponder {
    pub fn start(record: MdnsServiceRecord) -> io::Result<Self> {
        let sock = bind_mdns_socket()?;
        let shared = Arc::new(Mutex::new(record));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let t_record = shared.clone();
        let t_stop = stop.clone();

        let handle = thread::Builder::new()
            .name("morino-mdns-resp".into())
            .spawn(move || {
                let target = SocketAddr::new(IpAddr::V4(MDNS_MULTICAST_V4), MDNS_PORT);
                if let Ok(rec) = t_record.lock() {
                    let packet = encode_announcement(&rec, DEFAULT_TTL);
                    let _ = sock.send_to(&packet, target);
                }
                let mut buf = [0u8; 1500];
                let mut last_announce = Instant::now();
                while !t_stop.load(std::sync::atomic::Ordering::Acquire) {
                    match sock.recv_from(&mut buf) {
                        Ok((len, _from)) => {
                            if is_service_ptr_query(&buf[..len])
                                && let Ok(rec) = t_record.lock()
                            {
                                let packet = encode_announcement(&rec, DEFAULT_TTL);
                                let _ = sock.send_to(&packet, target);
                            }
                        }
                        Err(err)
                            if err.kind() == io::ErrorKind::WouldBlock
                                || err.kind() == io::ErrorKind::TimedOut => {}
                        Err(_) => {
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                    if last_announce.elapsed() >= Duration::from_secs(30) {
                        last_announce = Instant::now();
                        if let Ok(rec) = t_record.lock() {
                            let packet = encode_announcement(&rec, DEFAULT_TTL);
                            let _ = sock.send_to(&packet, target);
                        }
                    }
                }
                if let Ok(rec) = t_record.lock() {
                    let goodbye = encode_announcement(&rec, 0);
                    let _ = sock.send_to(&goodbye, target);
                }
            })?;

        Ok(Self {
            record: shared,
            stop,
            handle: Some(handle),
        })
    }

    pub fn update_record(&self, next: MdnsServiceRecord) {
        if let Ok(mut slot) = self.record.lock() {
            *slot = next.clone();
        }
        if let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
            let packet = encode_announcement(&next, DEFAULT_TTL);
            let _ = sock.send_to(&packet, (MDNS_MULTICAST_V4, MDNS_PORT));
        }
    }
}

impl Drop for MdnsResponder {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Active continuous mDNS browser; stops cleanly on drop.
pub struct MdnsBrowser {
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MdnsBrowser {
    pub fn start() -> io::Result<(Self, mpsc::Receiver<MdnsPeerEvent>)> {
        let sock = bind_mdns_socket()?;
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let t_stop = stop.clone();

        let handle = thread::Builder::new()
            .name("morino-mdns-browse".into())
            .spawn(move || {
                let query = encode_ptr_query(MDNS_SERVICE_TYPE);
                let target = SocketAddr::new(IpAddr::V4(MDNS_MULTICAST_V4), MDNS_PORT);
                let schedule = [0u64, 1, 2, 4, 6];
                let started = Instant::now();
                let mut sent_idx = 0usize;
                let mut last_periodic = Instant::now();
                let mut buf = [0u8; 2048];
                while !t_stop.load(std::sync::atomic::Ordering::Acquire) {
                    if sent_idx < schedule.len()
                        && started.elapsed() >= Duration::from_secs(schedule[sent_idx])
                    {
                        let _ = sock.send_to(&query, target);
                        sent_idx += 1;
                        last_periodic = Instant::now();
                    } else if sent_idx >= schedule.len()
                        && last_periodic.elapsed() >= Duration::from_secs(8)
                    {
                        let _ = sock.send_to(&query, target);
                        last_periodic = Instant::now();
                    }
                    match sock.recv_from(&mut buf) {
                        Ok((len, _)) => {
                            for record in decode_service_records(&buf[..len]) {
                                if tx.send(MdnsPeerEvent::Upserted(record)).is_err() {
                                    return;
                                }
                            }
                        }
                        Err(err)
                            if err.kind() == io::ErrorKind::WouldBlock
                                || err.kind() == io::ErrorKind::TimedOut => {}
                        Err(_) => {
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })?;

        Ok((
            Self {
                stop,
                handle: Some(handle),
            },
            rx,
        ))
    }
}

impl Drop for MdnsBrowser {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn write_name(out: &mut Vec<u8>, name: &str) {
    for label in name.trim_matches('.').split('.') {
        if label.is_empty() {
            continue;
        }
        let bytes = label.as_bytes();
        let len = bytes.len().min(63);
        out.push(len as u8);
        out.extend_from_slice(&bytes[..len]);
    }
    out.push(0);
}

fn read_name(packet: &[u8], offset: &mut usize) -> Option<String> {
    let mut labels = Vec::new();
    let mut pos = *offset;
    let mut jumped = false;
    let mut steps = 0usize;
    loop {
        if pos >= packet.len() || steps > 64 {
            return None;
        }
        steps += 1;
        let len = packet[pos];
        if len == 0 {
            if !jumped {
                *offset = pos + 1;
            }
            break;
        }
        if (len & 0xc0) == 0xc0 {
            if pos + 1 >= packet.len() {
                return None;
            }
            let ptr = (((len & 0x3f) as usize) << 8) | packet[pos + 1] as usize;
            if !jumped {
                *offset = pos + 2;
                jumped = true;
            }
            pos = ptr;
            continue;
        }
        let l = len as usize;
        if pos + 1 + l > packet.len() {
            return None;
        }
        let part = std::str::from_utf8(&packet[pos + 1..pos + 1 + l]).ok()?;
        labels.push(part.to_owned());
        pos += 1 + l;
    }
    Some(labels.join("."))
}

pub fn encode_ptr_query(service_type: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&0u16.to_be_bytes()); // ID
    out.extend_from_slice(&0u16.to_be_bytes()); // Flags (query)
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    write_name(&mut out, service_type);
    out.extend_from_slice(&TYPE_PTR.to_be_bytes());
    out.extend_from_slice(&CLASS_IN.to_be_bytes());
    out
}

pub fn encode_announcement(record: &MdnsServiceRecord, ttl: u32) -> Vec<u8> {
    let instance = record.fq_instance();
    let host = record.fq_host();
    let addrs = if record.ipv4_addrs.is_empty() {
        physical_ipv4_addrs()
    } else {
        record.ipv4_addrs.clone()
    };
    let an_count = 3u16 + addrs.len().min(8) as u16;
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&0u16.to_be_bytes()); // ID
    out.extend_from_slice(&0x8400u16.to_be_bytes()); // Response + Authoritative
    out.extend_from_slice(&0u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&an_count.to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT

    // PTR record
    let mut rdata = Vec::new();
    write_name(&mut rdata, &instance);
    write_rr(&mut out, MDNS_SERVICE_TYPE, TYPE_PTR, CLASS_IN, ttl, &rdata);

    // SRV record
    let mut srv = Vec::new();
    srv.extend_from_slice(&0u16.to_be_bytes()); // priority
    srv.extend_from_slice(&0u16.to_be_bytes()); // weight
    srv.extend_from_slice(&record.port.to_be_bytes());
    write_name(&mut srv, &host);
    write_rr(&mut out, &instance, TYPE_SRV, CLASS_FLUSH, ttl, &srv);

    // TXT record
    let mut txt = Vec::new();
    for entry in record.txt_entries() {
        let bytes = entry.as_bytes();
        let len = bytes.len().min(255);
        txt.push(len as u8);
        txt.extend_from_slice(&bytes[..len]);
    }
    write_rr(&mut out, &instance, TYPE_TXT, CLASS_FLUSH, ttl, &txt);

    // A records
    for ip in addrs.into_iter().take(8) {
        write_rr(&mut out, &host, TYPE_A, CLASS_FLUSH, ttl, &ip.octets());
    }
    out
}

fn write_rr(out: &mut Vec<u8>, name: &str, rr_type: u16, rr_class: u16, ttl: u32, rdata: &[u8]) {
    write_name(out, name);
    out.extend_from_slice(&rr_type.to_be_bytes());
    out.extend_from_slice(&rr_class.to_be_bytes());
    out.extend_from_slice(&ttl.to_be_bytes());
    out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(rdata);
}

fn is_service_ptr_query(packet: &[u8]) -> bool {
    if packet.len() < 12 {
        return false;
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if (flags & 0x8000) != 0 {
        return false; // response, not query
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    let mut offset = 12usize;
    for _ in 0..qdcount {
        let Some(name) = read_name(packet, &mut offset) else {
            return false;
        };
        if offset + 4 > packet.len() {
            return false;
        }
        let qtype = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        offset += 4;
        if name.eq_ignore_ascii_case(MDNS_SERVICE_TYPE) && (qtype == TYPE_PTR || qtype == TYPE_ANY)
        {
            return true;
        }
    }
    false
}

/// Decode any `_morino._tcp.local.` service records present in an mDNS response packet.
pub fn decode_service_records(packet: &[u8]) -> Vec<MdnsServiceRecord> {
    if packet.len() < 12 {
        return Vec::new();
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if (flags & 0x8000) == 0 {
        return Vec::new();
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    let ancount = u16::from_be_bytes([packet[6], packet[7]]);
    let nscount = u16::from_be_bytes([packet[8], packet[9]]);
    let arcount = u16::from_be_bytes([packet[10], packet[11]]);
    let mut offset = 12usize;

    for _ in 0..qdcount {
        if read_name(packet, &mut offset).is_none() || offset + 4 > packet.len() {
            return Vec::new();
        }
        offset += 4;
    }

    let total_rrs = (ancount as usize) + (nscount as usize) + (arcount as usize);
    let mut morino_instances: Vec<String> = Vec::new();
    let mut srvs: HashMap<String, (u16, String, u32)> = HashMap::new();
    let mut txts: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut a_records: HashMap<String, Vec<Ipv4Addr>> = HashMap::new();

    for _ in 0..total_rrs {
        let Some(name) = read_name(packet, &mut offset) else {
            break;
        };
        if offset + 10 > packet.len() {
            break;
        }
        let rr_type = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        let ttl = u32::from_be_bytes([
            packet[offset + 4],
            packet[offset + 5],
            packet[offset + 6],
            packet[offset + 7],
        ]);
        let rdlen = u16::from_be_bytes([packet[offset + 8], packet[offset + 9]]) as usize;
        offset += 10;
        let rdata_start = offset;
        if rdata_start + rdlen > packet.len() {
            break;
        }
        let lower_name = name.to_ascii_lowercase();
        match rr_type {
            TYPE_PTR if lower_name == MDNS_SERVICE_TYPE => {
                let mut p = rdata_start;
                if let Some(target) = read_name(packet, &mut p)
                    && ttl > 0
                    && !morino_instances
                        .iter()
                        .any(|item| item.eq_ignore_ascii_case(&target))
                {
                    morino_instances.push(target);
                }
            }
            TYPE_SRV if rdlen >= 6 => {
                let port = u16::from_be_bytes([packet[rdata_start + 4], packet[rdata_start + 5]]);
                let mut p = rdata_start + 6;
                if let Some(host) = read_name(packet, &mut p) {
                    srvs.insert(lower_name, (port, host, ttl));
                }
            }
            TYPE_TXT => {
                let mut map = HashMap::new();
                let mut p = rdata_start;
                let end = rdata_start + rdlen;
                while p < end {
                    let len = packet[p] as usize;
                    p += 1;
                    if p + len > end {
                        break;
                    }
                    if let Ok(entry) = std::str::from_utf8(&packet[p..p + len])
                        && let Some((k, v)) = entry.split_once('=')
                    {
                        map.insert(k.to_ascii_lowercase(), v.to_owned());
                    }
                    p += len;
                }
                txts.insert(lower_name, map);
            }
            TYPE_A if rdlen == 4 && ttl > 0 => {
                let ip = Ipv4Addr::new(
                    packet[rdata_start],
                    packet[rdata_start + 1],
                    packet[rdata_start + 2],
                    packet[rdata_start + 3],
                );
                let bucket = a_records.entry(lower_name).or_default();
                if !bucket.contains(&ip) {
                    bucket.push(ip);
                }
            }
            _ => {}
        }
        offset = rdata_start + rdlen;
    }

    let mut out = Vec::new();
    for instance in morino_instances {
        let key = instance.to_ascii_lowercase();
        let Some((port, host, ttl)) = srvs.get(&key) else {
            continue;
        };
        if *ttl == 0 || *port == 0 {
            continue;
        }
        let txt = txts.get(&key);
        let pin = txt
            .and_then(|map| map.get("pin"))
            .cloned()
            .unwrap_or_default();
        if pin.trim().is_empty() {
            continue;
        }
        let host_name = txt
            .and_then(|map| map.get("name"))
            .cloned()
            .unwrap_or_else(|| instance.split('.').next().unwrap_or(&instance).to_owned());
        let pairing_active = txt
            .and_then(|map| map.get("pairing"))
            .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
        let backend_id_short = txt.and_then(|map| map.get("backend")).cloned();
        let ipv4_addrs = a_records
            .get(&host.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        out.push(MdnsServiceRecord {
            instance_name: instance
                .strip_suffix(&format!(".{MDNS_SERVICE_TYPE}"))
                .unwrap_or(&instance)
                .to_owned(),
            host_name,
            port: *port,
            pin,
            pairing_active,
            backend_id_short,
            ipv4_addrs,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdns_query_and_announcement_round_trip() {
        let query = encode_ptr_query(MDNS_SERVICE_TYPE);
        assert!(is_service_ptr_query(&query));

        let record = MdnsServiceRecord {
            instance_name: "mac-studio".to_owned(),
            host_name: "mac-studio.local".to_owned(),
            port: 47879,
            pin: format!("sha256:{}", "cd".repeat(32)),
            pairing_active: true,
            backend_id_short: Some("b1234567".to_owned()),
            ipv4_addrs: vec![Ipv4Addr::new(192, 168, 31, 10)],
        };
        let packet = encode_announcement(&record, DEFAULT_TTL);
        assert!(!is_service_ptr_query(&packet));
        let decoded = decode_service_records(&packet);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].port, 47879);
        assert_eq!(decoded[0].pin, record.pin);
        assert!(decoded[0].pairing_active);
        assert_eq!(decoded[0].backend_id_short.as_deref(), Some("b1234567"));
        assert_eq!(decoded[0].ipv4_addrs, vec![Ipv4Addr::new(192, 168, 31, 10)]);

        let goodbye = encode_announcement(&record, 0);
        assert!(decode_service_records(&goodbye).is_empty());

        let mut inactive = record;
        inactive.pairing_active = false;
        let inactive_decoded = decode_service_records(&encode_announcement(&inactive, DEFAULT_TTL));
        assert_eq!(inactive_decoded.len(), 1);
        assert!(!inactive_decoded[0].pairing_active);
    }
}
