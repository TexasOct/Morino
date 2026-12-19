//! Unix-socket server exposing the frozen `supervisor.v2` container protocol.
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{Semaphore, watch},
};

use super::process::{ContainerRegistry, HostedProc, ProcCommand};
use super::protocol::{
    ClientFrame, PROTOCOL_VERSION, Request, Response, ServerFrame, WorkerHealth, WorkerStatus,
};
use crate::fs_guard::prepare_private_socket_path;

const MAX_CONCURRENT_CONNECTIONS: usize = 32;

/// Lifecycle actions requested by a connected worker over `container.sock`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerControl {
    WorkerRestart { planned: bool },
    Observe,
    ShutdownAll,
}

/// Callback bridging `container.sock` lifecycle requests back to the supervisor loop.
pub type ControlHandler =
    Arc<dyn Fn(ContainerControl, usize) -> Result<WorkerStatus, String> + Send + Sync>;

/// Bind `socket_path` safely (same-UID check, never unlinks live sockets or non-sockets).
pub fn bind_container_socket(socket_path: &Path) -> io::Result<UnixListener> {
    prepare_private_socket_path(socket_path)?;
    let listener = UnixListener::bind(socket_path)?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Serve `supervisor.v2` container requests until `shutdown_rx` turns `true`.
/// Removes `socket_path` on exit.
pub async fn serve(
    socket_path: &Path,
    listener: UnixListener,
    registry: Arc<ContainerRegistry>,
    control: ControlHandler,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
                            continue;
                        };
                        let r = Arc::clone(&registry);
                        let c = Arc::clone(&control);
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _ = handle_connection(stream, r, c).await;
                        });
                    }
                    Err(_) => break,
                }
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }
    registry.shutdown_all().await;
    let _ = fs::remove_file(socket_path);
}

async fn write_json_line(
    writer: &mut (impl AsyncWriteExt + Unpin),
    value: &impl serde::Serialize,
) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

async fn handle_connection(
    stream: UnixStream,
    registry: Arc<ContainerRegistry>,
    control: ControlHandler,
) -> io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 {
        return Ok(());
    }
    let request: Request = match serde_json::from_str(&line) {
        Ok(r) => r,
        Err(e) => {
            return write_json_line(
                &mut write_half,
                &Response::err("invalid_request", format!("decode error: {e}")),
            )
            .await;
        }
    };

    match request {
        Request::ProcSpawn {
            id,
            label,
            mode,
            argv,
            cwd,
            env,
            meta_b64,
        } => {
            let reply = match registry
                .spawn(id, label, mode, argv, cwd, env, meta_b64)
                .await
            {
                Ok(summary) => Response::ok(summary),
                Err(e) => Response::err(e.code, e.detail),
            };
            write_json_line(&mut write_half, &reply).await
        }
        Request::ProcList => {
            let list = registry.list();
            write_json_line(&mut write_half, &Response::ok(list)).await
        }
        Request::ProcCheckpoint {
            id,
            ack_cursor,
            meta_b64,
        } => {
            let reply = registry
                .get(&id)
                .and_then(|p| p.checkpoint(ack_cursor, meta_b64))
                .map_or_else(|e| Response::err(e.code, e.detail), Response::ok);
            write_json_line(&mut write_half, &reply).await
        }
        Request::ProcClose { id, graceful_ms } => {
            let reply = match registry
                .close(&id, Duration::from_millis(graceful_ms))
                .await
            {
                Ok(exit_code) => Response::ok(serde_json::json!({ "exit_code": exit_code })),
                Err(e) => Response::err(e.code, e.detail),
            };
            write_json_line(&mut write_half, &reply).await
        }
        Request::WorkerRestart { planned } => {
            let hosted = registry.count();
            let result = tokio::task::spawn_blocking(move || {
                control(ContainerControl::WorkerRestart { planned }, hosted)
            })
            .await;
            let reply = match result {
                Ok(Ok(status)) => Response::ok(status),
                Ok(Err(detail)) => Response::err("control_failed", detail),
                Err(e) => Response::err("control_failed", e.to_string()),
            };
            write_json_line(&mut write_half, &reply).await
        }
        Request::WorkerObserve => {
            let hosted = registry.count();
            let result =
                tokio::task::spawn_blocking(move || control(ContainerControl::Observe, hosted))
                    .await;
            let reply = match result {
                Ok(Ok(status)) => Response::ok(status),
                Ok(Err(detail)) => Response::err("control_failed", detail),
                Err(e) => Response::err("control_failed", e.to_string()),
            };
            write_json_line(&mut write_half, &reply).await
        }
        Request::ShutdownAll => {
            let hosted = registry.count();
            let status = WorkerStatus {
                protocol: PROTOCOL_VERSION.to_owned(),
                health: WorkerHealth::Stopped,
                detail: None,
                hosted_procs: hosted,
            };
            let result =
                tokio::task::spawn_blocking(move || control(ContainerControl::ShutdownAll, hosted))
                    .await;
            let reply = match result {
                Ok(Ok(_)) => Response::ok(status),
                Ok(Err(detail)) => Response::err("control_failed", detail),
                Err(e) => Response::err("control_failed", e.to_string()),
            };
            write_json_line(&mut write_half, &reply).await
        }
        Request::ProcAttach { id, from_cursor } => {
            let proc = match registry.get(&id) {
                Ok(p) => p,
                Err(e) => {
                    return write_json_line(
                        &mut write_half,
                        &Response::err(e.code, e.detail),
                    )
                    .await;
                }
            };
            proc.mark_attached();
            let summary = proc.summary();
            write_json_line(&mut write_half, &Response::ok(summary)).await?;
            serve_attach(proc, from_cursor, reader, write_half).await
        }
    }
}

async fn serve_attach(
    proc: Arc<HostedProc>,
    mut cursor: u64,
    mut reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    mut write_half: tokio::net::unix::OwnedWriteHalf,
) -> io::Result<()> {
    let mut stderr_seen = 0u64;
    let mut exit_sent = false;
    let mut line = String::new();

    loop {
        loop {
            let (first, next, gap, data) = proc.read_stdout(cursor, 64 * 1024);
            if gap || !data.is_empty() {
                cursor = next;
                let frame = ServerFrame::Stdout {
                    first,
                    next,
                    gap,
                    data_b64: B64.encode(&data),
                };
                if write_json_line(&mut write_half, &frame).await.is_err() {
                    return Ok(());
                }
                if data.is_empty() {
                    break;
                }
            } else {
                break;
            }
        }
        let (new_total, err_chunks) = proc.read_stderr(stderr_seen);
        if new_total > stderr_seen {
            stderr_seen = new_total;
            for chunk in err_chunks {
                let frame = ServerFrame::Stderr {
                    data_b64: B64.encode(&chunk),
                };
                if write_json_line(&mut write_half, &frame).await.is_err() {
                    return Ok(());
                }
            }
        }
        if !exit_sent && !proc.is_running() && proc.stdout_eof() && cursor >= proc.next_cursor() {
            exit_sent = true;
            let frame = ServerFrame::Exited {
                code: proc.exit_code(),
            };
            if write_json_line(&mut write_half, &frame).await.is_err() {
                return Ok(());
            }
        }

        let notified = proc.output_notify.notified();
        line.clear();
        tokio::select! {
            () = notified => {}
            read_res = reader.read_line(&mut line) => {
                match read_res {
                    Ok(0) | Err(_) => return Ok(()),
                    Ok(_) => {
                        let Ok(frame) = serde_json::from_str::<ClientFrame>(&line) else {
                            continue;
                        };
                        match frame {
                            ClientFrame::Write { data_b64 } => {
                                if let Ok(data) = B64.decode(data_b64.as_bytes()) {
                                    let _ = proc.tx.send(ProcCommand::Write(data)).await;
                                }
                            }
                            ClientFrame::Resize { rows, cols, pixel_width, pixel_height } => {
                                let _ = proc.tx.send(ProcCommand::Resize { rows, cols, pixel_width, pixel_height }).await;
                            }
                            ClientFrame::Ack { cursor: ack } => {
                                proc.ack(ack);
                            }
                            ClientFrame::Signal { sig } => {
                                let _ = proc.tx.send(ProcCommand::Signal(sig)).await;
                            }
                            ClientFrame::Detach => {
                                return Ok(());
                            }
                        }
                    }
                }
            }
            () = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
    }
}
