//! Exercise the real daemon endpoint without the desktop's connection manager.
use std::{
    io::Write,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use morino_protocol::{
    ChannelId, ClientIdentity, FrameKind, Hello, Limits, OperationName, OperationRequest,
    OperationResult, Outcome, PROTOCOL_VERSION, Ready, RequestId, decode_payload, deserialize,
    encode, encode_payload,
};
use morino_transport::{Transport, UnixTransport};
use morino_wire::{MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION};

const WAIT: Duration = Duration::from_secs(5);

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn connect(socket: &Path, daemon: &mut Daemon) -> UnixStream {
    let deadline = Instant::now() + WAIT;
    loop {
        match UnixStream::connect(socket) {
            Ok(stream) => return stream,
            Err(error) => {
                assert!(
                    daemon.0.try_wait().unwrap().is_none(),
                    "daemon exited during startup"
                );
                assert!(Instant::now() < deadline, "daemon did not listen: {error}");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn isolated_daemon() -> (tempfile::TempDir, PathBuf, Daemon) {
    let dir = tempfile::Builder::new()
        .prefix("morino-unix-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("run/d.sock");
    let data = dir.path().join("data");
    let daemon = Daemon(
        Command::new(morino_service_tests::daemon_binary())
            .arg("--unix-only")
            .arg("--listen")
            .arg(&socket)
            .env("MORINO_LISTEN_REMOTE", "invalid-for-a-tcp-listener")
            .env("MORINO_HOME", dir.path().join("home"))
            .env("MORINO_UI_DATA_DIR", &data)
            .env("MORINO_SESSION_DIR", data.join("sessions"))
            .env("MORINO_LOG_DIR", data.join("logs"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    (dir, socket, daemon)
}

fn hello_frame(socket: &Path, limits: Limits) -> Vec<u8> {
    encode(
        FrameKind::Hello,
        ChannelId::CONTROL,
        &Hello {
            version: PROTOCOL_VERSION,
            wire_schema_min: MIN_WIRE_SCHEMA_VERSION,
            wire_schema_max: WIRE_SCHEMA_VERSION,
            client: ClientIdentity {
                name: "unix-connections-test".into(),
                version: "1".into(),
            },
            limits,
            credential: Some(morino_bootstrap::read_token(socket).unwrap()),
        },
        &limits,
    )
    .unwrap()
}

#[test]
fn health_requires_authenticated_ready_and_unix_only_refuses_tcp_flags() {
    let (_dir, socket, mut daemon) = isolated_daemon();
    drop(connect(&socket, &mut daemon));
    let probe = || {
        Command::new(morino_service_tests::daemon_binary())
            .args(["health", "--socket"])
            .arg(&socket)
            .output()
            .unwrap()
    };
    assert!(probe().status.success());
    let token_path = morino_bootstrap::token_path(&socket);
    let wrong_token = if std::fs::read_to_string(&token_path).unwrap().trim() == "deadbeef" {
        "baadf00d"
    } else {
        "deadbeef"
    };
    std::fs::write(&token_path, wrong_token).unwrap();
    let refused = probe();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("readiness handshake failed"));
    stop(&mut daemon, &socket);
    assert!(!probe().status.success());

    for flag in ["--listen", "--listen-remote"] {
        let result = Command::new(morino_service_tests::daemon_binary())
            .args(["--unix-only", flag, "tcp://127.0.0.1:0"])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("--unix-only"));
    }
}

#[test]
fn many_idle_and_partial_connections_do_not_prevent_pong_or_signal_shutdown() {
    let (_dir, socket, mut daemon) = isolated_daemon();
    let limits = Limits::default();
    let mut pipe = connect(&socket, &mut daemon);
    let hello = hello_frame(&socket, limits);
    let ping = encode_payload(FrameKind::Ping, ChannelId::CONTROL, b"probe", &limits).unwrap();

    pipe.write_all(&hello[..3]).unwrap();
    pipe.write_all(&[&hello[3..], &ping].concat()).unwrap();
    let mut peer = UnixTransport::from_stream(pipe.try_clone().unwrap());
    assert_ready_and_pong(&mut peer, &limits);
    #[cfg(target_os = "macos")]
    let initial_threads = thread_count(&daemon);

    // Hold both partial handshakes and authenticated idle readers/writers.
    let partial: Vec<_> = (0..24)
        .map(|_| {
            let mut stream = connect(&socket, &mut daemon);
            stream.write_all(&hello[..3]).unwrap();
            stream
        })
        .collect();
    let idle: Vec<_> = (0..24)
        .map(|_| {
            let mut stream = connect(&socket, &mut daemon);
            stream.write_all(&[&hello[..], &ping].concat()).unwrap();
            let mut peer = UnixTransport::from_stream(stream);
            assert_ready_and_pong(&mut peer, &limits);
            peer
        })
        .collect();
    #[cfg(target_os = "macos")]
    {
        let loaded_threads = thread_count(&daemon);
        assert!(
            loaded_threads <= initial_threads + 4,
            "48 additional lanes must not require dedicated threads: {initial_threads} -> {loaded_threads}"
        );
    }
    pipe.write_all(&ping[..3]).unwrap();
    stop(&mut daemon, &socket);
    drop((partial, idle));
}

fn stop(daemon: &mut Daemon, socket: &Path) {
    // SAFETY: the test owns and has not reaped this exact child PID.
    assert_eq!(
        unsafe { libc::kill(daemon.0.id() as libc::pid_t, libc::SIGTERM) },
        0
    );
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "signal must wake accept and partial-frame reads"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(
        status.success(),
        "daemon did not shut down gracefully: {status}"
    );
    assert!(!socket.exists(), "owned endpoint must be removed");
}

#[test]
fn member_observers_send_baselines_without_one_thread_per_stream() {
    use morino_wire::{
        lifecycle::{WireSubscriptionEvent, WireSubscriptionEventBody},
        observe::{OPERATION_OBSERVE_MEMBERS, WireDelivery},
    };

    let (_dir, socket, mut daemon) = isolated_daemon();
    let limits = Limits::default();
    let open = |daemon: &mut Daemon| {
        let pipe = connect(&socket, daemon);
        let mut peer = UnixTransport::from_stream(pipe);
        peer.send(&hello_frame(&socket, limits)).unwrap();
        let frame = peer.receive_timeout(WAIT).unwrap();
        let (header, bytes) = decode_payload(&frame, &limits).unwrap();
        assert_eq!(header.kind, FrameKind::Ready);
        let ready: Ready = deserialize(bytes).unwrap();
        let backend = serde_json::json!({"value": ready.server.backend_id});
        let service =
            serde_json::json!({"backend": backend, "epoch": ready.server.epoch.0.to_string()});
        let request = OperationRequest {
            id: RequestId::new(ready.server.backend_id, ready.server.epoch, 1),
            name: OperationName::new(OPERATION_OBSERVE_MEMBERS).unwrap(),
            arguments: serde_json::json!({
                "kind": "open",
                "request": {"service": service, "sequence": 1},
                "stream": {"service": service, "connection": 1, "subscription": 1, "interest_generation": 1},
                "interest": {"kind": "member_summaries", "backend": backend},
            }),
        };
        peer.send(&encode(FrameKind::Request, ChannelId::CONTROL, &request, &limits).unwrap())
            .unwrap();
        let result = peer.receive_timeout(WAIT).unwrap();
        let (header, bytes) = decode_payload(&result, &limits).unwrap();
        assert_eq!(
            header.kind,
            FrameKind::Result,
            "baseline must follow the open receipt"
        );
        let result: OperationResult = deserialize(bytes).unwrap();
        assert_eq!(result.id, request.id);
        assert!(
            matches!(result.outcome, Outcome::Completed { .. }),
            "{result:?}"
        );
        let event = peer.receive_timeout(WAIT).unwrap();
        let (header, bytes) = decode_payload(&event, &limits).unwrap();
        assert_eq!(header.kind, FrameKind::Event);
        let event: WireSubscriptionEvent = deserialize(bytes).unwrap();
        assert_eq!(event.subscription, 1);
        let WireSubscriptionEventBody::MemberObservation { observation } = event.event else {
            panic!("expected a member baseline");
        };
        assert!(matches!(
            observation.delivery,
            WireDelivery::Baseline { .. }
        ));
        peer
    };
    let mut peers = vec![open(&mut daemon)];
    #[cfg(target_os = "macos")]
    let initial = thread_count(&daemon);
    for _ in 0..20 {
        peers.push(open(&mut daemon));
    }
    #[cfg(target_os = "macos")]
    {
        let loaded = thread_count(&daemon);
        assert!(
            loaded <= initial + 8,
            "20 additional member streams used dedicated threads: {initial} -> {loaded}"
        );
    }
    stop(&mut daemon, &socket);
    drop(peers);
}

fn assert_ready_and_pong(peer: &mut UnixTransport, limits: &Limits) {
    for expected in [FrameKind::Ready, FrameKind::Pong] {
        let frame = peer.receive_timeout(WAIT).unwrap();
        let (header, bytes) = decode_payload(&frame, limits).unwrap();
        assert_eq!(header.kind, expected);
        if expected == FrameKind::Pong {
            assert_eq!(bytes, b"probe");
        }
    }
}

#[cfg(target_os = "macos")]
fn thread_count(daemon: &Daemon) -> usize {
    let output = Command::new("/bin/ps")
        .args(["-M", "-p", &daemon.0.id().to_string()])
        .output()
        .unwrap();
    assert!(output.status.success());
    let count = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .skip(1)
        .count();
    assert!(count > 0);
    eprintln!("daemon thread count: {count}");
    count
}
