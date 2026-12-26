//! In-process mock Cloudflare Worker + Durable Object relay for tests.
//!
//! Enforces the same `MorinoRelayV1` HMAC edge auth, nonce replay protection,
//! SQLite-equivalent revocation list, `"ping"`→`"pong"` auto-response,
//! `OpenStream` rendezvous, and `ClientStreamSignal::Ready` barrier as
//! `apps/morino-relay`.
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::Ipv4Addr,
    sync::Arc,
};

use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::{Mutex, mpsc, watch},
};

use crate::{
    auth::{RelayRole, random_nonce_hex, unix_now, verify_authorization},
    protocol::{
        ClientStreamSignal, ControlFromHost, ControlToHost, MAX_PAIRING_STREAMS,
        PATH_CLIENT_CONNECT, PATH_HEALTH, PATH_HOST_CONTROL, PATH_HOST_STREAM_PREFIX, PING_TEXT,
        PONG_TEXT, StreamPurpose,
    },
    ws::{WsFrame, compute_ws_accept, read_frame, read_http_headers, write_frame},
};

enum HostCtrlEvent {
    Text(String),
    Close,
}

#[derive(Default)]
struct RoomState {
    host_ctrl: Option<mpsc::UnboundedSender<HostCtrlEvent>>,
    revoked_devices: BTreeSet<String>,
    used_nonces: BTreeSet<String>,
    waiting_clients: BTreeMap<
        String,
        (
            mpsc::UnboundedSender<WsOutEvent>,
            StreamPurpose,
            Option<String>,
        ),
    >,
    paired_peers: BTreeMap<String, (mpsc::UnboundedSender<WsOutEvent>, Option<String>)>,
}

enum WsOutEvent {
    Text(String),
    Binary(Vec<u8>),
    Close,
}

pub struct MockCloudflareRelay {
    url: String,
    secret: String,
    stop_tx: watch::Sender<bool>,
}

impl MockCloudflareRelay {
    pub async fn start(secret: impl Into<String>) -> io::Result<Self> {
        let secret = secret.into();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let url = format!("http://127.0.0.1:{port}");
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let rooms: Arc<Mutex<BTreeMap<String, Arc<Mutex<RoomState>>>>> = Arc::default();
        let secret_arc: Arc<[u8]> = secret.as_bytes().into();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = stop_rx.wait_for(|v| *v) => break,
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => {
                            let rooms = rooms.clone();
                            let secret = secret_arc.clone();
                            tokio::spawn(handle_conn(stream, rooms, secret));
                        }
                        Err(_) => break,
                    }
                }
            }
        });

        Ok(Self {
            url,
            secret,
            stop_tx,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn secret(&self) -> &str {
        &self.secret
    }
}

impl Drop for MockCloudflareRelay {
    fn drop(&mut self) {
        self.stop_tx.send_replace(true);
    }
}

async fn get_room(
    rooms: &Arc<Mutex<BTreeMap<String, Arc<Mutex<RoomState>>>>>,
    host_id: &str,
) -> Arc<Mutex<RoomState>> {
    let mut map = rooms.lock().await;
    map.entry(host_id.to_owned()).or_default().clone()
}

async fn handle_conn(
    mut stream: TcpStream,
    rooms: Arc<Mutex<BTreeMap<String, Arc<Mutex<RoomState>>>>>,
    secret: Arc<[u8]>,
) {
    let Ok(header_bytes) = read_http_headers(&mut stream).await else {
        return;
    };
    let Ok(header_str) = std::str::from_utf8(&header_bytes) else {
        return;
    };
    let mut lines = header_str.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or_default();
    let path = parts.next().unwrap_or_default();

    let mut auth_header = String::new();
    let mut ws_key = String::new();
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let lower = name.trim().to_ascii_lowercase();
            if lower == "authorization" {
                auth_header = val.trim().to_owned();
            } else if lower == "sec-websocket-key" {
                ws_key = val.trim().to_owned();
            }
        }
    }

    if path == PATH_HEALTH {
        let _ = send_http(&mut stream, 200, "OK", "ok").await;
        return;
    }

    if path == PATH_HOST_CONTROL {
        let claims = match verify_authorization(&secret, &auth_header, RelayRole::Host, unix_now())
        {
            Ok(c) => c,
            Err(e) => {
                let _ = send_http(&mut stream, 401, "Unauthorized", &e.to_string()).await;
                return;
            }
        };
        let room = get_room(&rooms, &claims.host_id).await;
        {
            let mut guard = room.lock().await;
            if !guard.used_nonces.insert(claims.nonce) {
                let _ = send_http(&mut stream, 401, "Unauthorized", "nonce replayed").await;
                return;
            }
        }
        if upgrade_ws(&mut stream, &ws_key).await.is_err() {
            return;
        }
        handle_host_control(stream, room, claims.host_id).await;
        return;
    }

    if let Some(stream_id) = path.strip_prefix(PATH_HOST_STREAM_PREFIX) {
        let claims = match verify_authorization(&secret, &auth_header, RelayRole::Host, unix_now())
        {
            Ok(c) => c,
            Err(e) => {
                let _ = send_http(&mut stream, 401, "Unauthorized", &e.to_string()).await;
                return;
            }
        };
        if claims.stream_id.as_deref() != Some(stream_id) {
            let _ = send_http(&mut stream, 401, "Unauthorized", "stream_id mismatch").await;
            return;
        }
        let room = get_room(&rooms, &claims.host_id).await;
        let client_entry = {
            let mut guard = room.lock().await;
            if !guard.used_nonces.insert(claims.nonce) {
                let _ = send_http(&mut stream, 401, "Unauthorized", "nonce replayed").await;
                return;
            }
            guard.waiting_clients.remove(stream_id)
        };
        let Some((client_tx, _purpose, device_id)) = client_entry else {
            let _ = send_http(&mut stream, 404, "Not Found", "unknown stream").await;
            return;
        };
        if upgrade_ws(&mut stream, &ws_key).await.is_err() {
            let _ = client_tx.send(WsOutEvent::Close);
            return;
        }
        let (host_tx, host_rx) = mpsc::unbounded_channel();
        {
            let mut guard = room.lock().await;
            guard.paired_peers.insert(
                format!("c:{stream_id}"),
                (host_tx.clone(), device_id.clone()),
            );
            guard
                .paired_peers
                .insert(format!("h:{stream_id}"), (client_tx.clone(), device_id));
        }
        if let Ok(ready) = serde_json::to_string(&ClientStreamSignal::Ready) {
            let _ = client_tx.send(WsOutEvent::Text(ready));
        }
        relay_ws_loop(stream, host_rx, client_tx).await;
        let mut guard = room.lock().await;
        guard.paired_peers.remove(&format!("c:{stream_id}"));
        guard.paired_peers.remove(&format!("h:{stream_id}"));
        return;
    }

    if path == PATH_CLIENT_CONNECT {
        let now = unix_now();
        let (claims, purpose) =
            match verify_authorization(&secret, &auth_header, RelayRole::Client, now) {
                Ok(c) => (c, StreamPurpose::Business),
                Err(_) => match verify_authorization(&secret, &auth_header, RelayRole::Pair, now) {
                    Ok(c) => (c, StreamPurpose::Pairing),
                    Err(e) => {
                        let _ = send_http(&mut stream, 401, "Unauthorized", &e.to_string()).await;
                        return;
                    }
                },
            };
        let room = get_room(&rooms, &claims.host_id).await;
        let stream_id = random_nonce_hex().unwrap_or_else(|_| "stream-1".into());
        let (client_tx, client_rx) = mpsc::unbounded_channel();
        let host_ctrl = {
            let mut guard = room.lock().await;
            if !guard.used_nonces.insert(claims.nonce) {
                let _ = send_http(&mut stream, 401, "Unauthorized", "nonce replayed").await;
                return;
            }
            if let Some(device_id) = &claims.device_id
                && guard.revoked_devices.contains(device_id)
            {
                let _ = send_http(&mut stream, 403, "Forbidden", "device revoked").await;
                return;
            }
            if purpose == StreamPurpose::Pairing {
                let active_pairs = guard
                    .waiting_clients
                    .values()
                    .filter(|(_, p, _)| *p == StreamPurpose::Pairing)
                    .count();
                if active_pairs >= MAX_PAIRING_STREAMS {
                    let _ = send_http(&mut stream, 429, "Too Many Requests", "pair limit").await;
                    return;
                }
            }
            let Some(host_ctrl) = guard.host_ctrl.clone() else {
                let _ = send_http(&mut stream, 503, "Service Unavailable", "host offline").await;
                return;
            };
            guard.waiting_clients.insert(
                stream_id.clone(),
                (client_tx.clone(), purpose, claims.device_id.clone()),
            );
            host_ctrl
        };
        if upgrade_ws(&mut stream, &ws_key).await.is_err() {
            room.lock().await.waiting_clients.remove(&stream_id);
            return;
        }
        let open_msg = ControlToHost::OpenStream {
            stream_id: stream_id.clone(),
            purpose,
            device_id: claims.device_id,
        };
        if let Ok(json) = serde_json::to_string(&open_msg) {
            let _ = host_ctrl.send(HostCtrlEvent::Text(json));
        }
        // Forward client binary frames to the paired host-data socket once connected.
        forward_client_ws(stream, client_rx, room, stream_id).await;
        return;
    }

    let _ = send_http(&mut stream, 404, "Not Found", "not found").await;
}

async fn handle_host_control(stream: TcpStream, room: Arc<Mutex<RoomState>>, host_id: String) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    {
        let mut guard = room.lock().await;
        if let Some(old) = guard.host_ctrl.replace(tx.clone()) {
            let _ = old.send(HostCtrlEvent::Close);
        }
    }
    if let Ok(ready) = serde_json::to_string(&ControlToHost::Ready {
        host_id,
        standby_target: 0,
        p2p_supported: false,
        stun_addr: None,
    }) {
        let _ = tx.send(HostCtrlEvent::Text(ready));
    }
    let (mut reader, mut writer) = stream.into_split();
    let writer_task = tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            match ev {
                HostCtrlEvent::Text(t) => {
                    if write_frame(&mut writer, 0x1, t.as_bytes(), false)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                HostCtrlEvent::Close => {
                    let _ = write_frame(&mut writer, 0x8, &[], false).await;
                    break;
                }
            }
        }
    });
    while let Ok(Some(frame)) = read_frame(&mut reader, true).await {
        match frame {
            WsFrame::Text(text) if text == PING_TEXT => {
                let _ = tx.send(HostCtrlEvent::Text(PONG_TEXT.to_owned()));
            }
            WsFrame::Text(text) => {
                if let Ok(msg) = serde_json::from_str::<ControlFromHost>(&text) {
                    let mut guard = room.lock().await;
                    match msg {
                        ControlFromHost::RevokeDevice { device_id } => {
                            guard.revoked_devices.insert(device_id.clone());
                            close_device_streams(&mut guard, &device_id);
                        }
                        ControlFromHost::SyncRevocations { device_ids } => {
                            guard.revoked_devices = device_ids.into_iter().collect();
                            let revoked: Vec<String> =
                                guard.revoked_devices.iter().cloned().collect();
                            for dev in revoked {
                                close_device_streams(&mut guard, &dev);
                            }
                        }
                        ControlFromHost::P2pAnswer(_)
                        | ControlFromHost::P2pCandidate(_)
                        | ControlFromHost::P2pReject { .. } => {}
                    }
                }
            }
            WsFrame::Close => break,
            _ => {}
        }
    }
    room.lock().await.host_ctrl = None;
    writer_task.abort();
}

fn close_device_streams(guard: &mut RoomState, device_id: &str) {
    let waiting_keys: Vec<String> = guard
        .waiting_clients
        .iter()
        .filter(|(_, (_, _, dev))| dev.as_deref() == Some(device_id))
        .map(|(k, _)| k.clone())
        .collect();
    for key in waiting_keys {
        if let Some((tx, _, _)) = guard.waiting_clients.remove(&key) {
            let _ = tx.send(WsOutEvent::Close);
        }
    }
    let peer_keys: Vec<String> = guard
        .paired_peers
        .iter()
        .filter(|(_, (_, dev))| dev.as_deref() == Some(device_id))
        .map(|(k, _)| k.clone())
        .collect();
    for key in peer_keys {
        if let Some((tx, _)) = guard.paired_peers.remove(&key) {
            let _ = tx.send(WsOutEvent::Close);
        }
    }
}

async fn forward_client_ws(
    stream: TcpStream,
    mut rx: mpsc::UnboundedReceiver<WsOutEvent>,
    room: Arc<Mutex<RoomState>>,
    stream_id: String,
) {
    let (mut reader, mut writer) = stream.into_split();
    let writer_task = tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            match ev {
                WsOutEvent::Text(t) => {
                    if write_frame(&mut writer, 0x1, t.as_bytes(), false)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                WsOutEvent::Binary(b) => {
                    if write_frame(&mut writer, 0x2, &b, false).await.is_err() {
                        break;
                    }
                }
                WsOutEvent::Close => {
                    let _ = write_frame(&mut writer, 0x8, &[], false).await;
                    break;
                }
            }
        }
    });
    while let Ok(Some(frame)) = read_frame(&mut reader, true).await {
        match frame {
            WsFrame::Binary(data) => {
                let peer = {
                    let guard = room.lock().await;
                    guard
                        .paired_peers
                        .get(&format!("c:{stream_id}"))
                        .map(|(tx, _)| tx.clone())
                };
                if let Some(tx) = peer {
                    let _ = tx.send(WsOutEvent::Binary(data));
                }
            }
            WsFrame::Close => break,
            _ => {}
        }
    }
    let peer = {
        let mut guard = room.lock().await;
        guard.waiting_clients.remove(&stream_id);
        let host_tx = guard
            .paired_peers
            .remove(&format!("c:{stream_id}"))
            .map(|(tx, _)| tx);
        guard.paired_peers.remove(&format!("h:{stream_id}"));
        host_tx
    };
    if let Some(tx) = peer {
        let _ = tx.send(WsOutEvent::Close);
    }
    writer_task.abort();
}

async fn relay_ws_loop(
    stream: TcpStream,
    mut rx: mpsc::UnboundedReceiver<WsOutEvent>,
    peer_tx: mpsc::UnboundedSender<WsOutEvent>,
) {
    let (mut reader, mut writer) = stream.into_split();
    let writer_task = tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            match ev {
                WsOutEvent::Text(t) => {
                    if write_frame(&mut writer, 0x1, t.as_bytes(), false)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                WsOutEvent::Binary(b) => {
                    if write_frame(&mut writer, 0x2, &b, false).await.is_err() {
                        break;
                    }
                }
                WsOutEvent::Close => {
                    let _ = write_frame(&mut writer, 0x8, &[], false).await;
                    break;
                }
            }
        }
    });
    while let Ok(Some(frame)) = read_frame(&mut reader, true).await {
        match frame {
            WsFrame::Binary(data) => {
                if peer_tx.send(WsOutEvent::Binary(data)).is_err() {
                    break;
                }
            }
            WsFrame::Close => break,
            _ => {}
        }
    }
    let _ = peer_tx.send(WsOutEvent::Close);
    writer_task.abort();
}

async fn send_http(stream: &mut TcpStream, code: u16, reason: &str, body: &str) -> io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

async fn upgrade_ws(stream: &mut TcpStream, client_key: &str) -> io::Result<()> {
    let accept = compute_ws_accept(client_key);
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         \r\n"
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}
