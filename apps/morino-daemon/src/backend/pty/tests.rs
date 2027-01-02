use std::path::Path;

use morino_api::{BackendId, identity::allocate_service_id_or_panic};
use morino_domain::workspace::{ProjectId, WorkspaceDefinition, WorkspaceId, WorkspaceTerminalId};
use morino_host::{LocalBackendHost, TerminalAgentAdmission};
use morino_store::{persistence::SplitStorePaths, workspaces::WorkspaceRegistryAdapter};
mod tracking;

use super::*;

fn terminal(workspace: WorkspaceKey, service: ServiceId) -> Terminal {
    let (input, _receive) = mpsc::channel(1);
    let (close_tx, _close_rx) = watch::channel(false);
    Terminal {
        workspace,
        service: Mutex::new(service),
        service_unbound: AtomicBool::new(false),
        identity: None,
        launch: None,
        launch_overrides: None,
        resume_record: None,
        preserve_resume: AtomicBool::new(false),
        handoff: AtomicBool::new(false),
        input,
        close_tx,
        observers: Mutex::new(Vec::new()),
        resize_state: Mutex::default(),
        resize_notify: Arc::new(Notify::new()),
        closing: AtomicBool::new(false),
        output: Mutex::new(Output {
            first: 0,
            bytes: VecDeque::new(),
            replay: replay::Replay::default(),
            programs: program_status::ProgramStatus::default(),
            status: WirePtyStatus::Running,
            last_title: None,
            finished: None,
        }),
        worker: Mutex::new(None),
        agent: Mutex::new(None),
        surface: None,
    }
}

#[test]
fn saved_identity_lookup_never_spawns_and_fences_product_service_and_exit() {
    let backend = BackendId::parse("lookup").unwrap();
    let service = allocate_service_id_or_panic(backend.clone());
    let workspace = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::new(),
    };
    let identity = WorkspaceTerminalId::new();
    let pty = PtyService::default();
    for _ in 0..3 {
        assert_eq!(
            pty.lookup(
                &workspace,
                &service,
                identity.as_str(),
                Some(WirePtyAgentKind::Pi)
            )
            .unwrap_err()
            .code,
            WireErrorCode::NotFound
        );
    }
    assert_eq!(pty.state.lock().unwrap().next, 0);
    assert!(pty.state.lock().unwrap().terminals.is_empty());
    let mut live = terminal(workspace.clone(), service.clone());
    live.identity = Some(identity.as_str().into());
    live.launch = Some(WirePtyAgent {
        terminal: identity.as_str().into(),
        kind: WirePtyAgentKind::Pi,
        restore: Some("original-exact-session".into()),
    });
    let live = Arc::new(live);
    pty.state.lock().unwrap().terminals.insert(7, live.clone());
    assert_eq!(
        pty.lookup(
            &workspace,
            &service,
            identity.as_str(),
            Some(WirePtyAgentKind::Pi)
        )
        .unwrap()
        .terminal,
        7
    );
    assert_eq!(
        pty.lookup(
            &workspace,
            &service,
            identity.as_str(),
            Some(WirePtyAgentKind::Codex)
        )
        .unwrap_err()
        .code,
        WireErrorCode::Rejected
    );
    assert_eq!(
        pty.lookup(&workspace, &service, identity.as_str(), None)
            .unwrap_err()
            .code,
        WireErrorCode::Rejected
    );
    let other = allocate_service_id_or_panic(backend);
    assert_eq!(
        pty.lookup(
            &workspace,
            &other,
            identity.as_str(),
            Some(WirePtyAgentKind::Pi)
        )
        .unwrap_err()
        .code,
        WireErrorCode::StaleService
    );
    live.closing.store(true, Ordering::Release);
    assert_eq!(
        pty.lookup(
            &workspace,
            &service,
            identity.as_str(),
            Some(WirePtyAgentKind::Pi)
        )
        .unwrap_err()
        .code,
        WireErrorCode::Stopping
    );
    live.output.lock().unwrap().finished = Some(Instant::now());
    assert_eq!(
        pty.lookup(
            &workspace,
            &service,
            identity.as_str(),
            Some(WirePtyAgentKind::Pi)
        )
        .unwrap_err()
        .code,
        WireErrorCode::NotFound
    );
    assert_eq!(pty.state.lock().unwrap().next, 0, "lookup never allocates");
}

#[test]
fn mapping_starts_new_observers_inside_the_retained_window() {
    let backend = BackendId::parse("pty-mapping").unwrap();
    let service = allocate_service_id_or_panic(backend.clone());
    let workspace = WorkspaceKey {
        backend,
        workspace: WorkspaceId::parse("workspace").unwrap(),
    };
    let pty = PtyService::default();
    let terminal = Arc::new(terminal(workspace.clone(), service.clone()));
    terminal
        .output
        .lock_or_recover()
        .append(&vec![b'x'; OUTPUT_BYTES + 32]);
    pty.state.lock().unwrap().terminals.insert(7, terminal);

    let mapping = pty.mapping(&workspace, &service, 7).unwrap();
    assert_eq!(mapping.first, 32);
    assert_eq!(mapping.next, (OUTPUT_BYTES + 32) as u64);
    let output = pty
        .read(&workspace, &service, 7, mapping.first)
        .expect("mapped output");
    assert!(!output.gap);
    assert_eq!(output.first, mapping.first);
    assert_eq!(output.next, mapping.first + READ_BYTES as u64);
}

#[test]
fn matches_launch_falls_back_to_initial_intent_before_resume_is_observed() {
    let backend = BackendId::parse("match-launch").unwrap();
    let service = allocate_service_id_or_panic(backend.clone());
    let workspace = WorkspaceKey {
        backend,
        workspace: WorkspaceId::new(),
    };
    let identity = WorkspaceTerminalId::new();
    let initial = WirePtyAgent {
        terminal: identity.as_str().into(),
        kind: WirePtyAgentKind::Pi,
        restore: Some("session-a".into()),
    };
    let mut live = terminal(workspace, service);
    live.identity = Some(identity.as_str().into());
    live.launch = Some(initial.clone());

    assert!(
        live.matches_launch(Some(&initial)),
        "exact initial launch intent with restore locator must match while agent is absent or unobserved"
    );
    let drifted = WirePtyAgent {
        restore: Some("session-b".into()),
        ..initial.clone()
    };
    assert!(
        !live.matches_launch(Some(&drifted)),
        "different restore locator must not match"
    );
    let no_restore = WirePtyAgent {
        restore: None,
        ..initial
    };
    assert!(
        !live.matches_launch(Some(&no_restore)),
        "fresh launch intent must not match saved-locator launch"
    );
}

#[test]
fn lookup_returns_live_agent_terminal_even_when_reporter_is_absent_after_exit_to_shell() {
    let backend = BackendId::parse("lookup-exited-agent").unwrap();
    let service = allocate_service_id_or_panic(backend.clone());
    let workspace = WorkspaceKey {
        backend,
        workspace: WorkspaceId::new(),
    };
    let identity = WorkspaceTerminalId::new();
    let pty = PtyService::default();
    let mut live = terminal(workspace.clone(), service.clone());
    live.identity = Some(identity.as_str().into());
    live.launch = Some(WirePtyAgent {
        terminal: identity.as_str().into(),
        kind: WirePtyAgentKind::Pi,
        restore: Some("saved-pi-session".into()),
    });
    assert!(live.agent.lock().unwrap().is_none());
    pty.state
        .lock()
        .unwrap()
        .terminals
        .insert(11, Arc::new(live));

    assert_eq!(
        pty.lookup(
            &workspace,
            &service,
            identity.as_str(),
            Some(WirePtyAgentKind::Pi),
        )
        .unwrap()
        .terminal,
        11
    );
    assert_eq!(
        pty.lookup(
            &workspace,
            &service,
            identity.as_str(),
            Some(WirePtyAgentKind::Codex),
        )
        .unwrap_err()
        .code,
        WireErrorCode::Rejected
    );
    assert_eq!(
        pty.lookup(&workspace, &service, identity.as_str(), None)
            .unwrap_err()
            .code,
        WireErrorCode::Rejected
    );
}

#[test]
fn replay_seed_prelude_roundtrips_modes_and_title() {
    let mut original = replay::Replay::default();
    original.evict(b"\x1b[?1049h\x1b[?2004h\x1b]2;MorinoTitle\x07");
    let prelude = original.prelude();
    let mut restored = replay::Replay::default();
    restored.seed_prelude(&prelude);
    let restored_prelude = String::from_utf8_lossy(&restored.prelude()).into_owned();
    assert!(
        restored_prelude.contains("\x1b[?1049h"),
        "{restored_prelude:?}"
    );
    assert!(
        restored_prelude.contains("\x1b[?2004h"),
        "{restored_prelude:?}"
    );
    assert!(
        restored_prelude.contains("\x1b]2;MorinoTitle\x1b\\"),
        "{restored_prelude:?}"
    );
}

#[tokio::test]
async fn supervised_pty_survives_daemon_handoff_and_reattaches_without_reset() {
    use process_supervisor::container::{
        client::ContainerClient,
        process::ContainerRegistry,
        protocol::{PROTOCOL_VERSION, WorkerHealth, WorkerStatus},
        server::{ControlHandler, bind_container_socket, serve},
    };

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("container.sock");
    let listener = bind_container_socket(&sock).unwrap();
    let registry = Arc::new(ContainerRegistry::new(dir.path().join("procs")).unwrap());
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
    let server = tokio::spawn(async move {
        serve(&srv_sock, listener, srv_reg, control, shutdown_rx).await;
    });

    let backend = BackendId::parse("sup-handoff").unwrap();
    let service_v1 = allocate_service_id_or_panic(backend.clone());
    let service_v2 = allocate_service_id_or_panic(backend.clone());
    let workspace = WorkspaceKey {
        backend,
        workspace: WorkspaceId::parse("ws-handoff").unwrap(),
    };
    let identity = WorkspaceTerminalId::new();
    let root = dir.path().join("work");
    std::fs::create_dir(&root).unwrap();
    let client = ContainerClient::connect(&sock);

    let (admission, _keep) = tracking_admission_fixture(dir.path());
    // Daemon v1 opens a supervised PTY and interacts with it.
    let pty_v1 =
        PtyService::with_resume_root_and_container(dir.path().join("resume"), Some(client.clone()));
    let id_v1 = pty_v1
        .open(
            workspace.clone(),
            service_v1.clone(),
            root,
            WirePtySize {
                rows: 24,
                columns: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            Some(identity.as_str().into()),
            AgentLaunch {
                request: None,
                resume_only: false,
                admission,
            },
        )
        .unwrap();

    let mut cursor_v1 = 0u64;
    let mut seen_before = Vec::new();
    pty_v1
        .write(
            &workspace,
            &service_v1,
            id_v1,
            b"printf 'BEFORE_%s\\n' HANDOFF\n".to_vec(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !String::from_utf8_lossy(&seen_before).contains("BEFORE_HANDOFF") {
        let out = pty_v1
            .read(&workspace, &service_v1, id_v1, cursor_v1)
            .unwrap();
        cursor_v1 = out.next;
        seen_before.extend(out.bytes);
        if !String::from_utf8_lossy(&seen_before).contains("BEFORE_HANDOFF") {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for BEFORE_HANDOFF"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    // Daemon v1 performs planned handoff (simulating SIGTERM reload).
    let pty_v1 = Arc::new(pty_v1);
    let handoff_v1 = Arc::clone(&pty_v1);
    tokio::task::spawn_blocking(move || {
        handoff_v1.drain_handoff(Instant::now() + Duration::from_secs(3))
    })
    .await
    .unwrap()
    .unwrap();
    drop(pty_v1);

    let hosted = client.proc_list().await.unwrap();
    assert_eq!(hosted.len(), 1);
    assert!(hosted[0].running);
    assert!(hosted[0].clean_handoff);

    // Daemon v2 starts up and adopts the live PTY from supervisor.
    let pty_v2 =
        PtyService::with_resume_root_and_container(dir.path().join("resume"), Some(client.clone()));
    let adopted = pty_v2.adopt_from_supervisor(service_v2.clone()).await;
    assert_eq!(adopted, 1);

    let mapped = pty_v2
        .lookup(&workspace, &service_v2, identity.as_str(), None)
        .unwrap();
    let probe = pty_v2
        .read(&workspace, &service_v2, mapped.terminal, cursor_v1)
        .unwrap();
    assert!(
        !probe.gap,
        "adopted PTY must reattach at client cursor without VT reset"
    );
    let mut cursor_v2 = probe.next;

    pty_v2
        .write(
            &workspace,
            &service_v2,
            mapped.terminal,
            b"printf 'AFTER_%s\\n' HANDOFF\n".to_vec(),
        )
        .unwrap();
    let mut seen_after = probe.bytes;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !String::from_utf8_lossy(&seen_after).contains("AFTER_HANDOFF") {
        let out = pty_v2
            .read(&workspace, &service_v2, mapped.terminal, cursor_v2)
            .unwrap();
        assert!(!out.gap);
        cursor_v2 = out.next;
        seen_after.extend(out.bytes);
        if !String::from_utf8_lossy(&seen_after).contains("AFTER_HANDOFF") {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for AFTER_HANDOFF"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    // Explicit close in Daemon v2 terminates the physical container process.
    let pty_v2 = Arc::new(pty_v2);
    let close_v2 = Arc::clone(&pty_v2);
    let close_ws = workspace.clone();
    let close_svc = service_v2.clone();
    let close_id = mapped.terminal;
    tokio::task::spawn_blocking(move || close_v2.close(&close_ws, &close_svc, close_id))
        .await
        .unwrap()
        .unwrap();
    assert!(client.proc_list().await.unwrap().is_empty());

    let _ = shutdown_tx.send(true);
    let _ = server.await;
}

#[tokio::test]
async fn supervised_pty_preserves_replay_prelude_and_program_status_across_handoff() {
    use morino_wire::pty::WireProgramState;
    use process_supervisor::container::{
        client::ContainerClient,
        process::ContainerRegistry,
        protocol::{PROTOCOL_VERSION, WorkerHealth, WorkerStatus},
        server::{ControlHandler, bind_container_socket, serve},
    };

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("container.sock");
    let listener = bind_container_socket(&sock).unwrap();
    let registry = Arc::new(ContainerRegistry::new(dir.path().join("procs")).unwrap());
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
    let server = tokio::spawn(async move {
        serve(&srv_sock, listener, srv_reg, control, shutdown_rx).await;
    });

    let backend = BackendId::parse("sup-status").unwrap();
    let service_v1 = allocate_service_id_or_panic(backend.clone());
    let service_v2 = allocate_service_id_or_panic(backend.clone());
    let workspace = WorkspaceKey {
        backend,
        workspace: WorkspaceId::parse("ws-status").unwrap(),
    };
    let identity = WorkspaceTerminalId::new();
    let root = dir.path().join("work");
    std::fs::create_dir(&root).unwrap();
    let client = ContainerClient::connect(&sock);
    let (admission, _keep) = tracking_admission_fixture(dir.path());

    let pty_v1 =
        PtyService::with_resume_root_and_container(dir.path().join("resume"), Some(client.clone()));
    let id_v1 = pty_v1
        .open(
            workspace.clone(),
            service_v1.clone(),
            root,
            WirePtySize {
                rows: 24,
                columns: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            Some(identity.as_str().into()),
            AgentLaunch {
                request: None,
                resume_only: false,
                admission,
            },
        )
        .unwrap();

    pty_v1
        .write(
            &workspace,
            &service_v1,
            id_v1,
            b"printf '\\033]2;MorinoTitle\\007\\033]7501;state=working:id=t1:app=pi\\007READY\\n'; sleep 30\n"
                .to_vec(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let out = pty_v1.read(&workspace, &service_v1, id_v1, 0).unwrap();
        if out
            .program_status
            .as_ref()
            .is_some_and(|s| s.state == WireProgramState::Working)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for OSC 7501 working status"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let pty_v1 = Arc::new(pty_v1);
    let handoff_v1 = Arc::clone(&pty_v1);
    tokio::task::spawn_blocking(move || {
        handoff_v1.drain_handoff(Instant::now() + Duration::from_secs(3))
    })
    .await
    .unwrap()
    .unwrap();
    drop(pty_v1);

    let pty_v2 =
        PtyService::with_resume_root_and_container(dir.path().join("resume"), Some(client.clone()));
    assert_eq!(pty_v2.adopt_from_supervisor(service_v2.clone()).await, 1);
    let mapped = pty_v2
        .lookup(&workspace, &service_v2, identity.as_str(), None)
        .unwrap();
    let out_v2 = pty_v2
        .read(&workspace, &service_v2, mapped.terminal, mapped.first)
        .unwrap();
    let status = out_v2
        .program_status
        .expect("OSC 7501 program status must survive handoff");
    assert_eq!(status.state, WireProgramState::Working);
    assert_eq!(status.app.as_deref(), Some("pi"));

    let pty_v2 = Arc::new(pty_v2);
    let close_v2 = Arc::clone(&pty_v2);
    let close_ws = workspace.clone();
    let close_svc = service_v2.clone();
    let close_id = mapped.terminal;
    tokio::task::spawn_blocking(move || close_v2.close(&close_ws, &close_svc, close_id))
        .await
        .unwrap()
        .unwrap();
    let _ = shutdown_tx.send(true);
    let _ = server.await;
}

fn tracking_admission_fixture(
    root: &Path,
) -> (
    TerminalAgentAdmission,
    (tempfile::TempDir, LocalBackendHost),
) {
    let dir = tempfile::tempdir().unwrap();
    let project_root = root.join("proj");
    let _ = std::fs::create_dir_all(&project_root);
    let project_root = project_root.canonicalize().unwrap();
    let project = ProjectId::from_persisted_path(&project_root).unwrap();
    let workspace_id = WorkspaceId::parse("ws-fixture").unwrap();
    let paths = SplitStorePaths::new(dir.path());
    let adopted = morino_host::activate(&paths).unwrap();
    let registry = WorkspaceRegistryAdapter::open_published(
        paths.clone(),
        adopted.generation,
        adopted.backend_id.clone(),
    )
    .unwrap();
    registry
        .register_project(project_root.clone(), "Sup fixture".into(), None)
        .unwrap();
    registry
        .register_workspace(WorkspaceDefinition {
            id: workspace_id.clone(),
            project_id: project,
            checkout: None,
            name: "Terminal".into(),
            session_ids: vec![],
        })
        .unwrap();
    let workspace = WorkspaceKey {
        backend: adopted.backend_id,
        workspace: workspace_id,
    };
    let host = LocalBackendHost::open_with_session_root_override(
        &paths,
        Some(workspace),
        Some(dir.path().join("sessions")),
        crate::agents::fixture_dependencies(),
    )
    .unwrap();
    let admission = host.terminal_agent_admission().unwrap();
    (admission, (dir, host))
}

#[test]
fn stage_image_writes_prunes_and_rejects_bad_mime_or_payload() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();
    let payload = base64::engine::general_purpose::STANDARD.encode(b"pngdata");
    assert!(stage_image_file("image/tiff", &payload).is_err());
    assert!(stage_image_file("image/png", "%%%not-base64%%%").is_err());
    assert!(stage_image_file("image/png", "").is_err());

    let mut created = Vec::new();
    for _ in 0..20 {
        created.push(write_staged_image(dir.path(), "png", b"pngdata").unwrap());
    }
    let remaining: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert_eq!(remaining.len(), 16);
    assert_eq!(std::fs::read(created.last().unwrap()).unwrap(), b"pngdata");
}

#[test]
fn pty_list_and_resize_coalescing_arbitration_and_release_origin() {
    let backend = BackendId::parse("pty-arb").unwrap();
    let service = allocate_service_id_or_panic(backend.clone());
    let workspace = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::new(),
    };
    let other_workspace = WorkspaceKey {
        backend,
        workspace: WorkspaceId::new(),
    };
    let pty = PtyService::default();
    let term_a = Arc::new(terminal(workspace.clone(), service.clone()));
    let term_b = Arc::new(terminal(other_workspace, service.clone()));
    pty.state
        .lock()
        .unwrap()
        .terminals
        .insert(1, term_a.clone());
    pty.state.lock().unwrap().terminals.insert(2, term_b);

    let listed = pty.list(&workspace, &service).unwrap();
    assert_eq!(listed.terminals.len(), 1);
    assert_eq!(listed.terminals[0].terminal, 1);

    let s1 = WirePtySize {
        rows: 24,
        columns: 80,
        pixel_width: 0,
        pixel_height: 0,
    };
    let s2 = WirePtySize {
        rows: 40,
        columns: 120,
        pixel_width: 0,
        pixel_height: 0,
    };
    let s3 = WirePtySize {
        rows: 50,
        columns: 160,
        pixel_width: 0,
        pixel_height: 0,
    };

    // Claim focus for origin 10: rapid resizes from origin 10 coalesce to the latest size.
    let observer_a = Arc::new(Notify::new());
    term_a
        .observers
        .lock()
        .unwrap()
        .push(Arc::downgrade(&observer_a));
    pty.focus_for_origin(&workspace, &service, 1, 10, Some(s1))
        .unwrap();
    pty.resize_for_origin(&workspace, &service, 1, Some(10), s2)
        .unwrap();
    let pending = term_a.take_pending_resize().unwrap();
    assert_eq!((pending.rows, pending.columns), (40, 120));
    assert!(term_a.is_focus_owner(Some(10)));
    assert!(!term_a.is_focus_owner(Some(20)));

    // Mapping/read reflect focus_owned and authoritative size per origin.
    assert!(
        pty.mapping_for_origin(&workspace, &service, 1, Some(10))
            .unwrap()
            .focus_owned
    );
    assert_eq!(
        pty.mapping_for_origin(&workspace, &service, 1, Some(10))
            .unwrap()
            .size,
        Some(s2)
    );
    assert!(
        !pty.mapping_for_origin(&workspace, &service, 1, Some(20))
            .unwrap()
            .focus_owned
    );
    assert_eq!(
        pty.mapping_for_origin(&workspace, &service, 1, Some(20))
            .unwrap()
            .size,
        Some(s2)
    );
    assert!(
        pty.read_for_origin(&workspace, &service, 1, 0, Some(10))
            .unwrap()
            .focus_owned
    );
    assert!(
        !pty.read_for_origin(&workspace, &service, 1, 0, Some(20))
            .unwrap()
            .focus_owned
    );
    assert_eq!(
        pty.read_for_origin(&workspace, &service, 1, 0, Some(20))
            .unwrap()
            .size,
        Some(s2)
    );

    // Non-owner resize remembers size without stealing focus or queuing PTY resize.
    pty.resize_for_origin(&workspace, &service, 1, Some(20), s3)
        .unwrap();
    assert!(term_a.take_pending_resize().is_none());
    assert!(term_a.is_focus_owner(Some(10)));
    assert_eq!(term_a.current_size(), Some(s2));

    // Non-owner write must NOT implicitly steal focus or trigger resize.
    let _ = pty.write_for_origin(&workspace, &service, 1, b"x".to_vec(), Some(20));
    assert!(term_a.is_focus_owner(Some(10)));
    assert!(!term_a.is_focus_owner(Some(20)));
    assert!(term_a.take_pending_resize().is_none());

    // Explicit focus takeover by origin 20 applies remembered size and wakes observers.
    pty.focus_for_origin(&workspace, &service, 1, 20, None)
        .unwrap();
    assert!(!term_a.is_focus_owner(Some(10)));
    assert!(term_a.is_focus_owner(Some(20)));
    let switched = term_a.take_pending_resize().unwrap();
    assert_eq!((switched.rows, switched.columns), (50, 160));
    assert_eq!(term_a.current_size(), Some(s3));

    // Releasing active origin 20 clears focus without auto-resizing to origin 10.
    pty.release_origin(20);
    assert!(!term_a.is_focus_owner(Some(10)));
    assert!(!term_a.is_focus_owner(Some(20)));
    assert!(term_a.take_pending_resize().is_none());
    assert!(
        !pty.mapping_for_origin(&workspace, &service, 1, Some(10))
            .unwrap()
            .focus_owned
    );
    assert_eq!(
        pty.mapping_for_origin(&workspace, &service, 1, Some(10))
            .unwrap()
            .size,
        Some(s3)
    );
}
