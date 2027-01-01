//! Host-side pairing control RPCs and client-side discovery / TLS pairing exchange.
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use morino_api::{BackendError, BackendId, ErrorCode, ServiceId};
use morino_transport::remote_tls::{ClientKeyPair, connect_pairing_with_relays, parse_pin_hex};
use morino_ui_core::ipc::request::{RequestError, Requests};
use morino_wire::{
    host_agents::{
        OPERATION_HOST_AGENT_PRESET_REMOVE, OPERATION_HOST_AGENT_PRESET_UPSERT,
        OPERATION_HOST_AGENTS_GET, OPERATION_HOST_NAMING_UPDATE,
        OPERATION_HOST_SESSION_AGENT_PROBE, OPERATION_HOST_SESSION_AGENT_REMOVE,
        OPERATION_HOST_SESSION_AGENT_UPSERT, OPERATION_HOST_TERMINAL_AGENT_PROBE,
        OPERATION_HOST_TERMINAL_AGENT_REMOVE, OPERATION_HOST_TERMINAL_AGENT_REORDER,
        OPERATION_HOST_TERMINAL_AGENT_UPSERT, WireHostAgentIdRequest,
        WireHostAgentPresetUpsertRequest, WireHostAgentsServiceRequest, WireHostAgentsSnapshot,
        WireHostNamingUpdateRequest, WireHostSessionAgentUpsertRequest,
        WireHostTerminalAgentReorderRequest, WireHostTerminalAgentUpsertRequest,
    },
    host_update::{
        OPERATION_HOST_UPDATE_APPLY, OPERATION_HOST_UPDATE_CHECK,
        OPERATION_HOST_UPDATE_SET_CHANNEL, OPERATION_HOST_UPDATE_STATUS,
        WireHostUpdateApplyRequest, WireHostUpdateSetChannelRequest, WireHostUpdateSnapshot,
    },
    pairing::{
        OPERATION_DEVICE_ROUTES_GET, OPERATION_PAIRING_BEGIN, OPERATION_PAIRING_CANCEL,
        OPERATION_PAIRING_DECIDE, OPERATION_PAIRING_REVOKE, OPERATION_PAIRING_STATUS,
        OPERATION_TRANSPORT_DIRECT_SET, OPERATION_TRANSPORT_REMOVE, OPERATION_TRANSPORT_UPDATE,
        OPERATION_TRANSPORT_UPSERT, OPERATION_TRANSPORTS_GET, PAIRING_DISCOVERY_PORT,
        PAIRING_DISCOVERY_PROBE, PAIRING_MAX_EXCHANGE_BYTES, PairWireRequest, PairWireResponse,
        PairingDiscoveryBeacon, WireDeviceRouteBundle, WireDeviceRoutesGet,
        WireHostTransportsSnapshot, WirePairingAck, WirePairingDecide, WirePairingRelay,
        WirePairingRevoke, WirePairingRevokeResult, WirePairingServiceRequest, WirePairingSession,
        WirePairingStatus, WireTransportDirectSet, WireTransportRemove, WireTransportUpdate,
        WireTransportUpsert, WireTransportUpsertResult,
    },
    schema_is_supported,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    daemon::{
        DirectEndpointOverride, ProfileDraft, ProfileEndpoint,
        credentials::{CredentialStore, PairedCredentials},
    },
    ipc::{ClientControl, RemoteError},
};

const PAIR_RESPONSE_TIMEOUT: Duration = Duration::from_secs(180);

fn require_schema(schema: u32) -> Result<(), RequestError> {
    if schema_is_supported(schema) {
        Ok(())
    } else {
        Err(RequestError::Operation(BackendError::new(
            ErrorCode::Unsupported,
            "unsupported pairing schema",
        )))
    }
}

fn service_request(
    requests: &Requests,
    operation: &str,
    schema: u32,
    service: &ServiceId,
) -> Result<Value, RequestError> {
    requests.call(
        operation,
        serde_json::to_value(WirePairingServiceRequest {
            schema,
            service: service.into(),
        })?,
    )
}

fn parse_agents_snapshot(raw: Value) -> Result<WireHostAgentsSnapshot, RemoteError> {
    let snapshot: WireHostAgentsSnapshot = serde_json::from_value(raw)
        .map_err(|error| RemoteError::from(RequestError::from(error)))?;
    require_schema(snapshot.schema).map_err(RemoteError::from)?;
    Ok(snapshot)
}

impl ClientControl {
    pub fn pairing_begin(&self, service: &ServiceId) -> Result<WirePairingSession, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let raw = service_request(
            &lane.requests,
            OPERATION_PAIRING_BEGIN,
            lane.schema(),
            service,
        )?;
        let session: WirePairingSession =
            serde_json::from_value(raw).map_err(|e| RemoteError::from(RequestError::from(e)))?;
        require_schema(session.schema)?;
        Ok(session)
    }

    pub fn pairing_status(&self, service: &ServiceId) -> Result<WirePairingStatus, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let raw = service_request(
            &lane.requests,
            OPERATION_PAIRING_STATUS,
            lane.schema(),
            service,
        )?;
        let status: WirePairingStatus =
            serde_json::from_value(raw).map_err(|e| RemoteError::from(RequestError::from(e)))?;
        require_schema(status.schema)?;
        Ok(status)
    }

    pub fn pairing_decide(
        &self,
        service: &ServiceId,
        request_id: String,
        approve: bool,
    ) -> Result<WirePairingAck, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let ack: WirePairingAck = lane.requests.call(
            OPERATION_PAIRING_DECIDE,
            serde_json::to_value(WirePairingDecide {
                schema: lane.schema(),
                service: service.into(),
                request_id,
                approve,
            })
            .map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(ack.schema)?;
        Ok(ack)
    }

    pub fn pairing_cancel(&self, service: &ServiceId) -> Result<WirePairingAck, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let raw = service_request(
            &lane.requests,
            OPERATION_PAIRING_CANCEL,
            lane.schema(),
            service,
        )?;
        let ack: WirePairingAck =
            serde_json::from_value(raw).map_err(|e| RemoteError::from(RequestError::from(e)))?;
        require_schema(ack.schema)?;
        Ok(ack)
    }

    pub fn pairing_revoke(
        &self,
        service: &ServiceId,
        device_id: String,
    ) -> Result<WirePairingRevokeResult, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let result: WirePairingRevokeResult = lane.requests.call(
            OPERATION_PAIRING_REVOKE,
            serde_json::to_value(WirePairingRevoke {
                schema: lane.schema(),
                service: service.into(),
                device_id,
            })
            .map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(result.schema)?;
        Ok(result)
    }

    pub fn transports_get(
        &self,
        service: &ServiceId,
    ) -> Result<WireHostTransportsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let raw = service_request(
            &lane.requests,
            OPERATION_TRANSPORTS_GET,
            lane.schema(),
            service,
        )?;
        let snapshot: WireHostTransportsSnapshot =
            serde_json::from_value(raw).map_err(|e| RemoteError::from(RequestError::from(e)))?;
        require_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub fn transport_direct_set(
        &self,
        service: &ServiceId,
        mut req: WireTransportDirectSet,
    ) -> Result<WireHostTransportsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let snapshot: WireHostTransportsSnapshot = lane.requests.call(
            OPERATION_TRANSPORT_DIRECT_SET,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub fn transport_upsert(
        &self,
        service: &ServiceId,
        mut req: WireTransportUpsert,
    ) -> Result<WireTransportUpsertResult, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let result: WireTransportUpsertResult = lane.requests.call(
            OPERATION_TRANSPORT_UPSERT,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(result.schema)?;
        Ok(result)
    }

    pub fn transport_update(
        &self,
        service: &ServiceId,
        mut req: WireTransportUpdate,
    ) -> Result<WireHostTransportsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let snapshot: WireHostTransportsSnapshot = lane.requests.call(
            OPERATION_TRANSPORT_UPDATE,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub fn transport_remove(
        &self,
        service: &ServiceId,
        endpoint_id: String,
    ) -> Result<WireHostTransportsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let snapshot: WireHostTransportsSnapshot = lane.requests.call(
            OPERATION_TRANSPORT_REMOVE,
            serde_json::to_value(WireTransportRemove {
                schema: lane.schema(),
                service: service.into(),
                endpoint_id,
            })
            .map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub fn device_routes_get(
        &self,
        service: &ServiceId,
    ) -> Result<WireDeviceRouteBundle, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let bundle: WireDeviceRouteBundle = lane.requests.call(
            OPERATION_DEVICE_ROUTES_GET,
            serde_json::to_value(WireDeviceRoutesGet {
                schema: lane.schema(),
                service: service.into(),
            })
            .map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(bundle.schema)?;
        Ok(bundle)
    }

    pub fn host_update_status(
        &self,
        service: &ServiceId,
    ) -> Result<WireHostUpdateSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let raw = service_request(
            &lane.requests,
            OPERATION_HOST_UPDATE_STATUS,
            lane.schema(),
            service,
        )?;
        let snapshot: WireHostUpdateSnapshot =
            serde_json::from_value(raw).map_err(|e| RemoteError::from(RequestError::from(e)))?;
        require_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub fn host_update_check(
        &self,
        service: &ServiceId,
    ) -> Result<WireHostUpdateSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let raw = service_request(
            &lane.requests,
            OPERATION_HOST_UPDATE_CHECK,
            lane.schema(),
            service,
        )?;
        let snapshot: WireHostUpdateSnapshot =
            serde_json::from_value(raw).map_err(|e| RemoteError::from(RequestError::from(e)))?;
        require_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub fn host_update_apply(
        &self,
        service: &ServiceId,
        mut req: WireHostUpdateApplyRequest,
    ) -> Result<WireHostUpdateSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let snapshot: WireHostUpdateSnapshot = lane.requests.call(
            OPERATION_HOST_UPDATE_APPLY,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub fn host_update_set_channel(
        &self,
        service: &ServiceId,
        mut req: WireHostUpdateSetChannelRequest,
    ) -> Result<WireHostUpdateSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let snapshot: WireHostUpdateSnapshot = lane.requests.call(
            OPERATION_HOST_UPDATE_SET_CHANNEL,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub fn host_agents_get(
        &self,
        service: &ServiceId,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let request = WireHostAgentsServiceRequest {
            schema: lane.schema(),
            service: service.into(),
        };
        let raw = lane.requests.call(
            OPERATION_HOST_AGENTS_GET,
            serde_json::to_value(request).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        parse_agents_snapshot(raw)
    }

    pub fn host_session_agent_upsert(
        &self,
        service: &ServiceId,
        mut req: WireHostSessionAgentUpsertRequest,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let raw = lane.requests.call(
            OPERATION_HOST_SESSION_AGENT_UPSERT,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        parse_agents_snapshot(raw)
    }

    pub fn host_session_agent_remove(
        &self,
        service: &ServiceId,
        id: String,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        self.agents_id_request(service, OPERATION_HOST_SESSION_AGENT_REMOVE, id)
    }

    pub fn host_session_agent_probe(
        &self,
        service: &ServiceId,
        id: String,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        self.agents_id_request(service, OPERATION_HOST_SESSION_AGENT_PROBE, id)
    }

    pub fn host_agent_preset_upsert(
        &self,
        service: &ServiceId,
        mut req: WireHostAgentPresetUpsertRequest,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let raw = lane.requests.call(
            OPERATION_HOST_AGENT_PRESET_UPSERT,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        parse_agents_snapshot(raw)
    }

    pub fn host_agent_preset_remove(
        &self,
        service: &ServiceId,
        id: String,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        self.agents_id_request(service, OPERATION_HOST_AGENT_PRESET_REMOVE, id)
    }

    pub fn host_naming_update(
        &self,
        service: &ServiceId,
        mut req: WireHostNamingUpdateRequest,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let raw = lane.requests.call(
            OPERATION_HOST_NAMING_UPDATE,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        parse_agents_snapshot(raw)
    }

    pub fn host_terminal_agent_upsert(
        &self,
        service: &ServiceId,
        mut req: WireHostTerminalAgentUpsertRequest,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let raw = lane.requests.call(
            OPERATION_HOST_TERMINAL_AGENT_UPSERT,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        parse_agents_snapshot(raw)
    }

    pub fn host_terminal_agent_remove(
        &self,
        service: &ServiceId,
        id: String,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        self.agents_id_request(service, OPERATION_HOST_TERMINAL_AGENT_REMOVE, id)
    }

    pub fn host_terminal_agent_reorder(
        &self,
        service: &ServiceId,
        mut req: WireHostTerminalAgentReorderRequest,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        req.schema = lane.schema();
        req.service = service.into();
        let raw = lane.requests.call(
            OPERATION_HOST_TERMINAL_AGENT_REORDER,
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        parse_agents_snapshot(raw)
    }

    pub fn host_terminal_agent_probe(
        &self,
        service: &ServiceId,
        id: String,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        self.agents_id_request(service, OPERATION_HOST_TERMINAL_AGENT_PROBE, id)
    }

    fn agents_id_request(
        &self,
        service: &ServiceId,
        operation: &str,
        id: String,
    ) -> Result<WireHostAgentsSnapshot, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let request = WireHostAgentIdRequest {
            schema: lane.schema(),
            service: service.into(),
            id,
        };
        let raw = lane.requests.call(
            operation,
            serde_json::to_value(request).map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        parse_agents_snapshot(raw)
    }

    pub(crate) fn observe_device_routes(
        &self,
        service: &ServiceId,
    ) -> Result<DeviceRoutesStream, RemoteError> {
        let lane = self.registry_client_at(service)?;
        DeviceRoutesStream::open(lane.requests.clone(), service, lane.schema())
    }
}

/// Live push stream consuming `host.device_routes_observe` events for one paired host.
pub struct DeviceRoutesStream {
    stream: morino_ui_core::ipc::subscription::BoundSubscription,
}

impl DeviceRoutesStream {
    fn open(
        requests: std::sync::Arc<Requests>,
        service: &ServiceId,
        schema: u32,
    ) -> Result<Self, RemoteError> {
        let stream =
            morino_ui_core::ipc::subscription::BoundSubscription::reserve(requests.clone());
        let subscription = stream.id();
        let req = morino_wire::pairing::WireDeviceRoutesObserve {
            schema,
            service: service.into(),
            subscription,
        };
        let args =
            serde_json::to_value(req).map_err(|e| RemoteError::from(RequestError::from(e)))?;
        let ack: u64 =
            requests.call(morino_wire::pairing::OPERATION_DEVICE_ROUTES_OBSERVE, args)?;
        if ack != subscription {
            return Err(RemoteError::from(RequestError::Operation(
                BackendError::new(
                    ErrorCode::InvalidInput,
                    "device routes subscription mismatch",
                ),
            )));
        }
        Ok(Self { stream })
    }

    #[allow(clippy::result_unit_err)]
    pub(crate) fn poll(&mut self) -> Result<Option<WireDeviceRouteBundle>, ()> {
        let mut latest = None;
        for _ in 0..32 {
            let Some(frame) = self.stream.queue().pop() else {
                break;
            };
            let morino_ui_core::ipc::inbound::SubscriptionFrame::Event(event) = frame else {
                return Err(());
            };
            if let morino_wire::lifecycle::WireSubscriptionEventBody::DeviceRoutesChanged {
                bundle,
            } = event.event
            {
                latest = Some(*bundle);
            }
        }
        Ok(latest)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredHost {
    pub host_name: String,
    pub endpoints: Vec<String>,
    pub port: u16,
    pub pin: String,
    pub pairing_active: bool,
    pub backend_id_short: Option<String>,
}

fn is_loopback_endpoint(ep: &str) -> bool {
    ep == "127.0.0.1"
        || ep == "::1"
        || ep.eq_ignore_ascii_case("localhost")
        || ep.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn is_virtual_iface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "docker", "virbr", "br-", "veth", "podman", "cni", "flannel", "utun", "awdl", "llw",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

fn collect_interface_probes() -> Vec<(Ipv4Addr, SocketAddr)> {
    let mut probes: Vec<(Ipv4Addr, SocketAddr)> = Vec::new();
    // SAFETY: getifaddrs allocates a linked list released by freeifaddrs.
    unsafe {
        let mut ptr: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ptr) == 0 {
            let mut cur = ptr;
            while !cur.is_null() {
                let ifa = &*cur;
                let flags = ifa.ifa_flags as i32;
                let name = if ifa.ifa_name.is_null() {
                    String::new()
                } else {
                    std::ffi::CStr::from_ptr(ifa.ifa_name)
                        .to_string_lossy()
                        .into_owned()
                };
                if (flags & libc::IFF_UP) != 0
                    && (flags & libc::IFF_BROADCAST) != 0
                    && !is_virtual_iface_name(&name)
                    && !ifa.ifa_addr.is_null()
                    && !ifa.ifa_netmask.is_null()
                    && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET
                    && (*ifa.ifa_netmask).sa_family as i32 == libc::AF_INET
                {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let mask_sin = &*(ifa.ifa_netmask as *const libc::sockaddr_in);
                    let ip_u32 = u32::from_be(sin.sin_addr.s_addr);
                    let mask_u32 = u32::from_be(mask_sin.sin_addr.s_addr);
                    let ip = Ipv4Addr::from(ip_u32);
                    let [a, b, ..] = ip.octets();
                    let is_fake_ip_tun = a == 198 && (b == 18 || b == 19);
                    if !ip.is_loopback()
                        && !ip.is_link_local()
                        && !ip.is_unspecified()
                        && !is_fake_ip_tun
                        && mask_u32 != 0
                        && mask_u32 != u32::MAX
                    {
                        let bcast = Ipv4Addr::from(ip_u32 | !mask_u32);
                        let target = SocketAddr::new(IpAddr::V4(bcast), PAIRING_DISCOVERY_PORT);
                        if !probes.contains(&(ip, target)) {
                            probes.push((ip, target));
                        }
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(ptr);
        }
    }
    probes
}

#[cfg(test)]
fn collect_discovery_targets() -> Vec<SocketAddr> {
    let mut targets = vec![
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), PAIRING_DISCOVERY_PORT),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), PAIRING_DISCOVERY_PORT),
    ];
    for (_, bcast) in collect_interface_probes() {
        if !targets.contains(&bcast) {
            targets.push(bcast);
        }
    }
    targets
}

/// Parse an optional custom remote host override (`host`, `host:port`, `ipv4`,
/// `ipv4:port`, bare IPv6, `[ipv6]`, or `[ipv6]:port`) for WAN/port-forwarding.
pub fn parse_host_port_override(raw: &str, default_port: u16) -> Result<(String, u16), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("host address is empty".into());
    }
    if trimmed.contains("://")
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '?' | '#'))
    {
        return Err("invalid host address format".into());
    }
    let (host, port) = if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((addr, after)) = rest.split_once(']') else {
            return Err("missing closing bracket for IPv6 address".into());
        };
        let ip = addr
            .parse::<Ipv6Addr>()
            .map_err(|_| "invalid IPv6 address".to_owned())?;
        let port = if after.is_empty() {
            default_port
        } else if let Some(port_str) = after.strip_prefix(':') {
            parse_nonzero_port(port_str)?
        } else {
            return Err("invalid suffix after IPv6 address".into());
        };
        (ip.to_string(), port)
    } else if let Ok(ip) = trimmed.parse::<Ipv6Addr>() {
        (ip.to_string(), default_port)
    } else if let Some((h, port_str)) = trimmed.rsplit_once(':') {
        if h.contains(':') {
            return Err("wrap IPv6 addresses with brackets when specifying a port".into());
        }
        (validate_host(h)?, parse_nonzero_port(port_str)?)
    } else {
        (validate_host(trimmed)?, default_port)
    };
    if port == 0 {
        return Err("port must be between 1 and 65535".into());
    }
    Ok((host, port))
}

fn parse_nonzero_port(raw: &str) -> Result<u16, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid port".into());
    }
    let port = raw.parse::<u16>().map_err(|_| "invalid port".to_owned())?;
    if port == 0 {
        return Err("port must be between 1 and 65535".into());
    }
    Ok(port)
}

fn validate_host(host: &str) -> Result<String, String> {
    if host.is_empty() || host.len() > 253 {
        return Err("invalid host name".into());
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(ip.to_string());
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return Err("invalid host name".into());
    }
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("invalid host name".into());
        }
    }
    Ok(host.to_owned())
}

#[cfg(any(test, target_os = "android"))]
fn emulator_host_probe_for(interfaces: &[(Ipv4Addr, SocketAddr)]) -> Option<SocketAddr> {
    interfaces
        .iter()
        .any(|(ip, _)| {
            let octets = ip.octets();
            octets[0] == 10 && octets[1] == 0 && octets[2] == 2 && octets[3] != 2
        })
        .then(|| {
            SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(10, 0, 2, 2)),
                PAIRING_DISCOVERY_PORT,
            )
        })
}

/// Broadcast UDP probes on loopback and per-physical-IPv4-interface sockets,
/// collecting beacons until `timeout` elapses and deduplicating by SPKI pin.
pub fn discover_nearby_hosts(timeout: Duration) -> Vec<DiscoveredHost> {
    let interfaces = collect_interface_probes();
    let mut sockets: Vec<(UdpSocket, Vec<SocketAddr>)> = Vec::new();
    if let Ok(global) = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)) {
        let _ = global.set_broadcast(true);
        let _ = global.set_read_timeout(Some(Duration::from_millis(80)));
        #[cfg_attr(not(target_os = "android"), allow(unused_mut))]
        let mut targets = vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), PAIRING_DISCOVERY_PORT),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), PAIRING_DISCOVERY_PORT),
        ];
        #[cfg(target_os = "android")]
        if let Some(host_probe) = emulator_host_probe_for(&interfaces)
            && !targets.contains(&host_probe)
        {
            targets.push(host_probe);
        }
        sockets.push((global, targets));
    }
    for (ip, bcast) in interfaces {
        match UdpSocket::bind(SocketAddr::new(IpAddr::V4(ip), 0)) {
            Ok(sock) => {
                let _ = sock.set_broadcast(true);
                let _ = sock.set_read_timeout(Some(Duration::from_millis(60)));
                sockets.push((sock, vec![bcast]));
            }
            Err(error) => {
                eprintln!("morino-client UDP probe bind {ip} failed: {error}");
            }
        }
    }
    if sockets.is_empty() {
        return Vec::new();
    }

    let send_all = |sockets: &[(UdpSocket, Vec<SocketAddr>)]| {
        for (sock, targets) in sockets {
            for target in targets {
                if let Err(error) = sock.send_to(PAIRING_DISCOVERY_PROBE, *target) {
                    eprintln!("morino-client UDP discovery probe to {target} failed: {error}");
                }
            }
        }
    };
    send_all(&sockets);

    let start = Instant::now();
    let deadline = start + timeout;
    let mut retried = false;
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline {
        if !retried && start.elapsed() >= Duration::from_millis(250) {
            retried = true;
            send_all(&sockets);
        }
        for (sock, _) in &sockets {
            let Ok((len, src)) = sock.recv_from(&mut buf) else {
                continue;
            };
            let Ok(beacon) = serde_json::from_slice::<PairingDiscoveryBeacon>(&buf[..len]) else {
                continue;
            };
            if beacon.port == 0 || parse_pin_hex(&beacon.pin).is_err() {
                continue;
            }
            if !seen.insert(beacon.pin.clone()) {
                continue;
            }
            let mut endpoints = Vec::new();
            let src_is_loopback = src.ip().is_loopback();
            if src_is_loopback {
                endpoints.push("127.0.0.1".to_owned());
            } else {
                endpoints.push(src.ip().to_string());
            }
            for ep in beacon.endpoints {
                let trimmed = ep.trim();
                if !trimmed.is_empty()
                    && (src_is_loopback || !is_loopback_endpoint(trimmed))
                    && !endpoints.iter().any(|existing| existing == trimmed)
                {
                    endpoints.push(trimmed.to_owned());
                }
            }
            found.push(DiscoveredHost {
                host_name: beacon.host_name,
                endpoints,
                port: beacon.port,
                pin: beacon.pin,
                pairing_active: beacon.pairing_active,
                backend_id_short: beacon.backend_id_short,
            });
        }
    }
    found
}

/// Offline DHCP IP self-healing lookup: find the latest `(endpoints, port)`
/// advertising a pinned host SPKI via Bonjour/mDNS and UDP `:47878`.
pub fn discover_host_by_pin(pin: &str, timeout: Duration) -> Option<(Vec<String>, u16)> {
    let target_pin = parse_pin_hex(pin).ok()?;
    let (_browser, rx) = crate::platform::bonjour::BonjourBrowser::start();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(200));
        if let Ok(crate::platform::bonjour::BonjourEvent::Upserted(record)) = rx.recv_timeout(wait)
            && parse_pin_hex(&record.pin).ok() == Some(target_pin)
            && record.port != 0
            && !record.ipv4_addrs.is_empty()
        {
            let eps = record
                .ipv4_addrs
                .into_iter()
                .map(|ip| ip.to_string())
                .collect();
            return Some((eps, record.port));
        }
    }
    discover_nearby_hosts(Duration::from_millis(600))
        .into_iter()
        .find(|host| parse_pin_hex(&host.pin).ok() == Some(target_pin))
        .map(|host| (host.endpoints, host.port))
}

#[derive(Clone, Debug)]
pub struct PairInput {
    pub endpoints: Vec<String>,
    pub port: u16,
    pub pin: String,
    pub code: Option<String>,
    pub token: Option<String>,
    pub device_name: String,
    pub user_override: Option<DirectEndpointOverride>,
}

#[derive(Clone, Debug)]
pub struct CompletedPairing {
    pub host_name: String,
    pub draft: ProfileDraft,
    pub expected_backend: BackendId,
}

/// Complete the TLS 1.3 pinned pairing exchange, save client mTLS credentials
/// atomically with `0600` mode, and return the ready-to-save `ProfileDraft`.
pub fn pair_with_host(
    input: PairInput,
    credentials_directory: &Path,
) -> Result<CompletedPairing, String> {
    pair_with_host_with_relays(input, Vec::new(), credentials_directory)
}

/// Complete the TLS 1.3 pinned pairing exchange with an optional singular WAN relay.
#[cfg(feature = "service-tests")]
pub fn pair_with_host_with_relay(
    input: PairInput,
    relay: Option<WirePairingRelay>,
    credentials_directory: &Path,
) -> Result<CompletedPairing, String> {
    pair_with_host_with_relays(input, relay.into_iter().collect(), credentials_directory)
}

/// Complete the TLS 1.3 pinned pairing exchange with zero or more WAN relay fallbacks.
pub fn pair_with_host_with_relays(
    input: PairInput,
    relays: Vec<WirePairingRelay>,
    credentials_directory: &Path,
) -> Result<CompletedPairing, String> {
    let expected_pin = parse_pin_hex(&input.pin).map_err(|e| format!("Invalid host pin: {e}"))?;
    let (client_key, csr) =
        ClientKeyPair::generate().map_err(|e| format!("Could not generate device key: {e}"))?;
    let request = PairWireRequest {
        token: input.token.filter(|t| !t.trim().is_empty()),
        code: input.code.filter(|c| !c.trim().is_empty()),
        device_name: input.device_name,
        csr_der_b64: STANDARD.encode(&csr),
    };
    let endpoints = input.endpoints.clone();
    let port = input.port;
    let pin_hex = input
        .pin
        .trim()
        .strip_prefix("sha256:")
        .unwrap_or(input.pin.trim())
        .to_owned();
    let (tx, rx) = mpsc::sync_channel(1);
    morino_ui_core::ipc::async_runtime::io_runtime().spawn(async move {
        let result =
            run_pair_exchange(endpoints, port, expected_pin, pin_hex, relays, request).await;
        let _ = tx.send(result);
    });
    let response = rx
        .recv()
        .map_err(|_| "Pairing connection closed unexpectedly".to_owned())?
        .map_err(|e| format!("Pairing failed: {e}"))?;
    match response {
        PairWireResponse::Rejected { reason } => Err(reason),
        PairWireResponse::Approved {
            device_id,
            host_name,
            backend_id,
            server_pin,
            client_cert_der_b64,
            endpoints: host_endpoints,
            port: host_port,
            route_revision,
            relays: mut relay_grants,
            relay,
        } => {
            if let Some(legacy) = relay
                && !relay_grants
                    .iter()
                    .any(|g| g.endpoint_id == legacy.endpoint_id)
            {
                relay_grants.push(legacy);
            }
            let received_pin = parse_pin_hex(&server_pin)
                .map_err(|e| format!("Host returned invalid pin: {e}"))?;
            if received_pin != expected_pin {
                return Err("Host identity pin changed during pairing".into());
            }
            STANDARD
                .decode(client_cert_der_b64.trim())
                .map_err(|_| "Host returned invalid device certificate".to_owned())?;
            let expected_backend = BackendId::parse(backend_id)
                .map_err(|e| format!("Host returned invalid backend id: {e}"))?;
            let resolved_port = if input.port != 0 {
                input.port
            } else {
                host_port
            };
            let port_overridden = input.port != 0 && host_port != 0 && input.port != host_port;
            let input_has_non_loopback = input
                .endpoints
                .iter()
                .any(|ep| !ep.trim().is_empty() && !is_loopback_endpoint(ep.trim()));
            let input_has_loopback = input
                .endpoints
                .iter()
                .any(|ep| is_loopback_endpoint(ep.trim()));
            let mut merged_endpoints = Vec::new();
            for ep in input.endpoints {
                let trimmed = ep.trim();
                if !trimmed.is_empty()
                    && !merged_endpoints.iter().any(|existing| existing == trimmed)
                {
                    merged_endpoints.push(trimmed.to_owned());
                }
            }
            if !port_overridden {
                for ep in host_endpoints {
                    let trimmed = ep.trim();
                    let skip_loopback = input_has_non_loopback
                        && !input_has_loopback
                        && is_loopback_endpoint(trimmed);
                    if !trimmed.is_empty()
                        && !skip_loopback
                        && !merged_endpoints.iter().any(|existing| existing == trimmed)
                    {
                        merged_endpoints.push(trimmed.to_owned());
                    }
                }
            }
            let direct = (resolved_port != 0 && !merged_endpoints.is_empty()).then(|| {
                morino_wire::pairing::WireDirectRoute {
                    endpoints: merged_endpoints.clone(),
                    port: resolved_port,
                }
            });
            let creds = PairedCredentials {
                device_id: device_id.clone(),
                server_pin: input.pin.clone(),
                client_cert_der_b64,
                client_key_der_b64: STANDARD.encode(client_key.key_der()),
                route_revision,
                direct,
                relays: relay_grants,
                relay: None,
            };
            CredentialStore::new(credentials_directory)
                .save(&creds)
                .map_err(|e| format!("Could not save device credentials: {e}"))?;
            let primary_host = merged_endpoints.first().cloned().unwrap_or_default();
            let label = if host_name.trim().is_empty() {
                if primary_host.is_empty() {
                    "Morino Host".to_owned()
                } else {
                    primary_host.clone()
                }
            } else {
                host_name.clone()
            };
            let draft = ProfileDraft {
                label,
                endpoint: ProfileEndpoint::PairedTls {
                    host: primary_host,
                    port: resolved_port,
                    server_pin: input.pin,
                    device_id,
                    endpoints: merged_endpoints,
                    user_override: input.user_override,
                },
            };
            Ok(CompletedPairing {
                host_name,
                draft,
                expected_backend,
            })
        }
    }
}

async fn run_pair_exchange(
    endpoints: Vec<String>,
    port: u16,
    expected_pin: [u8; 32],
    pin_hex: String,
    relays: Vec<WirePairingRelay>,
    request: PairWireRequest,
) -> io::Result<PairWireResponse> {
    let relay_connectors: Vec<morino_transport::remote_tls::NamedRelayConnector> = relays
        .into_iter()
        .enumerate()
        .filter_map(|(idx, wire)| {
            let endpoint = match wire {
                WirePairingRelay::MorinoRelay {
                    url,
                    host_id,
                    pair_token,
                } => morino_relay::RelayEndpoint::MorinoRelay {
                    url,
                    host_id,
                    pair_token,
                },
                WirePairingRelay::Tailscale {
                    target,
                    port,
                    tailnet_id,
                } => morino_relay::RelayEndpoint::Tailscale {
                    target,
                    port,
                    tailnet_id,
                },
            };
            morino_relay::build_pairing_dialer(&endpoint, Some(&pin_hex))
                .ok()
                .map(|dialer| morino_transport::remote_tls::NamedRelayConnector {
                    endpoint_id: format!("pair-relay-{idx}"),
                    label: format!("Relay {}", idx + 1),
                    priority: idx as u16,
                    connector: morino_relay::to_transport_connector(dialer),
                })
        })
        .collect();
    let mut stream =
        connect_pairing_with_relays(&endpoints, port, expected_pin, &relay_connectors).await?;
    let payload = serde_json::to_vec(&request).map_err(io::Error::other)?;
    let len = (payload.len() as u32).to_be_bytes();
    tokio::time::timeout(Duration::from_secs(10), async {
        stream.write_all(&len).await?;
        stream.write_all(&payload).await?;
        stream.flush().await
    })
    .await??;

    let body = tokio::time::timeout(PAIR_RESPONSE_TIMEOUT, async {
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf).await?;
        let resp_len = u32::from_be_bytes(len_buf) as usize;
        if resp_len == 0 || resp_len > PAIRING_MAX_EXCHANGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid pairing response size",
            ));
        }
        let mut body = vec![0u8; resp_len];
        stream.read_exact(&mut body).await?;
        Ok::<Vec<u8>, io::Error>(body)
    })
    .await??;
    serde_json::from_slice(&body).map_err(io::Error::other)
}

pub fn default_device_name() -> String {
    #[cfg(target_os = "ios")]
    {
        "iPhone".to_owned()
    }
    #[cfg(target_os = "android")]
    {
        "Android".to_owned()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let mut buf = [0u8; 256];
        // SAFETY: gethostname writes a NUL-terminated string within buf.len() bytes.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(name) = std::str::from_utf8(&buf[..end]) {
                let trimmed = name.trim().trim_end_matches(".local");
                if !trimmed.is_empty() {
                    return trimmed.to_owned();
                }
            }
        }
        "Morino Desktop".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_host_port_override_accepts_valid_forms_and_rejects_invalid() {
        assert_eq!(
            parse_host_port_override("host.example.com", 47879).unwrap(),
            ("host.example.com".into(), 47879)
        );
        assert_eq!(
            parse_host_port_override(" host.example.com:54321 ", 47879).unwrap(),
            ("host.example.com".into(), 54321)
        );
        assert_eq!(
            parse_host_port_override("203.0.113.10", 47879).unwrap(),
            ("203.0.113.10".into(), 47879)
        );
        assert_eq!(
            parse_host_port_override("203.0.113.10:5555", 47879).unwrap(),
            ("203.0.113.10".into(), 5555)
        );
        assert_eq!(
            parse_host_port_override("2001:db8::1", 47879).unwrap(),
            ("2001:db8::1".into(), 47879)
        );
        assert_eq!(
            parse_host_port_override("[2001:db8::1]", 47879).unwrap(),
            ("2001:db8::1".into(), 47879)
        );
        assert_eq!(
            parse_host_port_override("[2001:db8::1]:48000", 47879).unwrap(),
            ("2001:db8::1".into(), 48000)
        );
        for invalid in [
            "",
            "   ",
            "https://host.example.com",
            "host.example.com/path",
            "host.example.com:0",
            "host.example.com:abc",
            "host.example.com:99999",
            "bad host",
            "2001:db8::1:47879",
            "[2001:db8::1",
            "-bad.example.com",
            "bad..example.com",
        ] {
            assert!(
                parse_host_port_override(invalid, 47879).is_err(),
                "expected {invalid:?} to fail"
            );
        }
    }

    #[test]
    fn collect_discovery_targets_includes_loopback_and_broadcast_deduped() {
        let targets = collect_discovery_targets();
        let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), PAIRING_DISCOVERY_PORT);
        let broadcast = SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), PAIRING_DISCOVERY_PORT);
        assert!(targets.contains(&loopback));
        assert!(targets.contains(&broadcast));
        let unique: HashSet<_> = targets.iter().copied().collect();
        assert_eq!(unique.len(), targets.len());
    }

    #[test]
    fn emulator_host_probe_detects_android_nat_subnet() {
        let bcast = SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), PAIRING_DISCOVERY_PORT);
        assert_eq!(
            emulator_host_probe_for(&[(Ipv4Addr::new(10, 0, 2, 15), bcast)]),
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(10, 0, 2, 2)),
                PAIRING_DISCOVERY_PORT,
            ))
        );
        assert_eq!(
            emulator_host_probe_for(&[(Ipv4Addr::new(192, 168, 1, 5), bcast)]),
            None
        );
    }
}
