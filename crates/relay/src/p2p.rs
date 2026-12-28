//! Sans-I/O `is::IceAgent` P2P hole-punching engine over `MorinoRelayV1` signaling.
//!
//! Both daemon and client share the exact same UDP socket between `is` ICE checks
//! and `quinn` via `morino_quic::DemuxUdpSocket`, keeping NAT pinholes intact and
//! leaving inner mTLS + SPKI pinning unchanged.
use std::{
    collections::HashMap,
    future::Future,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    time::{Duration, Instant},
};

use is::{
    Candidate, IceAgent, IceAgentEvent, IceCreds, Protocol,
    stun::{StunMessage, StunPacket},
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

use crate::{
    auth::{decode_device_key_b64, normalize_host_id, sign_client_connect_header},
    model::{P2pHostEvent, P2pHostSignaling},
    protocol::{
        ClientP2pSignal, ControlFromHost, MAX_P2P_SIGNAL_SESSIONS, P2pAnswerPayload,
        P2pCandidatePayload, PATH_P2P_SIGNAL,
    },
    stun,
    ws::{WsFrame, build_ws_url, connect_ws, read_frame, write_frame},
};

const STUN_PROBE_RETRY_INTERVAL: Duration = Duration::from_millis(400);
const STUN_PROBE_SUBSEQUENT_RETRY: Duration = Duration::from_millis(600);
const HOST_STUN_REFRESH_INTERVAL: Duration = Duration::from_secs(25);
const HOST_SESSION_MAX_AGE: Duration = Duration::from_secs(45);

/// Inbound UDP datagram delivered from a demuxed STUN/ICE socket handle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UdpPacket {
    pub data: Vec<u8>,
    pub from: SocketAddr,
}

/// Transport-agnostic UDP socket seam keeping `morino-relay` decoupled from `morino-quic`.
pub trait P2pUdpSocket: Send + Sync + 'static {
    fn local_addr(&self) -> SocketAddr;
    fn send_to<'a>(
        &'a self,
        data: &'a [u8],
        to: SocketAddr,
    ) -> Pin<Box<dyn Future<Output = io::Result<usize>> + Send + 'a>>;
    fn recv_from<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = Option<UdpPacket>> + Send + 'a>>;
}

fn is_virtual_bridge_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "docker", "virbr", "br-", "bridge", "veth", "podman", "cni", "flannel", "feth", "awdl",
        "llw", "anpi", "ap",
    ];
    PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn is_fake_ip_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

fn default_outbound_ipv4() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(1, 1, 1, 1), 80)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip)
            if !ip.is_unspecified()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !is_fake_ip_ipv4(ip) =>
        {
            Some(ip)
        }
        _ => None,
    }
}

/// Enumerate concrete non-loopback, non-link-local IPv4 interface addresses,
/// prioritizing the kernel default-route outbound address.
pub fn gather_local_ipv4_addrs() -> Vec<Ipv4Addr> {
    let mut addrs = Vec::new();
    #[cfg(unix)]
    {
        use std::ffi::CStr;
        // SAFETY: `getifaddrs` initializes `ifap` on return 0 and `freeifaddrs` releases it once.
        unsafe {
            let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
            if libc::getifaddrs(&mut ifap) == 0 {
                let mut cur = ifap;
                while !cur.is_null() {
                    let entry = &*cur;
                    if !entry.ifa_addr.is_null()
                        && (*entry.ifa_addr).sa_family as i32 == libc::AF_INET
                        && (entry.ifa_flags as i32 & libc::IFF_UP) != 0
                        && (entry.ifa_flags as i32 & libc::IFF_LOOPBACK) == 0
                    {
                        let name = if entry.ifa_name.is_null() {
                            ""
                        } else {
                            CStr::from_ptr(entry.ifa_name).to_str().unwrap_or("")
                        };
                        if !is_virtual_bridge_interface(name) {
                            let sin = &*(entry.ifa_addr.cast::<libc::sockaddr_in>());
                            let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                            if !ip.is_unspecified()
                                && !ip.is_loopback()
                                && !ip.is_link_local()
                                && !is_fake_ip_ipv4(ip)
                                && !addrs.contains(&ip)
                            {
                                addrs.push(ip);
                            }
                        }
                    }
                    cur = entry.ifa_next;
                }
                libc::freeifaddrs(ifap);
            }
        }
    }
    addrs.sort();
    addrs.dedup();
    if let Some(default_ip) = default_outbound_ipv4() {
        addrs.retain(|ip| *ip != default_ip);
        addrs.insert(0, default_ip);
    }
    addrs
}

fn register_host_candidates(
    agent: &mut IceAgent,
    local_addr: SocketAddr,
) -> (SocketAddr, Vec<Ipv4Addr>) {
    let port = local_addr.port();
    if !local_addr.ip().is_unspecified() {
        if let Ok(candidate) = Candidate::host(local_addr, "udp") {
            agent.add_local_candidate(candidate);
        }
        let ips = match local_addr.ip() {
            IpAddr::V4(ip) => vec![ip],
            IpAddr::V6(_) => Vec::new(),
        };
        return (local_addr, ips);
    }
    let lan_ips = gather_local_ipv4_addrs();
    let mut primary = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    if let Some(&first_lan) = lan_ips.first() {
        primary = SocketAddr::new(IpAddr::V4(first_lan), port);
    }
    for &ip in &lan_ips {
        let addr = SocketAddr::new(IpAddr::V4(ip), port);
        if let Ok(candidate) = Candidate::host(addr, "udp") {
            agent.add_local_candidate(candidate);
        }
    }
    let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    if let Ok(candidate) = Candidate::host(loopback, "udp") {
        agent.add_local_candidate(candidate);
    }
    (primary, lan_ips)
}

fn destination_for_source(
    source: SocketAddr,
    local_addr: SocketAddr,
    local_ipv4s: &[Ipv4Addr],
    primary_local_base: SocketAddr,
) -> SocketAddr {
    if !local_addr.ip().is_unspecified() {
        return local_addr;
    }
    if source.ip().is_loopback() {
        return SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), local_addr.port());
    }
    if let IpAddr::V4(src_v4) = source.ip() {
        if local_ipv4s.contains(&src_v4) {
            return SocketAddr::new(IpAddr::V4(src_v4), local_addr.port());
        }
        let src_prefix = &src_v4.octets()[..3];
        if let IpAddr::V4(primary_v4) = primary_local_base.ip()
            && &primary_v4.octets()[..3] == src_prefix
        {
            return primary_local_base;
        }
        if let Some(&cand_v4) = local_ipv4s
            .iter()
            .find(|ip| &ip.octets()[..3] == src_prefix)
        {
            return SocketAddr::new(IpAddr::V4(cand_v4), local_addr.port());
        }
    }
    primary_local_base
}

fn local_candidate_strings(agent: &IceAgent) -> Vec<String> {
    agent
        .local_candidates()
        .map(|candidate| candidate.to_sdp_string())
        .collect()
}

fn add_srflx_if_useful(
    agent: &mut IceAgent,
    mapped: SocketAddr,
    primary_local_base: SocketAddr,
) -> Option<String> {
    if !mapped.is_ipv4() || mapped == primary_local_base || mapped.ip().is_loopback() {
        return None;
    }
    let candidate = Candidate::server_reflexive(mapped, primary_local_base, "udp").ok()?;
    let sdp = candidate.to_sdp_string();
    agent.add_local_candidate(candidate);
    Some(sdp)
}

async fn resolve_socket_addr(target: &str) -> Option<SocketAddr> {
    if let Ok(addr) = target.parse::<SocketAddr>() {
        return Some(addr);
    }
    let mut resolved = tokio::net::lookup_host(target).await.ok()?;
    let mut fallback = None;
    for addr in resolved.by_ref() {
        if addr.is_ipv4() {
            return Some(addr);
        }
        if fallback.is_none() {
            fallback = Some(addr);
        }
    }
    fallback
}

async fn flush_agent_transmits<S: P2pUdpSocket>(agent: &mut IceAgent, udp: &S) {
    while let Some(transmit) = agent.poll_transmit() {
        let _ = udp.send_to(&transmit.contents, transmit.destination).await;
    }
}

/// Drive `is::IceAgent::handle_timeout` until `last_now` is initialized.
///
/// `is` returns early from `handle_timeout` once per queued pre-answer STUN
/// request before updating `last_now`, which would otherwise leave
/// `poll_timeout()` returning `None`.
fn drive_agent_now(agent: &mut IceAgent, now: Instant) {
    for _ in 0..16 {
        agent.handle_timeout(now);
        if agent.poll_timeout().is_some() {
            break;
        }
    }
}

struct HostIceSession {
    agent: IceAgent,
    created_at: Instant,
    connected: bool,
}

/// Spawn the daemon-side `is::IceAgent` responder consuming `P2pHostSignaling`.
pub fn spawn_host_p2p_driver<S: P2pUdpSocket>(
    mut signaling: P2pHostSignaling,
    mut udp: S,
    mut stop_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let local_addr = udp.local_addr();
        let mut p2p_supported = false;
        let mut stun_target: Option<SocketAddr> = None;
        let mut cached_reflexive: Option<SocketAddr> = None;
        let mut pending_stun_tx: Option<[u8; 12]> = None;
        let mut local_ipv4s = if local_addr.ip().is_unspecified() {
            gather_local_ipv4_addrs()
        } else {
            match local_addr.ip() {
                IpAddr::V4(ip) => vec![ip],
                IpAddr::V6(_) => Vec::new(),
            }
        };
        let mut primary_local_base = if local_addr.ip().is_unspecified() {
            local_ipv4s
                .first()
                .map(|ip| SocketAddr::new(IpAddr::V4(*ip), local_addr.port()))
                .unwrap_or_else(|| {
                    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), local_addr.port())
                })
        } else {
            local_addr
        };
        let mut sessions: HashMap<String, HostIceSession> = HashMap::new();
        let mut stun_refresh = tokio::time::interval(HOST_STUN_REFRESH_INTERVAL);
        stun_refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let _ = stun_refresh.tick().await;

        loop {
            let next_ice_timeout = sessions
                .values_mut()
                .filter_map(|session| session.agent.poll_timeout())
                .min()
                .map(tokio::time::Instant::from_std);

            tokio::select! {
                biased;
                () = async { let _ = stop_rx.wait_for(|stop| *stop).await; } => break,
                event = signaling.events.recv() => {
                    let Some(event) = event else {
                        break;
                    };
                    match event {
                        P2pHostEvent::ServerReady {
                            p2p_supported: supported,
                            stun_addr,
                        } => {
                            p2p_supported = supported;
                            if p2p_supported {
                                stun_target = match stun_addr
                                    .as_deref()
                                    .and_then(|adv| stun::resolve_stun_target(adv, &signaling.relay_url))
                                {
                                    Some(resolved) => resolve_socket_addr(&resolved).await,
                                    None => None,
                                };
                                if let Some(target) = stun_target
                                    && let Ok(tx_id) = stun::random_tx_id()
                                {
                                    pending_stun_tx = Some(tx_id);
                                    let req = stun::encode_binding_request(tx_id);
                                    let _ = udp.send_to(&req, target).await;
                                }
                            } else {
                                stun_target = None;
                                pending_stun_tx = None;
                                cached_reflexive = None;
                                sessions.clear();
                            }
                        }
                        P2pHostEvent::Offer(offer) => {
                            if !p2p_supported {
                                let _ = signaling.outbound.send(ControlFromHost::P2pReject {
                                    session_id: offer.session_id,
                                    reason: "p2p disabled".into(),
                                });
                                continue;
                            }
                            prune_or_evict_host_sessions(&mut sessions, Instant::now());
                            let mut agent = IceAgent::new(IceCreds::new());
                            agent.set_controlling(false);
                            let (base, ips) = register_host_candidates(&mut agent, local_addr);
                            primary_local_base = base;
                            local_ipv4s = ips;
                            if let Some(mapped) = cached_reflexive {
                                let _ = add_srflx_if_useful(&mut agent, mapped, primary_local_base);
                            } else if pending_stun_tx.is_none()
                                && let Some(target) = stun_target
                                && let Ok(tx_id) = stun::random_tx_id()
                            {
                                pending_stun_tx = Some(tx_id);
                                let req = stun::encode_binding_request(tx_id);
                                let _ = udp.send_to(&req, target).await;
                            }
                            agent.set_remote_credentials(IceCreds {
                                ufrag: offer.ufrag,
                                pass: offer.pwd,
                            });
                            for raw in offer.candidates {
                                if let Ok(candidate) = Candidate::from_sdp_string(&raw) {
                                    agent.add_remote_candidate(candidate);
                                }
                            }
                            let now = Instant::now();
                            drive_agent_now(&mut agent, now);
                            flush_agent_transmits(&mut agent, &udp).await;
                            let local_creds = agent.local_credentials().clone();
                            let answer = P2pAnswerPayload {
                                session_id: offer.session_id.clone(),
                                ufrag: local_creds.ufrag,
                                pwd: local_creds.pass,
                                candidates: local_candidate_strings(&agent),
                            };
                            let _ = signaling.outbound.send(ControlFromHost::P2pAnswer(answer));
                            sessions.insert(
                                offer.session_id,
                                HostIceSession {
                                    agent,
                                    created_at: now,
                                    connected: false,
                                },
                            );
                        }
                        P2pHostEvent::Candidate(cand) => {
                            if let Some(session) = sessions.get_mut(&cand.session_id)
                                && let Ok(parsed) = Candidate::from_sdp_string(&cand.candidate)
                            {
                                session.agent.add_remote_candidate(parsed);
                                drive_agent_now(&mut session.agent, Instant::now());
                                flush_agent_transmits(&mut session.agent, &udp).await;
                            }
                        }
                    }
                }
                pkt = udp.recv_from() => {
                    let Some(pkt) = pkt else {
                        break;
                    };
                    // Check plain RFC 5389 STUN Binding response before ICE STUN parsing.
                    if let Some(tx_id) = pending_stun_tx
                        && let Some(mapped) = stun::parse_binding_response(&pkt.data, &tx_id)
                    {
                        pending_stun_tx = None;
                        if cached_reflexive != Some(mapped) {
                            cached_reflexive = Some(mapped);
                            for (session_id, session) in &mut sessions {
                                if let Some(sdp) =
                                    add_srflx_if_useful(&mut session.agent, mapped, primary_local_base)
                                {
                                    let _ = signaling.outbound.send(ControlFromHost::P2pCandidate(
                                        P2pCandidatePayload {
                                            session_id: session_id.clone(),
                                            candidate: sdp,
                                        },
                                    ));
                                }
                            }
                        }
                        continue;
                    }
                    if let Ok(message) = StunMessage::parse(&pkt.data) {
                        let destination = destination_for_source(
                            pkt.from,
                            local_addr,
                            &local_ipv4s,
                            primary_local_base,
                        );
                        let packet = StunPacket {
                            proto: Protocol::Udp,
                            source: pkt.from,
                            destination,
                            message,
                        };
                        let now = Instant::now();
                        for session in sessions.values_mut() {
                            if session.agent.accepts_message(&packet.message) {
                                session.agent.handle_packet(now, packet);
                                flush_agent_transmits(&mut session.agent, &udp).await;
                                drain_host_events(session);
                                break;
                            }
                        }
                    }
                }
                _ = stun_refresh.tick() => {
                    if p2p_supported
                        && let Some(target) = stun_target
                        && let Ok(tx_id) = stun::random_tx_id()
                    {
                        pending_stun_tx = Some(tx_id);
                        let req = stun::encode_binding_request(tx_id);
                        let _ = udp.send_to(&req, target).await;
                    }
                }
                () = async {
                    match next_ice_timeout {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                }, if next_ice_timeout.is_some() => {
                    let now = Instant::now();
                    for session in sessions.values_mut() {
                        session.agent.handle_timeout(now);
                        flush_agent_transmits(&mut session.agent, &udp).await;
                        drain_host_events(session);
                    }
                    sessions.retain(|_, session| {
                        !session.agent.state().is_disconnected()
                            && (session.connected
                                || now.saturating_duration_since(session.created_at)
                                    < HOST_SESSION_MAX_AGE)
                    });
                }
            }
        }
    })
}

fn drain_host_events(session: &mut HostIceSession) {
    while let Some(event) = session.agent.poll_event() {
        if let IceAgentEvent::IceConnectionStateChange(state) = event {
            session.connected = state.is_connected();
        }
    }
}

fn prune_or_evict_host_sessions<K: Eq + std::hash::Hash + Clone>(
    sessions: &mut HashMap<K, HostIceSession>,
    now: Instant,
) {
    sessions.retain(|_, session| {
        !session.agent.state().is_disconnected()
            && (session.connected
                || now.saturating_duration_since(session.created_at) < HOST_SESSION_MAX_AGE)
    });
    if sessions.len() >= MAX_P2P_SIGNAL_SESSIONS
        && let Some(evict_key) = sessions
            .iter()
            .min_by_key(|(_, s)| (s.connected, s.created_at))
            .map(|(k, _)| k.clone())
    {
        sessions.remove(&evict_key);
    }
}

enum HubCommand {
    Attach {
        endpoint_id: String,
        signaling: P2pHostSignaling,
    },
    Detach {
        endpoint_id: String,
    },
}

struct RelayP2pSlot {
    relay_url: String,
    outbound: mpsc::UnboundedSender<ControlFromHost>,
    p2p_supported: bool,
    stun_target: Option<SocketAddr>,
    pending_stun_tx: Option<[u8; 12]>,
}

/// Handle controlling a shared multi-relay [`spawn_host_p2p_hub`] task.
#[derive(Clone)]
pub struct HostP2pHubHandle {
    cmd_tx: mpsc::UnboundedSender<HubCommand>,
    stop_tx: watch::Sender<bool>,
}

impl HostP2pHubHandle {
    pub fn attach_relay(&self, endpoint_id: String, signaling: P2pHostSignaling) {
        let _ = self.cmd_tx.send(HubCommand::Attach {
            endpoint_id,
            signaling,
        });
    }

    pub fn detach_relay(&self, endpoint_id: String) {
        let _ = self.cmd_tx.send(HubCommand::Detach { endpoint_id });
    }

    pub fn shutdown(&self) {
        self.stop_tx.send_replace(true);
    }
}

/// Spawn a shared multi-relay P2P ICE hub over one UDP socket.
///
/// Each relay attaches/detaches independently without rebuilding the underlying
/// `DemuxUdpSocket`, and ICE sessions are keyed by `(endpoint_id, session_id)`
/// so colliding session IDs across relays never overwrite one another.
pub fn spawn_host_p2p_hub<S: P2pUdpSocket>(mut udp: S) -> (HostP2pHubHandle, JoinHandle<()>) {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<HubCommand>();
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let (event_tx, mut event_rx) = mpsc::channel::<(String, Option<P2pHostEvent>)>(128);

    let task = tokio::spawn(async move {
        let local_addr = udp.local_addr();
        let mut cached_reflexive: Option<SocketAddr> = None;
        let mut local_ipv4s = if local_addr.ip().is_unspecified() {
            gather_local_ipv4_addrs()
        } else {
            match local_addr.ip() {
                IpAddr::V4(ip) => vec![ip],
                IpAddr::V6(_) => Vec::new(),
            }
        };
        let mut primary_local_base = if local_addr.ip().is_unspecified() {
            local_ipv4s
                .first()
                .map(|ip| SocketAddr::new(IpAddr::V4(*ip), local_addr.port()))
                .unwrap_or_else(|| {
                    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), local_addr.port())
                })
        } else {
            local_addr
        };

        let mut relays: HashMap<String, RelayP2pSlot> = HashMap::new();
        let mut forwarders: HashMap<String, JoinHandle<()>> = HashMap::new();
        let mut sessions: HashMap<(String, String), HostIceSession> = HashMap::new();
        let mut stun_refresh = tokio::time::interval(HOST_STUN_REFRESH_INTERVAL);
        stun_refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let _ = stun_refresh.tick().await;

        loop {
            let next_ice_timeout = sessions
                .values_mut()
                .filter_map(|session| session.agent.poll_timeout())
                .min()
                .map(tokio::time::Instant::from_std);

            tokio::select! {
                biased;
                () = async { let _ = stop_rx.wait_for(|stop| *stop).await; } => break,
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else {
                        break;
                    };
                    match cmd {
                        HubCommand::Attach { endpoint_id, mut signaling } => {
                            if let Some(old) = forwarders.remove(&endpoint_id) {
                                old.abort();
                            }
                            sessions.retain(|(ep, _), _| ep != &endpoint_id);
                            let tx = event_tx.clone();
                            let ep = endpoint_id.clone();
                            let relay_url = signaling.relay_url.clone();
                            let outbound = signaling.outbound;
                            let forwarder = tokio::spawn(async move {
                                while let Some(event) = signaling.events.recv().await {
                                    if tx.send((ep.clone(), Some(event))).await.is_err() {
                                        break;
                                    }
                                }
                                let _ = tx.send((ep, None)).await;
                            });
                            forwarders.insert(endpoint_id.clone(), forwarder);
                            relays.insert(
                                endpoint_id,
                                RelayP2pSlot {
                                    relay_url,
                                    outbound,
                                    p2p_supported: false,
                                    stun_target: None,
                                    pending_stun_tx: None,
                                },
                            );
                        }
                        HubCommand::Detach { endpoint_id } => {
                            if let Some(task) = forwarders.remove(&endpoint_id) {
                                task.abort();
                            }
                            relays.remove(&endpoint_id);
                            sessions.retain(|(ep, _), _| ep != &endpoint_id);
                        }
                    }
                }
                incoming = event_rx.recv() => {
                    let Some((endpoint_id, maybe_event)) = incoming else {
                        break;
                    };
                    let Some(event) = maybe_event else {
                        forwarders.remove(&endpoint_id);
                        relays.remove(&endpoint_id);
                        sessions.retain(|(ep, _), _| ep != &endpoint_id);
                        continue;
                    };
                    let Some(slot) = relays.get_mut(&endpoint_id) else {
                        continue;
                    };
                    match event {
                        P2pHostEvent::ServerReady { p2p_supported, stun_addr } => {
                            slot.p2p_supported = p2p_supported;
                            if p2p_supported {
                                slot.stun_target = match stun_addr
                                    .as_deref()
                                    .and_then(|adv| stun::resolve_stun_target(adv, &slot.relay_url))
                                {
                                    Some(resolved) => resolve_socket_addr(&resolved).await,
                                    None => None,
                                };
                                if let Some(target) = slot.stun_target
                                    && let Ok(tx_id) = stun::random_tx_id()
                                {
                                    slot.pending_stun_tx = Some(tx_id);
                                    let req = stun::encode_binding_request(tx_id);
                                    let _ = udp.send_to(&req, target).await;
                                }
                            } else {
                                slot.stun_target = None;
                                slot.pending_stun_tx = None;
                                sessions.retain(|(ep, _), _| ep != &endpoint_id);
                            }
                        }
                        P2pHostEvent::Offer(offer) => {
                            if !slot.p2p_supported {
                                let _ = slot.outbound.send(ControlFromHost::P2pReject {
                                    session_id: offer.session_id,
                                    reason: "p2p disabled".into(),
                                });
                                continue;
                            }
                            prune_or_evict_host_sessions(&mut sessions, Instant::now());
                            let mut agent = IceAgent::new(IceCreds::new());
                            agent.set_controlling(false);
                            let (base, ips) = register_host_candidates(&mut agent, local_addr);
                            primary_local_base = base;
                            local_ipv4s = ips;
                            if let Some(mapped) = cached_reflexive {
                                let _ = add_srflx_if_useful(&mut agent, mapped, primary_local_base);
                            } else if slot.pending_stun_tx.is_none()
                                && let Some(target) = slot.stun_target
                                && let Ok(tx_id) = stun::random_tx_id()
                            {
                                slot.pending_stun_tx = Some(tx_id);
                                let req = stun::encode_binding_request(tx_id);
                                let _ = udp.send_to(&req, target).await;
                            }
                            agent.set_remote_credentials(IceCreds {
                                ufrag: offer.ufrag,
                                pass: offer.pwd,
                            });
                            for raw in offer.candidates {
                                if let Ok(candidate) = Candidate::from_sdp_string(&raw) {
                                    agent.add_remote_candidate(candidate);
                                }
                            }
                            let now = Instant::now();
                            drive_agent_now(&mut agent, now);
                            flush_agent_transmits(&mut agent, &udp).await;
                            let local_creds = agent.local_credentials().clone();
                            let answer = P2pAnswerPayload {
                                session_id: offer.session_id.clone(),
                                ufrag: local_creds.ufrag,
                                pwd: local_creds.pass,
                                candidates: local_candidate_strings(&agent),
                            };
                            let _ = slot.outbound.send(ControlFromHost::P2pAnswer(answer));
                            sessions.insert(
                                (endpoint_id, offer.session_id),
                                HostIceSession {
                                    agent,
                                    created_at: now,
                                    connected: false,
                                },
                            );
                        }
                        P2pHostEvent::Candidate(cand) => {
                            let key = (endpoint_id, cand.session_id);
                            if let Some(session) = sessions.get_mut(&key)
                                && let Ok(parsed) = Candidate::from_sdp_string(&cand.candidate)
                            {
                                session.agent.add_remote_candidate(parsed);
                                drive_agent_now(&mut session.agent, Instant::now());
                                flush_agent_transmits(&mut session.agent, &udp).await;
                            }
                        }
                    }
                }
                pkt = udp.recv_from() => {
                    let Some(pkt) = pkt else {
                        break;
                    };
                    let mut matched_stun = None;
                    for slot in relays.values_mut() {
                        if let Some(tx_id) = slot.pending_stun_tx
                            && let Some(mapped) = stun::parse_binding_response(&pkt.data, &tx_id)
                        {
                            slot.pending_stun_tx = None;
                            matched_stun = Some(mapped);
                            break;
                        }
                    }
                    if let Some(mapped) = matched_stun {
                        if cached_reflexive != Some(mapped) {
                            cached_reflexive = Some(mapped);
                            for ((ep, session_id), session) in &mut sessions {
                                if let Some(sdp) =
                                    add_srflx_if_useful(&mut session.agent, mapped, primary_local_base)
                                    && let Some(slot) = relays.get(ep)
                                {
                                    let _ = slot.outbound.send(ControlFromHost::P2pCandidate(
                                        P2pCandidatePayload {
                                            session_id: session_id.clone(),
                                            candidate: sdp,
                                        },
                                    ));
                                }
                            }
                        }
                        continue;
                    }
                    if let Ok(message) = StunMessage::parse(&pkt.data) {
                        let destination = destination_for_source(
                            pkt.from,
                            local_addr,
                            &local_ipv4s,
                            primary_local_base,
                        );
                        let packet = StunPacket {
                            proto: Protocol::Udp,
                            source: pkt.from,
                            destination,
                            message,
                        };
                        let now = Instant::now();
                        for session in sessions.values_mut() {
                            if session.agent.accepts_message(&packet.message) {
                                session.agent.handle_packet(now, packet);
                                flush_agent_transmits(&mut session.agent, &udp).await;
                                drain_host_events(session);
                                break;
                            }
                        }
                    }
                }
                _ = stun_refresh.tick() => {
                    for slot in relays.values_mut() {
                        if slot.p2p_supported
                            && let Some(target) = slot.stun_target
                            && let Ok(tx_id) = stun::random_tx_id()
                        {
                            slot.pending_stun_tx = Some(tx_id);
                            let req = stun::encode_binding_request(tx_id);
                            let _ = udp.send_to(&req, target).await;
                        }
                    }
                }
                () = async {
                    match next_ice_timeout {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                }, if next_ice_timeout.is_some() => {
                    let now = Instant::now();
                    for session in sessions.values_mut() {
                        session.agent.handle_timeout(now);
                        flush_agent_transmits(&mut session.agent, &udp).await;
                        drain_host_events(session);
                    }
                    sessions.retain(|_, session| {
                        !session.agent.state().is_disconnected()
                            && (session.connected
                                || now.saturating_duration_since(session.created_at)
                                    < HOST_SESSION_MAX_AGE)
                    });
                }
            }
        }
        for (_, task) in forwarders {
            task.abort();
        }
    });

    (HostP2pHubHandle { cmd_tx, stop_tx }, task)
}

/// Client-side P2P ICE dialer using `/v1/p2p/signal` and `is::IceAgent`.
pub struct ClientP2pDialer {
    url: String,
    host_id: String,
    device_id: String,
    device_key: [u8; 32],
}

impl ClientP2pDialer {
    pub fn new(
        url: String,
        host_id: String,
        device_id: String,
        device_relay_key_b64: &str,
    ) -> io::Result<Self> {
        let trimmed_url = url.trim().trim_end_matches('/').to_owned();
        let _ = build_ws_url(&trimmed_url, PATH_P2P_SIGNAL)?;
        let normalized_host_id = normalize_host_id(&host_id)?;
        let device_key = decode_device_key_b64(device_relay_key_b64)?;
        Ok(Self {
            url: trimmed_url,
            host_id: normalized_host_id,
            device_id,
            device_key,
        })
    }

    /// Perform STUN gathering + ICE hole-punching over `udp` and return the nominated peer address.
    ///
    /// Keeps an ICE keepalive task alive owning `udp` until `keepalive_stop` turns `true`.
    pub async fn punch<S: P2pUdpSocket>(
        &self,
        mut udp: S,
        timeout: Duration,
        keepalive_stop: watch::Receiver<bool>,
    ) -> io::Result<SocketAddr> {
        let signal_url = build_ws_url(&self.url, PATH_P2P_SIGNAL)?;
        let auth_header =
            sign_client_connect_header(&self.device_key, &self.host_id, &self.device_id)?;
        let ws = connect_ws(&signal_url, &auth_header)
            .await
            .map_err(|err| match err.kind() {
                // Cloudflare Workers (404) and `relay-only` servers (503) do not support P2P signaling.
                io::ErrorKind::NotFound | io::ErrorKind::NotConnected => {
                    io::Error::new(io::ErrorKind::Unsupported, err.to_string())
                }
                _ => err,
            })?;

        let (mut ws_read, mut ws_write) = ws.into_parts();
        let (sig_tx, mut sig_rx) = mpsc::channel::<io::Result<Option<WsFrame>>>(32);
        let reader_task = tokio::spawn(async move {
            loop {
                let next = read_frame(&mut ws_read, false).await;
                let done = !matches!(next, Ok(Some(_)));
                if sig_tx.send(next).await.is_err() || done {
                    break;
                }
            }
        });

        let deadline = tokio::time::Instant::now() + timeout;
        let server_info = tokio::time::timeout_at(deadline, async {
            loop {
                match sig_rx.recv().await {
                    Some(Ok(Some(WsFrame::Text(text)))) => {
                        let parsed: ClientP2pSignal =
                            serde_json::from_str(&text).map_err(|_| {
                                io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "invalid p2p server info",
                                )
                            })?;
                        return Ok(parsed);
                    }
                    Some(Ok(Some(WsFrame::Ping(payload)))) => {
                        let _ = write_frame(&mut ws_write, 0xA, &payload, true).await;
                    }
                    Some(Ok(Some(WsFrame::Pong(_)))) => {}
                    Some(Ok(Some(WsFrame::Close))) | Some(Ok(None)) | None => {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "p2p signaling closed before server info",
                        ));
                    }
                    Some(Ok(Some(WsFrame::Binary(_)))) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "unexpected binary frame on p2p signaling",
                        ));
                    }
                    Some(Err(err)) => return Err(err),
                }
            }
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "p2p server info timed out"))??;

        let (p2p_supported, stun_addr) = match server_info {
            ClientP2pSignal::ServerInfo {
                p2p_supported,
                stun_addr,
            } => (p2p_supported, stun_addr),
            ClientP2pSignal::Error { message, .. } => {
                reader_task.abort();
                return Err(io::Error::new(io::ErrorKind::Unsupported, message));
            }
            _ => {
                reader_task.abort();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected server_info on p2p signaling",
                ));
            }
        };
        if !p2p_supported {
            reader_task.abort();
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "relay server reports p2p unsupported",
            ));
        }

        let local_addr = udp.local_addr();
        let mut agent = IceAgent::new(IceCreds::new());
        agent.set_controlling(true);
        let (primary_local_base, local_ipv4s) = register_host_candidates(&mut agent, local_addr);

        let local_creds = agent.local_credentials().clone();
        let offer = ClientP2pSignal::Offer {
            ufrag: local_creds.ufrag,
            pwd: local_creds.pass,
            candidates: local_candidate_strings(&agent),
        };
        let offer_json = serde_json::to_string(&offer).map_err(io::Error::other)?;
        write_frame(&mut ws_write, 0x1, offer_json.as_bytes(), true).await?;

        // Kick off STUN gathering in parallel with Offer/Answer so LAN/Tailscale peers
        // connect immediately while WAN peers trickle their reflexive candidate.
        let mut pending_stun: Option<(SocketAddr, [u8; 12], tokio::time::Instant, u8)> = None;
        if let Some(resolved_stun) = stun_addr
            .as_deref()
            .and_then(|adv| stun::resolve_stun_target(adv, &self.url))
            && let Some(stun_sock_addr) = resolve_socket_addr(&resolved_stun).await
            && let Ok(tx_id) = stun::random_tx_id()
        {
            let req = stun::encode_binding_request(tx_id);
            let _ = udp.send_to(&req, stun_sock_addr).await;
            pending_stun = Some((
                stun_sock_addr,
                tx_id,
                tokio::time::Instant::now() + STUN_PROBE_RETRY_INTERVAL,
                2,
            ));
        }

        let mut nominated_dest: Option<SocketAddr> = None;
        let result = loop {
            let now_tokio = tokio::time::Instant::now();
            if now_tokio >= deadline {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "p2p ICE negotiation timed out",
                ));
            }
            let agent_timeout = agent.poll_timeout().map(tokio::time::Instant::from_std);
            let stun_retry = pending_stun.map(|(_, _, retry_at, _)| retry_at);
            let next_timeout = agent_timeout
                .into_iter()
                .chain(stun_retry)
                .min()
                .unwrap_or(deadline)
                .min(deadline);

            tokio::select! {
                biased;
                frame = sig_rx.recv() => match frame {
                    Some(Ok(Some(WsFrame::Text(text)))) => {
                        if let Ok(signal) = serde_json::from_str::<ClientP2pSignal>(&text) {
                            match signal {
                                ClientP2pSignal::Answer {
                                    ufrag,
                                    pwd,
                                    candidates,
                                } => {
                                    agent.set_remote_credentials(IceCreds { ufrag, pass: pwd });
                                    for raw in candidates {
                                        if let Ok(candidate) = Candidate::from_sdp_string(&raw) {
                                            agent.add_remote_candidate(candidate);
                                        }
                                    }
                                    drive_agent_now(&mut agent, Instant::now());
                                }
                                ClientP2pSignal::Candidate { candidate } => {
                                    if let Ok(parsed) = Candidate::from_sdp_string(&candidate) {
                                        agent.add_remote_candidate(parsed);
                                        drive_agent_now(&mut agent, Instant::now());
                                    }
                                }
                                ClientP2pSignal::Error { message, .. } => {
                                    break Err(io::Error::new(io::ErrorKind::ConnectionRefused, message));
                                }
                                ClientP2pSignal::ServerInfo { .. } | ClientP2pSignal::Offer { .. } => {}
                            }
                        }
                    }
                    Some(Ok(Some(WsFrame::Ping(payload)))) => {
                        let _ = write_frame(&mut ws_write, 0xA, &payload, true).await;
                    }
                    Some(Ok(Some(WsFrame::Pong(_)))) => {}
                    Some(Ok(Some(WsFrame::Close))) | Some(Ok(None)) | None => {
                        if nominated_dest.is_none() {
                            break Err(io::Error::new(
                                io::ErrorKind::NotConnected,
                                "p2p signaling closed before ICE nomination",
                            ));
                        }
                    }
                    Some(Ok(Some(WsFrame::Binary(_)))) => {}
                    Some(Err(err)) => break Err(err),
                },
                pkt = udp.recv_from() => {
                    let Some(pkt) = pkt else {
                        break Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "p2p UDP socket closed",
                        ));
                    };
                    if let Some((_, tx_id, _, _)) = pending_stun
                        && let Some(mapped) = stun::parse_binding_response(&pkt.data, &tx_id)
                    {
                        pending_stun = None;
                        if let Some(sdp) = add_srflx_if_useful(&mut agent, mapped, primary_local_base) {
                            let trickle = ClientP2pSignal::Candidate { candidate: sdp };
                            if let Ok(json) = serde_json::to_string(&trickle) {
                                let _ = write_frame(&mut ws_write, 0x1, json.as_bytes(), true).await;
                            }
                            drive_agent_now(&mut agent, Instant::now());
                            flush_agent_transmits(&mut agent, &udp).await;
                        }
                        continue;
                    }
                    if let Ok(message) = StunMessage::parse(&pkt.data) {
                        let destination = destination_for_source(
                            pkt.from,
                            local_addr,
                            &local_ipv4s,
                            primary_local_base,
                        );
                        let packet = StunPacket {
                            proto: Protocol::Udp,
                            source: pkt.from,
                            destination,
                            message,
                        };
                        agent.handle_packet(Instant::now(), packet);
                    }
                }
                () = tokio::time::sleep_until(next_timeout) => {
                    let fired_at = tokio::time::Instant::now();
                    if let Some((stun_sock_addr, tx_id, retry_at, retries_left)) = pending_stun
                        && fired_at >= retry_at
                    {
                        if retries_left > 0 {
                            let req = stun::encode_binding_request(tx_id);
                            let _ = udp.send_to(&req, stun_sock_addr).await;
                            pending_stun = Some((
                                stun_sock_addr,
                                tx_id,
                                fired_at + STUN_PROBE_SUBSEQUENT_RETRY,
                                retries_left - 1,
                            ));
                        } else {
                            pending_stun = None;
                        }
                    }
                    if agent_timeout.is_some_and(|at| fired_at >= at) {
                        agent.handle_timeout(Instant::now());
                    }
                }
            }

            flush_agent_transmits(&mut agent, &udp).await;
            while let Some(event) = agent.poll_event() {
                if let IceAgentEvent::NominatedSend { destination, .. } = event {
                    nominated_dest = Some(destination);
                }
            }
            if let Some(dest) = nominated_dest
                && agent.state().is_connected()
            {
                break Ok(dest);
            }
            if agent.state().is_disconnected() {
                break Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "p2p ICE disconnected",
                ));
            }
        };

        reader_task.abort();
        let _ = write_frame(&mut ws_write, 0x8, &[], true).await;

        let nominated = result?;
        spawn_client_ice_keepalive(
            agent,
            udp,
            local_addr,
            local_ipv4s,
            primary_local_base,
            keepalive_stop,
        );
        Ok(nominated)
    }
}

fn spawn_client_ice_keepalive<S: P2pUdpSocket>(
    mut agent: IceAgent,
    mut udp: S,
    local_addr: SocketAddr,
    local_ipv4s: Vec<Ipv4Addr>,
    primary_local_base: SocketAddr,
    mut stop_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        loop {
            let next_timeout = agent.poll_timeout().map(tokio::time::Instant::from_std);
            tokio::select! {
                biased;
                () = async { let _ = stop_rx.wait_for(|stop| *stop).await; } => break,
                pkt = udp.recv_from() => {
                    let Some(pkt) = pkt else {
                        break;
                    };
                    if let Ok(message) = StunMessage::parse(&pkt.data) {
                        let destination = destination_for_source(
                            pkt.from,
                            local_addr,
                            &local_ipv4s,
                            primary_local_base,
                        );
                        let packet = StunPacket {
                            proto: Protocol::Udp,
                            source: pkt.from,
                            destination,
                            message,
                        };
                        agent.handle_packet(Instant::now(), packet);
                        flush_agent_transmits(&mut agent, &udp).await;
                        while agent.poll_event().is_some() {}
                    }
                }
                () = async {
                    match next_timeout {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                }, if next_timeout.is_some() => {
                    agent.handle_timeout(Instant::now());
                    flush_agent_transmits(&mut agent, &udp).await;
                    while agent.poll_event().is_some() {}
                    if agent.state().is_disconnected() {
                        break;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        io,
        net::{Ipv4Addr, SocketAddr},
        pin::Pin,
        sync::Arc,
        time::Duration,
    };

    use tokio::sync::mpsc;

    use crate::{
        P2pHostEvent, P2pHostSignaling,
        protocol::{ControlFromHost, P2pOfferPayload},
        spawn_host_p2p_hub,
    };

    use morino_transport::remote_tls::{RelayDialPurpose, RemoteServerIdentity};
    use tokio::{
        net::{TcpListener, UdpSocket},
        sync::watch,
    };

    use super::{P2pUdpSocket, UdpPacket, spawn_host_p2p_driver};
    use crate::{
        model::{
            RelayHostConfig, RelayStatus, build_p2p_dialer, build_relay_dialer, start_relay_host,
        },
        protocol::RelayServerMode,
        server::{RelayServer, RelayServerConfig},
        stun::spawn_stun_server,
    };

    struct PlainUdpAdapter {
        sock: Arc<UdpSocket>,
        local_addr: SocketAddr,
    }

    impl PlainUdpAdapter {
        async fn bind_loopback() -> Self {
            let sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
            let local_addr = sock.local_addr().unwrap();
            Self { sock, local_addr }
        }
    }

    impl P2pUdpSocket for PlainUdpAdapter {
        fn local_addr(&self) -> SocketAddr {
            self.local_addr
        }

        fn send_to<'a>(
            &'a self,
            data: &'a [u8],
            to: SocketAddr,
        ) -> Pin<Box<dyn Future<Output = io::Result<usize>> + Send + 'a>> {
            Box::pin(async move { self.sock.send_to(data, to).await })
        }

        fn recv_from<'a>(
            &'a mut self,
        ) -> Pin<Box<dyn Future<Output = Option<UdpPacket>> + Send + 'a>> {
            Box::pin(async move {
                let mut buf = vec![0u8; 2048];
                let (len, from) = self.sock.recv_from(&mut buf).await.ok()?;
                buf.truncate(len);
                Some(UdpPacket { data: buf, from })
            })
        }
    }

    struct IntegratedTestServer {
        url: String,
        server: RelayServer,
        stop_tx: watch::Sender<bool>,
    }

    impl Drop for IntegratedTestServer {
        fn drop(&mut self) {
            self.stop_tx.send_replace(true);
        }
    }

    async fn spawn_integrated_server(secret: &str, mode: RelayServerMode) -> IntegratedTestServer {
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let stun_public_addr = if mode.allows_p2p() {
            let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let addr = udp.local_addr().unwrap();
            let _ = spawn_stun_server(udp, stop_rx.clone());
            Some(addr.to_string())
        } else {
            None
        };
        let mut cfg = RelayServerConfig::new(secret.as_bytes().to_vec());
        cfg.mode = mode;
        cfg.stun_public_addr = stun_public_addr;
        let server = RelayServer::new(cfg).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let serve = server.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = async { let _ = stop_rx.wait_for(|v| *v).await; } => break,
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => {
                            let _ = stream.set_nodelay(true);
                            let srv = serve.clone();
                            tokio::spawn(async move { srv.serve_stream(stream).await });
                        }
                        Err(_) => break,
                    }
                }
            }
        });
        IntegratedTestServer {
            url: format!("http://127.0.0.1:{port}"),
            server,
            stop_tx,
        }
    }

    async fn wait_connected(host: &dyn crate::model::RelayHostControl) {
        for _ in 0..100 {
            if matches!(host.status(), RelayStatus::Connected { .. }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("host did not connect: {:?}", host.status());
    }

    #[tokio::test]
    async fn p2p_ice_punches_and_nominates_over_auto_relay_server() {
        let secret = "p2p-auto-mode-test-secret";
        let relay = spawn_integrated_server(secret, RelayServerMode::Auto).await;
        let dir = tempfile::tempdir().unwrap();
        let server_id = RemoteServerIdentity::load_or_generate(dir.path()).unwrap();
        let host_id = server_id.pin_hex();

        let (host, _incoming) = start_relay_host(
            RelayHostConfig::MorinoRelay {
                url: relay.url.clone(),
                public_url: None,
                secret: secret.to_owned(),
            },
            host_id,
            Vec::new(),
        )
        .unwrap();
        let signaling = host.take_p2p_signaling().expect("p2p signaling");
        let host_udp = PlainUdpAdapter::bind_loopback().await;
        let host_udp_addr = host_udp.local_addr();
        let (host_stop_tx, host_stop_rx) = watch::channel(false);
        let _host_driver = spawn_host_p2p_driver(signaling, host_udp, host_stop_rx);
        wait_connected(host.as_ref()).await;

        let grant = host.mint_client_grant("dev-p2p").unwrap();
        let p2p_dialer = build_p2p_dialer(&grant).unwrap();
        let client_udp = PlainUdpAdapter::bind_loopback().await;
        let (client_stop_tx, client_stop_rx) = watch::channel(false);

        let nominated = p2p_dialer
            .punch(client_udp, Duration::from_secs(4), client_stop_rx)
            .await
            .expect("ICE punch should nominate host addr");
        assert_eq!(nominated, host_udp_addr);
        assert_eq!(relay.server.stats().p2p_signals, 1);

        client_stop_tx.send_replace(true);
        host_stop_tx.send_replace(true);
    }

    #[tokio::test]
    async fn relay_only_server_fast_fails_p2p_with_unsupported() {
        let secret = "p2p-relay-only-test-secret";
        let relay = spawn_integrated_server(secret, RelayServerMode::RelayOnly).await;
        let dir = tempfile::tempdir().unwrap();
        let server_id = RemoteServerIdentity::load_or_generate(dir.path()).unwrap();
        let host_id = server_id.pin_hex();

        let (host, _incoming) = start_relay_host(
            RelayHostConfig::MorinoRelay {
                url: relay.url.clone(),
                public_url: None,
                secret: secret.to_owned(),
            },
            host_id,
            Vec::new(),
        )
        .unwrap();
        wait_connected(host.as_ref()).await;

        let grant = host.mint_client_grant("dev-relay-only").unwrap();
        let p2p_dialer = build_p2p_dialer(&grant).unwrap();
        let client_udp = PlainUdpAdapter::bind_loopback().await;
        let (_stop_tx, stop_rx) = watch::channel(false);

        let err = p2p_dialer
            .punch(client_udp, Duration::from_secs(2), stop_rx)
            .await
            .err()
            .expect("relay-only must fail p2p");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    }

    #[tokio::test]
    async fn p2p_only_server_allows_p2p_and_rejects_relay_connect() {
        let secret = "p2p-only-test-secret";
        let relay = spawn_integrated_server(secret, RelayServerMode::P2pOnly).await;
        let dir = tempfile::tempdir().unwrap();
        let server_id = RemoteServerIdentity::load_or_generate(dir.path()).unwrap();
        let host_id = server_id.pin_hex();

        let (host, _incoming) = start_relay_host(
            RelayHostConfig::MorinoRelay {
                url: relay.url.clone(),
                public_url: None,
                secret: secret.to_owned(),
            },
            host_id,
            Vec::new(),
        )
        .unwrap();
        let signaling = host.take_p2p_signaling().expect("p2p signaling");
        let host_udp = PlainUdpAdapter::bind_loopback().await;
        let host_udp_addr = host_udp.local_addr();
        let (host_stop_tx, host_stop_rx) = watch::channel(false);
        let _host_driver = spawn_host_p2p_driver(signaling, host_udp, host_stop_rx);
        wait_connected(host.as_ref()).await;

        let grant = host.mint_client_grant("dev-p2p-only").unwrap();
        let relay_dialer = build_relay_dialer(&grant).unwrap();
        let relay_err = relay_dialer
            .dial(RelayDialPurpose::Business)
            .await
            .err()
            .expect("p2p-only must reject relay connect");
        assert_eq!(relay_err.kind(), io::ErrorKind::NotConnected);

        let p2p_dialer = build_p2p_dialer(&grant).unwrap();
        let client_udp = PlainUdpAdapter::bind_loopback().await;
        let (client_stop_tx, client_stop_rx) = watch::channel(false);
        let nominated = p2p_dialer
            .punch(client_udp, Duration::from_secs(4), client_stop_rx)
            .await
            .expect("ICE punch should succeed in p2p-only mode");
        assert_eq!(nominated, host_udp_addr);
        assert_eq!(relay.server.stats().p2p_signals, 1);

        client_stop_tx.send_replace(true);
        host_stop_tx.send_replace(true);
    }

    #[test]
    fn virtual_interfaces_excluded_and_destination_matches_local_subnet() {
        assert!(super::is_virtual_bridge_interface("feth3336"));
        assert!(super::is_virtual_bridge_interface("awdl0"));
        assert!(super::is_virtual_bridge_interface("bridge0"));
        assert!(!super::is_virtual_bridge_interface("en0"));
        assert!(!super::is_virtual_bridge_interface("utun100"));

        let local_addr: SocketAddr = "0.0.0.0:49762".parse().unwrap();
        let primary: SocketAddr = "192.168.31.169:49762".parse().unwrap();
        let local_ipv4s = vec![
            Ipv4Addr::new(192, 168, 31, 169),
            Ipv4Addr::new(100, 114, 235, 218),
        ];

        assert_eq!(
            super::destination_for_source(
                "127.0.0.1:50000".parse().unwrap(),
                local_addr,
                &local_ipv4s,
                primary,
            ),
            "127.0.0.1:49762".parse().unwrap()
        );
        assert_eq!(
            super::destination_for_source(
                "100.114.235.218:50000".parse().unwrap(),
                local_addr,
                &local_ipv4s,
                primary,
            ),
            "100.114.235.218:49762".parse().unwrap()
        );
        assert_eq!(
            super::destination_for_source(
                "192.168.31.42:50000".parse().unwrap(),
                local_addr,
                &local_ipv4s,
                primary,
            ),
            primary
        );
        assert_eq!(
            super::destination_for_source(
                "100.114.235.99:50000".parse().unwrap(),
                local_addr,
                &local_ipv4s,
                primary,
            ),
            "100.114.235.218:49762".parse().unwrap()
        );
        assert_eq!(
            super::destination_for_source(
                "203.0.113.10:50000".parse().unwrap(),
                local_addr,
                &local_ipv4s,
                primary,
            ),
            primary
        );
    }

    #[tokio::test]
    async fn host_p2p_hub_isolates_colliding_session_ids_and_detaches_cleanly() {
        let host_udp = PlainUdpAdapter::bind_loopback().await;
        let (hub, _task) = spawn_host_p2p_hub(host_udp);

        let (ev1_tx, ev1_rx) = mpsc::channel(16);
        let (out1_tx, mut out1_rx) = mpsc::unbounded_channel();
        hub.attach_relay(
            "relay-a".to_owned(),
            P2pHostSignaling {
                relay_url: "http://127.0.0.1:18787".to_owned(),
                events: ev1_rx,
                outbound: out1_tx,
            },
        );
        let (ev2_tx, ev2_rx) = mpsc::channel(16);
        let (out2_tx, mut out2_rx) = mpsc::unbounded_channel();
        hub.attach_relay(
            "relay-b".to_owned(),
            P2pHostSignaling {
                relay_url: "http://127.0.0.1:18788".to_owned(),
                events: ev2_rx,
                outbound: out2_tx,
            },
        );

        ev1_tx
            .send(P2pHostEvent::ServerReady {
                p2p_supported: true,
                stun_addr: None,
            })
            .await
            .unwrap();
        ev2_tx
            .send(P2pHostEvent::ServerReady {
                p2p_supported: true,
                stun_addr: None,
            })
            .await
            .unwrap();

        let shared_session = "same-session-id".to_owned();
        ev1_tx
            .send(P2pHostEvent::Offer(P2pOfferPayload {
                session_id: shared_session.clone(),
                device_id: "dev-1".to_owned(),
                ufrag: "ufrag1".to_owned(),
                pwd: "password-one-1234567890".to_owned(),
                candidates: Vec::new(),
            }))
            .await
            .unwrap();
        ev2_tx
            .send(P2pHostEvent::Offer(P2pOfferPayload {
                session_id: shared_session.clone(),
                device_id: "dev-2".to_owned(),
                ufrag: "ufrag2".to_owned(),
                pwd: "password-two-1234567890".to_owned(),
                candidates: Vec::new(),
            }))
            .await
            .unwrap();

        let ans1 = tokio::time::timeout(Duration::from_secs(2), out1_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let ans2 = tokio::time::timeout(Duration::from_secs(2), out2_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match (ans1, ans2) {
            (ControlFromHost::P2pAnswer(a1), ControlFromHost::P2pAnswer(a2)) => {
                assert_eq!(a1.session_id, shared_session);
                assert_eq!(a2.session_id, shared_session);
                assert_ne!(a1.ufrag, a2.ufrag);
            }
            other => panic!("unexpected hub replies: {other:?}"),
        }

        // Detaching relay-a leaves relay-b active.
        hub.detach_relay("relay-a".to_owned());
        ev2_tx
            .send(P2pHostEvent::Offer(P2pOfferPayload {
                session_id: "after-detach".to_owned(),
                device_id: "dev-3".to_owned(),
                ufrag: "ufrag3".to_owned(),
                pwd: "password-three-12345678".to_owned(),
                candidates: Vec::new(),
            }))
            .await
            .unwrap();
        let ans3 = tokio::time::timeout(Duration::from_secs(2), out2_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(ans3, ControlFromHost::P2pAnswer(a) if a.session_id == "after-detach"));

        hub.shutdown();
    }
}
