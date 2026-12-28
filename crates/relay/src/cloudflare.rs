//! Cloudflare Worker Durable Object relay driver (host control loop & client dialer).
use std::{
    collections::BTreeSet,
    future::Future,
    io,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use morino_transport::remote_tls::{BoxedAsyncStream, RelayDialPurpose};
use tokio::{
    io::{AsyncReadExt, ReadHalf},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch},
};

use crate::{
    auth::{
        decode_device_key_b64, derive_device_key, encode_device_key_b64, normalize_host_id,
        sign_client_connect_header, sign_host_control_header, sign_host_standby_header,
        sign_host_stream_header, sign_pair_token,
    },
    model::{
        P2pHostEvent, P2pHostSignaling, RelayClientGrant, RelayDialer, RelayEndpoint,
        RelayHostControl, RelayHostStartOptions, RelayIncoming, RelayProviderKind, RelayStatus,
    },
    protocol::{
        ClientStreamSignal, ControlFromHost, ControlToHost, HostStandbySignal, MAX_STANDBY_POOL,
        PATH_CLIENT_CONNECT, PATH_HOST_CONTROL, PATH_HOST_STANDBY, PATH_HOST_STREAM_PREFIX,
        PING_TEXT, PONG_TEXT,
    },
    ws::{
        MAX_WRITE_CHUNK_BYTES, WsConnection, WsFrame, WsReadHalf, WsWriteHalf, build_ws_url,
        connect_ws, read_frame, write_frame,
    },
};

const MAX_CONCURRENT_DATA_STREAMS: usize = 64;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const READY_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const INITIAL_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Host-side Morino Relay control handle (native server or Cloudflare Worker).
pub struct CloudflareRelayHost {
    public_url: String,
    secret: Vec<u8>,
    host_id: String,
    allow_p2p: bool,
    status: Arc<Mutex<RelayStatus>>,
    revoked: Arc<Mutex<BTreeSet<String>>>,
    cmd_tx: mpsc::UnboundedSender<ControlFromHost>,
    p2p_signaling: Mutex<Option<P2pHostSignaling>>,
    stop_tx: watch::Sender<bool>,
}

impl CloudflareRelayHost {
    pub fn start(
        url: String,
        secret: String,
        host_id: String,
        initial_revoked: Vec<String>,
    ) -> io::Result<(Arc<dyn RelayHostControl>, RelayIncoming)> {
        Self::start_with_options(
            url,
            None,
            secret,
            host_id,
            initial_revoked,
            RelayHostStartOptions::default(),
        )
    }

    pub fn start_with_options(
        url: String,
        public_url: Option<String>,
        secret: String,
        host_id: String,
        initial_revoked: Vec<String>,
        options: RelayHostStartOptions,
    ) -> io::Result<(Arc<dyn RelayHostControl>, RelayIncoming)> {
        let trimmed_url = url.trim().trim_end_matches('/').to_owned();
        // Validate URL upfront so bad configs fail closed immediately.
        let _ = build_ws_url(&trimmed_url, PATH_HOST_CONTROL)?;
        let effective_public_url = public_url
            .map(|value| value.trim().trim_end_matches('/').to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| trimmed_url.clone());
        let _ = build_ws_url(&effective_public_url, PATH_CLIENT_CONNECT)?;
        if secret.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "relay secret must not be empty",
            ));
        }
        let normalized_host_id = normalize_host_id(&host_id)?;
        let secret_bytes = secret.into_bytes();

        let status = Arc::new(Mutex::new(RelayStatus::Connecting));
        let revoked_set: BTreeSet<String> = initial_revoked
            .into_iter()
            .filter(|id| !id.trim().is_empty())
            .collect();
        let revoked = Arc::new(Mutex::new(revoked_set));
        let (incoming_tx, incoming_rx) = mpsc::channel(MAX_CONCURRENT_DATA_STREAMS);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (p2p_tx, p2p_rx) = mpsc::channel(64);
        let (stop_tx, stop_rx) = watch::channel(false);

        let p2p_signaling = if options.allow_p2p {
            Some(P2pHostSignaling {
                relay_url: trimmed_url.clone(),
                events: p2p_rx,
                outbound: cmd_tx.clone(),
            })
        } else {
            drop(p2p_rx);
            None
        };

        let host = Arc::new(Self {
            public_url: effective_public_url,
            secret: secret_bytes.clone(),
            host_id: normalized_host_id.clone(),
            allow_p2p: options.allow_p2p,
            status: status.clone(),
            revoked: revoked.clone(),
            cmd_tx,
            p2p_signaling: Mutex::new(p2p_signaling),
            stop_tx,
        });

        let task_ctx = ControlLoopContext {
            url: trimmed_url,
            secret: secret_bytes,
            host_id: normalized_host_id,
            standby_cap: options.standby_cap.min(MAX_STANDBY_POOL as u8),
            allow_p2p: options.allow_p2p,
            status,
            revoked,
            incoming_tx,
            p2p_tx,
            stream_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_DATA_STREAMS)),
        };
        tokio::spawn(run_control_loop(task_ctx, cmd_rx, stop_rx));

        Ok((host, RelayIncoming::new(incoming_rx)))
    }
}

impl Drop for CloudflareRelayHost {
    fn drop(&mut self) {
        self.stop_tx.send_replace(true);
    }
}

impl RelayHostControl for CloudflareRelayHost {
    fn kind(&self) -> RelayProviderKind {
        RelayProviderKind::MorinoRelay
    }

    fn status(&self) -> RelayStatus {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(RelayStatus::Disabled)
    }

    fn mint_pairing_endpoint(&self, session_id: &str, ttl_secs: u64) -> io::Result<RelayEndpoint> {
        let pair_token = sign_pair_token(&self.secret, &self.host_id, session_id, ttl_secs)?;
        Ok(RelayEndpoint::MorinoRelay {
            url: self.public_url.clone(),
            host_id: None,
            pair_token,
        })
    }

    fn mint_client_grant(&self, device_id: &str) -> io::Result<RelayClientGrant> {
        let device_key = derive_device_key(&self.secret, &self.host_id, device_id);
        Ok(RelayClientGrant::MorinoRelay {
            url: self.public_url.clone(),
            host_id: self.host_id.clone(),
            device_id: device_id.to_owned(),
            device_relay_key_b64: encode_device_key_b64(&device_key),
            allow_p2p: self.allow_p2p,
        })
    }

    fn revoke_device(&self, device_id: &str) {
        let trimmed = device_id.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut set) = self.revoked.lock() {
            set.insert(trimmed.to_owned());
        }
        let _ = self.cmd_tx.send(ControlFromHost::RevokeDevice {
            device_id: trimmed.to_owned(),
        });
    }

    fn take_p2p_signaling(&self) -> Option<P2pHostSignaling> {
        self.p2p_signaling.lock().ok()?.take()
    }
}

struct ControlLoopContext {
    url: String,
    secret: Vec<u8>,
    host_id: String,
    standby_cap: u8,
    allow_p2p: bool,
    status: Arc<Mutex<RelayStatus>>,
    revoked: Arc<Mutex<BTreeSet<String>>>,
    incoming_tx: mpsc::Sender<BoxedAsyncStream>,
    p2p_tx: mpsc::Sender<P2pHostEvent>,
    stream_slots: Arc<Semaphore>,
}

impl ControlLoopContext {
    fn set_status(&self, next: RelayStatus) {
        if let Ok(mut slot) = self.status.lock() {
            *slot = next;
        }
    }

    fn revoked_snapshot(&self) -> Vec<String> {
        self.revoked
            .lock()
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }
}

async fn run_control_loop(
    ctx: ControlLoopContext,
    mut cmd_rx: mpsc::UnboundedReceiver<ControlFromHost>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let mut attempt: u32 = 0;
    let mut backoff = INITIAL_BACKOFF;
    loop {
        if *stop_rx.borrow() {
            return;
        }
        let ctrl_url = match build_ws_url(&ctx.url, PATH_HOST_CONTROL) {
            Ok(u) => u,
            Err(error) => {
                ctx.set_status(RelayStatus::Error {
                    message: error.to_string(),
                });
                return;
            }
        };
        let auth_header = match sign_host_control_header(&ctx.secret, &ctx.host_id) {
            Ok(h) => h,
            Err(error) => {
                ctx.set_status(RelayStatus::Error {
                    message: error.to_string(),
                });
                return;
            }
        };
        let connect_res = tokio::select! {
            biased;
            () = async { let _ = stop_rx.wait_for(|v| *v).await; } => return,
            res = tokio::time::timeout(Duration::from_secs(12), connect_ws(&ctrl_url, &auth_header)) => res,
        };
        let mut ws = match connect_res {
            Ok(Ok(ws)) => ws,
            Ok(Err(err)) => {
                attempt = attempt.saturating_add(1);
                ctx.set_status(RelayStatus::Reconnecting {
                    attempt,
                    last_error: Some(err.to_string()),
                });
                if sleep_or_stop(backoff, &mut stop_rx).await {
                    return;
                }
                backoff = (backoff * 2).min(MAX_BACKOFF);
                continue;
            }
            Err(_) => {
                attempt = attempt.saturating_add(1);
                ctx.set_status(RelayStatus::Reconnecting {
                    attempt,
                    last_error: Some("relay control connection timed out".into()),
                });
                if sleep_or_stop(backoff, &mut stop_rx).await {
                    return;
                }
                backoff = (backoff * 2).min(MAX_BACKOFF);
                continue;
            }
        };

        // Always sync the authoritative revocation list on every control connect/reconnect.
        let sync_msg = ControlFromHost::SyncRevocations {
            device_ids: ctx.revoked_snapshot(),
        };
        if let Ok(json) = serde_json::to_string(&sync_msg)
            && ws.send_text(&json).await.is_err()
        {
            attempt = attempt.saturating_add(1);
            if sleep_or_stop(backoff, &mut stop_rx).await {
                return;
            }
            backoff = (backoff * 2).min(MAX_BACKOFF);
            continue;
        }
        attempt = 0;
        backoff = INITIAL_BACKOFF;
        ctx.set_status(RelayStatus::Connected {
            endpoint_summary: ctx.url.clone(),
        });

        let (mut ws_read, mut ws_write) = ws.into_parts();
        let (frame_tx, mut frame_rx) = mpsc::channel::<io::Result<Option<WsFrame>>>(32);
        let reader_task = tokio::spawn(async move {
            loop {
                let next = read_frame(&mut ws_read, false).await;
                let done = !matches!(next, Ok(Some(_)));
                if frame_tx.send(next).await.is_err() || done {
                    break;
                }
            }
        });

        let (conn_stop_tx, _) = watch::channel(false);
        let standby_active = Arc::new(AtomicUsize::new(0));
        let (standby_replenish_tx, mut standby_replenish_rx) = mpsc::unbounded_channel::<()>();
        let mut standby_target: usize = 0;

        let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let _ = heartbeat.tick().await;

        let disconnect_reason = loop {
            tokio::select! {
                biased;
                () = async { let _ = stop_rx.wait_for(|v| *v).await; } => {
                    conn_stop_tx.send_replace(true);
                    reader_task.abort();
                    let _ = write_frame(&mut ws_write, 0x8, &[], true).await;
                    return;
                }
                cmd = cmd_rx.recv() => {
                    if let Some(cmd) = cmd {
                        if let Ok(json) = serde_json::to_string(&cmd)
                            && let Err(e) = write_frame(&mut ws_write, 0x1, json.as_bytes(), true).await
                        {
                            break Some(e.to_string());
                        }
                    } else {
                        conn_stop_tx.send_replace(true);
                        reader_task.abort();
                        let _ = write_frame(&mut ws_write, 0x8, &[], true).await;
                        return;
                    }
                }
                Some(()) = standby_replenish_rx.recv() => {
                    ensure_standby_pool(
                        &ctx,
                        standby_target,
                        &standby_active,
                        &standby_replenish_tx,
                        &conn_stop_tx,
                    );
                }
                _ = heartbeat.tick() => {
                    // Uses DO auto-response ("ping" -> "pong") without waking the Durable Object.
                    if let Err(e) = write_frame(&mut ws_write, 0x1, PING_TEXT.as_bytes(), true).await {
                        break Some(e.to_string());
                    }
                }
                frame = frame_rx.recv() => match frame {
                    Some(Ok(Some(WsFrame::Text(text)))) => {
                        if text == PONG_TEXT {
                            continue;
                        }
                        if let Ok(msg) = serde_json::from_str::<ControlToHost>(&text) {
                            match msg {
                                ControlToHost::Ready {
                                    standby_target: advertised,
                                    p2p_supported,
                                    stun_addr,
                                    ..
                                } => {
                                    if ctx.allow_p2p {
                                        let _ = ctx.p2p_tx.try_send(P2pHostEvent::ServerReady {
                                            p2p_supported,
                                            stun_addr,
                                        });
                                    }
                                    standby_target = (advertised as usize)
                                        .min(ctx.standby_cap as usize)
                                        .min(MAX_STANDBY_POOL as usize);
                                    ensure_standby_pool(
                                        &ctx,
                                        standby_target,
                                        &standby_active,
                                        &standby_replenish_tx,
                                        &conn_stop_tx,
                                    );
                                }
                                ControlToHost::OpenStream { stream_id, .. } => {
                                    spawn_data_stream(&ctx, stream_id);
                                }
                                ControlToHost::P2pOffer(offer) => {
                                    let _ = ctx.p2p_tx.try_send(P2pHostEvent::Offer(offer));
                                }
                                ControlToHost::P2pCandidate(candidate) => {
                                    let _ = ctx.p2p_tx.try_send(P2pHostEvent::Candidate(candidate));
                                }
                                ControlToHost::Error { message, .. } => {
                                    ctx.set_status(RelayStatus::Error { message });
                                }
                            }
                        }
                    }
                    Some(Ok(Some(WsFrame::Ping(payload)))) => {
                        if let Err(e) = write_frame(&mut ws_write, 0xA, &payload, true).await {
                            break Some(e.to_string());
                        }
                    }
                    Some(Ok(Some(WsFrame::Pong(_)))) | Some(Ok(Some(WsFrame::Binary(_)))) => {}
                    Some(Ok(Some(WsFrame::Close))) | Some(Ok(None)) | None => {
                        break Some("relay control closed".into());
                    }
                    Some(Err(e)) => break Some(e.to_string()),
                }
            }
        };

        conn_stop_tx.send_replace(true);
        reader_task.abort();
        attempt = attempt.saturating_add(1);
        ctx.set_status(RelayStatus::Reconnecting {
            attempt,
            last_error: disconnect_reason,
        });
        if sleep_or_stop(backoff, &mut stop_rx).await {
            return;
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

async fn sleep_or_stop(duration: Duration, stop_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        biased;
        _ = stop_rx.wait_for(|v| *v) => true,
        () = tokio::time::sleep(duration) => false,
    }
}

struct StandbySlotGuard {
    active: Arc<AtomicUsize>,
    released: bool,
}

impl StandbySlotGuard {
    fn release(&mut self, replenish_tx: &mpsc::UnboundedSender<()>) {
        if !self.released {
            self.released = true;
            self.active.fetch_sub(1, Ordering::AcqRel);
            let _ = replenish_tx.send(());
        }
    }
}

impl Drop for StandbySlotGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            self.active.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

enum StandbyWriterCmd {
    Pong(Vec<u8>),
    StartPipe(ReadHalf<tokio::io::DuplexStream>),
    Close,
}

fn ensure_standby_pool(
    ctx: &ControlLoopContext,
    target: usize,
    active: &Arc<AtomicUsize>,
    replenish_tx: &mpsc::UnboundedSender<()>,
    conn_stop_tx: &watch::Sender<bool>,
) {
    if target == 0 || *conn_stop_tx.borrow() {
        return;
    }
    while active.load(Ordering::Acquire) < target {
        let Ok(permit) = ctx.stream_slots.clone().try_acquire_owned() else {
            return;
        };
        active.fetch_add(1, Ordering::AcqRel);
        let guard = StandbySlotGuard {
            active: active.clone(),
            released: false,
        };
        tokio::spawn(run_standby_stream(
            ctx.url.clone(),
            ctx.secret.clone(),
            ctx.host_id.clone(),
            ctx.incoming_tx.clone(),
            permit,
            guard,
            replenish_tx.clone(),
            conn_stop_tx.subscribe(),
        ));
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_standby_stream(
    url: String,
    secret: Vec<u8>,
    host_id: String,
    incoming_tx: mpsc::Sender<BoxedAsyncStream>,
    _permit: OwnedSemaphorePermit,
    mut guard: StandbySlotGuard,
    replenish_tx: mpsc::UnboundedSender<()>,
    mut conn_stop_rx: watch::Receiver<bool>,
) {
    let Ok(standby_url) = build_ws_url(&url, PATH_HOST_STANDBY) else {
        return;
    };
    let Ok(auth_header) = sign_host_standby_header(&secret, &host_id) else {
        return;
    };
    let connect_res = tokio::select! {
        biased;
        _ = conn_stop_rx.wait_for(|v| *v) => return,
        res = tokio::time::timeout(Duration::from_secs(10), connect_ws(&standby_url, &auth_header)) => res,
    };
    let ws = match connect_res {
        Ok(Ok(ws)) => ws,
        _ => {
            if !sleep_or_stop(Duration::from_secs(1), &mut conn_stop_rx).await {
                guard.release(&replenish_tx);
            }
            return;
        }
    };

    let (mut ws_read, ws_write) = ws.into_parts();
    let (ctrl_tx, ctrl_rx) = mpsc::channel::<StandbyWriterCmd>(16);
    let writer_stop_rx = conn_stop_rx.clone();
    tokio::spawn(run_standby_writer(ws_write, ctrl_rx, writer_stop_rx));

    let assigned = loop {
        match read_frame(&mut ws_read, false).await {
            Ok(Some(WsFrame::Text(text))) if text == PONG_TEXT => continue,
            Ok(Some(WsFrame::Ping(payload))) => {
                let _ = ctrl_tx.try_send(StandbyWriterCmd::Pong(payload));
            }
            Ok(Some(WsFrame::Text(text))) => {
                if let Ok(HostStandbySignal::Assigned { .. }) =
                    serde_json::from_str::<HostStandbySignal>(&text)
                {
                    break true;
                }
            }
            Ok(Some(WsFrame::Pong(_))) | Ok(Some(WsFrame::Binary(_))) => {}
            Ok(Some(WsFrame::Close)) | Ok(None) | Err(_) => break false,
        }
    };

    if !assigned {
        let _ = ctrl_tx.try_send(StandbyWriterCmd::Close);
        if !sleep_or_stop(Duration::from_secs(1), &mut conn_stop_rx).await {
            guard.release(&replenish_tx);
        }
        return;
    }

    // Immediately replenish the standby pool before serving the assigned stream.
    guard.release(&replenish_tx);

    let (app_end, pump_end) = tokio::io::duplex(256 * 1024);
    let (pipe_read, mut pipe_write) = tokio::io::split(pump_end);
    if ctrl_tx
        .send(StandbyWriterCmd::StartPipe(pipe_read))
        .await
        .is_err()
    {
        return;
    }
    if incoming_tx.send(Box::new(app_end)).await.is_err() {
        let _ = ctrl_tx.try_send(StandbyWriterCmd::Close);
        return;
    }

    pump_assigned_reader(ws_read, &mut pipe_write, &ctrl_tx).await;
    use tokio::io::AsyncWriteExt;
    let _ = pipe_write.shutdown().await;
    let _ = ctrl_tx.try_send(StandbyWriterCmd::Close);
}

async fn pump_assigned_reader(
    mut ws_read: WsReadHalf,
    pipe_write: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>,
    ctrl_tx: &mpsc::Sender<StandbyWriterCmd>,
) {
    use tokio::io::AsyncWriteExt;
    while let Ok(Some(frame)) = read_frame(&mut ws_read, false).await {
        match frame {
            WsFrame::Binary(data) => {
                if pipe_write.write_all(&data).await.is_err() {
                    break;
                }
            }
            WsFrame::Ping(payload) => {
                let _ = ctrl_tx.try_send(StandbyWriterCmd::Pong(payload));
            }
            WsFrame::Text(_) | WsFrame::Pong(_) => {}
            WsFrame::Close => break,
        }
    }
}

async fn run_standby_writer(
    mut ws_write: WsWriteHalf,
    mut ctrl_rx: mpsc::Receiver<StandbyWriterCmd>,
    mut conn_stop_rx: watch::Receiver<bool>,
) {
    use tokio::io::AsyncWriteExt;
    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let _ = heartbeat.tick().await;

    let mut pipe_read = loop {
        tokio::select! {
            biased;
            () = async { let _ = conn_stop_rx.wait_for(|v| *v).await; } => {
                let _ = write_frame(&mut ws_write, 0x8, &[], true).await;
                let _ = ws_write.shutdown().await;
                return;
            }
            cmd = ctrl_rx.recv() => match cmd {
                Some(StandbyWriterCmd::Pong(payload)) => {
                    if write_frame(&mut ws_write, 0xA, &payload, true).await.is_err() {
                        return;
                    }
                }
                Some(StandbyWriterCmd::StartPipe(pipe)) => break pipe,
                Some(StandbyWriterCmd::Close) | None => {
                    let _ = write_frame(&mut ws_write, 0x8, &[], true).await;
                    let _ = ws_write.shutdown().await;
                    return;
                }
            },
            _ = heartbeat.tick() => {
                if write_frame(&mut ws_write, 0x1, PING_TEXT.as_bytes(), true).await.is_err() {
                    return;
                }
            }
        }
    };

    // Active phase: control-loop reconnects no longer terminate this stream.
    let mut out_buf = vec![0u8; MAX_WRITE_CHUNK_BYTES];
    loop {
        tokio::select! {
            cmd = ctrl_rx.recv() => match cmd {
                Some(StandbyWriterCmd::Pong(payload)) => {
                    if write_frame(&mut ws_write, 0xA, &payload, true).await.is_err() {
                        break;
                    }
                }
                Some(StandbyWriterCmd::StartPipe(_)) => {}
                Some(StandbyWriterCmd::Close) | None => {
                    let _ = write_frame(&mut ws_write, 0x8, &[], true).await;
                    break;
                }
            },
            read = pipe_read.read(&mut out_buf) => match read {
                Ok(0) | Err(_) => {
                    let _ = write_frame(&mut ws_write, 0x8, &[], true).await;
                    break;
                }
                Ok(n) => {
                    if write_frame(&mut ws_write, 0x2, &out_buf[..n], true).await.is_err() {
                        break;
                    }
                }
            }
        }
    }
    let _ = ws_write.shutdown().await;
}

fn spawn_data_stream(ctx: &ControlLoopContext, stream_id: String) {
    let Ok(permit) = ctx.stream_slots.clone().try_acquire_owned() else {
        return;
    };
    let url = ctx.url.clone();
    let secret = ctx.secret.clone();
    let host_id = ctx.host_id.clone();
    let incoming_tx = ctx.incoming_tx.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let path = format!("{PATH_HOST_STREAM_PREFIX}{stream_id}");
        let Ok(stream_url) = build_ws_url(&url, &path) else {
            return;
        };
        let Ok(auth_header) = sign_host_stream_header(&secret, &host_id, &stream_id) else {
            return;
        };
        let Ok(Ok(ws)) = tokio::time::timeout(
            Duration::from_secs(10),
            connect_ws(&stream_url, &auth_header),
        )
        .await
        else {
            return;
        };
        let byte_stream = WsConnection::into_byte_stream(ws);
        let _ = incoming_tx.send(byte_stream).await;
    });
}

enum ClientAuth {
    Device {
        device_id: String,
        device_key: [u8; 32],
    },
    Pairing {
        pair_token: String,
    },
}

/// Client-side Cloudflare Worker relay dialer for both paired mTLS and WAN pairing.
pub struct CloudflareRelayDialer {
    url: String,
    host_id: String,
    auth: ClientAuth,
}

impl CloudflareRelayDialer {
    pub fn for_client(
        url: String,
        host_id: String,
        device_id: String,
        device_relay_key_b64: &str,
    ) -> io::Result<Self> {
        let trimmed_url = url.trim().trim_end_matches('/').to_owned();
        let _ = build_ws_url(&trimmed_url, PATH_CLIENT_CONNECT)?;
        let normalized_host_id = normalize_host_id(&host_id)?;
        let device_key = decode_device_key_b64(device_relay_key_b64)?;
        Ok(Self {
            url: trimmed_url,
            host_id: normalized_host_id,
            auth: ClientAuth::Device {
                device_id,
                device_key,
            },
        })
    }

    pub fn for_pairing(url: String, host_id: String, pair_token: String) -> io::Result<Self> {
        let trimmed_url = url.trim().trim_end_matches('/').to_owned();
        let _ = build_ws_url(&trimmed_url, PATH_CLIENT_CONNECT)?;
        let normalized_host_id = normalize_host_id(&host_id)?;
        if pair_token.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "pairing relay token must not be empty",
            ));
        }
        Ok(Self {
            url: trimmed_url,
            host_id: normalized_host_id,
            auth: ClientAuth::Pairing {
                pair_token: pair_token.trim().to_owned(),
            },
        })
    }

    fn authorization_header(&self) -> io::Result<String> {
        match &self.auth {
            ClientAuth::Device {
                device_id,
                device_key,
            } => sign_client_connect_header(device_key, &self.host_id, device_id),
            ClientAuth::Pairing { pair_token } => Ok(format!(
                "{} {pair_token}",
                crate::auth::AUTHORIZATION_SCHEME
            )),
        }
    }
}

impl RelayDialer for CloudflareRelayDialer {
    fn kind(&self) -> RelayProviderKind {
        RelayProviderKind::MorinoRelay
    }

    fn dial(
        &self,
        _purpose: RelayDialPurpose,
    ) -> Pin<Box<dyn Future<Output = io::Result<BoxedAsyncStream>> + Send + '_>> {
        Box::pin(async move {
            let connect_url = build_ws_url(&self.url, PATH_CLIENT_CONNECT)?;
            let auth_header = self.authorization_header()?;
            let mut ws = connect_ws(&connect_url, &auth_header).await?;

            // Wait for the Durable Object's `{"type":"ready"}` signal before handing the
            // stream to rustls so ClientHello never races ahead of the host data WebSocket.
            let ready = tokio::time::timeout(READY_WAIT_TIMEOUT, async {
                loop {
                    match ws.recv_frame().await? {
                        Some(WsFrame::Text(text)) => {
                            let signal: ClientStreamSignal =
                                serde_json::from_str(&text).map_err(|_| {
                                    io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        "invalid relay ready signal",
                                    )
                                })?;
                            match signal {
                                ClientStreamSignal::Ready => return Ok(()),
                                ClientStreamSignal::Error { code, message } => {
                                    let kind = if code == "device_revoked" || code == "unauthorized"
                                    {
                                        io::ErrorKind::PermissionDenied
                                    } else {
                                        io::ErrorKind::NotConnected
                                    };
                                    return Err(io::Error::new(kind, message));
                                }
                            }
                        }
                        Some(WsFrame::Ping(payload)) => {
                            ws.send_pong(&payload).await?;
                        }
                        Some(WsFrame::Pong(_)) => {}
                        Some(WsFrame::Binary(_)) => {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "relay sent binary data before ready signal",
                            ));
                        }
                        Some(WsFrame::Close) | None => {
                            return Err(io::Error::new(
                                io::ErrorKind::ConnectionReset,
                                "relay closed before stream became ready",
                            ));
                        }
                    }
                }
            })
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "relay ready signal timed out"))?;
            ready?;
            Ok(ws.into_byte_stream())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{io, time::Duration};

    use morino_transport::remote_tls::{
        AcceptedRemote, ClientKeyPair, PairedClient, RelayDialPurpose, RemoteServerIdentity,
        connect_pairing_with_relay,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use crate::{
        RelayClientGrant, RelayProviderKind,
        auth::{
            AUTHORIZATION_SCHEME, AuthError, PROTOCOL_VERSION, RelayClaims, RelayRole,
            derive_device_key, derive_host_key, derive_pair_key, sign_authorization,
            sign_client_connect_header, sign_host_control_header, sign_host_stream_header,
            sign_pair_token, unix_now, verify_authorization,
        },
        mock_server::MockCloudflareRelay,
        model::{
            RelayHostConfig, RelayStatus, build_pairing_dialer, build_relay_dialer,
            start_relay_host, to_transport_connector,
        },
    };

    const SECRET: &[u8] = b"super-secret-relay-key-32-bytes!";
    const HOST_ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn auth_role_separation_expiry_and_tamper_checks() {
        let now = unix_now();
        let ctrl = sign_host_control_header(SECRET, HOST_ID).unwrap();
        let verified = verify_authorization(SECRET, &ctrl, RelayRole::Host, now).unwrap();
        assert_eq!(verified.role, RelayRole::Host);
        assert_eq!(verified.host_id, HOST_ID);
        assert_eq!(
            verify_authorization(SECRET, &ctrl, RelayRole::Client, now).unwrap_err(),
            AuthError::RoleMismatch
        );

        let stream = sign_host_stream_header(SECRET, HOST_ID, "stream_abc1").unwrap();
        assert_eq!(
            verify_authorization(SECRET, &stream, RelayRole::Host, now)
                .unwrap()
                .stream_id
                .as_deref(),
            Some("stream_abc1")
        );

        let dev_key = derive_device_key(SECRET, HOST_ID, "dev-1");
        let client = sign_client_connect_header(&dev_key, HOST_ID, "dev-1").unwrap();
        assert_eq!(
            verify_authorization(SECRET, &client, RelayRole::Client, now)
                .unwrap()
                .device_id
                .as_deref(),
            Some("dev-1")
        );
        // Cross-device key confusion must fail.
        let wrong_dev_claims = RelayClaims {
            v: PROTOCOL_VERSION,
            role: RelayRole::Client,
            host_id: HOST_ID.into(),
            device_id: Some("dev-2".into()),
            session_id: None,
            stream_id: None,
            iat: now,
            exp: now + 60,
            nonce: "00112233445566778899aabbccddeeff".into(),
        };
        let forged = sign_authorization(&dev_key, &wrong_dev_claims);
        assert_eq!(
            verify_authorization(SECRET, &forged, RelayRole::Client, now).unwrap_err(),
            AuthError::InvalidSignature
        );
        // Host key cannot impersonate client.
        let host_key = derive_host_key(SECRET, HOST_ID);
        let host_as_client = sign_authorization(&host_key, &wrong_dev_claims);
        assert_eq!(
            verify_authorization(SECRET, &host_as_client, RelayRole::Client, now).unwrap_err(),
            AuthError::InvalidSignature
        );

        // Pair token checks.
        let pair_token = sign_pair_token(SECRET, HOST_ID, "sess-1", 180).unwrap();
        let pair_header = format!("{AUTHORIZATION_SCHEME} {pair_token}");
        let pair_claims = verify_authorization(SECRET, &pair_header, RelayRole::Pair, now).unwrap();
        assert_eq!(pair_claims.session_id.as_deref(), Some("sess-1"));
        assert_eq!(
            verify_authorization(SECRET, &pair_header, RelayRole::Client, now).unwrap_err(),
            AuthError::RoleMismatch
        );
        // Expired token rejected.
        assert_eq!(
            verify_authorization(SECRET, &pair_header, RelayRole::Pair, now + 400).unwrap_err(),
            AuthError::Expired
        );
        // Future iat beyond clock skew rejected.
        let future_claims = RelayClaims {
            v: PROTOCOL_VERSION,
            role: RelayRole::Pair,
            host_id: HOST_ID.into(),
            device_id: None,
            session_id: Some("sess-2".into()),
            stream_id: None,
            iat: now + 300,
            exp: now + 360,
            nonce: "ffeeddccbbaa99887766554433221100".into(),
        };
        let pair_key = derive_pair_key(SECRET, HOST_ID, "sess-2");
        let future_header = sign_authorization(&pair_key, &future_claims);
        assert_eq!(
            verify_authorization(SECRET, &future_header, RelayRole::Pair, now).unwrap_err(),
            AuthError::NotYetValid
        );
        // Tampered payload rejected.
        let tampered = format!("{client}A");
        assert!(verify_authorization(SECRET, &tampered, RelayRole::Client, now).is_err());
    }

    #[tokio::test]
    async fn tailscale_provider_starts_and_mints_upstream_auth_grant() {
        let (host, _incoming) = start_relay_host(
            RelayHostConfig::Tailscale {
                auth_key: None,
                hostname: "morino-host".into(),
                tailnet_id: Some("example.ts.net".into()),
                state_dir: "/tmp/ts".into(),
            },
            HOST_ID.into(),
            Vec::new(),
        )
        .expect("tailscale host should initialize");
        assert_eq!(host.kind(), RelayProviderKind::Tailscale);
        let grant = host.mint_client_grant("dev-1").expect("grant");
        assert!(matches!(
            grant,
            RelayClientGrant::Tailscale {
                target,
                port: 47879,
                tailnet_id: Some(ref tid),
                enrollment_url: Some(_),
            } if target == "morino-host.example.ts.net" && tid == "example.ts.net"
        ));
    }

    #[tokio::test]
    async fn end_to_end_e2ee_pairing_business_and_revocation_over_mock_cloudflare_relay() {
        let relay_server = MockCloudflareRelay::start("test-relay-secret-256")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let server_id = RemoteServerIdentity::load_or_generate(dir.path()).unwrap();
        let host_id = server_id.pin_hex();

        let (host, mut incoming) = start_relay_host(
            RelayHostConfig::MorinoRelay {
                url: relay_server.url().to_owned(),
                public_url: None,
                secret: relay_server.secret().to_owned(),
            },
            host_id.clone(),
            Vec::new(),
        )
        .unwrap();

        // Wait for host control WS to register as Connected.
        let mut connected = false;
        for _ in 0..100 {
            if matches!(host.status(), RelayStatus::Connected { .. }) {
                connected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(connected, "host did not connect to mock relay");

        // 1. Pairing ALPN over relay.
        let pair_endpoint = host.mint_pairing_endpoint("sess-wan-1", 180).unwrap();
        let pair_dialer = build_pairing_dialer(&pair_endpoint, Some(&host_id)).unwrap();
        let pair_connector = to_transport_connector(pair_dialer);
        let acceptor = server_id.acceptor();
        let accept_pair = tokio::spawn(async move {
            let raw = incoming.accept().await.expect("incoming pair stream");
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

        // 2. Business mTLS over relay with per-device derived key.
        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let (client_cert, expected_fp) = server_id.issue_client_cert(&csr, "dev-wan").unwrap();
        let grant = host.mint_client_grant("dev-wan").unwrap();
        let biz_dialer = build_relay_dialer(&grant).unwrap();
        let biz_connector = to_transport_connector(biz_dialer);
        let paired_client = PairedClient::new(
            Vec::new(),
            0,
            server_id.pin_bytes(),
            client_cert,
            client_key.key_der(),
        )
        .unwrap()
        .with_relay(biz_connector.clone());

        let acceptor = server_id.acceptor();
        let accept_biz = tokio::spawn(async move {
            let raw = incoming.accept().await.expect("incoming business stream");
            let AcceptedRemote::Business {
                stream: _s,
                client_fingerprint,
            } = acceptor.accept_stream(raw).await.unwrap()
            else {
                panic!("expected Business ALPN");
            };
            (client_fingerprint, incoming)
        });
        let lane = paired_client.connect(Duration::from_secs(2)).await.unwrap();
        let (actual_fp, _incoming) = accept_biz.await.unwrap();
        assert_eq!(actual_fp, expected_fp);
        drop(lane);

        // 3. Revoke device -> relay edge rejects subsequent dials with PermissionDenied.
        host.revoke_device("dev-wan");
        tokio::time::sleep(Duration::from_millis(80)).await;
        let dial_err = biz_connector
            .dial(RelayDialPurpose::Business)
            .await
            .err()
            .expect("revoked device must be rejected");
        assert_eq!(dial_err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    #[ignore = "requires live wrangler dev worker via MORINO_LIVE_RELAY_URL and MORINO_LIVE_RELAY_SECRET"]
    async fn live_cloudflare_worker_e2ee_pairing_business_and_revocation() {
        let url = std::env::var("MORINO_LIVE_RELAY_URL").expect("MORINO_LIVE_RELAY_URL");
        let secret = std::env::var("MORINO_LIVE_RELAY_SECRET").expect("MORINO_LIVE_RELAY_SECRET");
        let dir = tempfile::tempdir().unwrap();
        let server_id = RemoteServerIdentity::load_or_generate(dir.path()).unwrap();
        let host_id = server_id.pin_hex();

        let (host, mut incoming) = start_relay_host(
            RelayHostConfig::MorinoRelay {
                url,
                public_url: None,
                secret,
            },
            host_id.clone(),
            Vec::new(),
        )
        .unwrap();

        let mut connected = false;
        for _ in 0..100 {
            if matches!(host.status(), RelayStatus::Connected { .. }) {
                connected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            connected,
            "host did not connect to live worker: {:?}",
            host.status()
        );

        // 1. Pairing ALPN over live workerd DO.
        let pair_endpoint = host.mint_pairing_endpoint("sess-live-1", 180).unwrap();
        let pair_connector = to_transport_connector(
            build_pairing_dialer(&pair_endpoint, Some(&host_id)).unwrap(),
        );
        let acceptor = server_id.acceptor();
        let accept_pair = tokio::spawn(async move {
            let raw = incoming.accept().await.expect("incoming live pair stream");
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

        // 2. Business mTLS over live workerd DO.
        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let (client_cert, expected_fp) = server_id.issue_client_cert(&csr, "dev-live").unwrap();
        let grant = host.mint_client_grant("dev-live").unwrap();
        let biz_connector = to_transport_connector(build_relay_dialer(&grant).unwrap());
        let paired_client = PairedClient::new(
            Vec::new(),
            0,
            server_id.pin_bytes(),
            client_cert,
            client_key.key_der(),
        )
        .unwrap()
        .with_relay(biz_connector.clone());

        let acceptor = server_id.acceptor();
        let accept_biz = tokio::spawn(async move {
            let raw = incoming.accept().await.expect("incoming live biz stream");
            let AcceptedRemote::Business {
                stream: _s,
                client_fingerprint,
            } = acceptor.accept_stream(raw).await.unwrap()
            else {
                panic!("expected Business ALPN");
            };
            (client_fingerprint, incoming)
        });
        let lane = paired_client.connect(Duration::from_secs(2)).await.unwrap();
        let (actual_fp, _incoming) = accept_biz.await.unwrap();
        assert_eq!(actual_fp, expected_fp);
        drop(lane);

        // 3. Revoke device -> live workerd DO blocks reconnect with PermissionDenied.
        host.revoke_device("dev-live");
        tokio::time::sleep(Duration::from_millis(150)).await;
        let dial_err = biz_connector
            .dial(RelayDialPurpose::Business)
            .await
            .err()
            .expect("revoked device must be rejected by live worker");
        assert_eq!(dial_err.kind(), io::ErrorKind::PermissionDenied);
    }
}
