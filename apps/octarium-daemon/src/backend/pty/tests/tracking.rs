//! Physical PTY → foreground observer → backend reducer → replay metadata.
use octarium_api::terminal_agents::TerminalAgentCoverage as Coverage;
use octarium_api::terminal_agents::TerminalAgentLifecycle as Lifecycle;
use octarium_api::terminal_agents::TerminalAgentSnapshot;
use octarium_api::terminal_agents::TerminalAgentTurn as Turn;
use octarium_api::terminal_agents::TerminalAgentWork as Work;
use octarium_domain::workspace::TerminalAgentKind as Kind;
use octarium_domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId};
use octarium_store::persistence::{DraftStore, UiMetadataStore, UiStateV3};
use octarium_sync::PoisonExt;

use super::*;

fn metadata(root: &std::path::Path) -> UiStateV3 {
    let project = ProjectId::from_persisted_path(root).unwrap();
    let workspace = WorkspaceId::parse("ws-terminal-tracking").unwrap();
    let mut state = UiStateV3::default();
    state.projects.insert(
        project.clone(),
        ProjectMetadata {
            id: project.clone(),
            display_name: "PTY fixture".into(),
            description: None,
        },
    );
    state.project_order.push(project.clone());
    state.workspaces.insert(
        workspace.clone(),
        WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project,
            checkout: None,
            name: "Terminal".into(),
            session_ids: vec![],
        },
    );
    state.workspace_order.push(workspace.clone());
    state.snapshots.insert(
        workspace.clone(),
        octarium_store::workspaces::dock::WorkspaceSnapshot::for_workspace(workspace.clone(), root),
    );
    state.active_workspace = Some(workspace);
    state
}

fn wait_for(
    pty: &PtyService,
    workspace: &WorkspaceKey,
    service: &ServiceId,
    id: u64,
    cursor: &mut u64,
    mut predicate: impl FnMut(&WirePtyOutput) -> bool,
) -> WirePtyOutput {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let output = pty.read(workspace, service, id, *cursor).unwrap();
        *cursor = output.next;
        if predicate(&output) {
            return output;
        }
        assert!(
            Instant::now() < deadline,
            "PTY observation did not settle: {output:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn agent(output: &WirePtyOutput) -> Option<TerminalAgentSnapshot> {
    output.agent.as_ref().map(|agent| agent.to_api().unwrap())
}

#[test]
fn ordinary_shell_tracks_replacement_while_unobserved_and_reattaches_to_current_run() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    super::super::fixture::install(&root);
    let store = UiMetadataStore::new(directory.path().join("metadata.json"));
    store.save(&metadata(&root)).unwrap();
    let drafts = DraftStore::for_metadata_path(store.path());
    let adopted = octarium_host::activate_for_desktop(&store, &drafts).unwrap();
    let workspace = WorkspaceKey {
        backend: adopted.backend_id,
        workspace: WorkspaceId::parse("ws-terminal-tracking").unwrap(),
    };
    let host = octarium_host::LocalBackendHost::open_with_session_root_override(
        &store,
        &drafts,
        Some(workspace.clone()),
        Some(directory.path().join("sessions")),
        crate::agents::dependencies(),
    )
    .unwrap();
    let service = host.service_id().unwrap();
    let pty = PtyService::default();
    let launch = || AgentLaunch {
        resume_only: false,
        request: None,
        admission: host.terminal_agent_admission().unwrap(),
    };
    let size = WirePtySize {
        rows: 24,
        columns: 80,
        pixel_width: 0,
        pixel_height: 0,
    };
    let identity = Some("term-tracking".to_owned());
    let id = pty
        .open(
            workspace.clone(),
            service.clone(),
            root.clone(),
            size,
            identity.clone(),
            launch(),
        )
        .unwrap();
    let mut cursor = 0;
    wait_for(&pty, &workspace, &service, id, &mut cursor, |output| {
        matches!(output.status, WirePtyStatus::Running)
    });
    pty.write(
        &workspace,
        &service,
        id,
        super::super::fixture::command(&root, "claude", 30).into_bytes(),
    )
    .unwrap();
    let first = wait_for(&pty, &workspace, &service, id, &mut cursor, |output| {
        agent(output).is_some_and(|agent| {
            agent.kind == Kind::ClaudeCode && agent.lifecycle == Lifecycle::Alive
        })
    });
    let first = agent(&first).unwrap();
    assert_eq!(first.work, Work::Unknown);
    assert_eq!(first.coverage, Coverage::Disconnected);
    assert_eq!(first.last_turn, Turn::Unknown);
    assert_eq!(first.run.terminal.as_str(), "term-tracking");
    let old = pty
        .get(&workspace, &service, id)
        .unwrap()
        .agent
        .lock_or_recover()
        .clone()
        .unwrap();

    // Interrupt foreground Claude; the shell remains alive and loses its agent.
    pty.write(&workspace, &service, id, vec![3]).unwrap();
    wait_for(&pty, &workspace, &service, id, &mut cursor, |output| {
        output.agent.is_none()
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while old.snapshot().lifecycle != Lifecycle::Exited {
        assert!(Instant::now() < deadline, "old run never settled");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        old.snapshot().exit_code,
        None,
        "shell/job departure has no observed exit code"
    );

    // No pty.read during the next admission: daemon observation owns progress.
    pty.write(
        &workspace,
        &service,
        id,
        super::super::fixture::command(&root, "codex", 30).into_bytes(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let terminal = pty.get(&workspace, &service, id).unwrap();
        let reporter = terminal.agent.lock_or_recover().clone();
        if reporter.is_some_and(|reporter| {
            reporter.snapshot().kind == Kind::Codex
                && reporter.snapshot().lifecycle == Lifecycle::Alive
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "hidden observer did not track Codex"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let attached = pty
        .open(
            workspace.clone(),
            service.clone(),
            root.clone(),
            size,
            identity.clone(),
            launch(),
        )
        .unwrap();
    assert_eq!(attached, id);
    let mapping = pty.mapping(&workspace, &service, attached).unwrap();
    let current = agent(&pty.read(&workspace, &service, id, mapping.next).unwrap()).unwrap();
    assert_eq!(current.kind, Kind::Codex);
    assert_ne!(current.run, first.run);
    assert_eq!(current.run.terminal, first.run.terminal);
    // Stale old evidence cannot re-open or rename the newly admitted target.
    old.observe(Observation::Started);
    old.observe(Observation::Working);
    old.observe(Observation::SessionName {
        name: Some("obsolete".into()),
    });
    assert_ne!(old.snapshot().run, current.run);

    let stale = ServiceId {
        epoch: service.epoch + 1,
        ..service.clone()
    };
    assert!(pty.read(&workspace, &stale, id, mapping.next).is_err());
    assert!(
        pty.open(workspace.clone(), stale, root, size, identity, launch())
            .is_err()
    );
    pty.close(&workspace, &service, id).unwrap();
    wait_for(&pty, &workspace, &service, id, &mut cursor, |output| {
        matches!(output.status, WirePtyStatus::Exited { .. })
    });
    wait_for(&pty, &workspace, &service, id, &mut cursor, |output| {
        agent(output).is_some_and(|agent| agent.lifecycle == Lifecycle::Exited)
    });
    pty.drain(Instant::now() + Duration::from_secs(3)).unwrap();
}

/// Inside a daemon runtime the terminal owner is a task, not a thread: one
/// fewer OS thread per open terminal, and the same finish/join contract.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_owner_is_a_runtime_task_when_a_runtime_is_current() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    super::super::fixture::install(&root);
    let store = UiMetadataStore::new(directory.path().join("metadata.json"));
    store.save(&metadata(&root)).unwrap();
    let drafts = DraftStore::for_metadata_path(store.path());
    let adopted = octarium_host::activate_for_desktop(&store, &drafts).unwrap();
    let workspace = WorkspaceKey {
        backend: adopted.backend_id,
        workspace: WorkspaceId::parse("ws-terminal-tracking").unwrap(),
    };
    let host = octarium_host::LocalBackendHost::open_with_session_root_override(
        &store,
        &drafts,
        Some(workspace.clone()),
        Some(directory.path().join("sessions")),
        crate::agents::dependencies(),
    )
    .unwrap();
    let service = host.service_id().unwrap();
    let pty = PtyService::default();
    let id = pty
        .open(
            workspace.clone(),
            service.clone(),
            root.clone(),
            WirePtySize {
                rows: 24,
                columns: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            Some("term-task".to_owned()),
            AgentLaunch {
                resume_only: false,
                request: None,
                admission: host.terminal_agent_admission().unwrap(),
            },
        )
        .unwrap();
    let mut cursor = 0;
    wait_for(&pty, &workspace, &service, id, &mut cursor, |output| {
        matches!(output.status, WirePtyStatus::Running)
    });
    let terminal = pty.get(&workspace, &service, id).unwrap();
    assert!(
        terminal.runs_as_runtime_task(),
        "a current runtime must own the terminal on a task"
    );
    pty.close(&workspace, &service, id).unwrap();
    terminal
        .join_until(Instant::now() + Duration::from_secs(5))
        .unwrap();
    assert!(
        !matches!(
            terminal.output.lock_or_recover().status,
            WirePtyStatus::Starting | WirePtyStatus::Running
        ),
        "a closed task-owned terminal settles its status"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn async_pty_writes_observes_output_resizes_and_exits() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let store = UiMetadataStore::new(directory.path().join("metadata.json"));
    store.save(&metadata(&root)).unwrap();
    let drafts = DraftStore::for_metadata_path(store.path());
    let adopted = octarium_host::activate_for_desktop(&store, &drafts).unwrap();
    let workspace = WorkspaceKey {
        backend: adopted.backend_id,
        workspace: WorkspaceId::parse("ws-terminal-tracking").unwrap(),
    };
    let host = octarium_host::LocalBackendHost::open_with_session_root_override(
        &store,
        &drafts,
        Some(workspace.clone()),
        Some(directory.path().join("sessions")),
        crate::agents::dependencies(),
    )
    .unwrap();
    let service = host.service_id().unwrap();
    let pty = PtyService::default();
    let id = pty
        .open(
            workspace.clone(),
            service.clone(),
            root,
            WirePtySize {
                rows: 24,
                columns: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            Some("term-async".to_owned()),
            AgentLaunch {
                resume_only: false,
                request: None,
                admission: host.terminal_agent_admission().unwrap(),
            },
        )
        .unwrap();
    let mut cursor = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let output = pty.read(&workspace, &service, id, cursor).unwrap();
        cursor = output.next;
        if matches!(output.status, WirePtyStatus::Running) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "PTY did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    pty.resize(
        &workspace,
        &service,
        id,
        WirePtySize {
            rows: 40,
            columns: 120,
            pixel_width: 0,
            pixel_height: 0,
        },
    )
    .unwrap();

    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    pty.write_observed(
        &workspace,
        &service,
        id,
        br#"stty -icanon -echo min 0 time 20; printf '\033]7501;?\033\\'; reply=$(dd bs=1 count=10 2>/dev/null | od -An -tx1 | tr -d ' \n'); printf 'RUST_PTY_OK:%s\n' "$reply"; printf '\033]7501;state=done:app=fixture:title=RG9uZQ\007'; exit 0
"#
        .to_vec(),
        WriteCompletion::new(move |result| {
            let _ = done_tx.send(result);
        }),
    );
    assert_eq!(
        done_rx.await.unwrap(),
        octarium_protocol::InputResult::Written
    );

    let mut collected = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let (exited, program_status) = loop {
        let output = pty.read(&workspace, &service, id, cursor).unwrap();
        cursor = output.next;
        collected.extend_from_slice(&output.bytes);
        if let WirePtyStatus::Exited { code } = output.status
            && String::from_utf8_lossy(&collected).contains("RUST_PTY_OK:")
        {
            break (code, output.program_status);
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "PTY did not echo and exit; status={:?}, out={}",
            output.status,
            String::from_utf8_lossy(&collected)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(exited, 0);
    let program_status = program_status.expect("the completion report should survive process exit");
    assert_eq!(
        program_status.state,
        octarium_wire::pty::WireProgramState::Done
    );
    assert_eq!(program_status.app.as_deref(), Some("fixture"));
    assert_eq!(program_status.title.as_deref(), Some("Done"));
    let collected = String::from_utf8_lossy(&collected);
    assert!(
        collected.contains("RUST_PTY_OK:1b5d373530313b3f1b5c"),
        "expected the OSC 7501 capability reply over the PTY, got {collected:?}"
    );

    let (rejected_tx, rejected_rx) = tokio::sync::oneshot::channel();
    pty.write_observed(
        &workspace,
        &service,
        id,
        b"echo late\n".to_vec(),
        WriteCompletion::new(move |result| {
            let _ = rejected_tx.send(result);
        }),
    );
    assert_eq!(
        rejected_rx.await.unwrap(),
        octarium_protocol::InputResult::NotAdmitted
    );
    pty.drain(Instant::now() + Duration::from_secs(3)).unwrap();
}
