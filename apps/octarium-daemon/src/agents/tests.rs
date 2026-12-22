use super::*;

#[test]
fn the_daemon_registers_every_built_in_agent() {
    let registry = registry();
    assert_eq!(registry.len(), 4);
    for key in [
        octarium_pi::agent::KEY,
        octarium_codex::KEY,
        octarium_claude::KEY,
        products::agy::KEY,
    ] {
        let key = AgentKey::new(key);
        assert!(registry.contains(&key), "{} is registered", key.as_str());
        let profile = &registry.registration(&key).unwrap().profile;
        for capability in [
            octarium_agent_protocol::Capability::QueueFollowUp,
            octarium_agent_protocol::Capability::QueueControl,
        ] {
            assert!(
                profile.capabilities().supports(capability),
                "{} must support {capability:?}",
                key.as_str()
            );
        }
        assert!(
            registry.registration(&key).is_ok(),
            "{} has a profile, factory and catalog",
            key.as_str()
        );
    }
}

#[test]
fn the_claude_product_ships_its_catalog_profile_and_observation_port() {
    let registry = registry();
    let key = AgentKey::new(octarium_claude::KEY);
    let registration = registry.registration(&key).expect("registered claude");
    assert!(
        registration.catalog.is_some(),
        "claude has an offline catalog"
    );
    let capabilities = registration.profile.capabilities();
    for capability in [
        octarium_agent_protocol::Capability::StreamingDeltas,
        octarium_agent_protocol::Capability::SavedHistory,
        octarium_agent_protocol::Capability::Approvals,
        octarium_agent_protocol::Capability::OfflineModelCatalog,
        octarium_agent_protocol::Capability::SubagentEvents,
        octarium_agent_protocol::Capability::SubagentControl,
    ] {
        assert!(
            capabilities.supports(capability),
            "claude declares {capability:?}"
        );
    }
    assert_eq!(registration.profile.identity().display_name, "Claude Code");
    // The profile allocates its own inspection requests and refuses steering.
    let target = octarium_domain::session::subagents::observation::ObservationTarget {
        identity: octarium_domain::session::subagents::observation::ObservationIdentity {
            owner_session_uuid: "native-session".into(),
            provider_id: "claude".into(),
            run_id: "run".into(),
            node_id: "run".into(),
        },
        epoch: "claude:native-session:1".into(),
    };
    let request = registration
        .profile
        .new_subagent_inspection(
            octarium_domain::session::subagents::SubagentInspectionTarget::Observation(
                target.clone(),
            ),
            25,
        )
        .expect("inspection request");
    assert!(request.request_id().len() > 8);
    let steering = registration
        .profile
        .new_subagent_steering(target, "more detail please".into())
        .expect("steering request");
    assert!(steering.request_id.starts_with("claude-steer-"));
    assert_eq!(steering.message, "more detail please");
}

#[test]
fn the_daemon_runtime_builds_from_its_registry() {
    let _dependencies = dependencies();
}

#[test]
fn antigravity_exposes_host_enforced_turbo_auto_approve_mode() {
    let registry = registry();
    let key = AgentKey::new(products::agy::KEY);
    let registration = registry.registration(&key).expect("registered agy");
    assert!(
        registration
            .profile
            .capabilities()
            .supports(octarium_agent_protocol::Capability::AutoApproveMode)
    );
    let auto = registration
        .profile
        .auto_approve_mode()
        .expect("agy auto-approve mode");
    assert_eq!(auto.value, "turbo");
    assert_eq!(auto.label, "Turbo");
    assert_eq!(auto.companion_mode.as_deref(), Some("auto"));
    assert_eq!(auto.restricted_modes, vec!["plan"]);
}

fn start_test_container(
    dir: &std::path::Path,
) -> (
    std::path::PathBuf,
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
) {
    use process_supervisor::container::{
        process::ContainerRegistry,
        protocol::{PROTOCOL_VERSION, WorkerHealth, WorkerStatus},
        server::{ControlHandler, bind_container_socket, serve},
    };
    let sock = dir.join("container.sock");
    let listener = bind_container_socket(&sock).expect("bind container.sock");
    let registry = Arc::new(ContainerRegistry::new(dir.join("procs")).expect("procs dir"));
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let control: ControlHandler = Arc::new(|_action, hosted| {
        Ok(WorkerStatus {
            protocol: PROTOCOL_VERSION.to_owned(),
            health: WorkerHealth::Running,
            detail: None,
            hosted_procs: hosted,
        })
    });
    let srv_sock = sock.clone();
    let srv_reg = Arc::clone(&registry);
    let task = tokio::spawn(async move {
        serve(&srv_sock, listener, srv_reg, control, shutdown_rx).await;
    });
    (sock, shutdown_tx, task)
}

fn drain_host_until(
    host: &mut dyn octarium_agent_protocol::AgentRuntimeHost,
    until: impl Fn(&octarium_agent_protocol::AgentEvent) -> bool,
    label: &str,
) -> Vec<octarium_agent_protocol::AgentEvent> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut seen = Vec::new();
    while std::time::Instant::now() < deadline {
        for envelope in host.poll() {
            let done = until(&envelope.kind);
            seen.push(envelope.kind);
            if done {
                return seen;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {label}: {seen:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervised_claude_survives_daemon_handoff_and_continues_live_session() {
    use octarium_agent_protocol::{
        AgentEvent, AgentLaunchRequest, AgentRuntimeHost, PromptDelivery, SessionIntent,
        process_host::ProcessHost,
    };
    use octarium_domain::{SessionId, session::event::SessionEvent};
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let (sock, shutdown_tx, server) = start_test_container(dir.path());
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agents/claude/tests/support/claude.mjs")
        .canonicalize()
        .unwrap();
    let launcher = dir.path().join("claude");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexec node '{}' normal \"$@\"\n",
            script.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();

    let client = process_supervisor::container::client::ContainerClient::connect(&sock);
    let rt_handle = tokio::runtime::Handle::current();
    let session_id = SessionId::new("claude-sup-test");

    // Daemon v1: spawn Claude under supervisor and complete Turn 1.
    let ph1 = Arc::new(process_host::SupervisorProcessHost::new(
        client.clone(),
        rt_handle.clone(),
    ));
    let config1 = octarium_claude::ClaudeConfig::new(&launcher)
        .with_native_home(home.path())
        .with_startup_timeout(std::time::Duration::from_secs(15))
        .with_process_host(Arc::clone(&ph1) as Arc<dyn ProcessHost>);
    let mut host1 = octarium_claude::ClaudeHost::new(config1);
    let req1 = AgentLaunchRequest::new(session_id.clone(), workspace.path());
    let started1 = tokio::task::spawn_blocking(move || {
        let res = host1.start(req1).expect("start claude v1");
        (host1, res)
    })
    .await
    .unwrap();
    let (mut host1, started1) = started1;

    host1
        .send(
            &session_id,
            SessionIntent::Prompt {
                text: "hello first".into(),
                delivery: PromptDelivery::Now,
                images: vec![],
            },
        )
        .expect("send turn 1");
    drain_host_until(
        &mut host1,
        |ev| matches!(ev, AgentEvent::Session(SessionEvent::AgentEnd { .. })),
        "claude turn 1 end",
    );

    let list_before = client.proc_list().await.unwrap();
    assert_eq!(list_before.len(), 1);
    assert_eq!(list_before[0].mode_kind, "pipes");
    let pid1 = list_before[0].pid;

    // Daemon v1: freeze & checkpoint (simulating SIGTERM reload) and stop host1.
    let ph1_handoff = Arc::clone(&ph1);
    let host1 = tokio::task::spawn_blocking(move || {
        ph1_handoff.begin_handoff();
        let _ = host1.stop(&session_id, std::time::Duration::from_secs(2));
        host1
    })
    .await
    .unwrap();
    drop(host1);
    drop(ph1);

    let list_handoff = client.proc_list().await.unwrap();
    assert_eq!(list_handoff.len(), 1);
    assert!(list_handoff[0].running);
    assert!(list_handoff[0].clean_handoff);
    assert_eq!(list_handoff[0].pid, pid1);

    // Daemon v2: inventory and adopt the exact live Claude process.
    let ph2 = Arc::new(process_host::SupervisorProcessHost::new(
        client.clone(),
        rt_handle,
    ));
    assert_eq!(ph2.load_handoff_inventory().await, 1);
    let config2 = octarium_claude::ClaudeConfig::new(&launcher)
        .with_native_home(home.path())
        .with_startup_timeout(std::time::Duration::from_secs(15))
        .with_process_host(Arc::clone(&ph2) as Arc<dyn ProcessHost>);
    let mut host2 = octarium_claude::ClaudeHost::new(config2);
    let session_id2 = SessionId::new("claude-sup-test");
    let req2 = AgentLaunchRequest::new(session_id2.clone(), workspace.path())
        .resuming(started1.native.locator.clone());
    let (mut host2, _started2) = tokio::task::spawn_blocking(move || {
        let res = host2.start(req2).expect("adopt claude v2");
        (host2, res)
    })
    .await
    .unwrap();

    host2
        .send(
            &session_id2,
            SessionIntent::Prompt {
                text: "plain follow up".into(),
                delivery: PromptDelivery::Now,
                images: vec![],
            },
        )
        .expect("send turn 2");
    drain_host_until(
        &mut host2,
        |ev| matches!(ev, AgentEvent::Session(SessionEvent::AgentEnd { .. })),
        "claude turn 2 end",
    );

    let list_after = client.proc_list().await.unwrap();
    assert_eq!(list_after.len(), 1);
    assert_eq!(
        list_after[0].pid, pid1,
        "must continue the exact same Claude PID"
    );

    // Explicit stop terminates the supervised child.
    tokio::task::spawn_blocking(move || {
        let _ = host2.stop(&session_id2, std::time::Duration::from_secs(2));
    })
    .await
    .unwrap();
    assert!(client.proc_list().await.unwrap().is_empty());

    let _ = shutdown_tx.send(true);
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervised_acp_survives_daemon_handoff_without_cancel_request() {
    use octarium_acp::{
        AcpAgentConfig,
        agent::{AcpHost, Product},
    };
    use octarium_agent_protocol::{
        AgentEvent, AgentLaunchRequest, AgentRuntimeHost, PromptDelivery, SessionIntent,
        process_host::ProcessHost,
    };
    use octarium_domain::{SessionId, session::event::SessionEvent};

    let dir = tempfile::tempdir().unwrap();
    let (sock, shutdown_tx, server) = start_test_container(dir.path());
    let workspace = tempfile::tempdir().unwrap();
    let method_log = dir.path().join("methods.log");
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agents/acp/tests/support/agent.py")
        .canonicalize()
        .unwrap();
    let config = AcpAgentConfig::new("python3")
        .arg(script.display().to_string())
        .arg("normal")
        .env(
            "MORINO_ACP_FIXTURE_METHOD_LOG",
            method_log.display().to_string(),
        );
    const TEST_PRODUCT: Product = Product::new("acp-sup-test", ".acp-sup-test", None, &["PATH"]);

    let client = process_supervisor::container::client::ContainerClient::connect(&sock);
    let rt_handle = tokio::runtime::Handle::current();
    let session_id = SessionId::new("acp-sup-session");

    // Daemon v1: spawn ACP under supervisor and complete Turn 1.
    let ph1 = Arc::new(process_host::SupervisorProcessHost::new(
        client.clone(),
        rt_handle.clone(),
    ));
    let mut host1 = AcpHost::new(TEST_PRODUCT, config.clone())
        .with_runtime(rt_handle.clone())
        .with_process_host(Arc::clone(&ph1) as Arc<dyn ProcessHost>);
    let req1 = AgentLaunchRequest::new(session_id.clone(), workspace.path());
    let (mut host1, started1) = tokio::task::spawn_blocking(move || {
        let res = host1.start(req1).expect("start acp v1");
        (host1, res)
    })
    .await
    .unwrap();

    host1
        .send(
            &session_id,
            SessionIntent::Prompt {
                text: "hello acp 1".into(),
                delivery: PromptDelivery::Now,
                images: vec![],
            },
        )
        .expect("send acp turn 1");
    drain_host_until(
        &mut host1,
        |ev| matches!(ev, AgentEvent::Session(SessionEvent::AgentEnd { .. })),
        "acp turn 1 end",
    );

    let list_before = client.proc_list().await.unwrap();
    assert_eq!(list_before.len(), 1);
    let pid1 = list_before[0].pid;

    // Planned handoff freezes stdin before stopping host1 so `$/cancel_request` is blocked.
    let ph1_handoff = Arc::clone(&ph1);
    tokio::task::spawn_blocking(move || {
        ph1_handoff.begin_handoff();
        let _ = host1.stop(&session_id, std::time::Duration::from_secs(2));
    })
    .await
    .unwrap();
    drop(ph1);

    let list_handoff = client.proc_list().await.unwrap();
    assert_eq!(list_handoff.len(), 1);
    assert!(list_handoff[0].running);
    assert!(list_handoff[0].clean_handoff);
    assert_eq!(list_handoff[0].pid, pid1);

    // Daemon v2: adopt the live ACP process without sending a second initialize or cancel.
    let ph2 = Arc::new(process_host::SupervisorProcessHost::new(
        client.clone(),
        rt_handle.clone(),
    ));
    assert_eq!(ph2.load_handoff_inventory().await, 1);
    let mut host2 = AcpHost::new(TEST_PRODUCT, config)
        .with_runtime(rt_handle)
        .with_process_host(Arc::clone(&ph2) as Arc<dyn ProcessHost>);
    let session_id2 = SessionId::new("acp-sup-session");
    let req2 = AgentLaunchRequest::new(session_id2.clone(), workspace.path())
        .resuming(started1.native.locator.clone());
    let (mut host2, _started2) = tokio::task::spawn_blocking(move || {
        let res = host2.start(req2).expect("adopt acp v2");
        (host2, res)
    })
    .await
    .unwrap();

    host2
        .send(
            &session_id2,
            SessionIntent::Prompt {
                text: "hello acp 2".into(),
                delivery: PromptDelivery::Now,
                images: vec![],
            },
        )
        .expect("send acp turn 2");
    drain_host_until(
        &mut host2,
        |ev| matches!(ev, AgentEvent::Session(SessionEvent::AgentEnd { .. })),
        "acp turn 2 end",
    );

    let list_after = client.proc_list().await.unwrap();
    assert_eq!(list_after.len(), 1);
    assert_eq!(
        list_after[0].pid, pid1,
        "must continue the exact same ACP PID"
    );

    let methods = std::fs::read_to_string(&method_log).unwrap_or_default();
    let parsed_methods: Vec<String> = methods
        .lines()
        .filter_map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .and_then(|v| {
                    v.get("method")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
        })
        .collect();
    let init_count = parsed_methods
        .iter()
        .filter(|m| m.as_str() == "initialize")
        .count();
    assert_eq!(
        init_count, 1,
        "adopted ACP session must not re-initialize: {methods}"
    );
    assert!(
        !parsed_methods.iter().any(|m| m.contains("cancel")),
        "handoff freeze must prevent $/cancel_request on retiring drop: {methods}"
    );

    tokio::task::spawn_blocking(move || {
        let _ = host2.stop(&session_id2, std::time::Duration::from_secs(2));
    })
    .await
    .unwrap();
    assert!(client.proc_list().await.unwrap().is_empty());

    let _ = shutdown_tx.send(true);
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unplanned_crash_reaps_orphan_pipes_safely() {
    use process_supervisor::container::protocol::Mode;

    let dir = tempfile::tempdir().unwrap();
    let (sock, shutdown_tx, server) = start_test_container(dir.path());
    let client = process_supervisor::container::client::ContainerClient::connect(&sock);
    client
        .proc_spawn(
            "orphan-pipe",
            "claude",
            Mode::Pipes {
                stdout_limit_bytes: 4096,
            },
            vec!["/bin/sh".into(), "-c".into(), "sleep 60".into()],
            dir.path().display().to_string(),
            vec![],
            b"{}",
        )
        .await
        .unwrap();
    assert_eq!(client.proc_list().await.unwrap().len(), 1);
    assert!(!client.proc_list().await.unwrap()[0].clean_handoff);

    let ph =
        process_host::SupervisorProcessHost::new(client.clone(), tokio::runtime::Handle::current());
    assert_eq!(ph.load_handoff_inventory().await, 0);
    assert!(
        client.proc_list().await.unwrap().is_empty(),
        "unplanned crash orphan must be reaped cleanly"
    );

    let _ = shutdown_tx.send(true);
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervised_codex_survives_daemon_handoff_and_continues_live_session() {
    use octarium_agent_protocol::{
        AgentEvent, AgentLaunchRequest, AgentRuntimeHost, PromptDelivery, SessionIntent,
        process_host::ProcessHost,
    };
    use octarium_domain::{SessionId, session::event::SessionEvent};
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let (sock, shutdown_tx, server) = start_test_container(dir.path());
    let workspace = tempfile::tempdir().unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agents/codex/tests/support/app-server.mjs")
        .canonicalize()
        .unwrap();
    let launcher = dir.path().join("codex");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexec node '{}' normal \"$@\"\n",
            script.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();

    let client = process_supervisor::container::client::ContainerClient::connect(&sock);
    let rt_handle = tokio::runtime::Handle::current();
    let session_id = SessionId::new("codex-sup-test");
    let canonical_ws = std::fs::canonicalize(workspace.path()).unwrap();

    // Daemon v1: spawn Codex under supervisor and complete Turn 1.
    let ph1 = Arc::new(process_host::SupervisorProcessHost::new(
        client.clone(),
        rt_handle.clone(),
    ));
    let config1 = octarium_codex::CodexConfig::new(&launcher)
        .with_native_home(&canonical_ws)
        .with_startup_timeout(std::time::Duration::from_secs(15))
        .with_process_host(Arc::clone(&ph1) as Arc<dyn ProcessHost>);
    let mut host1 = octarium_codex::CodexHost::new(config1).with_runtime(rt_handle.clone());
    let req1 = AgentLaunchRequest::new(session_id.clone(), &canonical_ws);
    let (mut host1, started1) = tokio::task::spawn_blocking(move || {
        let res = host1.start(req1).expect("start codex v1");
        (host1, res)
    })
    .await
    .unwrap();

    host1
        .send(
            &session_id,
            SessionIntent::Prompt {
                text: "hello codex first".into(),
                delivery: PromptDelivery::Now,
                images: vec![],
            },
        )
        .expect("send codex turn 1");
    drain_host_until(
        &mut host1,
        |ev| matches!(ev, AgentEvent::Session(SessionEvent::AgentEnd { .. })),
        "codex turn 1 end",
    );

    let list_before = client.proc_list().await.unwrap();
    assert_eq!(list_before.len(), 1);
    assert_eq!(list_before[0].mode_kind, "pipes");
    let pid1 = list_before[0].pid;

    // Daemon v1: freeze & checkpoint and stop host1 without killing Codex.
    let ph1_handoff = Arc::clone(&ph1);
    let host1 = tokio::task::spawn_blocking(move || {
        ph1_handoff.begin_handoff();
        let _ = host1.stop(&session_id, std::time::Duration::from_secs(2));
        host1
    })
    .await
    .unwrap();
    drop(host1);
    drop(ph1);

    let list_handoff = client.proc_list().await.unwrap();
    assert_eq!(list_handoff.len(), 1);
    assert!(list_handoff[0].running);
    assert!(list_handoff[0].clean_handoff);
    assert_eq!(list_handoff[0].pid, pid1);

    // Daemon v2: inventory and adopt the exact live Codex process.
    let ph2 = Arc::new(process_host::SupervisorProcessHost::new(
        client.clone(),
        rt_handle.clone(),
    ));
    assert_eq!(ph2.load_handoff_inventory().await, 1);
    let config2 = octarium_codex::CodexConfig::new(&launcher)
        .with_native_home(&canonical_ws)
        .with_startup_timeout(std::time::Duration::from_secs(15))
        .with_process_host(Arc::clone(&ph2) as Arc<dyn ProcessHost>);
    let mut host2 = octarium_codex::CodexHost::new(config2).with_runtime(rt_handle);
    let session_id2 = SessionId::new("codex-sup-test");
    let req2 = AgentLaunchRequest::new(session_id2.clone(), &canonical_ws)
        .resuming(started1.native.locator.clone());
    let (mut host2, _started2) = tokio::task::spawn_blocking(move || {
        let res = host2.start(req2).expect("adopt codex v2");
        (host2, res)
    })
    .await
    .unwrap();

    host2
        .send(
            &session_id2,
            SessionIntent::Prompt {
                text: "hello codex second".into(),
                delivery: PromptDelivery::Now,
                images: vec![],
            },
        )
        .expect("send codex turn 2");
    drain_host_until(
        &mut host2,
        |ev| matches!(ev, AgentEvent::Session(SessionEvent::AgentEnd { .. })),
        "codex turn 2 end",
    );

    let list_after = client.proc_list().await.unwrap();
    assert_eq!(list_after.len(), 1);
    assert_eq!(
        list_after[0].pid, pid1,
        "must continue the exact same Codex PID"
    );

    tokio::task::spawn_blocking(move || {
        let _ = host2.stop(&session_id2, std::time::Duration::from_secs(2));
    })
    .await
    .unwrap();
    assert!(client.proc_list().await.unwrap().is_empty());

    let _ = shutdown_tx.send(true);
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervised_pi_survives_daemon_handoff_and_continues_live_session() {
    use octarium_agent_protocol::{
        AgentEvent, AgentLaunchRequest, AgentRuntimeHost, PromptDelivery, SessionIntent,
        process_host::ProcessHost,
    };
    use octarium_domain::{
        SessionId,
        session::{event::SessionEvent, message::ContentBlock},
    };
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let (sock, shutdown_tx, server) = start_test_container(dir.path());
    let workspace = tempfile::tempdir().unwrap();
    let session_root = dir.path().join("pi-sessions");
    std::fs::create_dir_all(&session_root).unwrap();
    let launcher = dir.path().join("pi");
    let fixture = r#"#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
session_dir = None
session_file = None
for i, arg in enumerate(args):
    if arg == "--session-dir" and i + 1 < len(args):
        session_dir = args[i + 1]
    elif arg == "--session" and i + 1 < len(args):
        session_file = args[i + 1]
native_id = "pi-live-session-1"
if session_file is None:
    session_file = os.path.join(session_dir, native_id + ".jsonl")
    with open(session_file, "w") as f:
        f.write(json.dumps({
            "type": "session",
            "version": 3,
            "id": native_id,
            "timestamp": "2026-01-01T00:00:00Z",
            "cwd": os.getcwd(),
        }) + "\n")
turn_count = 0
for line in sys.stdin:
    cmd = json.loads(line)
    kind = cmd.get("type")
    if kind == "get_state":
        print(json.dumps({
            "type": "response",
            "id": cmd["id"],
            "command": "get_state",
            "success": True,
            "data": {
                "sessionId": native_id,
                "sessionFile": session_file,
                "isStreaming": False,
            },
        }), flush=True)
    elif kind == "prompt":
        turn_count += 1
        marker = f"turn-{turn_count}-pid-{os.getpid()}"
        print(json.dumps({
            "type": "response",
            "id": cmd["id"],
            "command": "prompt",
            "success": True,
            "data": {},
        }), flush=True)
        print(json.dumps({"type": "agent_start"}), flush=True)
        print(json.dumps({
            "type": "message_start",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": marker}],
                "timestamp": turn_count,
            },
        }), flush=True)
        print(json.dumps({"type": "agent_end", "messages": []}), flush=True)
"#;
    std::fs::write(&launcher, fixture).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();

    let client = process_supervisor::container::client::ContainerClient::connect(&sock);
    let rt_handle = tokio::runtime::Handle::current();
    let session_id = SessionId::new("pi-sup-test");

    // Daemon v1: spawn Pi under supervisor and complete Turn 1.
    let ph1 = Arc::new(process_host::SupervisorProcessHost::new(
        client.clone(),
        rt_handle.clone(),
    ));
    let mut host1 = octarium_pi::process::RuntimeSupervisor::new(&launcher)
        .with_runtime(rt_handle.clone())
        .with_process_host(Arc::clone(&ph1) as Arc<dyn ProcessHost>);
    let mut req1 = AgentLaunchRequest::new(session_id.clone(), workspace.path());
    req1.storage_root = Some(session_root.clone());
    let (mut host1, started1) = tokio::task::spawn_blocking(move || {
        let res = AgentRuntimeHost::start(&mut host1, req1).expect("start pi v1");
        (host1, res)
    })
    .await
    .unwrap();

    host1
        .send(
            &session_id,
            SessionIntent::Prompt {
                text: "hello pi first".into(),
                delivery: PromptDelivery::Now,
                images: vec![],
            },
        )
        .expect("send pi turn 1");
    drain_host_until(
        &mut host1,
        |ev| matches!(ev, AgentEvent::Session(SessionEvent::AgentEnd { .. })),
        "pi turn 1 end",
    );

    let list_before = client.proc_list().await.unwrap();
    assert_eq!(list_before.len(), 1);
    assert_eq!(list_before[0].mode_kind, "pipes");
    let pid1 = list_before[0].pid;

    // Daemon v1: freeze & checkpoint and stop host1 without killing Pi.
    let ph1_handoff = Arc::clone(&ph1);
    let host1 = tokio::task::spawn_blocking(move || {
        ph1_handoff.begin_handoff();
        let _ = host1.stop(&session_id, std::time::Duration::from_secs(2));
        host1
    })
    .await
    .unwrap();
    drop(host1);
    drop(ph1);

    let list_handoff = client.proc_list().await.unwrap();
    assert_eq!(list_handoff.len(), 1);
    assert!(list_handoff[0].running);
    assert!(list_handoff[0].clean_handoff);
    assert_eq!(list_handoff[0].pid, pid1);

    // Daemon v2: inventory and adopt the exact live Pi process.
    let ph2 = Arc::new(process_host::SupervisorProcessHost::new(
        client.clone(),
        rt_handle.clone(),
    ));
    assert_eq!(ph2.load_handoff_inventory().await, 1);
    let mut host2 = octarium_pi::process::RuntimeSupervisor::new(&launcher)
        .with_runtime(rt_handle)
        .with_process_host(Arc::clone(&ph2) as Arc<dyn ProcessHost>);
    let session_id2 = SessionId::new("pi-sup-test");
    let mut req2 = AgentLaunchRequest::new(session_id2.clone(), workspace.path())
        .resuming(started1.native.locator.clone());
    req2.storage_root = Some(session_root);
    let (mut host2, _started2) = tokio::task::spawn_blocking(move || {
        let res = AgentRuntimeHost::start(&mut host2, req2).expect("adopt pi v2");
        (host2, res)
    })
    .await
    .unwrap();

    host2
        .send(
            &session_id2,
            SessionIntent::Prompt {
                text: "hello pi second".into(),
                delivery: PromptDelivery::Now,
                images: vec![],
            },
        )
        .expect("send pi turn 2");
    let events2 = drain_host_until(
        &mut host2,
        |ev| matches!(ev, AgentEvent::Session(SessionEvent::AgentEnd { .. })),
        "pi turn 2 end",
    );
    let expected_marker = format!("turn-2-pid-{pid1}");
    let saw_marker = events2.iter().any(|ev| {
        if let AgentEvent::Session(SessionEvent::MessageStart { message }) = ev {
            message.blocks.iter().any(|block| match block {
                ContentBlock::Text(text) => text.contains(&expected_marker),
                _ => false,
            })
        } else {
            false
        }
    });
    assert!(
        saw_marker,
        "expected adopted Pi process to emit {expected_marker}, got {events2:#?}"
    );

    let list_after = client.proc_list().await.unwrap();
    assert_eq!(list_after.len(), 1);
    assert_eq!(
        list_after[0].pid, pid1,
        "must continue the exact same Pi PID"
    );

    tokio::task::spawn_blocking(move || {
        let _ = host2.stop(&session_id2, std::time::Duration::from_secs(2));
    })
    .await
    .unwrap();
    assert!(client.proc_list().await.unwrap().is_empty());

    let _ = shutdown_tx.send(true);
    let _ = server.await;
}
