#![cfg(unix)]

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use octarium_protocol::{
    ChannelId, FrameKind, Hello, Limits, OPERATION_BACKEND_INFO, OperationName, OperationRequest,
    OperationResult, Outcome, PROTOCOL_VERSION, RequestId, decode_payload, deserialize, encode,
};
use octarium_transport::{Transport, connect_unix, connect_with_reply_timeout};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{
        OPERATION_REGISTRY_REGISTER_PROJECT, OPERATION_REGISTRY_REGISTER_WORKSPACE,
        OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_POLL, WireProjectRegistered,
        WireRegisterProjectRequest, WireRegisterWorkspaceRequest, WireWorkspaceAcquireRequest,
        WireWorkspaceDefinition, WireWorkspacePoll, WireWorkspacePollRequest,
        WireWorkspaceRegistered,
    },
    ids::WirePath,
    pty::{
        OPERATION_PTY_LOOKUP, OPERATION_PTY_OPEN, OPERATION_PTY_READ, OPERATION_PTY_WRITE,
        WirePtyLookup, WirePtyMapping, WirePtyOpen, WirePtyOutput, WirePtyRead, WirePtySize,
        WirePtyWrite,
    },
};
use process_supervisor::{
    control,
    model::{EnvMode, SupervisorConfig, WorkerSpec, WorkerState},
    runtime,
};

struct TestClient {
    transport: Box<dyn Transport>,
    backend_id: String,
    epoch: octarium_protocol::Epoch,
    limits: Limits,
    next_id: u32,
}

impl TestClient {
    fn connect(socket: &Path) -> Self {
        let credential = octarium_bootstrap::read_token(socket).expect("read daemon token");
        let transport = connect_unix(socket).expect("connect daemon socket");
        let hello = Hello {
            version: PROTOCOL_VERSION,
            wire_schema_min: octarium_wire::MIN_WIRE_SCHEMA_VERSION,
            wire_schema_max: WIRE_SCHEMA_VERSION,
            client: octarium_protocol::ClientIdentity {
                name: "supervised-reload-test".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
            limits: Limits::default(),
            credential: Some(credential),
        };
        let (session, transport) =
            connect_with_reply_timeout(transport, &hello, Some(Duration::from_secs(5)))
                .expect("daemon handshake");
        Self {
            transport: Box::new(transport),
            backend_id: session.server.backend_id,
            epoch: session.server.epoch,
            limits: session.limits,
            next_id: 1,
        }
    }

    fn call<R: serde::de::DeserializeOwned>(
        &mut self,
        operation: &str,
        arguments: &impl serde::Serialize,
    ) -> Result<R, String> {
        let id = self.next_id;
        self.next_id += 1;
        let request = OperationRequest {
            id: RequestId::new(self.backend_id.clone(), self.epoch, id as u64),
            name: OperationName::new(operation).expect("valid operation name"),
            arguments: serde_json::to_value(arguments).expect("serialize request"),
        };
        let frame = encode(
            FrameKind::Request,
            ChannelId::CONTROL,
            &request,
            &self.limits,
        )
        .expect("encode request");
        self.transport.send(&frame).expect("send request");
        loop {
            let raw = self
                .transport
                .receive_timeout(Duration::from_secs(10))
                .expect("receive frame");
            let (header, payload) = decode_payload(&raw, &self.limits).expect("decode frame");
            if header.kind != FrameKind::Result {
                continue;
            }
            let result: OperationResult = deserialize(payload).expect("decode operation result");
            if result.id.sequence != id as u64 {
                continue;
            }
            return match result.outcome {
                Outcome::Completed { body } => {
                    serde_json::from_value(body).map_err(|e| format!("decode payload: {e}"))
                }
                Outcome::Failed { error } => Err(format!("{:?}: {}", error.code, error.message)),
                other => Err(format!("unexpected outcome: {other:?}")),
            };
        }
    }
}

fn wait_for_running(state_dir: &Path, socket: &Path, min_starts: u32, timeout: Duration) -> u32 {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(snap) = control::observe(state_dir)
            && snap.runtime() == WorkerState::Running
            && snap.starts() >= min_starts
            && socket.exists()
            && octarium_bootstrap::read_token(socket).is_ok()
            && connect_unix(socket).is_ok()
        {
            return snap.starts();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for supervised daemon (min_starts={min_starts}), last={:?}",
            control::observe(state_dir)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn acquire_workspace(
    client: &mut TestClient,
    workspace: &octarium_wire::ids::WireWorkspaceKey,
) {
    let mut poll: WireWorkspacePoll = client
        .call(
            OPERATION_WORKSPACE_ACQUIRE,
            &WireWorkspaceAcquireRequest {
                schema: WIRE_SCHEMA_VERSION,
                workspace: workspace.clone(),
            },
        )
        .expect("workspace.acquire");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match poll {
            WireWorkspacePoll::Ready { .. } => return,
            WireWorkspacePoll::Pending { ticket } => {
                assert!(Instant::now() < deadline, "workspace.acquire timed out");
                std::thread::sleep(Duration::from_millis(20));
                poll = client
                    .call(
                        OPERATION_WORKSPACE_POLL,
                        &WireWorkspacePollRequest {
                            schema: WIRE_SCHEMA_VERSION,
                            ticket,
                        },
                    )
                    .expect("workspace.poll");
            }
            WireWorkspacePoll::Failed { error, .. } => {
                panic!("workspace.acquire failed: {error:?}");
            }
        }
    }
}

fn read_until_marker(
    client: &mut TestClient,
    target: &octarium_wire::pty::WirePtyTarget,
    mut cursor: u64,
    prefix: &str,
) -> (u64, String) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut acc = String::new();
    while Instant::now() < deadline {
        let out: WirePtyOutput = client
            .call(
                OPERATION_PTY_READ,
                &WirePtyRead {
                    target: target.clone(),
                    cursor,
                },
            )
            .expect("pty.read");
        if !out.bytes.is_empty() {
            acc.push_str(&String::from_utf8_lossy(&out.bytes));
            cursor = out.next;
        }
        for (pos, _) in acc.match_indices(prefix) {
            let rest = &acc[pos + prefix.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && rest.len() > digits.len() {
                return (cursor, digits);
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for marker {prefix:?} in PTY output: {acc:?}");
}

#[test]
fn real_morino_daemon_reload_under_process_supervisor_keeps_live_pty_shell_alive() {
    // Keep Unix socket paths short to stay well inside macOS SUN_LEN (104 bytes).
    let tmp = tempfile::Builder::new()
        .prefix("ms-")
        .tempdir_in("/tmp")
        .expect("short tempdir");
    let state_dir = tmp.path().join("sup");
    let data_dir = tmp.path().join("data");
    let home_dir = tmp.path().join("home");
    let project_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_dir = std::fs::canonicalize(&project_dir).unwrap();
    let daemon_sock = tmp.path().join("d.sock");

    let mut env = BTreeMap::new();
    env.insert(
        "PATH".into(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
    );
    env.insert("HOME".into(), home_dir.display().to_string());
    env.insert("MORINO_UI_DATA_DIR".into(), data_dir.display().to_string());
    env.insert("SHELL".into(), "/bin/sh".into());

    let daemon_bin = PathBuf::from(env!("CARGO_BIN_EXE_morino-daemon"));
    let worker = WorkerSpec::new(
        daemon_bin,
        vec![
            OsString::from("--listen"),
            daemon_sock.clone().into_os_string(),
            OsString::from("--unix-only"),
        ],
    )
    .with_env_mode(EnvMode::Clear(env))
    .with_endpoint(Some(daemon_sock.clone()));
    let config = SupervisorConfig::new(&state_dir, worker).with_autostart(true);

    let sup_thread = std::thread::spawn(move || runtime::serve(config));

    let starts1 = wait_for_running(&state_dir, &daemon_sock, 1, Duration::from_secs(15));
    let mut c1 = TestClient::connect(&daemon_sock);
    let info1: octarium_protocol::BackendInfo = c1
        .call(OPERATION_BACKEND_INFO, &serde_json::json!({}))
        .expect("backend.info v1");

    // Register a project + workspace and open a live shell PTY.
    let project_wire = WirePath::from_path(&project_dir).expect("project path");
    let _proj: WireProjectRegistered = c1
        .call(
            OPERATION_REGISTRY_REGISTER_PROJECT,
            &WireRegisterProjectRequest::new(project_wire.clone(), "reload-proj", None),
        )
        .expect("register project");
    let ws_def = WireWorkspaceDefinition {
        id: "reload-ws".into(),
        project: project_wire,
        checkout: None,
        name: "main".into(),
        sessions: vec![],
    };
    let ws_reg: WireWorkspaceRegistered = c1
        .call(
            OPERATION_REGISTRY_REGISTER_WORKSPACE,
            &WireRegisterWorkspaceRequest::new(ws_def),
        )
        .expect("register workspace");
    acquire_workspace(&mut c1, &ws_reg.workspace);

    let mapping1: WirePtyMapping = c1
        .call(
            OPERATION_PTY_OPEN,
            &WirePtyOpen {
                schema: WIRE_SCHEMA_VERSION,
                workspace: ws_reg.workspace.clone(),
                size: WirePtySize {
                    rows: 24,
                    columns: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                terminal: Some("reload-term".into()),
                agent: None,
            },
        )
        .expect("pty.open v1");
    let target1 = mapping1.target();
    let _: serde_json::Value = c1
        .call(
            OPERATION_PTY_WRITE,
            &WirePtyWrite {
                target: target1.clone(),
                bytes: b"echo \"BEFORE_PID_$$\"\n".to_vec(),
            },
        )
        .expect("pty.write v1");
    let (cursor_after_v1, shell_pid_v1) =
        read_until_marker(&mut c1, &target1, mapping1.next, "BEFORE_PID_");
    drop(c1);

    // Real hot-reload of the morino-daemon binary under process-supervisor!
    let reload_snap = control::reload(&state_dir).expect("supervisor reload");
    assert_eq!(reload_snap.runtime(), WorkerState::Running);
    assert!(
        reload_snap.starts() > starts1,
        "reload must restart the daemon worker (before={starts1}, after={})",
        reload_snap.starts()
    );
    wait_for_running(
        &state_dir,
        &daemon_sock,
        starts1 + 1,
        Duration::from_secs(15),
    );

    // Connect a fresh client to daemon v2 and verify the exact live shell survived!
    let mut c2 = TestClient::connect(&daemon_sock);
    let info2: octarium_protocol::BackendInfo = c2
        .call(OPERATION_BACKEND_INFO, &serde_json::json!({}))
        .expect("backend.info v2");
    assert_ne!(
        info1.epoch, info2.epoch,
        "daemon v2 must have a brand new epoch"
    );

    acquire_workspace(&mut c2, &ws_reg.workspace);
    let mapping2: WirePtyMapping = c2
        .call(
            OPERATION_PTY_LOOKUP,
            &WirePtyLookup {
                schema: WIRE_SCHEMA_VERSION,
                workspace: ws_reg.workspace.clone(),
                terminal: "reload-term".into(),
                agent: None,
            },
        )
        .expect("pty.lookup must find adopted live PTY on daemon v2");
    assert!(
        mapping2.next >= cursor_after_v1,
        "adopted PTY cursor must be monotonic (before={cursor_after_v1}, after={})",
        mapping2.next
    );

    let target2 = mapping2.target();
    let _: serde_json::Value = c2
        .call(
            OPERATION_PTY_WRITE,
            &WirePtyWrite {
                target: target2.clone(),
                bytes: b"echo \"AFTER_PID_$$\"\n".to_vec(),
            },
        )
        .expect("pty.write v2");
    let (_, shell_pid_v2) = read_until_marker(&mut c2, &target2, mapping2.next, "AFTER_PID_");
    assert_eq!(
        shell_pid_v1, shell_pid_v2,
        "the exact same live shell PID must survive a real morino-daemon reload"
    );
    drop(c2);

    control::stop(&state_dir).expect("supervisor stop");
    sup_thread
        .join()
        .expect("supervisor thread join")
        .expect("supervisor clean exit");
}
