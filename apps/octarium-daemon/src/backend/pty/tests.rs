mod tracking;

use super::*;

fn terminal(workspace: WorkspaceKey, service: ServiceId) -> Terminal {
    let (input, _receive) = mpsc::channel(1);
    let (close_tx, _close_rx) = watch::channel(false);
    Terminal {
        workspace,
        service,
        identity: None,
        launch: None,
        resume_record: None,
        preserve_resume: AtomicBool::new(false),
        input,
        close_tx,
        observers: Mutex::new(Vec::new()),
        closing: AtomicBool::new(false),
        output: Mutex::new(Output {
            first: 0,
            bytes: VecDeque::new(),
            replay: replay::Replay::default(),
            programs: program_status::ProgramStatus::default(),
            status: WirePtyStatus::Running,
            finished: None,
        }),
        worker: Mutex::new(None),
        agent: Mutex::new(None),
    }
}

#[test]
fn saved_identity_lookup_never_spawns_and_fences_product_service_and_exit() {
    let backend = octarium_api::BackendId::parse("lookup").unwrap();
    let service = octarium_api::identity::allocate_service_id_or_panic(backend.clone());
    let workspace = WorkspaceKey {
        backend: backend.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::new(),
    };
    let identity = octarium_domain::workspace::WorkspaceTerminalId::new();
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
    let other = octarium_api::identity::allocate_service_id_or_panic(backend);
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
    let backend = octarium_api::BackendId::parse("pty-mapping").unwrap();
    let service = octarium_api::identity::allocate_service_id_or_panic(backend.clone());
    let workspace = WorkspaceKey {
        backend,
        workspace: octarium_domain::workspace::WorkspaceId::parse("workspace").unwrap(),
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
