//! Host-side pairing control RPCs and client-side discovery / TLS pairing exchange.
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use octarium_api::{BackendError, BackendId, ErrorCode, ServiceId};
use octarium_transport::remote_tls::{ClientKeyPair, connect_pairing, parse_pin_hex};
use octarium_ui_core::ipc::request::{RequestError, Requests};
use octarium_wire::{
    pairing::{
        OPERATION_PAIRING_BEGIN, OPERATION_PAIRING_CANCEL, OPERATION_PAIRING_DECIDE,
        OPERATION_PAIRING_REVOKE, OPERATION_PAIRING_STATUS, PAIRING_DISCOVERY_PORT,
        PAIRING_DISCOVERY_PROBE, PAIRING_MAX_EXCHANGE_BYTES, PairWireRequest, PairWireResponse,
        PairingDiscoveryBeacon, WirePairingAck, WirePairingDecide, WirePairingRevoke,
        WirePairingRevokeResult, WirePairingServiceRequest, WirePairingSession, WirePairingStatus,
    },
    schema_is_supported,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    daemon::{
        ProfileDraft, ProfileEndpoint,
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
) -> Result<serde_json::Value, RequestError> {
    requests.call(
        operation,
        serde_json::to_value(WirePairingServiceRequest {
            schema,
            service: service.into(),
        })?,
    )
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
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredHost {
    pub host_name: String,
    pub endpoints: Vec<String>,
    pub port: u16,
    pub pin: String,
}

/// Broadcast a single-packet UDP probe on loopback and LAN and collect beacons
/// until `timeout` elapses, deduplicating hosts by their server SPKI pin.
pub fn discover_nearby_hosts(timeout: Duration) -> Vec<DiscoveredHost> {
    let Ok(socket) = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)) else {
        return Vec::new();
    };
    let _ = socket.set_broadcast(true);
    let _ = socket.set_read_timeout(Some(Duration::from_millis(120)));

    let targets = [
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), PAIRING_DISCOVERY_PORT),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), PAIRING_DISCOVERY_PORT),
    ];
    for target in targets {
        let _ = socket.send_to(PAIRING_DISCOVERY_PROBE, target);
    }

    let start = Instant::now();
    let deadline = start + timeout;
    let mut retried = false;
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline {
        if !retried && start.elapsed() >= Duration::from_millis(250) {
            retried = true;
            for target in targets {
                let _ = socket.send_to(PAIRING_DISCOVERY_PROBE, target);
            }
        }
        let Ok((len, src)) = socket.recv_from(&mut buf) else {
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
        let src_ip = src.ip().to_string();
        if src.ip().is_loopback() {
            endpoints.push("127.0.0.1".to_owned());
        } else {
            endpoints.push(src_ip);
        }
        for ep in beacon.endpoints {
            let trimmed = ep.trim();
            if !trimmed.is_empty() && !endpoints.iter().any(|existing| existing == trimmed) {
                endpoints.push(trimmed.to_owned());
            }
        }
        found.push(DiscoveredHost {
            host_name: beacon.host_name,
            endpoints,
            port: beacon.port,
            pin: beacon.pin,
        });
    }
    found
}

#[derive(Clone, Debug)]
pub struct PairInput {
    pub endpoints: Vec<String>,
    pub port: u16,
    pub pin: String,
    pub code: Option<String>,
    pub token: Option<String>,
    pub device_name: String,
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
    client_directory: &Path,
) -> Result<CompletedPairing, String> {
    let expected_pin = parse_pin_hex(&input.pin).map_err(|e| format!("Invalid host pin: {e}"))?;
    let (client_key, csr) =
        ClientKeyPair::generate().map_err(|e| format!("Could not generate device key: {e}"))?;
    let request = PairWireRequest {
        token: input.token.filter(|t| !t.trim().is_empty()),
        code: input.code.filter(|c| !c.trim().is_empty()),
        device_name: input.device_name,
        csr_der_b64: B64.encode(&csr),
    };
    let endpoints = input.endpoints.clone();
    let port = input.port;
    let (tx, rx) = mpsc::sync_channel(1);
    octarium_ui_core::ipc::async_runtime::io_runtime().spawn(async move {
        let result = run_pair_exchange(endpoints, port, expected_pin, request).await;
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
        } => {
            let received_pin = parse_pin_hex(&server_pin)
                .map_err(|e| format!("Host returned invalid pin: {e}"))?;
            if received_pin != expected_pin {
                return Err("Host identity pin changed during pairing".into());
            }
            B64.decode(client_cert_der_b64.trim())
                .map_err(|_| "Host returned invalid device certificate".to_owned())?;
            let expected_backend = BackendId::parse(backend_id)
                .map_err(|e| format!("Host returned invalid backend id: {e}"))?;
            let creds = PairedCredentials {
                device_id: device_id.clone(),
                server_pin: input.pin.clone(),
                client_cert_der_b64,
                client_key_der_b64: B64.encode(client_key.key_der()),
            };
            CredentialStore::new(client_directory)
                .save(&creds)
                .map_err(|e| format!("Could not save device credentials: {e}"))?;
            let mut merged_endpoints = Vec::new();
            for ep in input.endpoints.into_iter().chain(host_endpoints) {
                let trimmed = ep.trim();
                if !trimmed.is_empty()
                    && !merged_endpoints.iter().any(|existing| existing == trimmed)
                {
                    merged_endpoints.push(trimmed.to_owned());
                }
            }
            let primary_host = merged_endpoints
                .first()
                .cloned()
                .unwrap_or_else(|| "127.0.0.1".to_owned());
            let label = if host_name.trim().is_empty() {
                primary_host.clone()
            } else {
                host_name.clone()
            };
            let draft = ProfileDraft {
                label,
                endpoint: ProfileEndpoint::PairedTls {
                    host: primary_host,
                    port: if host_port != 0 {
                        host_port
                    } else {
                        input.port
                    },
                    server_pin: input.pin,
                    device_id,
                    endpoints: merged_endpoints,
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
    request: PairWireRequest,
) -> io::Result<PairWireResponse> {
    let mut stream = connect_pairing(&endpoints, port, expected_pin).await?;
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
    #[cfg(not(target_os = "ios"))]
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
