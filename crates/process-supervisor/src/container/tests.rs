use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use tokio::{io::AsyncWriteExt, net::UnixStream, sync::watch, task::JoinHandle, time::Instant};

use super::{
    client::{AttachedEvent, AttachedReader, ContainerClient},
    process::ContainerRegistry,
    protocol::{MAX_META_BYTES, Mode, PROTOCOL_VERSION, ServerFrame, WorkerHealth, WorkerStatus},
    server::{ContainerControl, ControlHandler, bind_container_socket, serve},
};

fn start_server(
    dir: &Path,
) -> (
    PathBuf,
    Arc<ContainerRegistry>,
    watch::Sender<bool>,
    JoinHandle<()>,
) {
    let sock = dir.join("container.sock");
    let listener = bind_container_socket(&sock).expect("bind container.sock");
    let registry = Arc::new(ContainerRegistry::new(dir.join("procs")).expect("procs dir"));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let control: ControlHandler = Arc::new(|action, hosted| {
        let health = match action {
            ContainerControl::ShutdownAll => WorkerHealth::Stopped,
            ContainerControl::Observe | ContainerControl::WorkerRestart { .. } => {
                WorkerHealth::Running
            }
        };
        Ok(WorkerStatus {
            protocol: PROTOCOL_VERSION.to_owned(),
            health,
            detail: None,
            hosted_procs: hosted,
        })
    });
    let task_sock = sock.clone();
    let task_reg = Arc::clone(&registry);
    let task = tokio::spawn(async move {
        serve(&task_sock, listener, task_reg, control, shutdown_rx).await;
    });
    (sock, registry, shutdown_tx, task)
}

#[tokio::test]
async fn pty_survives_client_disconnect_and_reattaches_without_loss() {
    let dir = tempfile::tempdir().unwrap();
    let (sock, _reg, shutdown_tx, task) = start_server(dir.path());
    let client = ContainerClient::connect(&sock);

    let summary = client
        .proc_spawn(
            "pty-1",
            "shell",
            Mode::Pty {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            vec!["/bin/sh".into(), "-c".into(), "cat".into()],
            dir.path().display().to_string(),
            vec![],
            b"v1",
        )
        .await
        .unwrap();
    assert!(summary.running);

    let (_s, mut stream) = client.proc_attach("pty-1", 0).await.unwrap();
    stream.write(b"HELLO_BEFORE\n").await.unwrap();
    let mut cursor = 0u64;
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains("HELLO_BEFORE") {
        let ev = tokio::time::timeout(Duration::from_secs(5), stream.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let AttachedEvent::Stdout { next, data, .. } = ev {
            cursor = next;
            seen.extend(data);
        }
    }
    stream.detach().await.unwrap();

    let cp = client
        .proc_checkpoint("pty-1", cursor, b"meta-after")
        .await
        .unwrap();
    assert!(cp.clean_handoff);

    let list = client.proc_list().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "pty-1");
    assert_eq!(list[0].label, "shell");

    let (reattached, mut stream2) = client.proc_attach("pty-1", cursor).await.unwrap();
    assert!(
        !reattached.clean_handoff,
        "attach clears clean_handoff flag"
    );
    stream2.write(b"HELLO_AFTER\n").await.unwrap();
    let mut after = Vec::new();
    while !String::from_utf8_lossy(&after).contains("HELLO_AFTER") {
        let ev = tokio::time::timeout(Duration::from_secs(5), stream2.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let AttachedEvent::Stdout { gap, data, .. } = ev {
            assert!(!gap);
            after.extend(data);
        }
    }
    stream2.detach().await.unwrap();
    client.proc_close("pty-1", 300).await.unwrap();
    let _ = shutdown_tx.send(true);
    let _ = task.await;
    assert!(!sock.exists(), "container socket cleaned up on shutdown");
}

#[tokio::test]
async fn pipes_backpressure_drains_all_200_jsonl_lines_before_exit() {
    let dir = tempfile::tempdir().unwrap();
    let (sock, _reg, shutdown_tx, task) = start_server(dir.path());
    let client = ContainerClient::connect(&sock);

    let script = "i=1; while [ $i -le 200 ]; do printf '{\"n\":%d,\"pad\":\"xxxxxxxxxxxxxxxxxxxxxxxx\"}\\n' $i; i=$((i+1)); done";
    client
        .proc_spawn(
            "pipes-1",
            "worker-child",
            Mode::Pipes {
                stdout_limit_bytes: 4096,
            },
            vec!["/bin/sh".into(), "-c".into(), script.into()],
            dir.path().display().to_string(),
            vec![],
            b"{}",
        )
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(80)).await;

    let (_s, mut stream) = client.proc_attach("pipes-1", 0).await.unwrap();
    let mut out = Vec::new();
    let mut exited = false;
    while !exited {
        let ev = tokio::time::timeout(Duration::from_secs(10), stream.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AttachedEvent::Stdout {
                next, gap, data, ..
            } => {
                assert!(!gap, "backpressure must never drop bytes");
                out.extend(data);
                stream.ack(next).await.unwrap();
            }
            AttachedEvent::Stderr(_) => {}
            AttachedEvent::Exited(code) => {
                assert_eq!(code, Some(0));
                exited = true;
            }
        }
    }
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 200);
    for (idx, line) in lines.iter().enumerate() {
        let val: Value = serde_json::from_str(line).unwrap();
        assert_eq!(val["n"].as_u64(), Some((idx + 1) as u64));
    }

    let _ = shutdown_tx.send(true);
    let _ = task.await;
}

#[tokio::test]
async fn checkpoint_updates_meta_and_rejects_oversized_payload() {
    let dir = tempfile::tempdir().unwrap();
    let (sock, _reg, shutdown_tx, task) = start_server(dir.path());
    let client = ContainerClient::connect(&sock);

    let oversize = vec![b'a'; MAX_META_BYTES + 1];
    let err = client
        .proc_spawn(
            "bad-meta",
            "",
            Mode::Pipes {
                stdout_limit_bytes: 4096,
            },
            vec!["/bin/sh".into(), "-c".into(), "cat".into()],
            dir.path().display().to_string(),
            vec![],
            &oversize,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "meta_too_large");

    client
        .proc_spawn(
            "ok-meta",
            "worker",
            Mode::Pipes {
                stdout_limit_bytes: 4096,
            },
            vec!["/bin/sh".into(), "-c".into(), "cat".into()],
            dir.path().display().to_string(),
            vec![],
            b"initial",
        )
        .await
        .unwrap();

    let cp_err = client
        .proc_checkpoint("ok-meta", 0, &oversize)
        .await
        .unwrap_err();
    assert_eq!(cp_err.code, "meta_too_large");

    let cp = client
        .proc_checkpoint("ok-meta", 0, b"updated")
        .await
        .unwrap();
    assert!(cp.clean_handoff);
    assert_eq!(cp.meta_b64, "dXBkYXRlZA==");

    let observed = client.worker_observe().await.unwrap();
    assert_eq!(observed.health, WorkerHealth::Running);
    assert_eq!(observed.hosted_procs, 1);

    let restarted = client.worker_restart(true).await.unwrap();
    assert_eq!(restarted.health, WorkerHealth::Running);
    assert_eq!(restarted.hosted_procs, 1);

    let _ = shutdown_tx.send(true);
    let _ = task.await;
}

#[tokio::test]
async fn shutdown_all_terminates_hosted_processes_and_cleans_runtime_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let (sock, registry, shutdown_tx, task) = start_server(dir.path());
    let client = ContainerClient::connect(&sock);

    let s = client
        .proc_spawn(
            "sleeper",
            "bg",
            Mode::Pipes {
                stdout_limit_bytes: 4096,
            },
            vec!["/bin/sh".into(), "-c".into(), "sleep 60".into()],
            dir.path().display().to_string(),
            vec![],
            b"",
        )
        .await
        .unwrap();
    let rdir = PathBuf::from(&s.runtime_dir);
    assert!(rdir.is_dir());

    registry.shutdown_all().await;
    assert_eq!(registry.count(), 0);
    assert!(!rdir.exists());

    let _ = shutdown_tx.send(true);
    let _ = task.await;
}

#[tokio::test]
async fn attached_reader_recv_is_cancel_safe_across_partial_large_frame() {
    let (client_stream, server_stream) = UnixStream::pair().unwrap();
    let (read_half, _write_half) = client_stream.into_split();
    let (_server_read, mut server_write) = server_stream.into_split();
    let mut reader = AttachedReader::from_read_half(read_half);

    let payload: Vec<u8> = (0..32 * 1024).map(|i| (i % 251) as u8).collect();
    let frame = ServerFrame::Stdout {
        first: 0,
        next: payload.len() as u64,
        gap: false,
        data_b64: STANDARD.encode(&payload),
    };
    let mut line = serde_json::to_vec(&frame).unwrap();
    line.push(b'\n');
    let split = 4 * 1024;

    server_write.write_all(&line[..split]).await.unwrap();
    server_write.flush().await.unwrap();

    let cancelled = tokio::select! {
        _ = reader.recv() => panic!("recv completed before frame finished"),
        () = tokio::time::sleep(Duration::from_millis(20)) => true,
    };
    assert!(cancelled);

    let remainder = line[split..].to_vec();
    let writer = tokio::spawn(async move {
        server_write.write_all(&remainder).await.unwrap();
        server_write.shutdown().await.unwrap();
    });

    match reader.recv().await.unwrap() {
        Some(AttachedEvent::Stdout {
            first,
            next,
            gap,
            data,
        }) => {
            assert_eq!(first, 0);
            assert_eq!(next, payload.len() as u64);
            assert!(!gap);
            assert_eq!(data, payload);
        }
        Some(AttachedEvent::Stderr(_)) => panic!("expected Stdout frame, got Stderr"),
        Some(AttachedEvent::Exited(code)) => {
            panic!("expected Stdout frame, got Exited({code:?})")
        }
        None => panic!("expected Stdout frame, got EOF"),
    }
    writer.await.unwrap();
}

#[tokio::test]
async fn server_attach_handles_large_client_write_without_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let (sock, _reg, shutdown_tx, task) = start_server(dir.path());
    let client = ContainerClient::connect(&sock);

    let summary = client
        .proc_spawn(
            "cat-large",
            "shell",
            Mode::Pipes {
                stdout_limit_bytes: 64 * 1024,
            },
            vec!["/bin/sh".into(), "-c".into(), "cat".into()],
            dir.path().display().to_string(),
            vec![],
            b"",
        )
        .await
        .unwrap();

    let (_attached, mut stream) = client.proc_attach(&summary.id, 0).await.unwrap();
    let payload: Vec<u8> = (0..32 * 1024).map(|i| (i % 251) as u8).collect();
    stream.write(&payload).await.unwrap();

    let mut received = Vec::with_capacity(payload.len());
    let deadline = Instant::now() + Duration::from_secs(5);
    while received.len() < payload.len() {
        let ev = tokio::time::timeout_at(deadline, stream.recv())
            .await
            .expect("timed out waiting for echoed payload")
            .unwrap()
            .expect("unexpected EOF");
        if let AttachedEvent::Stdout { data, .. } = ev {
            received.extend_from_slice(&data);
        }
    }
    assert_eq!(received, payload);

    let _ = stream.detach().await;
    let _ = shutdown_tx.send(true);
    let _ = task.await;
}
