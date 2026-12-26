//! Cloudflare Worker Durable Object relay driver (host control loop & client dialer).
use std::{
    collections::BTreeSet,
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use morino_transport::remote_tls::{BoxedAsyncStream, RelayDialPurpose};
use tokio::sync::{Semaphore, mpsc, watch};

use crate::{
    auth::{
        decode_device_key_b64, derive_device_key, encode_device_key_b64, normalize_host_id,
        sign_client_connect_header, sign_host_control_header, sign_host_stream_header,
        sign_pair_token,
    },
    model::{
        RelayClientGrant, RelayDialer, RelayEndpoint, RelayHostControl, RelayIncoming,
        RelayProviderKind, RelayStatus,
    },
    protocol::{
        ClientStreamSignal, ControlFromHost, ControlToHost, PATH_CLIENT_CONNECT, PATH_HOST_CONTROL,
        PATH_HOST_STREAM_PREFIX, PING_TEXT, PONG_TEXT,
    },
    ws::{WsFrame, build_ws_url, connect_ws},
};

const MAX_CONCURRENT_DATA_STREAMS: usize = 64;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const READY_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const INITIAL_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Host-side Cloudflare Worker relay control handle.
pub struct CloudflareRelayHost {
    url: String,
    secret: Vec<u8>,
    host_id: String,
    status: Arc<Mutex<RelayStatus>>,
    revoked: Arc<Mutex<BTreeSet<String>>>,
    cmd_tx: mpsc::UnboundedSender<ControlFromHost>,
    stop_tx: watch::Sender<bool>,
}

impl CloudflareRelayHost {
    pub fn start(
        url: String,
        secret: String,
        host_id: String,
        initial_revoked: Vec<String>,
    ) -> io::Result<(Arc<dyn RelayHostControl>, RelayIncoming)> {
        let trimmed_url = url.trim().trim_end_matches('/').to_owned();
        // Validate URL upfront so bad configs fail closed immediately.
        let _ = build_ws_url(&trimmed_url, PATH_HOST_CONTROL)?;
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
        let (stop_tx, stop_rx) = watch::channel(false);

        let host = Arc::new(Self {
            url: trimmed_url.clone(),
            secret: secret_bytes.clone(),
            host_id: normalized_host_id.clone(),
            status: status.clone(),
            revoked: revoked.clone(),
            cmd_tx,
            stop_tx,
        });

        let task_ctx = ControlLoopContext {
            url: trimmed_url,
            secret: secret_bytes,
            host_id: normalized_host_id,
            status,
            revoked,
            incoming_tx,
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
        RelayProviderKind::CloudflareWorker
    }

    fn status(&self) -> RelayStatus {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(RelayStatus::Disabled)
    }

    fn mint_pairing_endpoint(&self, session_id: &str, ttl_secs: u64) -> io::Result<RelayEndpoint> {
        let pair_token = sign_pair_token(&self.secret, &self.host_id, session_id, ttl_secs)?;
        Ok(RelayEndpoint::CloudflareWorker {
            url: self.url.clone(),
            host_id: self.host_id.clone(),
            pair_token,
        })
    }

    fn mint_client_grant(&self, device_id: &str) -> io::Result<RelayClientGrant> {
        let device_key = derive_device_key(&self.secret, &self.host_id, device_id);
        Ok(RelayClientGrant::CloudflareWorker {
            url: self.url.clone(),
            host_id: self.host_id.clone(),
            device_id: device_id.to_owned(),
            device_relay_key_b64: encode_device_key_b64(&device_key),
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
}

struct ControlLoopContext {
    url: String,
    secret: Vec<u8>,
    host_id: String,
    status: Arc<Mutex<RelayStatus>>,
    revoked: Arc<Mutex<BTreeSet<String>>>,
    incoming_tx: mpsc::Sender<BoxedAsyncStream>,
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

        let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let _ = heartbeat.tick().await;

        let disconnect_reason = loop {
            tokio::select! {
                biased;
                () = async { let _ = stop_rx.wait_for(|v| *v).await; } => {
                    let _ = ws.send_close().await;
                    return;
                }
                cmd = cmd_rx.recv() => {
                    if let Some(cmd) = cmd {
                        if let Ok(json) = serde_json::to_string(&cmd)
                            && let Err(e) = ws.send_text(&json).await
                        {
                            break Some(e.to_string());
                        }
                    } else {
                        let _ = ws.send_close().await;
                        return;
                    }
                }
                _ = heartbeat.tick() => {
                    // Uses DO auto-response ("ping" -> "pong") without waking the Durable Object.
                    if let Err(e) = ws.send_text(PING_TEXT).await {
                        break Some(e.to_string());
                    }
                }
                frame = ws.recv_frame() => match frame {
                    Ok(Some(WsFrame::Text(text))) => {
                        if text == PONG_TEXT {
                            continue;
                        }
                        if let Ok(msg) = serde_json::from_str::<ControlToHost>(&text) {
                            match msg {
                                ControlToHost::Ready { .. } => {}
                                ControlToHost::OpenStream { stream_id, .. } => {
                                    spawn_data_stream(&ctx, stream_id);
                                }
                                ControlToHost::Error { message, .. } => {
                                    ctx.set_status(RelayStatus::Error { message });
                                }
                            }
                        }
                    }
                    Ok(Some(WsFrame::Ping(payload))) => {
                        if let Err(e) = ws.send_pong(&payload).await {
                            break Some(e.to_string());
                        }
                    }
                    Ok(Some(WsFrame::Pong(_))) | Ok(Some(WsFrame::Binary(_))) => {}
                    Ok(Some(WsFrame::Close)) | Ok(None) => break Some("relay control closed".into()),
                    Err(e) => break Some(e.to_string()),
                }
            }
        };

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
        let byte_stream = ws.into_byte_stream();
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
        RelayProviderKind::CloudflareWorker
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

    #[test]
    fn tailscale_provider_returns_explicit_unsupported() {
        let err = start_relay_host(
            RelayHostConfig::Tailscale {
                auth_key: None,
                hostname: "morino-host".into(),
                state_dir: "/tmp/ts".into(),
            },
            HOST_ID.into(),
            Vec::new(),
        )
        .err()
        .expect("tailscale placeholder must return Unsupported");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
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
            RelayHostConfig::CloudflareWorker {
                url: relay_server.url().to_owned(),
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
        let pair_dialer = build_pairing_dialer(&pair_endpoint).unwrap();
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
            RelayHostConfig::CloudflareWorker { url, secret },
            host_id,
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
        let pair_connector = to_transport_connector(build_pairing_dialer(&pair_endpoint).unwrap());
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
