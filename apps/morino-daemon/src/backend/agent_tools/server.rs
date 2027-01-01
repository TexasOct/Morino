//! Bounded loopback HTTP/1.1 Streamable HTTP MCP server for session agents.
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, watch},
};

use super::{
    TOOL_TIMEOUT, dispatch_tool, schema,
    tokens::{SessionToolGrant, TokenRegistry},
};
use crate::backend::state::DaemonState;

const MAX_CONCURRENT_REQUESTS: usize = 16;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

pub(super) fn spawn(
    runtime: tokio::runtime::Handle,
    tokens: Arc<TokenRegistry>,
    state: Arc<OnceLock<Arc<DaemonState>>>,
    mut stop: watch::Receiver<bool>,
) -> Result<String> {
    let std_listener =
        std::net::TcpListener::bind("127.0.0.1:0").context("binding loopback MCP listener")?;
    std_listener
        .set_nonblocking(true)
        .context("configuring loopback MCP listener nonblocking")?;
    let port = std_listener
        .local_addr()
        .context("reading loopback MCP port")?
        .port();
    let url = format!("http://127.0.0.1:{port}/mcp");
    let listener = {
        let _entered = runtime.enter();
        TcpListener::from_std(std_listener).context("registering loopback MCP listener")?
    };
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_REQUESTS));
    let task_runtime = runtime.clone();
    runtime.spawn(async move {
        loop {
            tokio::select! {
                biased;
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    let Ok((stream, _peer)) = accepted else {
                        if *stop.borrow() {
                            break;
                        }
                        continue;
                    };
                    let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                        let mut stream = stream;
                        let _ = write_response(
                            &mut stream,
                            "503 Service Unavailable",
                            "application/json",
                            r#"{"error":"busy"}"#,
                            &[],
                        )
                        .await;
                        continue;
                    };
                    let tokens = Arc::clone(&tokens);
                    let state = Arc::clone(&state);
                    let worker_runtime = task_runtime.clone();
                    task_runtime.spawn(async move {
                        let _permit = permit;
                        handle_connection(stream, tokens, state, worker_runtime).await;
                    });
                }
            }
        }
    });
    Ok(url)
}

async fn handle_connection(
    mut stream: TcpStream,
    tokens: Arc<TokenRegistry>,
    state: Arc<OnceLock<Arc<DaemonState>>>,
    runtime: tokio::runtime::Handle,
) {
    let request = match tokio::time::timeout(READ_TIMEOUT, read_http_request(&mut stream)).await {
        Ok(Ok(request)) => request,
        Ok(Err(HttpReadError::TooLarge)) => {
            let _ = write_response(
                &mut stream,
                "413 Payload Too Large",
                "application/json",
                r#"{"error":"request too large"}"#,
                &[],
            )
            .await;
            return;
        }
        Ok(Err(HttpReadError::Malformed)) => {
            let _ = write_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                r#"{"error":"malformed http request"}"#,
                &[],
            )
            .await;
            return;
        }
        Err(_) | Ok(Err(HttpReadError::Io)) => return,
    };

    let path = request
        .target
        .split_once('?')
        .map_or(request.target.as_str(), |(path, _)| path);
    if path != "/mcp" {
        let _ = write_response(
            &mut stream,
            "404 Not Found",
            "application/json",
            r#"{"error":"not found"}"#,
            &[],
        )
        .await;
        return;
    }

    let Some(token) = request
        .headers
        .get("authorization")
        .and_then(|value| {
            value
                .strip_prefix("Bearer ")
                .or_else(|| value.strip_prefix("bearer "))
        })
        .map(str::trim)
    else {
        let _ = write_response(
            &mut stream,
            "401 Unauthorized",
            "application/json",
            r#"{"error":"unauthorized"}"#,
            &[],
        )
        .await;
        return;
    };
    let Some(grant) = tokens.verify(token) else {
        let _ = write_response(
            &mut stream,
            "401 Unauthorized",
            "application/json",
            r#"{"error":"unauthorized"}"#,
            &[],
        )
        .await;
        return;
    };

    match request.method.as_str() {
        "DELETE" => {
            let _ = write_response(&mut stream, "200 OK", "application/json", "", &[]).await;
        }
        "GET" => {
            let _ = write_response(
                &mut stream,
                "405 Method Not Allowed",
                "application/json",
                r#"{"error":"method not allowed"}"#,
                &[("Allow", "POST, DELETE")],
            )
            .await;
        }
        "POST" => {
            let response = handle_rpc(&request.body, &grant, &tokens, &state, &runtime).await;
            let _ = write_response(
                &mut stream,
                response.status,
                "application/json",
                &response.body,
                &[],
            )
            .await;
        }
        _ => {
            let _ = write_response(
                &mut stream,
                "405 Method Not Allowed",
                "application/json",
                r#"{"error":"method not allowed"}"#,
                &[("Allow", "POST, DELETE")],
            )
            .await;
        }
    }
}

struct RpcHttpResponse {
    status: &'static str,
    body: String,
}

fn rpc_result(id: Value, result: Value) -> RpcHttpResponse {
    RpcHttpResponse {
        status: "200 OK",
        body: json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        })
        .to_string(),
    }
}

fn rpc_error(
    status: &'static str,
    id: Value,
    code: i32,
    message: impl Into<String>,
) -> RpcHttpResponse {
    RpcHttpResponse {
        status,
        body: json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message.into(),
            },
        })
        .to_string(),
    }
}

async fn handle_rpc(
    body: &[u8],
    grant: &SessionToolGrant,
    tokens: &Arc<TokenRegistry>,
    state_slot: &Arc<OnceLock<Arc<DaemonState>>>,
    runtime: &tokio::runtime::Handle,
) -> RpcHttpResponse {
    let payload: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(error) => {
            return rpc_error(
                "400 Bad Request",
                Value::Null,
                -32700,
                format!("parse error: {error}"),
            );
        }
    };
    let Some(object) = payload.as_object() else {
        return rpc_error(
            "400 Bad Request",
            Value::Null,
            -32600,
            "invalid JSON-RPC request",
        );
    };
    let id = object.get("id").cloned();
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return rpc_error(
            "400 Bad Request",
            id.unwrap_or(Value::Null),
            -32600,
            "missing method",
        );
    };
    if id.is_none() || method.starts_with("notifications/") {
        return RpcHttpResponse {
            status: "202 Accepted",
            body: String::new(),
        };
    }
    let id = id.unwrap_or(Value::Null);
    let params = object
        .get("params")
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));

    match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(MCP_PROTOCOL_VERSION);
            rpc_result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "morino",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            )
        }
        "ping" => rpc_result(id, json!({})),
        "tools/list" => rpc_result(id, json!({ "tools": schema::tool_definitions() })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return rpc_error(
                    "200 OK",
                    id,
                    -32602,
                    "tools/call requires string params.name",
                );
            };
            if !schema::is_known_tool(name) {
                return rpc_error("200 OK", id, -32602, format!("unknown tool: {name}"));
            }
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
            let Some(daemon_state) = state_slot.get().cloned() else {
                return rpc_error("200 OK", id, -32603, "daemon state is not attached yet");
            };
            let tool_name = name.to_owned();
            let grant = grant.clone();
            let tokens = Arc::clone(tokens);
            let outcome = tokio::time::timeout(
                TOOL_TIMEOUT,
                runtime.spawn_blocking(move || {
                    dispatch_tool(&daemon_state, &tokens, &grant, &tool_name, &arguments)
                }),
            )
            .await;
            let tool_result = match outcome {
                Ok(Ok(Ok(value))) => {
                    let pretty =
                        serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
                    json!({
                        "content": [{ "type": "text", "text": pretty }],
                        "structuredContent": value,
                        "isError": false,
                    })
                }
                Ok(Ok(Err(error))) => json!({
                    "content": [{ "type": "text", "text": error.message }],
                    "isError": true,
                }),
                Ok(Err(join_error)) => json!({
                    "content": [{ "type": "text", "text": format!("tool execution failed: {join_error}") }],
                    "isError": true,
                }),
                Err(_) => json!({
                    "content": [{ "type": "text", "text": "tool execution timed out" }],
                    "isError": true,
                }),
            };
            rpc_result(id, tool_result)
        }
        _ => rpc_error("200 OK", id, -32601, format!("method not found: {method}")),
    }
}

struct HttpRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

enum HttpReadError {
    Malformed,
    TooLarge,
    Io,
}

async fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest, HttpReadError> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buffer) {
            break pos;
        }
        if buffer.len() >= MAX_HEADER_BYTES {
            return Err(HttpReadError::TooLarge);
        }
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|_| HttpReadError::Io)?;
        if read == 0 {
            return Err(HttpReadError::Malformed);
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > MAX_HEADER_BYTES && find_header_end(&buffer).is_none() {
            return Err(HttpReadError::TooLarge);
        }
    };

    let head = std::str::from_utf8(&buffer[..header_end]).map_err(|_| HttpReadError::Malformed)?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or(HttpReadError::Malformed)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or(HttpReadError::Malformed)?.to_owned();
    let target = parts.next().ok_or(HttpReadError::Malformed)?.to_owned();
    let _version = parts.next().ok_or(HttpReadError::Malformed)?;

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }

    let mut remainder = buffer.split_off(header_end + 4);
    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    let body = if is_chunked {
        read_chunked_body(stream, &mut remainder).await?
    } else if let Some(raw_len) = headers.get("content-length") {
        let len: usize = raw_len.parse().map_err(|_| HttpReadError::Malformed)?;
        if len > MAX_BODY_BYTES {
            return Err(HttpReadError::TooLarge);
        }
        while remainder.len() < len {
            let read = stream
                .read(&mut chunk)
                .await
                .map_err(|_| HttpReadError::Io)?;
            if read == 0 {
                return Err(HttpReadError::Malformed);
            }
            remainder.extend_from_slice(&chunk[..read]);
        }
        remainder.truncate(len);
        remainder
    } else {
        Vec::new()
    };

    Ok(HttpRequest {
        method,
        target,
        headers,
        body,
    })
}

async fn read_chunked_body(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
) -> Result<Vec<u8>, HttpReadError> {
    let mut out = Vec::new();
    let mut temp = [0u8; 4096];
    loop {
        let line_end = loop {
            if let Some(pos) = find_bytes(buf, b"\r\n") {
                break pos;
            }
            if buf.len() > MAX_BODY_BYTES {
                return Err(HttpReadError::TooLarge);
            }
            let read = stream
                .read(&mut temp)
                .await
                .map_err(|_| HttpReadError::Io)?;
            if read == 0 {
                return Err(HttpReadError::Malformed);
            }
            buf.extend_from_slice(&temp[..read]);
        };
        let size_str =
            std::str::from_utf8(&buf[..line_end]).map_err(|_| HttpReadError::Malformed)?;
        let size_hex = size_str
            .split_once(';')
            .map_or(size_str, |(hex, _)| hex)
            .trim();
        let chunk_len =
            usize::from_str_radix(size_hex, 16).map_err(|_| HttpReadError::Malformed)?;
        buf.drain(..line_end + 2);
        if chunk_len == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(chunk_len) > MAX_BODY_BYTES {
            return Err(HttpReadError::TooLarge);
        }
        while buf.len() < chunk_len + 2 {
            let read = stream
                .read(&mut temp)
                .await
                .map_err(|_| HttpReadError::Io)?;
            if read == 0 {
                return Err(HttpReadError::Malformed);
            }
            buf.extend_from_slice(&temp[..read]);
        }
        out.extend_from_slice(&buf[..chunk_len]);
        buf.drain(..chunk_len + 2);
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    find_bytes(buf, b"\r\n\r\n")
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
    extra_headers: &[(&str, &str)],
) -> std::io::Result<()> {
    let mut header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        header.push_str(&format!("{name}: {value}\r\n"));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body.as_bytes()).await?;
    }
    stream.flush().await
}
