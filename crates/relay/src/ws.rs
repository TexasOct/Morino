//! Minimal self-contained RFC 6455 WebSocket client and byte-stream adapter.
//!
//! Uses `tokio-rustls` + `webpki-roots` for `wss://` (and allows plaintext `ws://`
//! only for loopback hosts in local development/testing).
use std::{
    io,
    net::IpAddr,
    sync::{Arc, OnceLock},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use morino_transport::remote_tls::BoxedAsyncStream;
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf},
    net::TcpStream,
    sync::mpsc,
};
use tokio_rustls::TlsConnector;
use url::Url;

pub type WsReadHalf = ReadHalf<BoxedAsyncStream>;
pub type WsWriteHalf = WriteHalf<BoxedAsyncStream>;

static TLS_CLIENT_CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();

fn shared_tls_client_config() -> io::Result<Arc<ClientConfig>> {
    if let Some(config) = TLS_CLIENT_CONFIG.get() {
        return Ok(config.clone());
    }
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let arc = Arc::new(config);
    let _ = TLS_CLIENT_CONFIG.set(arc.clone());
    Ok(arc)
}

pub const MAX_WS_FRAME_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_WRITE_CHUNK_BYTES: usize = 32 * 1024;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WsFrame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

pub struct WsConnection {
    stream: BoxedAsyncStream,
}

/// Normalize an HTTP(S)/WS(S) base URL and append `path`, rejecting non-loopback plaintext.
pub fn build_ws_url(base: &str, path: &str) -> io::Result<Url> {
    let mut url = Url::parse(base.trim()).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid relay url: {e}"),
        )
    })?;
    match url.scheme() {
        "https" => {
            let _ = url.set_scheme("wss");
        }
        "http" => {
            let _ = url.set_scheme("ws");
        }
        "wss" | "ws" => {}
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unsupported relay URL scheme: {other}"),
            ));
        }
    }
    let host = url
        .host_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "relay url missing host"))?;
    if url.scheme() == "ws" && !is_loopback_host(host) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "plaintext ws:// relay URL is only permitted for loopback hosts",
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "relay base URL must not contain query or fragment",
        ));
    }
    let base_path = url.path().trim_end_matches('/');
    let suffix = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    url.set_path(&format!("{base_path}{suffix}"));
    Ok(url)
}

pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_matches(['[', ']']);
    trimmed.eq_ignore_ascii_case("localhost")
        || trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub async fn connect_ws(url: &Url, authorization: &str) -> io::Result<WsConnection> {
    let host = url
        .host_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing host"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing port"))?;
    let use_tls = match url.scheme() {
        "wss" => true,
        "ws" => {
            if !is_loopback_host(host) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "refusing plaintext ws:// to non-loopback host",
                ));
            }
            false
        }
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unsupported scheme: {other}"),
            ));
        }
    };

    let clean_host = host.trim_matches(['[', ']']);
    let tcp = if let Ok(ip) = clean_host.parse::<IpAddr>() {
        TcpStream::connect((ip, port)).await?
    } else {
        TcpStream::connect((clean_host, port)).await?
    };
    let _ = tcp.set_nodelay(true);

    let mut stream: BoxedAsyncStream = if use_tls {
        let connector = TlsConnector::from(shared_tls_client_config()?);
        let server_name = ServerName::try_from(clean_host.to_owned())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid TLS server name"))?;
        Box::new(connector.connect(server_name, tcp).await?)
    } else {
        Box::new(tcp)
    };

    let mut key_raw = [0u8; 16];
    getrandom::fill(&mut key_raw).map_err(|e| io::Error::other(e.to_string()))?;
    let ws_key = STANDARD.encode(key_raw);
    let host_header = if url.port().is_some() {
        format!("{host}:{port}")
    } else {
        host.to_owned()
    };
    let path = url.path();
    let request = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {ws_key}\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Authorization: {authorization}\r\n\
         \r\n"
    );
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;

    let header_bytes = read_http_headers(&mut stream).await?;
    let header_str = std::str::from_utf8(&header_bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid HTTP upgrade response"))?;
    let mut lines = header_str.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status_code = parse_http_status(status_line)?;
    if status_code != 101 {
        let kind = match status_code {
            401 | 403 => io::ErrorKind::PermissionDenied,
            404 => io::ErrorKind::NotFound,
            503 => io::ErrorKind::NotConnected,
            _ => io::ErrorKind::ConnectionRefused,
        };
        return Err(io::Error::new(
            kind,
            format!("relay rejected upgrade: {status_line}"),
        ));
    }

    let expected_accept = compute_ws_accept(&ws_key);
    let mut accept_ok = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("sec-websocket-accept")
            && value.trim() == expected_accept
        {
            accept_ok = true;
        }
    }
    if !accept_ok {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing or invalid Sec-WebSocket-Accept header",
        ));
    }
    Ok(WsConnection { stream })
}

impl WsConnection {
    pub fn from_stream(stream: BoxedAsyncStream) -> Self {
        Self { stream }
    }

    pub async fn send_text(&mut self, text: &str) -> io::Result<()> {
        write_frame(&mut self.stream, 0x1, text.as_bytes(), true).await
    }

    pub async fn send_binary(&mut self, data: &[u8]) -> io::Result<()> {
        write_frame(&mut self.stream, 0x2, data, true).await
    }

    pub async fn send_ping(&mut self, data: &[u8]) -> io::Result<()> {
        write_frame(&mut self.stream, 0x9, data, true).await
    }

    pub async fn send_pong(&mut self, data: &[u8]) -> io::Result<()> {
        write_frame(&mut self.stream, 0xA, data, true).await
    }

    pub async fn send_close(&mut self) -> io::Result<()> {
        write_frame(&mut self.stream, 0x8, &[], true).await
    }

    pub async fn recv_frame(&mut self) -> io::Result<Option<WsFrame>> {
        read_frame(&mut self.stream, false).await
    }

    pub fn into_parts(self) -> (WsReadHalf, WsWriteHalf) {
        tokio::io::split(self.stream)
    }

    /// Spawn a cancel-safe full-duplex byte-stream pump over split WebSocket halves.
    pub fn spawn_byte_stream(ws_read: WsReadHalf, ws_write: WsWriteHalf) -> BoxedAsyncStream {
        let (app_end, pump_end) = tokio::io::duplex(256 * 1024);
        let (pipe_read, pipe_write) = tokio::io::split(pump_end);
        let (ctrl_tx, ctrl_rx) = mpsc::channel(16);
        tokio::spawn(pump_ws_reader(ws_read, pipe_write, ctrl_tx));
        tokio::spawn(pump_ws_writer(ws_write, pipe_read, ctrl_rx));
        Box::new(app_end)
    }

    /// Turn this WebSocket connection into a bidirectional async byte stream
    /// suitable for Morino's inner TLS 1.3 handshake.
    pub fn into_byte_stream(self) -> BoxedAsyncStream {
        let (ws_read, ws_write) = self.into_parts();
        Self::spawn_byte_stream(ws_read, ws_write)
    }
}

enum ByteStreamCtrl {
    Pong(Vec<u8>),
    Close,
}

async fn pump_ws_reader(
    mut ws_read: WsReadHalf,
    mut pipe_write: WriteHalf<tokio::io::DuplexStream>,
    ctrl_tx: mpsc::Sender<ByteStreamCtrl>,
) {
    while let Ok(Some(frame)) = read_frame(&mut ws_read, false).await {
        match frame {
            WsFrame::Binary(data) => {
                if pipe_write.write_all(&data).await.is_err() {
                    break;
                }
            }
            WsFrame::Ping(payload) => {
                let _ = ctrl_tx.try_send(ByteStreamCtrl::Pong(payload));
            }
            WsFrame::Text(_) | WsFrame::Pong(_) => {}
            WsFrame::Close => break,
        }
    }
    let _ = pipe_write.shutdown().await;
    let _ = ctrl_tx.try_send(ByteStreamCtrl::Close);
}

async fn pump_ws_writer(
    mut ws_write: WsWriteHalf,
    mut pipe_read: ReadHalf<tokio::io::DuplexStream>,
    mut ctrl_rx: mpsc::Receiver<ByteStreamCtrl>,
) {
    let mut out_buf = vec![0u8; MAX_WRITE_CHUNK_BYTES];
    loop {
        tokio::select! {
            ctrl = ctrl_rx.recv() => match ctrl {
                Some(ByteStreamCtrl::Pong(payload)) => {
                    if write_frame(&mut ws_write, 0xA, &payload, true).await.is_err() {
                        break;
                    }
                }
                Some(ByteStreamCtrl::Close) | None => {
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
}

pub async fn write_frame(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    opcode: u8,
    payload: &[u8],
    mask: bool,
) -> io::Result<()> {
    let len = payload.len();
    let mut frame = Vec::with_capacity(14 + len);
    frame.push(0x80 | (opcode & 0x0f));
    let mask_bit = if mask { 0x80 } else { 0 };
    if len <= 125 {
        frame.push(mask_bit | len as u8);
    } else if len <= 65535 {
        frame.push(mask_bit | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(mask_bit | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    if mask {
        let mut mask_key = [0u8; 4];
        getrandom::fill(&mut mask_key).map_err(|e| io::Error::other(e.to_string()))?;
        frame.extend_from_slice(&mask_key);
        let payload_start = frame.len();
        frame.extend_from_slice(payload);
        for (i, byte) in frame[payload_start..].iter_mut().enumerate() {
            *byte ^= mask_key[i & 3];
        }
    } else if !payload.is_empty() {
        frame.extend_from_slice(payload);
    }
    stream.write_all(&frame).await?;
    stream.flush().await
}

pub async fn read_frame(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
    require_mask: bool,
) -> io::Result<Option<WsFrame>> {
    let mut frag_opcode: Option<u8> = None;
    let mut frag_buf: Vec<u8> = Vec::new();
    loop {
        let mut head = [0u8; 2];
        match stream.read_exact(&mut head).await {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && frag_opcode.is_none() => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        }
        let fin = (head[0] & 0x80) != 0;
        let opcode = head[0] & 0x0f;
        let masked = (head[1] & 0x80) != 0;
        if require_mask && !masked {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "client WebSocket frame must be masked",
            ));
        }
        let len_code = head[1] & 0x7f;
        let payload_len: usize = match len_code {
            0..=125 => len_code as usize,
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).await?;
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext).await?;
                let v = u64::from_be_bytes(ext);
                usize::try_from(v).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "WebSocket frame too large")
                })?
            }
            _ => unreachable!(),
        };
        if payload_len > MAX_WS_FRAME_BYTES
            || frag_buf.len().saturating_add(payload_len) > MAX_WS_FRAME_BYTES
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WebSocket frame exceeds maximum size",
            ));
        }
        let mask_key = if masked {
            let mut mk = [0u8; 4];
            stream.read_exact(&mut mk).await?;
            Some(mk)
        } else {
            None
        };
        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            stream.read_exact(&mut payload).await?;
            if let Some(mk) = mask_key {
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mk[i & 3];
                }
            }
        }
        match opcode {
            0x8 => return Ok(Some(WsFrame::Close)),
            0x9 => return Ok(Some(WsFrame::Ping(payload))),
            0xA => return Ok(Some(WsFrame::Pong(payload))),
            0x0 => {
                let Some(op) = frag_opcode else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected continuation frame",
                    ));
                };
                frag_buf.extend_from_slice(&payload);
                if fin {
                    let complete = std::mem::take(&mut frag_buf);
                    return decode_data_frame(op, complete).map(Some);
                }
            }
            0x1 | 0x2 => {
                if fin {
                    return decode_data_frame(opcode, payload).map(Some);
                }
                frag_opcode = Some(opcode);
                frag_buf = payload;
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unsupported WebSocket opcode: {other}"),
                ));
            }
        }
    }
}

fn decode_data_frame(opcode: u8, payload: Vec<u8>) -> io::Result<WsFrame> {
    if opcode == 0x1 {
        let text = String::from_utf8(payload).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8 in text frame")
        })?;
        Ok(WsFrame::Text(text))
    } else {
        Ok(WsFrame::Binary(payload))
    }
}

pub async fn read_http_headers(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    while buf.len() < 8192 {
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed while reading HTTP headers",
            ));
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\r\n\r\n") {
            return Ok(buf);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "HTTP headers exceed 8 KiB",
    ))
}

fn parse_http_status(line: &str) -> io::Result<u16> {
    let mut parts = line.split_whitespace();
    let _version = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty HTTP status line"))?;
    let code = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing HTTP status code"))?;
    code.parse::<u16>()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid HTTP status code"))
}

pub fn compute_ws_accept(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.trim().as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1(&input);
    STANDARD.encode(digest)
}

/// FIPS 180-4 SHA-1 used exclusively for RFC 6455 `Sec-WebSocket-Accept`.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999_u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1_u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6_u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        pin::Pin,
        task::{Context, Poll},
    };

    use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};

    use super::{WsConnection, WsFrame, read_frame, shared_tls_client_config, write_frame};

    #[derive(Default)]
    struct RecordingWriter {
        chunks: Vec<usize>,
        buf: Vec<u8>,
    }

    impl AsyncWrite for RecordingWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.chunks.push(buf.len());
            self.buf.extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn shared_tls_config_is_cached() {
        let first = shared_tls_client_config().expect("first tls config");
        let second = shared_tls_client_config().expect("second tls config");
        assert!(std::sync::Arc::ptr_eq(&first, &second));
    }

    #[tokio::test]
    async fn write_frame_emits_single_contiguous_write_and_round_trips() {
        for &mask in &[false, true] {
            for &size in &[10usize, 1_000, 70_000] {
                let payload: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
                let mut writer = RecordingWriter::default();
                write_frame(&mut writer, 0x2, &payload, mask)
                    .await
                    .expect("write frame");
                assert_eq!(
                    writer.chunks.len(),
                    1,
                    "expected single write for mask={mask} size={size}, got {:?}",
                    writer.chunks
                );
                let mut cursor = std::io::Cursor::new(writer.buf);
                let frame = read_frame(&mut cursor, mask)
                    .await
                    .expect("read frame")
                    .expect("some frame");
                assert_eq!(frame, WsFrame::Binary(payload));
            }
        }
    }

    #[tokio::test]
    async fn byte_stream_handles_concurrent_full_duplex_io() {
        let (client_raw, server_raw) = tokio::io::duplex(512 * 1024);
        let mut client_stream = WsConnection::from_stream(Box::new(client_raw)).into_byte_stream();
        let client_to_server: Vec<u8> = (0..120_000).map(|i| (i % 241) as u8).collect();
        let server_to_client: Vec<u8> = (0..120_000).map(|i| (i % 233) as u8).collect();
        let c2s_expected = client_to_server.clone();
        let s2c_send = server_to_client.clone();

        let server_task = tokio::spawn(async move {
            let (mut s_read, mut s_write) = tokio::io::split(server_raw);
            let recv_task = tokio::spawn(async move {
                let mut got = Vec::new();
                while got.len() < c2s_expected.len() {
                    match read_frame(&mut s_read, true).await.expect("server read") {
                        Some(WsFrame::Binary(chunk)) => got.extend_from_slice(&chunk),
                        Some(WsFrame::Pong(_)) => {}
                        other => panic!("unexpected frame: {other:?}"),
                    }
                }
                assert_eq!(got, c2s_expected);
            });
            write_frame(&mut s_write, 0x9, b"hb", false)
                .await
                .expect("send ping");
            for chunk in s2c_send.chunks(16 * 1024) {
                write_frame(&mut s_write, 0x2, chunk, false)
                    .await
                    .expect("server write");
            }
            recv_task.await.expect("recv task");
        });

        let (mut c_read, mut c_write) = tokio::io::split(&mut client_stream);
        let write_fut = async move {
            c_write
                .write_all(&client_to_server)
                .await
                .expect("client write");
            c_write.flush().await.expect("client flush");
        };
        let read_fut = async move {
            let mut got = vec![0u8; server_to_client.len()];
            c_read.read_exact(&mut got).await.expect("client read");
            assert_eq!(got, server_to_client);
        };
        tokio::join!(write_fut, read_fut);
        server_task.await.expect("server task");
    }
}
