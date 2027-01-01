//! Production-grade native Rust `MorinoRelayV1` relay server engine.
//!
//! Transport-generic (`serve_stream<S>` accepts plain TCP behind a reverse proxy
//! or `tokio_rustls::server::TlsStream<TcpStream>` directly), enforcing the same
//! three-role HMAC auth, nonce replay tracking, and device revocation semantics
//! as the Cloudflare Worker relay while adding a pre-warmed standby stream pool
//! that eliminates the per-stream host dial round-trips.
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf},
    sync::{Mutex, mpsc, oneshot, watch},
};

use crate::{
    auth::{RelayRole, random_nonce_hex, unix_now, verify_authorization},
    protocol::{
        ClientP2pSignal, ClientStreamSignal, ControlFromHost, ControlToHost, DEFAULT_STANDBY_POOL,
        HostStandbySignal, MAX_P2P_SIGNAL_SESSIONS, MAX_PAIRING_STREAMS, MAX_STANDBY_POOL,
        P2pCandidatePayload, P2pOfferPayload, PATH_CLIENT_CONNECT, PATH_HEALTH, PATH_HOST_CONTROL,
        PATH_HOST_STANDBY, PATH_HOST_STREAM_PREFIX, PATH_P2P_SIGNAL, PING_TEXT, PONG_TEXT,
        RelayServerMode, StreamPurpose,
    },
    push::{MAX_PUSH_BODY_BYTES, PATH_PUSH_REGISTER, PATH_PUSH_SEND, PushGateway},
    ws::{WsFrame, compute_ws_accept, read_frame, read_http_headers, write_frame},
};

const CHANNEL_CAPACITY: usize = 256;
const NONCE_PRUNE_THRESHOLD: usize = 256;
const CLEANUP_INTERVAL: Duration = Duration::from_secs(60);

/// Configuration for [`RelayServer`].
#[derive(Clone, Debug)]
pub struct RelayServerConfig {
    pub secret: Vec<u8>,
    pub mode: RelayServerMode,
    pub stun_public_addr: Option<String>,
    pub standby_target: u8,
    pub max_standby_per_room: usize,
    pub max_streams_per_room: usize,
    pub max_pairing_streams_per_room: usize,
    pub nonce_ttl_grace_secs: u64,
    pub handshake_timeout: Duration,
    pub wait_host_timeout: Duration,
    pub push_gateway: Option<Arc<PushGateway>>,
}

impl RelayServerConfig {
    pub fn new(secret: impl Into<Vec<u8>>) -> Self {
        Self {
            secret: secret.into(),
            mode: RelayServerMode::Auto,
            stun_public_addr: None,
            standby_target: DEFAULT_STANDBY_POOL,
            max_standby_per_room: MAX_STANDBY_POOL as usize,
            max_streams_per_room: 128,
            max_pairing_streams_per_room: MAX_PAIRING_STREAMS,
            nonce_ttl_grace_secs: 120,
            handshake_timeout: Duration::from_secs(10),
            wait_host_timeout: Duration::from_secs(10),
            push_gateway: None,
        }
    }
}

/// Snapshot of relay forwarding counters.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RelayServerStats {
    pub standby_hits: u64,
    pub open_stream_fallbacks: u64,
    pub active_streams: u64,
    pub p2p_signals: u64,
}

struct StatsCounters {
    standby_hits: AtomicU64,
    open_stream_fallbacks: AtomicU64,
    active_streams: AtomicU64,
    p2p_signals: AtomicU64,
}

impl Default for StatsCounters {
    fn default() -> Self {
        Self {
            standby_hits: AtomicU64::new(0),
            open_stream_fallbacks: AtomicU64::new(0),
            active_streams: AtomicU64::new(0),
            p2p_signals: AtomicU64::new(0),
        }
    }
}

enum WsOut {
    Text(String),
    Binary(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

struct StandbySlot {
    id: u64,
    ctrl_gen: u64,
    writer_tx: mpsc::Sender<WsOut>,
    peer_slot: Arc<std::sync::Mutex<Option<(String, mpsc::Sender<WsOut>)>>>,
}

struct WaitingClient {
    purpose: StreamPurpose,
    device_id: Option<String>,
    paired_tx: oneshot::Sender<mpsc::Sender<WsOut>>,
    client_tx: mpsc::Sender<WsOut>,
}

struct ActiveStream {
    purpose: StreamPurpose,
    device_id: Option<String>,
    client_tx: mpsc::Sender<WsOut>,
    host_tx: mpsc::Sender<WsOut>,
}

#[derive(Default)]
struct RoomState {
    next_ctrl_gen: u64,
    next_standby_id: u64,
    host_ctrl: Option<(u64, mpsc::Sender<WsOut>)>,
    revoked_devices: BTreeSet<String>,
    used_nonces: HashMap<String, u64>,
    standby_queue: VecDeque<StandbySlot>,
    waiting_clients: HashMap<String, WaitingClient>,
    active_streams: HashMap<String, ActiveStream>,
    p2p_sessions: HashMap<String, (String, mpsc::Sender<WsOut>)>,
}

impl RoomState {
    fn consume_nonce(
        &mut self,
        nonce: &str,
        expires_at: u64,
        now_unix: u64,
        grace_secs: u64,
    ) -> bool {
        if self.used_nonces.len() > NONCE_PRUNE_THRESHOLD {
            self.used_nonces.retain(|_, exp| *exp > now_unix);
        }
        if self
            .used_nonces
            .get(nonce)
            .is_some_and(|exp| *exp > now_unix)
        {
            return false;
        }
        self.used_nonces
            .insert(nonce.to_owned(), expires_at.saturating_add(grace_secs));
        true
    }

    fn pairing_stream_count(&self) -> usize {
        let waiting = self
            .waiting_clients
            .values()
            .filter(|entry| entry.purpose == StreamPurpose::Pairing)
            .count();
        let active = self
            .active_streams
            .values()
            .filter(|entry| entry.purpose == StreamPurpose::Pairing)
            .count();
        waiting + active
    }

    fn close_device_streams(&mut self, device_id: &str, stats: &StatsCounters) {
        let waiting_keys: Vec<String> = self
            .waiting_clients
            .iter()
            .filter(|(_, entry)| entry.device_id.as_deref() == Some(device_id))
            .map(|(key, _)| key.clone())
            .collect();
        for key in waiting_keys {
            if let Some(entry) = self.waiting_clients.remove(&key) {
                let _ = entry.client_tx.try_send(WsOut::Close);
            }
        }
        let active_keys: Vec<String> = self
            .active_streams
            .iter()
            .filter(|(_, entry)| entry.device_id.as_deref() == Some(device_id))
            .map(|(key, _)| key.clone())
            .collect();
        for key in active_keys {
            if let Some(entry) = self.active_streams.remove(&key) {
                stats.active_streams.fetch_sub(1, Ordering::Relaxed);
                let _ = entry.client_tx.try_send(WsOut::Close);
                let _ = entry.host_tx.try_send(WsOut::Close);
            }
        }
        let p2p_keys: Vec<String> = self
            .p2p_sessions
            .iter()
            .filter(|(_, (dev, _))| dev == device_id)
            .map(|(key, _)| key.clone())
            .collect();
        for key in p2p_keys {
            if let Some((_, client_tx)) = self.p2p_sessions.remove(&key) {
                let _ = client_tx.try_send(WsOut::Close);
            }
        }
    }

    fn is_idle(&self) -> bool {
        self.host_ctrl.is_none()
            && self.standby_queue.is_empty()
            && self.waiting_clients.is_empty()
            && self.active_streams.is_empty()
            && self.p2p_sessions.is_empty()
            && self.used_nonces.is_empty()
            && self.revoked_devices.is_empty()
    }
}

struct ServerInner {
    config: RelayServerConfig,
    rooms: Mutex<HashMap<String, Arc<Mutex<RoomState>>>>,
    stats: StatsCounters,
}

/// Shareable native `MorinoRelayV1` relay server state machine.
#[derive(Clone)]
pub struct RelayServer {
    inner: Arc<ServerInner>,
}

impl RelayServer {
    pub fn new(mut config: RelayServerConfig) -> io::Result<Self> {
        if config.secret.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "relay secret must not be empty",
            ));
        }
        if !config.mode.allows_relay() {
            config.standby_target = 0;
        } else {
            config.standby_target = config.standby_target.min(MAX_STANDBY_POOL);
        }
        config.max_standby_per_room = config
            .max_standby_per_room
            .max(config.standby_target as usize);
        Ok(Self {
            inner: Arc::new(ServerInner {
                config,
                rooms: Mutex::new(HashMap::new()),
                stats: StatsCounters::default(),
            }),
        })
    }

    pub fn stats(&self) -> RelayServerStats {
        RelayServerStats {
            standby_hits: self.inner.stats.standby_hits.load(Ordering::Relaxed),
            open_stream_fallbacks: self
                .inner
                .stats
                .open_stream_fallbacks
                .load(Ordering::Relaxed),
            active_streams: self.inner.stats.active_streams.load(Ordering::Relaxed),
            p2p_signals: self.inner.stats.p2p_signals.load(Ordering::Relaxed),
        }
    }

    /// Spawn a background task that prunes expired nonces and removes empty rooms.
    pub fn spawn_cleanup_task(
        &self,
        mut stop_rx: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(CLEANUP_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let _ = ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    () = async { let _ = stop_rx.wait_for(|stop| *stop).await; } => return,
                    _ = ticker.tick() => prune_rooms(&inner, unix_now()).await,
                }
            }
        })
    }

    /// Handle one accepted HTTP/1.1 connection (plain TCP or TLS stream).
    pub async fn serve_stream<S>(&self, stream: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut reader, mut writer) = tokio::io::split(stream);
        let Ok(Ok(header_bytes)) = tokio::time::timeout(
            self.inner.config.handshake_timeout,
            read_http_headers(&mut reader),
        )
        .await
        else {
            return;
        };
        let Ok(header_str) = std::str::from_utf8(&header_bytes) else {
            return;
        };
        let mut lines = header_str.split("\r\n");
        let request_line = lines.next().unwrap_or_default();
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or_default();
        let path = parts.next().unwrap_or_default();

        let mut auth_header = String::new();
        let mut ws_key = String::new();
        let mut is_ws_upgrade = false;
        let mut content_length: usize = 0;
        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                let lower = name.trim().to_ascii_lowercase();
                if lower == "authorization" {
                    auth_header = val.trim().to_owned();
                } else if lower == "sec-websocket-key" {
                    ws_key = val.trim().to_owned();
                } else if lower == "upgrade" && val.trim().eq_ignore_ascii_case("websocket") {
                    is_ws_upgrade = true;
                } else if lower == "content-length" {
                    content_length = val.trim().parse::<usize>().unwrap_or(usize::MAX);
                }
            }
        }

        if path == PATH_HEALTH {
            if method == "HEAD" {
                let _ = send_http_head(&mut writer, 200, "OK", 2).await;
            } else if method == "GET" {
                let _ = send_http(&mut writer, 200, "OK", "ok").await;
            } else {
                let _ =
                    send_http(&mut writer, 405, "Method Not Allowed", "method not allowed").await;
            }
            return;
        }

        if path == PATH_PUSH_REGISTER || path == PATH_PUSH_SEND {
            let Some(gateway) = self.inner.config.push_gateway.clone() else {
                let _ = send_http_json(
                    &mut writer,
                    503,
                    r#"{"error":"push gateway not configured"}"#,
                )
                .await;
                return;
            };
            let now = unix_now();
            if path == PATH_PUSH_REGISTER {
                match method {
                    "POST" => {
                        let body = match read_http_body(
                            &mut reader,
                            content_length,
                            self.inner.config.handshake_timeout,
                        )
                        .await
                        {
                            Ok(body) => body,
                            Err((code, msg)) => {
                                let _ = send_http_json(
                                    &mut writer,
                                    code,
                                    &format!(r#"{{"error":"{msg}"}}"#),
                                )
                                .await;
                                return;
                            }
                        };
                        let (code, json) = gateway.handle_register(&auth_header, &body, now);
                        let _ = send_http_json(&mut writer, code, &json).await;
                    }
                    "DELETE" => {
                        let (code, json) = gateway.handle_unregister(&auth_header);
                        let _ = send_http_json(&mut writer, code, &json).await;
                    }
                    _ => {
                        let _ = send_http_json(
                            &mut writer,
                            405,
                            r#"{"error":"method not allowed"}"#,
                        )
                        .await;
                    }
                }
                return;
            }
            if method != "POST" {
                let _ =
                    send_http_json(&mut writer, 405, r#"{"error":"method not allowed"}"#).await;
                return;
            }
            let body = match read_http_body(
                &mut reader,
                content_length,
                self.inner.config.handshake_timeout,
            )
            .await
            {
                Ok(body) => body,
                Err((code, msg)) => {
                    let _ = send_http_json(&mut writer, code, &format!(r#"{{"error":"{msg}"}}"#))
                        .await;
                    return;
                }
            };
            match gateway.prepare_send(&auth_header, &body, now) {
                Ok((target, payload, send_token_hash)) => {
                    let registration_id = target.registration_id.clone();
                    let upstream = gateway.upstream();
                    let outcome =
                        tokio::task::spawn_blocking(move || upstream.send(&target, &payload))
                            .await
                            .unwrap_or_else(|_| {
                                crate::push::PushUpstreamOutcome::UpstreamError(
                                    "upstream task panicked".to_owned(),
                                )
                            });
                    let (code, json) =
                        gateway.complete_send(&registration_id, &send_token_hash, outcome);
                    let _ = send_http_json(&mut writer, code, &json).await;
                }
                Err((code, json)) => {
                    let _ = send_http_json(&mut writer, code, &json).await;
                }
            }
            return;
        }

        if !matches!(
            path,
            PATH_HOST_CONTROL | PATH_HOST_STANDBY | PATH_CLIENT_CONNECT | PATH_P2P_SIGNAL
        ) && !path.starts_with(PATH_HOST_STREAM_PREFIX)
        {
            let _ = send_http(&mut writer, 404, "Not Found", "not found").await;
            return;
        }

        if method != "GET" {
            let _ = send_http(&mut writer, 405, "Method Not Allowed", "method not allowed").await;
            return;
        }
        if !is_ws_upgrade || ws_key.is_empty() {
            let _ = send_http(
                &mut writer,
                426,
                "Upgrade Required",
                "expected WebSocket upgrade",
            )
            .await;
            return;
        }

        if path == PATH_HOST_CONTROL {
            self.handle_host_control_upgrade(reader, writer, &auth_header, &ws_key)
                .await;
            return;
        }
        if path == PATH_HOST_STANDBY {
            if !self.inner.config.mode.allows_relay() {
                let _ = send_http(
                    &mut writer,
                    503,
                    "Service Unavailable",
                    "relay disabled in p2p-only mode",
                )
                .await;
                return;
            }
            self.handle_host_standby_upgrade(reader, writer, &auth_header, &ws_key)
                .await;
            return;
        }
        if let Some(stream_id) = path.strip_prefix(PATH_HOST_STREAM_PREFIX) {
            if !self.inner.config.mode.allows_relay() {
                let _ = send_http(
                    &mut writer,
                    503,
                    "Service Unavailable",
                    "relay disabled in p2p-only mode",
                )
                .await;
                return;
            }
            self.handle_host_stream_upgrade(reader, writer, stream_id, &auth_header, &ws_key)
                .await;
            return;
        }
        if path == PATH_CLIENT_CONNECT {
            if !self.inner.config.mode.allows_relay() {
                let _ = send_http(
                    &mut writer,
                    503,
                    "Service Unavailable",
                    "relay disabled in p2p-only mode",
                )
                .await;
                return;
            }
            self.handle_client_upgrade(reader, writer, &auth_header, &ws_key)
                .await;
            return;
        }
        if path == PATH_P2P_SIGNAL {
            if !self.inner.config.mode.allows_p2p() {
                let _ = send_http(
                    &mut writer,
                    503,
                    "Service Unavailable",
                    "p2p signaling disabled in relay-only mode",
                )
                .await;
                return;
            }
            self.handle_p2p_signal_upgrade(reader, writer, &auth_header, &ws_key)
                .await;
        }
    }

    async fn get_room(&self, host_id: &str) -> Arc<Mutex<RoomState>> {
        let mut map = self.inner.rooms.lock().await;
        map.entry(host_id.to_owned()).or_default().clone()
    }

    async fn handle_host_control_upgrade<S>(
        &self,
        mut reader: ReadHalf<S>,
        mut writer: WriteHalf<S>,
        auth_header: &str,
        ws_key: &str,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let now = unix_now();
        let claims = match verify_authorization(
            &self.inner.config.secret,
            auth_header,
            RelayRole::Host,
            now,
        ) {
            Ok(claims) => claims,
            Err(err) => {
                let _ = send_http(&mut writer, 401, "Unauthorized", &err.to_string()).await;
                return;
            }
        };
        let room = self.get_room(&claims.host_id).await;
        {
            let mut guard = room.lock().await;
            if !guard.consume_nonce(
                &claims.nonce,
                claims.exp,
                now,
                self.inner.config.nonce_ttl_grace_secs,
            ) {
                let _ = send_http(&mut writer, 401, "Unauthorized", "nonce replayed").await;
                return;
            }
        }
        if upgrade_ws(&mut writer, ws_key).await.is_err() {
            return;
        }

        let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
        let ctrl_gen = {
            let mut guard = room.lock().await;
            guard.next_ctrl_gen = guard.next_ctrl_gen.wrapping_add(1);
            let generation = guard.next_ctrl_gen;
            if let Some((_, old_tx)) = guard.host_ctrl.replace((generation, tx.clone())) {
                let _ = old_tx.try_send(WsOut::Close);
            }
            while let Some(slot) = guard.standby_queue.pop_front() {
                let _ = slot.writer_tx.try_send(WsOut::Close);
            }
            generation
        };
        let writer_task = tokio::spawn(run_ws_writer(writer, rx));
        let p2p_supported = self.inner.config.mode.allows_p2p();
        let stun_addr = p2p_supported
            .then(|| self.inner.config.stun_public_addr.clone())
            .flatten();
        if let Ok(ready) = serde_json::to_string(&ControlToHost::Ready {
            host_id: claims.host_id,
            standby_target: self.inner.config.standby_target,
            p2p_supported,
            stun_addr,
        }) {
            let _ = tx.send(WsOut::Text(ready)).await;
        }

        while let Ok(Some(frame)) = read_frame(&mut reader, true).await {
            match frame {
                WsFrame::Text(text) if text == PING_TEXT => {
                    let _ = tx.try_send(WsOut::Text(PONG_TEXT.to_owned()));
                }
                WsFrame::Ping(payload) => {
                    let _ = tx.try_send(WsOut::Pong(payload));
                }
                WsFrame::Text(text) => {
                    if let Ok(cmd) = serde_json::from_str::<ControlFromHost>(&text) {
                        let mut guard = room.lock().await;
                        match cmd {
                            ControlFromHost::RevokeDevice { device_id } => {
                                guard.revoked_devices.insert(device_id.clone());
                                guard.close_device_streams(&device_id, &self.inner.stats);
                            }
                            ControlFromHost::SyncRevocations { device_ids } => {
                                guard.revoked_devices = device_ids
                                    .into_iter()
                                    .filter(|id| !id.trim().is_empty())
                                    .collect();
                                let revoked: Vec<String> =
                                    guard.revoked_devices.iter().cloned().collect();
                                for dev in revoked {
                                    guard.close_device_streams(&dev, &self.inner.stats);
                                }
                            }
                            ControlFromHost::P2pAnswer(answer) => {
                                if let Some((_, client_tx)) =
                                    guard.p2p_sessions.get(&answer.session_id)
                                    && let Ok(json) =
                                        serde_json::to_string(&ClientP2pSignal::Answer {
                                            ufrag: answer.ufrag,
                                            pwd: answer.pwd,
                                            candidates: answer.candidates,
                                        })
                                {
                                    let _ = client_tx.try_send(WsOut::Text(json));
                                }
                            }
                            ControlFromHost::P2pCandidate(cand) => {
                                if let Some((_, client_tx)) =
                                    guard.p2p_sessions.get(&cand.session_id)
                                    && let Ok(json) =
                                        serde_json::to_string(&ClientP2pSignal::Candidate {
                                            candidate: cand.candidate,
                                        })
                                {
                                    let _ = client_tx.try_send(WsOut::Text(json));
                                }
                            }
                            ControlFromHost::P2pReject { session_id, reason } => {
                                if let Some((_, client_tx)) = guard.p2p_sessions.remove(&session_id)
                                {
                                    if let Ok(json) =
                                        serde_json::to_string(&ClientP2pSignal::Error {
                                            code: "rejected".into(),
                                            message: reason,
                                        })
                                    {
                                        let _ = client_tx.try_send(WsOut::Text(json));
                                    }
                                    let _ = client_tx.try_send(WsOut::Close);
                                }
                            }
                        }
                    }
                }
                WsFrame::Close => break,
                WsFrame::Pong(_) | WsFrame::Binary(_) => {}
            }
        }

        {
            let mut guard = room.lock().await;
            if guard
                .host_ctrl
                .as_ref()
                .is_some_and(|(generation, _)| *generation == ctrl_gen)
            {
                guard.host_ctrl = None;
                while let Some(slot) = guard.standby_queue.pop_front() {
                    let _ = slot.writer_tx.try_send(WsOut::Close);
                }
            }
        }
        let _ = tx.try_send(WsOut::Close);
        let _ = writer_task.await;
    }

    async fn handle_host_standby_upgrade<S>(
        &self,
        mut reader: ReadHalf<S>,
        mut writer: WriteHalf<S>,
        auth_header: &str,
        ws_key: &str,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let now = unix_now();
        let claims = match verify_authorization(
            &self.inner.config.secret,
            auth_header,
            RelayRole::Host,
            now,
        ) {
            Ok(claims) => claims,
            Err(err) => {
                let _ = send_http(&mut writer, 401, "Unauthorized", &err.to_string()).await;
                return;
            }
        };
        if claims.stream_id.is_some() {
            let _ = send_http(&mut writer, 401, "Unauthorized", "unexpected stream_id").await;
            return;
        }
        let room = self.get_room(&claims.host_id).await;
        let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
        let peer_slot: Arc<std::sync::Mutex<Option<(String, mpsc::Sender<WsOut>)>>> =
            Arc::new(std::sync::Mutex::new(None));
        let standby_id = {
            let mut guard = room.lock().await;
            if !guard.consume_nonce(
                &claims.nonce,
                claims.exp,
                now,
                self.inner.config.nonce_ttl_grace_secs,
            ) {
                let _ = send_http(&mut writer, 401, "Unauthorized", "nonce replayed").await;
                return;
            }
            let Some((ctrl_gen, _)) = guard.host_ctrl.as_ref() else {
                let _ = send_http(&mut writer, 503, "Service Unavailable", "host offline").await;
                return;
            };
            let ctrl_gen = *ctrl_gen;
            guard
                .standby_queue
                .retain(|slot| slot.ctrl_gen == ctrl_gen && !slot.writer_tx.is_closed());
            if guard.standby_queue.len() >= self.inner.config.max_standby_per_room {
                let _ = send_http(&mut writer, 429, "Too Many Requests", "standby pool full").await;
                return;
            }
            guard.next_standby_id = guard.next_standby_id.wrapping_add(1);
            let id = guard.next_standby_id;
            guard.standby_queue.push_back(StandbySlot {
                id,
                ctrl_gen,
                writer_tx: tx.clone(),
                peer_slot: peer_slot.clone(),
            });
            id
        };

        if upgrade_ws(&mut writer, ws_key).await.is_err() {
            let mut guard = room.lock().await;
            guard.standby_queue.retain(|slot| slot.id != standby_id);
            return;
        }
        let writer_task = tokio::spawn(run_ws_writer(writer, rx));

        let mut cached_peer: Option<(String, mpsc::Sender<WsOut>)> = None;
        while let Ok(Some(frame)) = read_frame(&mut reader, true).await {
            match frame {
                WsFrame::Text(text) if text == PING_TEXT => {
                    let _ = tx.try_send(WsOut::Text(PONG_TEXT.to_owned()));
                }
                WsFrame::Ping(payload) => {
                    let _ = tx.try_send(WsOut::Pong(payload));
                }
                WsFrame::Binary(bytes) => {
                    if cached_peer.is_none() {
                        cached_peer = peer_slot.lock().ok().and_then(|slot| slot.clone());
                    }
                    if let Some((_, peer_tx)) = &cached_peer
                        && peer_tx.send(WsOut::Binary(bytes)).await.is_err()
                    {
                        break;
                    }
                }
                WsFrame::Close => break,
                WsFrame::Text(_) | WsFrame::Pong(_) => {}
            }
        }

        let assigned = cached_peer.or_else(|| peer_slot.lock().ok().and_then(|slot| slot.clone()));
        if let Some((stream_id, peer_tx)) = assigned {
            let _ = peer_tx.try_send(WsOut::Close);
            let mut guard = room.lock().await;
            if guard.active_streams.remove(&stream_id).is_some() {
                self.inner
                    .stats
                    .active_streams
                    .fetch_sub(1, Ordering::Relaxed);
            }
        } else {
            let mut guard = room.lock().await;
            guard.standby_queue.retain(|slot| slot.id != standby_id);
        }
        let _ = tx.try_send(WsOut::Close);
        let _ = writer_task.await;
    }

    async fn handle_host_stream_upgrade<S>(
        &self,
        mut reader: ReadHalf<S>,
        mut writer: WriteHalf<S>,
        stream_id: &str,
        auth_header: &str,
        ws_key: &str,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let now = unix_now();
        let claims = match verify_authorization(
            &self.inner.config.secret,
            auth_header,
            RelayRole::Host,
            now,
        ) {
            Ok(claims) => claims,
            Err(err) => {
                let _ = send_http(&mut writer, 401, "Unauthorized", &err.to_string()).await;
                return;
            }
        };
        if claims.stream_id.as_deref() != Some(stream_id) {
            let _ = send_http(&mut writer, 401, "Unauthorized", "stream_id mismatch").await;
            return;
        }
        let room = self.get_room(&claims.host_id).await;
        let waiting = {
            let mut guard = room.lock().await;
            if !guard.consume_nonce(
                &claims.nonce,
                claims.exp,
                now,
                self.inner.config.nonce_ttl_grace_secs,
            ) {
                let _ = send_http(&mut writer, 401, "Unauthorized", "nonce replayed").await;
                return;
            }
            guard.waiting_clients.remove(stream_id)
        };
        let Some(waiting) = waiting else {
            let _ = send_http(&mut writer, 404, "Not Found", "unknown stream").await;
            return;
        };
        if upgrade_ws(&mut writer, ws_key).await.is_err() {
            let _ = waiting.client_tx.try_send(WsOut::Close);
            return;
        }

        let (host_tx, host_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let writer_task = tokio::spawn(run_ws_writer(writer, host_rx));
        {
            let mut guard = room.lock().await;
            if guard
                .active_streams
                .insert(
                    stream_id.to_owned(),
                    ActiveStream {
                        purpose: waiting.purpose,
                        device_id: waiting.device_id,
                        client_tx: waiting.client_tx.clone(),
                        host_tx: host_tx.clone(),
                    },
                )
                .is_none()
            {
                self.inner
                    .stats
                    .active_streams
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
        if waiting.paired_tx.send(host_tx.clone()).is_err() {
            let mut guard = room.lock().await;
            if guard.active_streams.remove(stream_id).is_some() {
                self.inner
                    .stats
                    .active_streams
                    .fetch_sub(1, Ordering::Relaxed);
            }
            let _ = host_tx.try_send(WsOut::Close);
            let _ = writer_task.await;
            return;
        }
        if let Ok(ready) = serde_json::to_string(&ClientStreamSignal::Ready) {
            let _ = waiting.client_tx.send(WsOut::Text(ready)).await;
        }

        while let Ok(Some(frame)) = read_frame(&mut reader, true).await {
            match frame {
                WsFrame::Binary(bytes) => {
                    if waiting.client_tx.send(WsOut::Binary(bytes)).await.is_err() {
                        break;
                    }
                }
                WsFrame::Ping(payload) => {
                    let _ = host_tx.try_send(WsOut::Pong(payload));
                }
                WsFrame::Close => break,
                WsFrame::Text(_) | WsFrame::Pong(_) => {}
            }
        }

        let _ = waiting.client_tx.try_send(WsOut::Close);
        let mut guard = room.lock().await;
        if guard.active_streams.remove(stream_id).is_some() {
            self.inner
                .stats
                .active_streams
                .fetch_sub(1, Ordering::Relaxed);
        }
        drop(guard);
        let _ = host_tx.try_send(WsOut::Close);
        let _ = writer_task.await;
    }

    async fn handle_client_upgrade<S>(
        &self,
        mut reader: ReadHalf<S>,
        mut writer: WriteHalf<S>,
        auth_header: &str,
        ws_key: &str,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let now = unix_now();
        let (claims, purpose) = match verify_authorization(
            &self.inner.config.secret,
            auth_header,
            RelayRole::Client,
            now,
        ) {
            Ok(claims) => (claims, StreamPurpose::Business),
            Err(_) => {
                match verify_authorization(
                    &self.inner.config.secret,
                    auth_header,
                    RelayRole::Pair,
                    now,
                ) {
                    Ok(claims) => (claims, StreamPurpose::Pairing),
                    Err(err) => {
                        let _ = send_http(&mut writer, 401, "Unauthorized", &err.to_string()).await;
                        return;
                    }
                }
            }
        };
        let room = self.get_room(&claims.host_id).await;
        let stream_id = format!(
            "s{}",
            random_nonce_hex().unwrap_or_else(|_| "stream0000000000".into())
        );
        let (client_tx, client_rx) = mpsc::channel(CHANNEL_CAPACITY);

        let (host_ctrl_tx, fast_path) = {
            let mut guard = room.lock().await;
            if !guard.consume_nonce(
                &claims.nonce,
                claims.exp,
                now,
                self.inner.config.nonce_ttl_grace_secs,
            ) {
                let _ = send_http(&mut writer, 401, "Unauthorized", "nonce replayed").await;
                return;
            }
            if let Some(device_id) = &claims.device_id
                && guard.revoked_devices.contains(device_id)
            {
                let _ = send_http(&mut writer, 403, "Forbidden", "device revoked").await;
                return;
            }
            let total_streams = guard.waiting_clients.len() + guard.active_streams.len();
            if total_streams >= self.inner.config.max_streams_per_room {
                let _ = send_http(&mut writer, 429, "Too Many Requests", "stream limit").await;
                return;
            }
            if purpose == StreamPurpose::Pairing
                && guard.pairing_stream_count() >= self.inner.config.max_pairing_streams_per_room
            {
                let _ = send_http(&mut writer, 429, "Too Many Requests", "pair limit").await;
                return;
            }
            let Some((ctrl_gen, host_ctrl)) = guard.host_ctrl.clone() else {
                let _ = send_http(&mut writer, 503, "Service Unavailable", "host offline").await;
                return;
            };
            let assigned_json = serde_json::to_string(&HostStandbySignal::Assigned {
                stream_id: stream_id.clone(),
                purpose,
                device_id: claims.device_id.clone(),
            })
            .ok();
            let mut chosen_host = None;
            while let Some(slot) = guard.standby_queue.pop_front() {
                if slot.ctrl_gen != ctrl_gen || slot.writer_tx.is_closed() {
                    continue;
                }
                if let Ok(mut peer_guard) = slot.peer_slot.lock() {
                    *peer_guard = Some((stream_id.clone(), client_tx.clone()));
                }
                let sent = assigned_json
                    .as_ref()
                    .is_some_and(|json| slot.writer_tx.try_send(WsOut::Text(json.clone())).is_ok());
                if sent {
                    if guard
                        .active_streams
                        .insert(
                            stream_id.clone(),
                            ActiveStream {
                                purpose,
                                device_id: claims.device_id.clone(),
                                client_tx: client_tx.clone(),
                                host_tx: slot.writer_tx.clone(),
                            },
                        )
                        .is_none()
                    {
                        self.inner
                            .stats
                            .active_streams
                            .fetch_add(1, Ordering::Relaxed);
                    }
                    self.inner
                        .stats
                        .standby_hits
                        .fetch_add(1, Ordering::Relaxed);
                    chosen_host = Some(slot.writer_tx);
                    break;
                }
                if let Ok(mut peer_guard) = slot.peer_slot.lock() {
                    *peer_guard = None;
                }
            }
            (host_ctrl, chosen_host)
        };

        if upgrade_ws(&mut writer, ws_key).await.is_err() {
            if let Some(host_tx) = fast_path {
                let _ = host_tx.try_send(WsOut::Close);
                let mut guard = room.lock().await;
                if guard.active_streams.remove(&stream_id).is_some() {
                    self.inner
                        .stats
                        .active_streams
                        .fetch_sub(1, Ordering::Relaxed);
                }
            }
            return;
        }
        let writer_task = tokio::spawn(run_ws_writer(writer, client_rx));

        let host_tx = if let Some(host_tx) = fast_path {
            if let Ok(ready) = serde_json::to_string(&ClientStreamSignal::Ready) {
                let _ = client_tx.send(WsOut::Text(ready)).await;
            }
            host_tx
        } else {
            self.inner
                .stats
                .open_stream_fallbacks
                .fetch_add(1, Ordering::Relaxed);
            let (paired_tx, paired_rx) = oneshot::channel();
            {
                let mut guard = room.lock().await;
                guard.waiting_clients.insert(
                    stream_id.clone(),
                    WaitingClient {
                        purpose,
                        device_id: claims.device_id.clone(),
                        paired_tx,
                        client_tx: client_tx.clone(),
                    },
                );
            }
            let open_msg = ControlToHost::OpenStream {
                stream_id: stream_id.clone(),
                purpose,
                device_id: claims.device_id.clone(),
            };
            if let Ok(json) = serde_json::to_string(&open_msg)
                && host_ctrl_tx.send(WsOut::Text(json)).await.is_err()
            {
                room.lock().await.waiting_clients.remove(&stream_id);
                let _ = client_tx.try_send(WsOut::Close);
                let _ = writer_task.await;
                return;
            }
            match tokio::time::timeout(self.inner.config.wait_host_timeout, paired_rx).await {
                Ok(Ok(host_tx)) => host_tx,
                Ok(Err(_)) | Err(_) => {
                    room.lock().await.waiting_clients.remove(&stream_id);
                    if let Ok(err_json) = serde_json::to_string(&ClientStreamSignal::Error {
                        code: "host_timeout".into(),
                        message: "host did not open relay data stream in time".into(),
                    }) {
                        let _ = client_tx.try_send(WsOut::Text(err_json));
                    }
                    let _ = client_tx.try_send(WsOut::Close);
                    let _ = writer_task.await;
                    return;
                }
            }
        };

        while let Ok(Some(frame)) = read_frame(&mut reader, true).await {
            match frame {
                WsFrame::Binary(bytes) => {
                    if host_tx.send(WsOut::Binary(bytes)).await.is_err() {
                        break;
                    }
                }
                WsFrame::Ping(payload) => {
                    let _ = client_tx.try_send(WsOut::Pong(payload));
                }
                WsFrame::Close => break,
                WsFrame::Text(_) | WsFrame::Pong(_) => {}
            }
        }

        let _ = host_tx.try_send(WsOut::Close);
        let mut guard = room.lock().await;
        guard.waiting_clients.remove(&stream_id);
        if guard.active_streams.remove(&stream_id).is_some() {
            self.inner
                .stats
                .active_streams
                .fetch_sub(1, Ordering::Relaxed);
        }
        drop(guard);
        let _ = client_tx.try_send(WsOut::Close);
        let _ = writer_task.await;
    }

    async fn handle_p2p_signal_upgrade<S>(
        &self,
        mut reader: ReadHalf<S>,
        mut writer: WriteHalf<S>,
        auth_header: &str,
        ws_key: &str,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let now = unix_now();
        let claims = match verify_authorization(
            &self.inner.config.secret,
            auth_header,
            RelayRole::Client,
            now,
        ) {
            Ok(claims) => claims,
            Err(err) => {
                let _ = send_http(&mut writer, 401, "Unauthorized", &err.to_string()).await;
                return;
            }
        };
        let device_id = claims.device_id.unwrap_or_default();
        let room = self.get_room(&claims.host_id).await;
        let session_id = format!(
            "p{}",
            random_nonce_hex().unwrap_or_else(|_| "p2p0000000000000".into())
        );
        let (client_tx, client_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let host_ctrl_tx = {
            let mut guard = room.lock().await;
            if !guard.consume_nonce(
                &claims.nonce,
                claims.exp,
                now,
                self.inner.config.nonce_ttl_grace_secs,
            ) {
                let _ = send_http(&mut writer, 401, "Unauthorized", "nonce replayed").await;
                return;
            }
            if guard.revoked_devices.contains(&device_id) {
                let _ = send_http(&mut writer, 403, "Forbidden", "device revoked").await;
                return;
            }
            if guard.p2p_sessions.len() >= MAX_P2P_SIGNAL_SESSIONS {
                let _ = send_http(&mut writer, 429, "Too Many Requests", "p2p signal limit").await;
                return;
            }
            let Some((_, host_ctrl)) = guard.host_ctrl.clone() else {
                let _ = send_http(&mut writer, 503, "Service Unavailable", "host offline").await;
                return;
            };
            guard
                .p2p_sessions
                .insert(session_id.clone(), (device_id.clone(), client_tx.clone()));
            host_ctrl
        };
        if upgrade_ws(&mut writer, ws_key).await.is_err() {
            room.lock().await.p2p_sessions.remove(&session_id);
            return;
        }
        self.inner.stats.p2p_signals.fetch_add(1, Ordering::Relaxed);
        let writer_task = tokio::spawn(run_ws_writer(writer, client_rx));
        if let Ok(info) = serde_json::to_string(&ClientP2pSignal::ServerInfo {
            p2p_supported: true,
            stun_addr: self.inner.config.stun_public_addr.clone(),
        }) {
            let _ = client_tx.send(WsOut::Text(info)).await;
        }

        while let Ok(Some(frame)) = read_frame(&mut reader, true).await {
            match frame {
                WsFrame::Text(text) => {
                    if let Ok(msg) = serde_json::from_str::<ClientP2pSignal>(&text) {
                        match msg {
                            ClientP2pSignal::Offer {
                                ufrag,
                                pwd,
                                candidates,
                            } => {
                                let forwarded = ControlToHost::P2pOffer(P2pOfferPayload {
                                    session_id: session_id.clone(),
                                    device_id: device_id.clone(),
                                    ufrag,
                                    pwd,
                                    candidates,
                                });
                                if let Ok(json) = serde_json::to_string(&forwarded)
                                    && host_ctrl_tx.send(WsOut::Text(json)).await.is_err()
                                {
                                    break;
                                }
                            }
                            ClientP2pSignal::Candidate { candidate } => {
                                let forwarded = ControlToHost::P2pCandidate(P2pCandidatePayload {
                                    session_id: session_id.clone(),
                                    candidate,
                                });
                                if let Ok(json) = serde_json::to_string(&forwarded)
                                    && host_ctrl_tx.send(WsOut::Text(json)).await.is_err()
                                {
                                    break;
                                }
                            }
                            ClientP2pSignal::ServerInfo { .. }
                            | ClientP2pSignal::Answer { .. }
                            | ClientP2pSignal::Error { .. } => {}
                        }
                    }
                }
                WsFrame::Ping(payload) => {
                    let _ = client_tx.try_send(WsOut::Pong(payload));
                }
                WsFrame::Close => break,
                WsFrame::Binary(_) | WsFrame::Pong(_) => {}
            }
        }

        room.lock().await.p2p_sessions.remove(&session_id);
        let _ = client_tx.try_send(WsOut::Close);
        let _ = writer_task.await;
    }
}

async fn prune_rooms(inner: &ServerInner, now_unix: u64) {
    let entries: Vec<(String, Arc<Mutex<RoomState>>)> = {
        let map = inner.rooms.lock().await;
        map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    let mut idle_keys = Vec::new();
    for (host_id, room) in entries {
        let mut guard = room.lock().await;
        guard.used_nonces.retain(|_, exp| *exp > now_unix);
        if guard.is_idle() {
            idle_keys.push(host_id);
        }
    }
    if !idle_keys.is_empty() {
        let mut map = inner.rooms.lock().await;
        for host_id in idle_keys {
            let should_remove = map
                .get(&host_id)
                .and_then(|room| room.try_lock().ok().map(|guard| guard.is_idle()))
                .unwrap_or(false);
            if should_remove {
                map.remove(&host_id);
            }
        }
    }
}

async fn run_ws_writer<S>(mut writer: WriteHalf<S>, mut rx: mpsc::Receiver<WsOut>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    while let Some(ev) = rx.recv().await {
        match ev {
            WsOut::Text(text) => {
                if write_frame(&mut writer, 0x1, text.as_bytes(), false)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            WsOut::Binary(bytes) => {
                if write_frame(&mut writer, 0x2, &bytes, false).await.is_err() {
                    break;
                }
            }
            WsOut::Pong(payload) => {
                if write_frame(&mut writer, 0xA, &payload, false)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            WsOut::Close => {
                let _ = write_frame(&mut writer, 0x8, &[], false).await;
                break;
            }
        }
    }
    let _ = writer.shutdown().await;
}

async fn read_http_body<S>(
    reader: &mut ReadHalf<S>,
    content_length: usize,
    timeout: Duration,
) -> Result<Vec<u8>, (u16, &'static str)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if content_length > MAX_PUSH_BODY_BYTES {
        return Err((413, "payload too large"));
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        tokio::time::timeout(timeout, reader.read_exact(&mut body))
            .await
            .map_err(|_| (408, "request body timeout"))?
            .map_err(|_| (400, "incomplete request body"))?;
    }
    Ok(body)
}

fn http_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        410 => "Gone",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

async fn send_http_json<S>(
    writer: &mut WriteHalf<S>,
    code: u16,
    body: &str,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let reason = http_reason(code);
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    writer.write_all(resp.as_bytes()).await?;
    writer.flush().await
}

async fn send_http_head<S>(
    writer: &mut WriteHalf<S>,
    code: u16,
    reason: &str,
    content_length: usize,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {content_length}\r\nConnection: close\r\n\r\n"
    );
    writer.write_all(resp.as_bytes()).await?;
    writer.flush().await
}

async fn send_http<S>(
    writer: &mut WriteHalf<S>,
    code: u16,
    reason: &str,
    body: &str,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    writer.write_all(resp.as_bytes()).await?;
    writer.flush().await
}

async fn upgrade_ws<S>(writer: &mut WriteHalf<S>, client_key: &str) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let accept = compute_ws_accept(client_key);
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         \r\n"
    );
    writer.write_all(resp.as_bytes()).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use std::{io, net::Ipv4Addr, time::Duration};

    use morino_transport::remote_tls::{
        AcceptedRemote, ClientKeyPair, PairedClient, RelayDialPurpose, RemoteServerIdentity,
        connect_pairing_with_relay,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::watch,
    };

    use super::{RelayServer, RelayServerConfig};
    use crate::{
        auth::sign_host_control_header,
        model::{
            RelayHostConfig, RelayStatus, build_pairing_dialer, build_relay_dialer,
            start_relay_host, to_transport_connector,
        },
        protocol::PATH_HOST_CONTROL,
        ws::{build_ws_url, connect_ws},
    };

    struct TestRelayHandle {
        url: String,
        server: RelayServer,
        stop_tx: watch::Sender<bool>,
    }

    impl Drop for TestRelayHandle {
        fn drop(&mut self) {
            self.stop_tx.send_replace(true);
        }
    }

    async fn spawn_test_relay(secret: &str, standby_target: u8) -> TestRelayHandle {
        let mut cfg = RelayServerConfig::new(secret.as_bytes().to_vec());
        cfg.standby_target = standby_target;
        let server = RelayServer::new(cfg).expect("relay server");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        let (stop_tx, mut stop_rx) = watch::channel(false);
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
        TestRelayHandle {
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

    async fn wait_standby_ready(handle: &TestRelayHandle, host_id: &str, expected: usize) {
        let normalized = crate::auth::normalize_host_id(host_id).expect("host_id");
        for _ in 0..100 {
            let ready = {
                let rooms = handle.server.inner.rooms.lock().await;
                if let Some(room) = rooms.get(&normalized) {
                    room.lock().await.standby_queue.len()
                } else {
                    0
                }
            };
            if ready >= expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("standby pool did not reach {expected}");
    }

    #[tokio::test]
    async fn standby_fast_path_pairs_e2ee_and_replenishes_without_open_stream() {
        let secret = "native-relay-secret-standby-test";
        let relay = spawn_test_relay(secret, 2).await;
        let dir = tempfile::tempdir().unwrap();
        let server_id = RemoteServerIdentity::load_or_generate(dir.path()).unwrap();
        let host_id = server_id.pin_hex();

        let (host, mut incoming) = start_relay_host(
            RelayHostConfig::MorinoRelay {
                url: relay.url.clone(),
                public_url: None,
                secret: secret.to_owned(),
            },
            host_id.clone(),
            Vec::new(),
        )
        .unwrap();
        wait_connected(host.as_ref()).await;
        wait_standby_ready(&relay, &host_id, 2).await;

        // 1. Pairing stream served via standby hit.
        let pair_endpoint = host.mint_pairing_endpoint("sess-native-1", 180).unwrap();
        let pair_connector =
            to_transport_connector(build_pairing_dialer(&pair_endpoint, Some(&host_id)).unwrap());
        let acceptor = server_id.acceptor();
        let accept_pair = tokio::spawn(async move {
            let raw = incoming.accept().await.expect("pair stream");
            let AcceptedRemote::Pairing { mut stream } = acceptor.accept_stream(raw).await.unwrap()
            else {
                panic!("expected Pairing ALPN");
            };
            let mut buf = [0u8; 5];
            stream.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"hello");
            stream.write_all(b"world").await.unwrap();
            stream.flush().await.unwrap();
            incoming
        });
        let mut client_pair =
            connect_pairing_with_relay(&[], 0, server_id.pin_bytes(), Some(pair_connector))
                .await
                .unwrap();
        client_pair.write_all(b"hello").await.unwrap();
        client_pair.flush().await.unwrap();
        let mut reply = [0u8; 5];
        client_pair.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"world");
        let mut incoming = accept_pair.await.unwrap();

        // 2. Business stream served via replenished standby hit.
        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let (client_cert, expected_fp) = server_id.issue_client_cert(&csr, "dev-fast").unwrap();
        let grant = host.mint_client_grant("dev-fast").unwrap();
        let biz_connector = to_transport_connector(build_relay_dialer(&grant).unwrap());
        let paired_client = PairedClient::new(
            Vec::new(),
            0,
            server_id.pin_bytes(),
            client_cert,
            client_key.key_der(),
        )
        .unwrap()
        .with_relay(biz_connector);

        let acceptor = server_id.acceptor();
        let accept_biz = tokio::spawn(async move {
            let raw = incoming.accept().await.expect("biz stream");
            let AcceptedRemote::Business {
                stream: _stream,
                client_fingerprint,
            } = acceptor.accept_stream(raw).await.unwrap()
            else {
                panic!("expected Business ALPN");
            };
            client_fingerprint
        });
        let lane = paired_client.connect(Duration::from_secs(2)).await.unwrap();
        let actual_fp = accept_biz.await.unwrap();
        assert_eq!(actual_fp, expected_fp);
        drop(lane);

        let stats = relay.server.stats();
        assert_eq!(stats.standby_hits, 2);
        assert_eq!(stats.open_stream_fallbacks, 0);
        wait_standby_ready(&relay, &host_id, 2).await;
    }

    #[tokio::test]
    async fn burst_beyond_standby_pool_falls_back_to_open_stream() {
        let secret = "native-relay-secret-fallback-test";
        let relay = spawn_test_relay(secret, 0).await;
        let dir = tempfile::tempdir().unwrap();
        let server_id = RemoteServerIdentity::load_or_generate(dir.path()).unwrap();
        let host_id = server_id.pin_hex();

        let (host, mut incoming) = start_relay_host(
            RelayHostConfig::MorinoRelay {
                url: relay.url.clone(),
                public_url: None,
                secret: secret.to_owned(),
            },
            host_id.clone(),
            Vec::new(),
        )
        .unwrap();
        wait_connected(host.as_ref()).await;

        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let (client_cert, _) = server_id.issue_client_cert(&csr, "dev-burst").unwrap();
        let grant = host.mint_client_grant("dev-burst").unwrap();
        let biz_connector = to_transport_connector(build_relay_dialer(&grant).unwrap());
        let paired_client = PairedClient::new(
            Vec::new(),
            0,
            server_id.pin_bytes(),
            client_cert,
            client_key.key_der(),
        )
        .unwrap()
        .with_relay(biz_connector);

        let acceptor = server_id.acceptor();
        let accept_task = tokio::spawn(async move {
            let mut count = 0;
            for _ in 0..3 {
                let raw = incoming.accept().await.expect("incoming stream");
                let acc = acceptor.clone();
                if let Ok(AcceptedRemote::Business { .. }) = acc.accept_stream(raw).await {
                    count += 1;
                }
            }
            count
        });
        let c1 = paired_client.connect(Duration::from_secs(3));
        let c2 = paired_client.connect(Duration::from_secs(3));
        let c3 = paired_client.connect(Duration::from_secs(3));
        let (r1, r2, r3) = tokio::join!(c1, c2, c3);
        r1.unwrap();
        r2.unwrap();
        r3.unwrap();
        assert_eq!(accept_task.await.unwrap(), 3);

        let stats = relay.server.stats();
        assert_eq!(stats.standby_hits, 0);
        assert_eq!(stats.open_stream_fallbacks, 3);
    }

    #[tokio::test]
    async fn revocation_closes_active_standby_stream_and_blocks_reconnect() {
        let secret = "native-relay-secret-revoke-test";
        let relay = spawn_test_relay(secret, 2).await;
        let dir = tempfile::tempdir().unwrap();
        let server_id = RemoteServerIdentity::load_or_generate(dir.path()).unwrap();
        let host_id = server_id.pin_hex();

        let (host, mut incoming) = start_relay_host(
            RelayHostConfig::MorinoRelay {
                url: relay.url.clone(),
                public_url: None,
                secret: secret.to_owned(),
            },
            host_id.clone(),
            Vec::new(),
        )
        .unwrap();
        wait_connected(host.as_ref()).await;
        wait_standby_ready(&relay, &host_id, 2).await;

        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let (client_cert, _) = server_id.issue_client_cert(&csr, "dev-rev").unwrap();
        let grant = host.mint_client_grant("dev-rev").unwrap();
        let biz_connector = to_transport_connector(build_relay_dialer(&grant).unwrap());
        let raw_client = biz_connector
            .dial(RelayDialPurpose::Business)
            .await
            .unwrap();
        let mut raw_host = incoming.accept().await.expect("host stream");
        let mut raw_client = raw_client;

        // Verify live transfer before revocation.
        raw_client.write_all(b"ok").await.unwrap();
        raw_client.flush().await.unwrap();
        let mut buf = [0u8; 2];
        raw_host.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ok");
        assert_eq!(relay.server.stats().standby_hits, 1);

        host.revoke_device("dev-rev");
        let mut eof_buf = [0u8; 16];
        let n = tokio::time::timeout(Duration::from_secs(2), raw_client.read(&mut eof_buf))
            .await
            .expect("revoked stream should close promptly")
            .unwrap_or(0);
        assert_eq!(n, 0, "expected EOF after revocation");

        let err = biz_connector
            .dial(RelayDialPurpose::Business)
            .await
            .err()
            .expect("revoked device must be rejected");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        let _ = (client_key, client_cert);
    }

    #[tokio::test]
    async fn health_replay_and_upgrade_guards() {
        let secret = "native-relay-secret-guards-test";
        let relay = spawn_test_relay(secret, 0).await;
        let addr = relay.url.strip_prefix("http://").unwrap();

        // 1. /health returns 200 with Content-Length: 2 and body "ok".
        let mut tcp = TcpStream::connect(addr).await.unwrap();
        tcp.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        tcp.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"), "got: {resp}");
        assert!(resp.contains("Content-Length: 2\r\n"), "got: {resp}");
        assert!(resp.ends_with("\r\n\r\nok"), "got: {resp}");

        // 2. Missing Upgrade header returns 426.
        let mut tcp = TcpStream::connect(addr).await.unwrap();
        tcp.write_all(b"GET /v1/connect HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        tcp.read_to_string(&mut resp).await.unwrap();
        assert!(
            resp.starts_with("HTTP/1.1 426 Upgrade Required\r\n"),
            "got: {resp}"
        );

        // 3. Replayed host nonce returns 401.
        let host_id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let header = sign_host_control_header(secret.as_bytes(), host_id).unwrap();
        let url = build_ws_url(&relay.url, PATH_HOST_CONTROL).unwrap();
        let ws = connect_ws(&url, &header).await.expect("first connect ok");
        let replay_err = connect_ws(&url, &header)
            .await
            .err()
            .expect("replayed nonce must fail");
        assert_eq!(replay_err.kind(), io::ErrorKind::PermissionDenied);
        drop(ws);
    }

    #[tokio::test]
    async fn push_gateway_http_lifecycle_and_disabled_503() {
        use std::sync::{Arc, Mutex};

        use crate::push::{
            PUSH_SCHEMA_VERSION, PushGateway, PushGatewayConfig, PushRegisterRequest,
            PushRegisterResponse, PushSendPayload, PushUpstream, PushUpstreamOutcome,
            RegisteredPushTarget, RelayPushPlatform,
        };

        async fn http_call(
            addr: &str,
            method: &str,
            path: &str,
            auth: Option<&str>,
            body: &str,
        ) -> (u16, String) {
            let mut tcp = TcpStream::connect(addr).await.unwrap();
            let auth_line = auth
                .map(|v| format!("Authorization: {v}\r\n"))
                .unwrap_or_default();
            let req = format!(
                "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{auth_line}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            tcp.write_all(req.as_bytes()).await.unwrap();
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match tcp.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(n) => raw.extend_from_slice(&chunk[..n]),
                    Err(err) if err.kind() == io::ErrorKind::ConnectionReset && !raw.is_empty() => {
                        break;
                    }
                    Err(err) => panic!("http_call read failed: {err}"),
                }
            }
            let resp = String::from_utf8(raw).unwrap();
            let (head, resp_body) = resp.split_once("\r\n\r\n").unwrap();
            let code: u16 = head
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
                .parse()
                .unwrap();
            (code, resp_body.to_owned())
        }

        // Disabled gateway returns 503.
        let disabled = spawn_test_relay("secret-push-off", 0).await;
        let disabled_addr = disabled.url.strip_prefix("http://").unwrap();
        let (code, _) = http_call(disabled_addr, "POST", "/v1/push/send", None, "{}").await;
        assert_eq!(code, 503);

        // Enabled gateway with controllable upstream.
        struct TestUpstream(Mutex<PushUpstreamOutcome>);
        impl PushUpstream for TestUpstream {
            fn send(
                &self,
                _target: &RegisteredPushTarget,
                _payload: &PushSendPayload,
            ) -> PushUpstreamOutcome {
                self.0.lock().unwrap().clone()
            }
        }
        let upstream = Arc::new(TestUpstream(Mutex::new(PushUpstreamOutcome::Delivered)));
        let gateway = Arc::new(PushGateway::new(PushGatewayConfig::default(), upstream.clone()).unwrap());
        let mut cfg = RelayServerConfig::new(b"secret-push-on".to_vec());
        cfg.standby_target = 0;
        cfg.push_gateway = Some(gateway);
        let server = RelayServer::new(cfg).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (stop_tx, mut stop_rx) = watch::channel(false);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = async { let _ = stop_rx.wait_for(|v| *v).await; } => break,
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => {
                            let srv = server.clone();
                            tokio::spawn(async move { srv.serve_stream(stream).await });
                        }
                        Err(_) => break,
                    }
                }
            }
        });

        let reg_body = serde_json::to_string(&PushRegisterRequest {
            schema: PUSH_SCHEMA_VERSION,
            platform: RelayPushPlatform::Apns,
            device_token: "apns-tcp-1".into(),
            environment: crate::push::ApnsEnvironment::Sandbox,
            rotate_send_token: false,
        })
        .unwrap();
        let send_body = serde_json::to_string(&PushSendPayload {
            schema: PUSH_SCHEMA_VERSION,
            backend_id: "b-tcp".into(),
            notification_id: "n-tcp".into(),
            revision: 1,
            template: "session_permission_needed".into(),
            disposition: "task".into(),
            severity: "warning".into(),
            collapse_id: "morino:b-tcp:n-tcp".into(),
            created_at_ms: 1,
        })
        .unwrap();

        let (code, body) = http_call(&addr, "POST", "/v1/push/register", None, &reg_body).await;
        assert_eq!(code, 200, "{body}");
        let reg1: PushRegisterResponse = serde_json::from_str(&body).unwrap();
        let send1 = format!("Bearer {}", reg1.send_token.unwrap());
        let (code, body) = http_call(&addr, "POST", "/v1/push/send", Some(&send1), &send_body).await;
        assert_eq!(code, 200, "{body}");

        // Upstream InvalidToken triggers 410 and prunes entry.
        *upstream.0.lock().unwrap() = PushUpstreamOutcome::InvalidToken;
        let (code, _) = http_call(&addr, "POST", "/v1/push/send", Some(&send1), &send_body).await;
        assert_eq!(code, 410);

        // Re-register -> DELETE -> subsequent send returns 410.
        *upstream.0.lock().unwrap() = PushUpstreamOutcome::Delivered;
        let (code, body) = http_call(&addr, "POST", "/v1/push/register", None, &reg_body).await;
        assert_eq!(code, 200, "{body}");
        let reg2: PushRegisterResponse = serde_json::from_str(&body).unwrap();
        let manage2 = format!("Bearer {}", reg2.manage_token.unwrap());
        let send2 = format!("Bearer {}", reg2.send_token.unwrap());
        let (code, _) = http_call(&addr, "DELETE", "/v1/push/register", Some(&manage2), "").await;
        assert_eq!(code, 200);
        let (code, _) = http_call(&addr, "POST", "/v1/push/send", Some(&send2), &send_body).await;
        assert_eq!(code, 410);

        // Oversized Content-Length rejected cleanly with 413.
        let mut tcp = TcpStream::connect(&addr).await.unwrap();
        tcp.write_all(b"POST /v1/push/send HTTP/1.1\r\nHost: localhost\r\nContent-Length: 99999\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        tcp.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 413 "), "got: {resp}");

        stop_tx.send_replace(true);
    }
}
