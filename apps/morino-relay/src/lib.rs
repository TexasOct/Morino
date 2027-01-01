//! Self-hostable Morino WAN relay running on Cloudflare Workers + Durable Objects
//! with WebSocket Hibernation, pre-warmed standby pooling, P2P ICE signaling,
//! and SQLite-backed replay/revocation tracking.
//!
//! Security model:
//! - Layer 1 (`MorinoRelayV1`): edge HMAC verification against `RELAY_SECRET`
//!   before waking any Durable Object, with domain-separated `host`, `client`,
//!   and `pair` roles.
//! - Layer 2 (E2EE): Morino's inner TLS 1.3 + SPKI pinning + per-device mTLS
//!   runs end-to-end inside opaque binary WebSocket frames; this Worker never
//!   sees plaintext frames, PTY data, files, or pairing secrets.
#![cfg(target_arch = "wasm32")]
mod auth;
mod protocol;
mod push;

pub use push::PushRegistry;

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use auth::{RelayClaims, RelayRole, verify_authorization};
use protocol::{
    ClientP2pSignal, ClientStreamSignal, ControlFromHost, ControlToHost, DEFAULT_STANDBY_POOL,
    DEFAULT_WORKER_STUN_ADDR, HostStandbySignal, MAX_P2P_SIGNAL_SESSIONS, MAX_PAIRING_STREAMS,
    MAX_STANDBY_POOL, P2pCandidatePayload, P2pOfferPayload, PING_TEXT, PONG_TEXT, RelayServerMode,
    StreamPurpose,
};
use serde::{Deserialize, Serialize};
use worker::{
    Context, Date, DurableObject, Env, Headers, Request, Response, Result, Router, SqlStorageValue,
    State, WebSocket, WebSocketIncomingMessage, WebSocketPair, WebSocketRequestResponsePair,
    durable_object, event,
};

const HEADER_VERIFIED_ROLE: &str = "x-morino-verified-role";
const HEADER_VERIFIED_HOST: &str = "x-morino-verified-host";
const HEADER_VERIFIED_DEVICE: &str = "x-morino-verified-device";
const HEADER_VERIFIED_STREAM: &str = "x-morino-verified-stream";
const HEADER_VERIFIED_NONCE: &str = "x-morino-verified-nonce";
const HEADER_VERIFIED_EXP: &str = "x-morino-verified-exp";

const TAG_HOST_CTRL: &str = "host-ctrl";
const TAG_HOST_STANDBY: &str = "host-standby";
const TAG_HOST_DATA: &str = "host-data";
const TAG_CLIENT: &str = "client";
const TAG_PAIRING: &str = "pairing";
const TAG_P2P_SIGNAL: &str = "p2p-signal";

const NONCE_CLEANUP_INTERVAL_SECS: u64 = 5 * 60;
const MAX_P2P_SIGNAL_BYTES: usize = 64 * 1024;

static STREAM_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SocketAttachment {
    role: String,
    stream_id: Option<String>,
    device_id: Option<String>,
    purpose: Option<StreamPurpose>,
}

#[derive(Deserialize)]
struct ExistsRow {
    #[allow(dead_code)]
    one: i64,
}

#[event(fetch)]
pub async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    Router::new()
        .get("/health", |_req, _ctx| Response::ok("ok"))
        .get_async("/v1/host/control", |req, ctx| async move {
            route_verified(req, &ctx.env, &[RelayRole::Host], None).await
        })
        .get_async("/v1/host/standby", |req, ctx| async move {
            route_verified(req, &ctx.env, &[RelayRole::Host], None).await
        })
        .get_async("/v1/host/stream/:stream_id", |req, ctx| async move {
            let stream_id = match ctx.param("stream_id") {
                Some(id) if !id.is_empty() => id.to_owned(),
                _ => return Response::error("missing stream_id", 400),
            };
            route_verified(req, &ctx.env, &[RelayRole::Host], Some(&stream_id)).await
        })
        .get_async("/v1/connect", |req, ctx| async move {
            route_verified(req, &ctx.env, &[RelayRole::Client, RelayRole::Pair], None).await
        })
        .get_async("/v1/p2p/signal", |req, ctx| async move {
            route_verified(req, &ctx.env, &[RelayRole::Client], None).await
        })
        .post_async("/v1/push/register", |req, ctx| async move {
            push::handle_register(req, &ctx.env).await
        })
        .delete_async("/v1/push/register", |req, ctx| async move {
            push::handle_unregister(req, &ctx.env).await
        })
        .post_async("/v1/push/send", |req, ctx| async move {
            push::handle_send(req, &ctx.env).await
        })
        .run(req, env)
        .await
}

async fn route_verified(
    req: Request,
    env: &Env,
    allowed_roles: &[RelayRole],
    expected_stream_id: Option<&str>,
) -> Result<Response> {
    if req.headers().get("Upgrade")?.as_deref() != Some("websocket") {
        return Response::error("expected WebSocket upgrade", 426);
    }
    let secret = match env.secret("RELAY_SECRET") {
        Ok(s) => s.to_string(),
        Err(_) => return Response::error("RELAY_SECRET not configured", 500),
    };
    let auth_header = match req.headers().get("Authorization")? {
        Some(h) => h,
        None => return Response::error("missing Authorization header", 401),
    };
    let now_unix = Date::now().as_millis() / 1000;
    let claims = match verify_any_role(secret.as_bytes(), &auth_header, allowed_roles, now_unix) {
        Ok(c) => c,
        Err(msg) => return Response::error(msg, 401),
    };
    if let Some(expected) = expected_stream_id
        && claims.stream_id.as_deref() != Some(expected)
    {
        return Response::error("stream_id mismatch", 401);
    }

    let do_req = build_forwarded_request(&req, &claims, expected_stream_id)?;
    let ns = env.durable_object("RELAY_ROOM")?;
    let id = ns.id_from_name(&claims.host_id)?;
    let stub = id.get_stub()?;
    stub.fetch_with_request(do_req).await
}

fn verify_any_role(
    secret: &[u8],
    header: &str,
    allowed_roles: &[RelayRole],
    now_unix: u64,
) -> std::result::Result<RelayClaims, &'static str> {
    let mut last_err = "unauthorized";
    for &role in allowed_roles {
        match verify_authorization(secret, header, role, now_unix) {
            Ok(claims) => return Ok(claims),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

fn build_forwarded_request(
    req: &Request,
    claims: &RelayClaims,
    stream_id_override: Option<&str>,
) -> Result<Request> {
    // Strip any attacker-supplied internal headers before attaching verified claims.
    let headers = Headers::new();
    for (k, v) in req.headers().entries() {
        if !k.to_ascii_lowercase().starts_with("x-morino-verified-") {
            headers.set(&k, &v)?;
        }
    }
    headers.set(HEADER_VERIFIED_ROLE, claims.role.as_str())?;
    headers.set(HEADER_VERIFIED_HOST, &claims.host_id)?;
    headers.set(HEADER_VERIFIED_NONCE, &claims.nonce)?;
    headers.set(HEADER_VERIFIED_EXP, &claims.exp.to_string())?;
    if let Some(device_id) = &claims.device_id {
        headers.set(HEADER_VERIFIED_DEVICE, device_id)?;
    }
    if let Some(stream_id) = stream_id_override.or(claims.stream_id.as_deref()) {
        headers.set(HEADER_VERIFIED_STREAM, stream_id)?;
    }
    let mut init = worker::RequestInit::new();
    init.with_method(req.method()).with_headers(headers);
    Request::new_with_init(&req.url()?.to_string(), &init)
}

#[durable_object]
pub struct RelayRoom {
    state: State,
    env: Env,
}

impl RelayRoom {
    fn worker_config(&self) -> (RelayServerMode, u8, Option<String>) {
        let mode = self
            .env
            .var("RELAY_MODE")
            .ok()
            .map(|val| RelayServerMode::parse_env(&val.to_string()))
            .unwrap_or(RelayServerMode::Auto);
        let standby_target = if mode.allows_relay() {
            self.env
                .var("STANDBY_POOL")
                .ok()
                .and_then(|val| val.to_string().trim().parse::<u8>().ok())
                .unwrap_or(DEFAULT_STANDBY_POOL)
                .min(MAX_STANDBY_POOL)
        } else {
            0
        };
        let stun_addr = if mode.allows_p2p() {
            match self.env.var("STUN_PUBLIC_ADDR") {
                Ok(val) => {
                    let text = val.to_string();
                    let trimmed = text.trim();
                    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                        None
                    } else {
                        Some(trimmed.to_owned())
                    }
                }
                Err(_) => Some(DEFAULT_WORKER_STUN_ADDR.to_owned()),
            }
        } else {
            None
        };
        (mode, standby_target, stun_addr)
    }

    fn init_schema(&self) -> Result<()> {
        let sql = self.state.storage().sql();
        sql.exec(
            "CREATE TABLE IF NOT EXISTS revoked_devices (
                device_id TEXT PRIMARY KEY,
                revoked_at INTEGER NOT NULL
            )",
            None,
        )?;
        sql.exec(
            "CREATE TABLE IF NOT EXISTS used_nonces (
                nonce TEXT PRIMARY KEY,
                expires_at INTEGER NOT NULL
            )",
            None,
        )?;
        Ok(())
    }

    fn consume_nonce(&self, nonce: &str, expires_at: u64, now_unix: u64) -> Result<bool> {
        let sql = self.state.storage().sql();
        let existing: Vec<ExistsRow> = sql
            .exec(
                "SELECT 1 AS one FROM used_nonces WHERE nonce = ? AND expires_at > ? LIMIT 1",
                vec![
                    SqlStorageValue::String(nonce.to_owned()),
                    SqlStorageValue::Integer(now_unix as i64),
                ],
            )?
            .to_array()?;
        if !existing.is_empty() {
            return Ok(false);
        }
        sql.exec(
            "INSERT OR REPLACE INTO used_nonces (nonce, expires_at) VALUES (?, ?)",
            vec![
                SqlStorageValue::String(nonce.to_owned()),
                SqlStorageValue::Integer((expires_at.saturating_add(120)) as i64),
            ],
        )?;
        Ok(true)
    }

    fn is_device_revoked(&self, device_id: &str) -> Result<bool> {
        let rows: Vec<ExistsRow> = self
            .state
            .storage()
            .sql()
            .exec(
                "SELECT 1 AS one FROM revoked_devices WHERE device_id = ? LIMIT 1",
                vec![SqlStorageValue::String(device_id.to_owned())],
            )?
            .to_array()?;
        Ok(!rows.is_empty())
    }

    fn revoke_device(&self, device_id: &str, now_unix: u64) -> Result<()> {
        self.state.storage().sql().exec(
            "INSERT OR REPLACE INTO revoked_devices (device_id, revoked_at) VALUES (?, ?)",
            vec![
                SqlStorageValue::String(device_id.to_owned()),
                SqlStorageValue::Integer(now_unix as i64),
            ],
        )?;
        let tag = format!("device:{device_id}");
        for ws in self.state.get_websockets_with_tag(&tag) {
            self.close_peer(&ws, 4003, "device revoked");
            let _ = ws.close(Some(4003), Some("device revoked"));
        }
        Ok(())
    }

    fn sync_revocations(&self, device_ids: &[String], now_unix: u64) -> Result<()> {
        let sql = self.state.storage().sql();
        sql.exec("DELETE FROM revoked_devices", None)?;
        for device_id in device_ids {
            if !device_id.trim().is_empty() {
                self.revoke_device(device_id.trim(), now_unix)?;
            }
        }
        Ok(())
    }

    fn find_stream_peer(&self, stream_id: &str, peer_role: &str) -> Option<WebSocket> {
        let stream_tag = format!("stream:{stream_id}");
        for candidate in self.state.get_websockets_with_tag(&stream_tag) {
            if let Ok(Some(other)) = candidate.deserialize_attachment::<SocketAttachment>()
                && other.role == peer_role
                && other.stream_id.as_deref() == Some(stream_id)
            {
                return Some(candidate);
            }
        }
        if peer_role == TAG_HOST_DATA {
            for candidate in self.state.get_websockets_with_tag(TAG_HOST_STANDBY) {
                if let Ok(Some(other)) = candidate.deserialize_attachment::<SocketAttachment>()
                    && other.role == TAG_HOST_DATA
                    && other.stream_id.as_deref() == Some(stream_id)
                {
                    return Some(candidate);
                }
            }
        }
        None
    }

    fn close_peer(&self, ws: &WebSocket, code: u16, reason: &str) {
        let Ok(Some(att)) = ws.deserialize_attachment::<SocketAttachment>() else {
            return;
        };
        let peer_role = if att.role == TAG_CLIENT {
            TAG_HOST_DATA
        } else if att.role == TAG_HOST_DATA {
            TAG_CLIENT
        } else {
            return;
        };
        let Some(stream_id) = att.stream_id else {
            return;
        };
        if let Some(peer) = self.find_stream_peer(&stream_id, peer_role) {
            let _ = peer.close(Some(code), Some(reason));
        }
    }

    fn idle_standby_sockets(&self) -> Vec<WebSocket> {
        self.state
            .get_websockets_with_tag(TAG_HOST_STANDBY)
            .into_iter()
            .filter(|ws| {
                ws.deserialize_attachment::<SocketAttachment>()
                    .ok()
                    .flatten()
                    .is_some_and(|att| att.role == TAG_HOST_STANDBY && att.stream_id.is_none())
            })
            .collect()
    }

    fn random_stream_id(&self) -> String {
        let now = Date::now().as_millis();
        let seq = STREAM_SEQ.fetch_add(1, Ordering::Relaxed);
        let rand = (worker::js_sys::Math::random() * (u32::MAX as f64)) as u64;
        format!("s{now:x}{seq:x}{rand:08x}")
    }

    async fn schedule_nonce_cleanup(&self) {
        if let Ok(None) = self.state.storage().get_alarm().await {
            let _ = self
                .state
                .storage()
                .set_alarm(Duration::from_secs(NONCE_CLEANUP_INTERVAL_SECS))
                .await;
        }
    }
}

impl DurableObject for RelayRoom {
    fn new(state: State, env: Env) -> Self {
        let room = Self { state, env };
        let _ = room.init_schema();
        // Auto-respond to daemon heartbeat "ping" -> "pong" without waking the DO.
        if let Ok(pair) = WebSocketRequestResponsePair::new(PING_TEXT, PONG_TEXT) {
            let _ = room.state.set_websocket_auto_response(&pair);
        }
        room
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let role = req.headers().get(HEADER_VERIFIED_ROLE)?.unwrap_or_default();
        let host_id = req.headers().get(HEADER_VERIFIED_HOST)?.unwrap_or_default();
        let nonce = req
            .headers()
            .get(HEADER_VERIFIED_NONCE)?
            .unwrap_or_default();
        let exp: u64 = req
            .headers()
            .get(HEADER_VERIFIED_EXP)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let now_unix = Date::now().as_millis() / 1000;

        if nonce.is_empty() || !self.consume_nonce(&nonce, exp, now_unix)? {
            return Response::error("nonce replayed", 401);
        }
        self.schedule_nonce_cleanup().await;

        let (mode, standby_target, stun_addr) = self.worker_config();
        let path = req.path();

        if path == "/v1/host/control" && role == "host" {
            for old in self.state.get_websockets_with_tag(TAG_HOST_CTRL) {
                let _ = old.close(Some(4000), Some("replaced by newer host control"));
            }
            for idle in self.idle_standby_sockets() {
                let _ = idle.close(Some(4000), Some("replaced by newer host control"));
            }
            let pair = WebSocketPair::new()?;
            self.state
                .accept_websocket_with_tags(&pair.server, &[TAG_HOST_CTRL]);
            pair.server.serialize_attachment(SocketAttachment {
                role: TAG_HOST_CTRL.into(),
                stream_id: None,
                device_id: None,
                purpose: None,
            })?;
            if let Ok(ready) = serde_json::to_string(&ControlToHost::Ready {
                host_id,
                standby_target,
                p2p_supported: mode.allows_p2p(),
                stun_addr,
            }) {
                let _ = pair.server.send_with_str(ready);
            }
            return Response::from_websocket(pair.client);
        }

        if path == "/v1/host/standby" && role == "host" {
            if !mode.allows_relay() {
                return Response::error("relay mode disabled", 503);
            }
            if self.idle_standby_sockets().len() >= MAX_STANDBY_POOL as usize {
                return Response::error("standby pool full", 429);
            }
            let pair = WebSocketPair::new()?;
            self.state
                .accept_websocket_with_tags(&pair.server, &[TAG_HOST_STANDBY]);
            pair.server.serialize_attachment(SocketAttachment {
                role: TAG_HOST_STANDBY.into(),
                stream_id: None,
                device_id: None,
                purpose: None,
            })?;
            return Response::from_websocket(pair.client);
        }

        if path.starts_with("/v1/host/stream/") && role == "host" {
            if !mode.allows_relay() {
                return Response::error("relay mode disabled", 503);
            }
            let Some(stream_id) = req.headers().get(HEADER_VERIFIED_STREAM)? else {
                return Response::error("missing stream_id", 400);
            };
            let stream_tag = format!("stream:{stream_id}");
            let Some(client_ws) = self.find_stream_peer(&stream_id, TAG_CLIENT) else {
                return Response::error("stream not found or client closed", 404);
            };
            let pair = WebSocketPair::new()?;
            self.state
                .accept_websocket_with_tags(&pair.server, &[TAG_HOST_DATA, &stream_tag]);
            pair.server.serialize_attachment(SocketAttachment {
                role: TAG_HOST_DATA.into(),
                stream_id: Some(stream_id),
                device_id: None,
                purpose: None,
            })?;
            if let Ok(ready) = serde_json::to_string(&ClientStreamSignal::Ready) {
                let _ = client_ws.send_with_str(ready);
            }
            return Response::from_websocket(pair.client);
        }

        if path == "/v1/connect" && (role == "client" || role == "pair") {
            if !mode.allows_relay() {
                return Response::error("relay mode disabled", 503);
            }
            let host_ctrls = self.state.get_websockets_with_tag(TAG_HOST_CTRL);
            let Some(host_ctrl) = host_ctrls.into_iter().next() else {
                return Response::error("host offline", 503);
            };
            let device_id = req.headers().get(HEADER_VERIFIED_DEVICE)?;
            let purpose = if role == "pair" {
                let active_pairs = self.state.get_websockets_with_tag(TAG_PAIRING).len();
                if active_pairs >= MAX_PAIRING_STREAMS {
                    return Response::error("too many concurrent pairing streams", 429);
                }
                StreamPurpose::Pairing
            } else {
                if let Some(id) = device_id.as_deref()
                    && self.is_device_revoked(id)?
                {
                    return Response::error("device revoked", 403);
                }
                StreamPurpose::Business
            };

            let stream_id = self.random_stream_id();
            let stream_tag = format!("stream:{stream_id}");
            let mut tags = vec![TAG_CLIENT.to_owned(), stream_tag];
            if let Some(id) = &device_id {
                tags.push(format!("device:{id}"));
            }
            if purpose == StreamPurpose::Pairing {
                tags.push(TAG_PAIRING.to_owned());
            }
            let tag_refs: Vec<&str> = tags.iter().map(String::as_str).collect();

            if let Some(standby_ws) = self.idle_standby_sockets().into_iter().next() {
                standby_ws.serialize_attachment(SocketAttachment {
                    role: TAG_HOST_DATA.into(),
                    stream_id: Some(stream_id.clone()),
                    device_id: device_id.clone(),
                    purpose: Some(purpose),
                })?;
                let pair = WebSocketPair::new()?;
                self.state
                    .accept_websocket_with_tags(&pair.server, &tag_refs);
                pair.server.serialize_attachment(SocketAttachment {
                    role: TAG_CLIENT.into(),
                    stream_id: Some(stream_id.clone()),
                    device_id: device_id.clone(),
                    purpose: Some(purpose),
                })?;
                if let Ok(assigned) = serde_json::to_string(&HostStandbySignal::Assigned {
                    stream_id,
                    purpose,
                    device_id,
                }) {
                    let _ = standby_ws.send_with_str(assigned);
                }
                if let Ok(ready) = serde_json::to_string(&ClientStreamSignal::Ready) {
                    let _ = pair.server.send_with_str(ready);
                }
                return Response::from_websocket(pair.client);
            }

            let pair = WebSocketPair::new()?;
            self.state
                .accept_websocket_with_tags(&pair.server, &tag_refs);
            pair.server.serialize_attachment(SocketAttachment {
                role: TAG_CLIENT.into(),
                stream_id: Some(stream_id.clone()),
                device_id: device_id.clone(),
                purpose: Some(purpose),
            })?;
            let open_msg = ControlToHost::OpenStream {
                stream_id,
                purpose,
                device_id,
            };
            if let Ok(json) = serde_json::to_string(&open_msg) {
                let _ = host_ctrl.send_with_str(json);
            }
            return Response::from_websocket(pair.client);
        }

        if path == "/v1/p2p/signal" && role == "client" {
            if !mode.allows_p2p() {
                return Response::error("p2p signaling disabled", 503);
            }
            if self.state.get_websockets_with_tag(TAG_HOST_CTRL).is_empty() {
                return Response::error("host offline", 503);
            }
            let Some(device_id) = req.headers().get(HEADER_VERIFIED_DEVICE)? else {
                return Response::error("missing device_id", 401);
            };
            if self.is_device_revoked(&device_id)? {
                return Response::error("device revoked", 403);
            }
            if self.state.get_websockets_with_tag(TAG_P2P_SIGNAL).len() >= MAX_P2P_SIGNAL_SESSIONS {
                return Response::error("too many concurrent p2p signaling sessions", 429);
            }
            let session_id = format!("p2p-{}", self.random_stream_id());
            let session_tag = format!("p2p:{session_id}");
            let device_tag = format!("device:{device_id}");
            let pair = WebSocketPair::new()?;
            self.state.accept_websocket_with_tags(
                &pair.server,
                &[TAG_P2P_SIGNAL, &session_tag, &device_tag],
            );
            pair.server.serialize_attachment(SocketAttachment {
                role: TAG_P2P_SIGNAL.into(),
                stream_id: Some(session_id),
                device_id: Some(device_id),
                purpose: None,
            })?;
            if let Ok(info) = serde_json::to_string(&ClientP2pSignal::ServerInfo {
                p2p_supported: true,
                stun_addr,
            }) {
                let _ = pair.server.send_with_str(info);
            }
            return Response::from_websocket(pair.client);
        }

        Response::error("not found", 404)
    }

    async fn websocket_message(
        &self,
        ws: WebSocket,
        message: WebSocketIncomingMessage,
    ) -> Result<()> {
        let Ok(Some(att)) = ws.deserialize_attachment::<SocketAttachment>() else {
            return Ok(());
        };
        if att.role == TAG_HOST_CTRL {
            if let WebSocketIncomingMessage::String(text) = message {
                let now_unix = Date::now().as_millis() / 1000;
                if let Ok(cmd) = serde_json::from_str::<ControlFromHost>(&text) {
                    match cmd {
                        ControlFromHost::RevokeDevice { device_id } => {
                            let _ = self.revoke_device(&device_id, now_unix);
                        }
                        ControlFromHost::SyncRevocations { device_ids } => {
                            let _ = self.sync_revocations(&device_ids, now_unix);
                        }
                        ControlFromHost::P2pAnswer(answer) => {
                            let tag = format!("p2p:{}", answer.session_id);
                            if let Ok(json) = serde_json::to_string(&ClientP2pSignal::Answer {
                                ufrag: answer.ufrag,
                                pwd: answer.pwd,
                                candidates: answer.candidates,
                            }) {
                                for peer in self.state.get_websockets_with_tag(&tag) {
                                    let _ = peer.send_with_str(&json);
                                }
                            }
                        }
                        ControlFromHost::P2pCandidate(cand) => {
                            let tag = format!("p2p:{}", cand.session_id);
                            if let Ok(json) = serde_json::to_string(&ClientP2pSignal::Candidate {
                                candidate: cand.candidate,
                            }) {
                                for peer in self.state.get_websockets_with_tag(&tag) {
                                    let _ = peer.send_with_str(&json);
                                }
                            }
                        }
                        ControlFromHost::P2pReject { session_id, reason } => {
                            let tag = format!("p2p:{session_id}");
                            let json = serde_json::to_string(&ClientP2pSignal::Error {
                                code: "rejected".into(),
                                message: reason,
                            })
                            .ok();
                            for peer in self.state.get_websockets_with_tag(&tag) {
                                if let Some(json) = &json {
                                    let _ = peer.send_with_str(json);
                                }
                                let _ = peer.close(Some(4004), Some("p2p rejected"));
                            }
                        }
                    }
                }
            }
            return Ok(());
        }

        if att.role == TAG_P2P_SIGNAL {
            if let WebSocketIncomingMessage::String(text) = message
                && text.len() <= MAX_P2P_SIGNAL_BYTES
                && let Some(session_id) = att.stream_id
                && let Ok(signal) = serde_json::from_str::<ClientP2pSignal>(&text)
            {
                let host_ctrl = self
                    .state
                    .get_websockets_with_tag(TAG_HOST_CTRL)
                    .into_iter()
                    .next();
                match signal {
                    ClientP2pSignal::Offer {
                        ufrag,
                        pwd,
                        candidates,
                    } => {
                        if let Some(ctrl) = host_ctrl {
                            if let Ok(json) =
                                serde_json::to_string(&ControlToHost::P2pOffer(P2pOfferPayload {
                                    session_id,
                                    device_id: att.device_id.unwrap_or_default(),
                                    ufrag,
                                    pwd,
                                    candidates,
                                }))
                            {
                                let _ = ctrl.send_with_str(json);
                            }
                        } else {
                            if let Ok(err) = serde_json::to_string(&ClientP2pSignal::Error {
                                code: "host_offline".into(),
                                message: "host offline".into(),
                            }) {
                                let _ = ws.send_with_str(err);
                            }
                            let _ = ws.close(Some(4005), Some("host offline"));
                        }
                    }
                    ClientP2pSignal::Candidate { candidate } => {
                        if let Some(ctrl) = host_ctrl
                            && let Ok(json) = serde_json::to_string(&ControlToHost::P2pCandidate(
                                P2pCandidatePayload {
                                    session_id,
                                    candidate,
                                },
                            ))
                        {
                            let _ = ctrl.send_with_str(json);
                        }
                    }
                    ClientP2pSignal::ServerInfo { .. }
                    | ClientP2pSignal::Answer { .. }
                    | ClientP2pSignal::Error { .. } => {}
                }
            }
            return Ok(());
        }

        if att.role == TAG_HOST_STANDBY {
            return Ok(());
        }

        if let WebSocketIncomingMessage::Binary(bytes) = message
            && let Some(stream_id) = att.stream_id
        {
            let peer_role = if att.role == TAG_CLIENT {
                TAG_HOST_DATA
            } else if att.role == TAG_HOST_DATA {
                TAG_CLIENT
            } else {
                return Ok(());
            };
            if let Some(peer) = self.find_stream_peer(&stream_id, peer_role) {
                let _ = peer.send_with_bytes(&bytes);
            }
        }
        Ok(())
    }

    async fn websocket_close(
        &self,
        ws: WebSocket,
        _code: usize,
        _reason: String,
        _was_clean: bool,
    ) -> Result<()> {
        self.close_peer(&ws, 1000, "peer closed");
        Ok(())
    }

    async fn websocket_error(&self, ws: WebSocket, _error: worker::Error) -> Result<()> {
        self.close_peer(&ws, 1011, "peer error");
        Ok(())
    }

    async fn alarm(&self) -> Result<Response> {
        let now_unix = (Date::now().as_millis() / 1000) as i64;
        self.state.storage().sql().exec(
            "DELETE FROM used_nonces WHERE expires_at <= ?",
            vec![SqlStorageValue::Integer(now_unix)],
        )?;
        Response::ok("cleaned")
    }
}
