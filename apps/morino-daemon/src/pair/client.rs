//! Local Unix control IPC client for `morino-daemon pair`.
//!
//! Connects using the socket's adjacent `0600` `daemon.token`, completes
//! `Hello`/`Ready` and `backend.bootstrap`, then speaks the existing
//! `host.pairing_*` wire operations directly over the authenticated control lane.
use std::{
    fmt::{self, Display, Formatter},
    path::Path,
    time::{Duration, Instant},
};

use morino_protocol::{
    ChannelId, ClientIdentity, FrameKind, Hello, Limits, OperationName, OperationRequest,
    OperationResult, Outcome, PROTOCOL_VERSION, RequestId, decode_payload, deserialize, encode,
    encode_payload,
};
use morino_transport::{
    FRAME_WRITE_TIMEOUT, Session, Transport, TransportError, UnixTransport, connect_unix,
    connect_with_reply_timeout, send_frame,
};
use morino_wire::{
    MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap},
    ids::WireServiceId,
    pairing::{
        OPERATION_PAIRING_BEGIN, OPERATION_PAIRING_CANCEL, OPERATION_PAIRING_DECIDE,
        OPERATION_PAIRING_REVOKE, OPERATION_PAIRING_STATUS, OPERATION_TRANSPORT_DIRECT_SET,
        OPERATION_TRANSPORT_REMOVE, OPERATION_TRANSPORT_UPDATE, OPERATION_TRANSPORT_UPSERT,
        OPERATION_TRANSPORTS_GET, PairingPayload, WireHostTransportsSnapshot, WirePairingAck,
        WirePairingDecide, WirePairingRelay, WirePairingRevoke, WirePairingRevokeResult,
        WirePairingServiceRequest, WirePairingSession, WirePairingStatus, WireTransportDirectSet,
        WireTransportRemove, WireTransportUpdate, WireTransportUpsert, WireTransportUpsertResult,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const RPC_TIMEOUT: Duration = Duration::from_secs(10);
const TRANSPORT_SET_TIMEOUT: Duration = Duration::from_secs(12);
const CANCEL_TIMEOUT: Duration = Duration::from_millis(500);

/// Decoded relay summary extracted from a pairing URI for concise display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RelaySummary {
    MorinoRelay { url: String },
    Tailscale { target: String, port: u16 },
}

impl RelaySummary {
    pub(crate) fn from_pair_uri(uri: &str) -> Option<Self> {
        let payload = PairingPayload::decode_uri(uri).ok()?;
        let relays = payload.effective_relays();
        match relays.into_iter().next()? {
            WirePairingRelay::MorinoRelay { url, .. } => Some(Self::MorinoRelay { url }),
            WirePairingRelay::Tailscale { target, port, .. } => {
                Some(Self::Tailscale { target, port })
            }
        }
    }

    pub(crate) fn compact_label(&self) -> String {
        match self {
            Self::MorinoRelay { url } => format!("{url} · active"),
            Self::Tailscale { target, port } => format!("Tailscale · {target}:{port}"),
        }
    }

    pub(crate) fn plain_label(&self) -> String {
        match self {
            Self::MorinoRelay { url } => url.clone(),
            Self::Tailscale { target, port } => format!("Tailscale {target}:{port}"),
        }
    }
}

/// Structured error returned by [`PairClient`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClientError {
    Unsupported(String),
    Busy(String),
    Denied(String),
    Conflict(String),
    NotFound(String),
    Backend { code: String, message: String },
    Transport(String),
    Auth(String),
    Protocol(String),
}

impl ClientError {
    pub(crate) fn from_wire(code: &str, message: String) -> Self {
        match code {
            "unsupported" => Self::Unsupported(message),
            "busy" => Self::Busy(message),
            "denied" => Self::Denied(message),
            "conflict" => Self::Conflict(message),
            "not_found" => Self::NotFound(message),
            _ => Self::Backend {
                code: code.to_owned(),
                message,
            },
        }
    }
}

impl Display for ClientError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(msg)
            | Self::Busy(msg)
            | Self::Denied(msg)
            | Self::Conflict(msg)
            | Self::NotFound(msg)
            | Self::Transport(msg)
            | Self::Auth(msg)
            | Self::Protocol(msg) => formatter.write_str(msg),
            Self::Backend { code, message } => write!(formatter, "{message} ({code})"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Synchronous client over one authenticated local Unix control connection.
///
/// The daemon ties pairing session lifetime to this connection's `origin`, so
/// keeping this struct alive keeps the active pairing session open and dropping
/// it immediately expires any orphaned session.
pub(crate) struct PairClient {
    transport: UnixTransport,
    session: Session,
    service: WireServiceId,
    host_name: String,
    next_seq: u64,
}

impl PairClient {
    /// Authenticate against `socket`, complete `backend.bootstrap`, and verify
    /// that this connection holds pairing management authority.
    pub(crate) fn connect(socket: &Path) -> Result<Self, ClientError> {
        let credential = morino_bootstrap::read_token(socket)
            .map_err(|error| ClientError::Auth(format!("reading daemon token: {error}")))?;
        let transport = connect_unix(socket)
            .map_err(|error| ClientError::Transport(format!("connecting to daemon: {error}")))?;
        let hello = Hello {
            version: PROTOCOL_VERSION,
            wire_schema_min: MIN_WIRE_SCHEMA_VERSION,
            wire_schema_max: WIRE_SCHEMA_VERSION,
            client: ClientIdentity {
                name: "morino-daemon-pair".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
            limits: Limits::default(),
            credential: Some(credential),
        };
        let (session, transport) =
            connect_with_reply_timeout(transport, &hello, Some(HANDSHAKE_TIMEOUT))
                .map_err(|error| ClientError::Auth(format!("daemon handshake failed: {error}")))?;
        let fallback_host = session
            .server
            .hostname
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Morino Host".to_owned());
        let mut client = Self {
            transport,
            session,
            service: WireServiceId {
                backend: morino_wire::ids::WireBackendId {
                    value: String::new(),
                },
                epoch: 0,
            },
            host_name: fallback_host,
            next_seq: 1,
        };
        let bootstrap: WireBootstrap =
            client.call(OPERATION_BOOTSTRAP, &Value::Null, RPC_TIMEOUT)?;
        bootstrap.check_schema().map_err(|error| {
            ClientError::Protocol(format!("unsupported daemon schema: {error}"))
        })?;
        if !bootstrap.can_manage_pairing {
            return Err(ClientError::Denied(
                "this connection is not authorized to manage device pairing".into(),
            ));
        }
        client.service = bootstrap.service;
        Ok(client)
    }

    pub(crate) fn host_name(&self) -> &str {
        &self.host_name
    }

    pub(crate) fn set_host_name(&mut self, host_name: String) {
        if !host_name.trim().is_empty() {
            self.host_name = host_name;
        }
    }

    pub(crate) fn begin(&mut self) -> Result<WirePairingSession, ClientError> {
        let req = WirePairingServiceRequest {
            schema: self.session.wire_schema,
            service: self.service.clone(),
        };
        let session: WirePairingSession = self.call(OPERATION_PAIRING_BEGIN, &req, RPC_TIMEOUT)?;
        self.check_schema(session.schema)?;
        self.set_host_name(session.host_name.clone());
        Ok(session)
    }

    pub(crate) fn status(&mut self) -> Result<WirePairingStatus, ClientError> {
        let req = WirePairingServiceRequest {
            schema: self.session.wire_schema,
            service: self.service.clone(),
        };
        let status: WirePairingStatus = self.call(OPERATION_PAIRING_STATUS, &req, RPC_TIMEOUT)?;
        self.check_schema(status.schema)?;
        if let Some(active) = &status.active {
            self.set_host_name(active.host_name.clone());
        }
        Ok(status)
    }

    pub(crate) fn decide(
        &mut self,
        request_id: String,
        approve: bool,
    ) -> Result<WirePairingAck, ClientError> {
        let req = WirePairingDecide {
            schema: self.session.wire_schema,
            service: self.service.clone(),
            request_id,
            approve,
        };
        let ack: WirePairingAck = self.call(OPERATION_PAIRING_DECIDE, &req, RPC_TIMEOUT)?;
        self.check_schema(ack.schema)?;
        Ok(ack)
    }

    pub(crate) fn cancel(&mut self) -> Result<WirePairingAck, ClientError> {
        let req = WirePairingServiceRequest {
            schema: self.session.wire_schema,
            service: self.service.clone(),
        };
        let ack: WirePairingAck = self.call(OPERATION_PAIRING_CANCEL, &req, CANCEL_TIMEOUT)?;
        self.check_schema(ack.schema)?;
        Ok(ack)
    }

    pub(crate) fn revoke(
        &mut self,
        device_id: String,
    ) -> Result<WirePairingRevokeResult, ClientError> {
        let req = WirePairingRevoke {
            schema: self.session.wire_schema,
            service: self.service.clone(),
            device_id,
        };
        let result: WirePairingRevokeResult =
            self.call(OPERATION_PAIRING_REVOKE, &req, RPC_TIMEOUT)?;
        self.check_schema(result.schema)?;
        Ok(result)
    }

    pub(crate) fn transports_get(&mut self) -> Result<WireHostTransportsSnapshot, ClientError> {
        let req = WirePairingServiceRequest {
            schema: self.session.wire_schema,
            service: self.service.clone(),
        };
        let snapshot: WireHostTransportsSnapshot =
            self.call(OPERATION_TRANSPORTS_GET, &req, RPC_TIMEOUT)?;
        self.check_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub(crate) fn transport_direct_set(
        &mut self,
        mut req: WireTransportDirectSet,
    ) -> Result<WireHostTransportsSnapshot, ClientError> {
        req.schema = self.session.wire_schema;
        req.service = self.service.clone();
        let snapshot: WireHostTransportsSnapshot =
            self.call(OPERATION_TRANSPORT_DIRECT_SET, &req, RPC_TIMEOUT)?;
        self.check_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub(crate) fn transport_upsert(
        &mut self,
        mut req: WireTransportUpsert,
    ) -> Result<WireTransportUpsertResult, ClientError> {
        req.schema = self.session.wire_schema;
        req.service = self.service.clone();
        let result: WireTransportUpsertResult =
            self.call(OPERATION_TRANSPORT_UPSERT, &req, TRANSPORT_SET_TIMEOUT)?;
        self.check_schema(result.schema)?;
        Ok(result)
    }

    pub(crate) fn transport_update(
        &mut self,
        mut req: WireTransportUpdate,
    ) -> Result<WireHostTransportsSnapshot, ClientError> {
        req.schema = self.session.wire_schema;
        req.service = self.service.clone();
        let snapshot: WireHostTransportsSnapshot =
            self.call(OPERATION_TRANSPORT_UPDATE, &req, RPC_TIMEOUT)?;
        self.check_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub(crate) fn transport_remove(
        &mut self,
        endpoint_id: String,
    ) -> Result<WireHostTransportsSnapshot, ClientError> {
        let req = WireTransportRemove {
            schema: self.session.wire_schema,
            service: self.service.clone(),
            endpoint_id,
        };
        let snapshot: WireHostTransportsSnapshot =
            self.call(OPERATION_TRANSPORT_REMOVE, &req, RPC_TIMEOUT)?;
        self.check_schema(snapshot.schema)?;
        Ok(snapshot)
    }

    pub(crate) fn shutdown(&mut self) {
        let _ = self.transport.shutdown();
    }

    fn check_schema(&self, schema: u32) -> Result<(), ClientError> {
        if morino_wire::schema_is_supported(schema) {
            Ok(())
        } else {
            Err(ClientError::Protocol(format!(
                "unsupported pairing schema version {schema}"
            )))
        }
    }

    fn call<Req: Serialize, Resp: DeserializeOwned>(
        &mut self,
        operation: &str,
        args: &Req,
        timeout: Duration,
    ) -> Result<Resp, ClientError> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let id = RequestId::new(
            self.session.server.backend_id.clone(),
            self.session.server.epoch,
            seq,
        );
        let name = OperationName::new(operation)
            .map_err(|error| ClientError::Protocol(error.to_string()))?;
        let arguments = serde_json::to_value(args)
            .map_err(|error| ClientError::Protocol(format!("encoding request: {error}")))?;
        let request = OperationRequest::new(id.clone(), name).with_arguments(arguments);
        let frame = encode(
            FrameKind::Request,
            ChannelId::CONTROL,
            &request,
            &self.session.limits,
        )
        .map_err(|error| ClientError::Protocol(format!("encoding frame: {error}")))?;
        send_frame(&mut self.transport, &frame, FRAME_WRITE_TIMEOUT)
            .map_err(|error| ClientError::Transport(format!("sending request: {error}")))?;

        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ClientError::Transport(format!(
                    "daemon did not respond to {operation} before timeout"
                )));
            }
            let raw = match self.transport.receive_timeout(remaining) {
                Ok(frame) => frame,
                Err(TransportError::Timeout) => {
                    return Err(ClientError::Transport(format!(
                        "daemon did not respond to {operation} before timeout"
                    )));
                }
                Err(TransportError::Closed) => {
                    return Err(ClientError::Transport(
                        "daemon closed the connection".into(),
                    ));
                }
                Err(error) => {
                    return Err(ClientError::Transport(format!(
                        "receiving response: {error}"
                    )));
                }
            };
            let (header, payload) = decode_payload(&raw, &self.session.limits)
                .map_err(|error| ClientError::Protocol(format!("decoding frame: {error}")))?;
            match header.kind {
                FrameKind::Ping => {
                    let pong = encode_payload(
                        FrameKind::Pong,
                        header.channel,
                        payload,
                        &self.session.limits,
                    )
                    .map_err(|error| ClientError::Protocol(format!("encoding pong: {error}")))?;
                    let _ = send_frame(&mut self.transport, &pong, FRAME_WRITE_TIMEOUT);
                }
                FrameKind::Pong => {}
                FrameKind::Result => {
                    let result: OperationResult = deserialize(payload).map_err(|error| {
                        ClientError::Protocol(format!("decoding result: {error}"))
                    })?;
                    if result.id != id {
                        continue;
                    }
                    return match result.outcome {
                        Outcome::Completed { body } => {
                            serde_json::from_value(body).map_err(|error| {
                                ClientError::Protocol(format!(
                                    "decoding {operation} reply: {error}"
                                ))
                            })
                        }
                        Outcome::Failed { error } => {
                            Err(ClientError::from_wire(&error.code, error.message))
                        }
                        Outcome::Cancelled => Err(ClientError::Protocol(format!(
                            "daemon cancelled {operation}"
                        ))),
                        Outcome::Unknown { reason } => Err(ClientError::Protocol(format!(
                            "daemon reported unknown outcome for {operation}: {reason}"
                        ))),
                    };
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use morino_wire::pairing::{PairingPayload, WirePairingRelay};

    use super::{ClientError, RelaySummary};

    #[test]
    fn maps_wire_error_codes_to_typed_variants() {
        assert_eq!(
            ClientError::from_wire("unsupported", "disabled".into()),
            ClientError::Unsupported("disabled".into())
        );
        assert_eq!(
            ClientError::from_wire("busy", "owned".into()),
            ClientError::Busy("owned".into())
        );
        assert_eq!(
            ClientError::from_wire("denied", "nope".into()),
            ClientError::Denied("nope".into())
        );
        assert_eq!(
            ClientError::from_wire("conflict", "expired".into()),
            ClientError::Conflict("expired".into())
        );
        assert_eq!(
            ClientError::from_wire("not_found", "missing".into()),
            ClientError::NotFound("missing".into())
        );
        assert_eq!(
            ClientError::from_wire("write_failed", "disk full".into()),
            ClientError::Backend {
                code: "write_failed".into(),
                message: "disk full".into(),
            }
        );
    }

    #[test]
    fn extracts_relay_summary_from_pairing_uri() {
        let base = PairingPayload {
            v: 1,
            name: "fedora-texas".into(),
            endpoints: vec!["192.168.1.42".into()],
            port: 47879,
            pin: format!("sha256:{}", "a".repeat(64)),
            token: "tok123".into(),
            code: "482913".into(),
            relays: Vec::new(),
            relay: None,
        };
        assert_eq!(RelaySummary::from_pair_uri(&base.encode_uri()), None);

        let mut cf = base.clone();
        cf.relays = vec![WirePairingRelay::MorinoRelay {
            url: "https://relay.example.com".into(),
            host_id: None,
            pair_token: "pair-tok".into(),
        }];
        assert_eq!(
            RelaySummary::from_pair_uri(&cf.encode_uri()),
            Some(RelaySummary::MorinoRelay {
                url: "https://relay.example.com".into(),
            })
        );

        let mut ts = base;
        ts.relays = vec![WirePairingRelay::Tailscale {
            target: "fedora-texas.ts.net".into(),
            port: 47879,
            tailnet_id: None,
        }];
        assert_eq!(
            RelaySummary::from_pair_uri(&ts.encode_uri()),
            Some(RelaySummary::Tailscale {
                target: "fedora-texas.ts.net".into(),
                port: 47879,
            })
        );
    }
}
