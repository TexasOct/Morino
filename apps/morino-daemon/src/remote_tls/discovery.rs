//! Always-on LAN discovery responder: UDP `:47878` (`SO_REUSEADDR` + `SO_REUSEPORT`)
//! plus mDNS `_morino._tcp.local.` (Apple `<dns_sd.h>` on macOS, pure Rust elsewhere).
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
};

use morino_transport::mdns::{MdnsResponder, MdnsServiceRecord};
use morino_wire::pairing::{
    PAIRING_DISCOVERY_PORT, PAIRING_DISCOVERY_PROBE, PairingDiscoveryBeacon,
};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{net::UdpSocket, sync::watch};

pub(super) struct DiscoveryHandle {
    beacon: Arc<Mutex<PairingDiscoveryBeacon>>,
    udp_stop: Option<watch::Sender<bool>>,
    mdns_pure: Option<MdnsResponder>,
    #[cfg(target_os = "macos")]
    dnssd: Option<AppleDnsSdRegistration>,
    pub(super) mdns_active: bool,
    pub(super) udp_port: u16,
}

impl DiscoveryHandle {
    pub(super) fn start(beacon: PairingDiscoveryBeacon) -> Self {
        let shared = Arc::new(Mutex::new(beacon.clone()));
        let udp_stop = spawn_udp_responder(shared.clone());

        let record = mdns_record_from_beacon(&beacon);
        #[cfg(target_os = "macos")]
        let dnssd = match AppleDnsSdRegistration::register(&record) {
            Ok(reg) => Some(reg),
            Err(error) => {
                eprintln!("morino-daemon Bonjour DNSServiceRegister unavailable: {error}");
                None
            }
        };

        #[cfg(target_os = "macos")]
        let mdns_pure = if dnssd.is_none() {
            match MdnsResponder::start(record) {
                Ok(resp) => Some(resp),
                Err(error) => {
                    eprintln!("morino-daemon fallback mDNS responder failed: {error}");
                    None
                }
            }
        } else {
            None
        };

        #[cfg(not(target_os = "macos"))]
        let mdns_pure = match MdnsResponder::start(record) {
            Ok(resp) => Some(resp),
            Err(error) => {
                eprintln!("morino-daemon mDNS responder failed: {error}");
                None
            }
        };

        #[cfg(target_os = "macos")]
        let mdns_active = dnssd.is_some() || mdns_pure.is_some();
        #[cfg(not(target_os = "macos"))]
        let mdns_active = mdns_pure.is_some();

        Self {
            beacon: shared,
            udp_stop,
            mdns_pure,
            #[cfg(target_os = "macos")]
            dnssd,
            mdns_active,
            udp_port: PAIRING_DISCOVERY_PORT,
        }
    }

    pub(super) fn update(&mut self, beacon: PairingDiscoveryBeacon) {
        if let Ok(mut slot) = self.beacon.lock() {
            *slot = beacon.clone();
        }
        let record = mdns_record_from_beacon(&beacon);
        if let Some(resp) = &self.mdns_pure {
            resp.update_record(record.clone());
        }
        #[cfg(target_os = "macos")]
        if let Some(reg) = &mut self.dnssd
            && let Err(error) = reg.update_txt(&record)
        {
            eprintln!("morino-daemon Bonjour TXT update failed: {error}");
        }
    }
}

impl Drop for DiscoveryHandle {
    fn drop(&mut self) {
        if let Some(stop) = self.udp_stop.take() {
            stop.send_replace(true);
        }
    }
}

fn mdns_record_from_beacon(beacon: &PairingDiscoveryBeacon) -> MdnsServiceRecord {
    let ipv4_addrs = beacon
        .endpoints
        .iter()
        .filter_map(|ep| ep.parse::<Ipv4Addr>().ok())
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
        .collect();
    MdnsServiceRecord {
        instance_name: beacon.host_name.clone(),
        host_name: beacon.host_name.clone(),
        port: beacon.port,
        pin: beacon.pin.clone(),
        pairing_active: beacon.pairing_active,
        backend_id_short: beacon.backend_id_short.clone(),
        ipv4_addrs,
    }
}

fn bind_discovery_socket() -> io::Result<UdpSocket> {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), PAIRING_DISCOVERY_PORT);
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    let std_socket: std::net::UdpSocket = socket.into();
    UdpSocket::from_std(std_socket)
}

fn spawn_udp_responder(beacon: Arc<Mutex<PairingDiscoveryBeacon>>) -> Option<watch::Sender<bool>> {
    let (stop_tx, mut stop_rx) = watch::channel(false);
    tokio::spawn(async move {
        let socket = match bind_discovery_socket() {
            Ok(socket) => socket,
            Err(error) => {
                eprintln!(
                    "morino-daemon UDP discovery bind :{PAIRING_DISCOVERY_PORT} failed: {error}"
                );
                return;
            }
        };
        let mut buf = [0u8; 256];
        loop {
            tokio::select! {
                biased;
                _ = async { let _ = stop_rx.wait_for(|v| *v).await; } => break,
                result = socket.recv_from(&mut buf) => {
                    if let Ok((len, peer)) = result
                        && &buf[..len] == PAIRING_DISCOVERY_PROBE
                    {
                        let payload = beacon
                            .lock()
                            .ok()
                            .and_then(|current| serde_json::to_vec(&*current).ok());
                        if let Some(payload) = payload {
                            let _ = socket.send_to(&payload, peer).await;
                        }
                    }
                }
            }
        }
    });
    Some(stop_tx)
}

#[cfg(target_os = "macos")]
struct AppleDnsSdRegistration {
    sd_ref: *mut std::ffi::c_void,
}

#[cfg(target_os = "macos")]
unsafe impl Send for AppleDnsSdRegistration {}

#[cfg(target_os = "macos")]
impl AppleDnsSdRegistration {
    fn encode_txt(record: &MdnsServiceRecord) -> Vec<u8> {
        let mut buf = Vec::with_capacity(192);
        for entry in record.txt_entries() {
            let bytes = entry.as_bytes();
            let len = bytes.len().min(255);
            buf.push(len as u8);
            buf.extend_from_slice(&bytes[..len]);
        }
        buf
    }

    fn register(record: &MdnsServiceRecord) -> io::Result<Self> {
        use std::ffi::CString;

        let name = CString::new(record.instance_name.replace('\0', ""))
            .unwrap_or_else(|_| CString::new("Morino Host").expect("static cstr"));
        let regtype = CString::new("_morino._tcp").expect("static cstr");
        let txt = Self::encode_txt(record);
        let mut sd_ref: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: calls macOS libSystem dns_sd registration API with valid pointers and lifetime.
        let status = unsafe {
            DNSServiceRegister(
                &mut sd_ref,
                0,
                0,
                name.as_ptr(),
                regtype.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                record.port.to_be(),
                txt.len() as u16,
                txt.as_ptr().cast(),
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        if status != 0 || sd_ref.is_null() {
            return Err(io::Error::other(format!(
                "DNSServiceRegister error {status}"
            )));
        }
        Ok(Self { sd_ref })
    }

    fn update_txt(&mut self, record: &MdnsServiceRecord) -> io::Result<()> {
        let txt = Self::encode_txt(record);
        // SAFETY: `self.sd_ref` is live and `txt` remains valid for the synchronous call.
        let status = unsafe {
            DNSServiceUpdateRecord(
                self.sd_ref,
                std::ptr::null_mut(),
                0,
                txt.len() as u16,
                txt.as_ptr().cast(),
                120,
            )
        };
        if status != 0 {
            return Err(io::Error::other(format!(
                "DNSServiceUpdateRecord error {status}"
            )));
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Drop for AppleDnsSdRegistration {
    fn drop(&mut self) {
        if !self.sd_ref.is_null() {
            // SAFETY: deallocates the live service reference exactly once.
            unsafe {
                DNSServiceRefDeallocate(self.sd_ref);
            }
            self.sd_ref = std::ptr::null_mut();
        }
    }
}

#[cfg(target_os = "macos")]
#[link(name = "System")]
unsafe extern "C" {
    fn DNSServiceRegister(
        sd_ref: *mut *mut std::ffi::c_void,
        flags: u32,
        interface_index: u32,
        name: *const std::ffi::c_char,
        regtype: *const std::ffi::c_char,
        domain: *const std::ffi::c_char,
        host: *const std::ffi::c_char,
        port: u16,
        txt_len: u16,
        txt_record: *const std::ffi::c_void,
        callback: *const std::ffi::c_void,
        context: *mut std::ffi::c_void,
    ) -> i32;

    fn DNSServiceUpdateRecord(
        sd_ref: *mut std::ffi::c_void,
        record_ref: *mut std::ffi::c_void,
        flags: u32,
        rdlen: u16,
        rdata: *const std::ffi::c_void,
        ttl: u32,
    ) -> i32;

    fn DNSServiceRefDeallocate(sd_ref: *mut std::ffi::c_void);
}
