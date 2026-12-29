use std::{
    fs::Permissions,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use morino_api::{ErrorCode, RequestHandle};
use morino_client::{
    ClientControl, LocalDaemon, RemoteError, RemoteWorkspace,
    daemon::{ProfileEndpoint, ProfileStore},
    service_tests::{
        ClientDraftPersistenceHost, ClientInstaller, Connection, DeviceFileTreePreferences,
        PairInput, ios_client_directory, pair_with_host, pair_with_host_with_relay,
    },
};
use morino_domain::{
    RuntimeState,
    session::{
        conversation::TimelineItem,
        message::{ContentBlock, MessageRole},
        permission::PermissionDecision,
    },
    workspace::WorkspaceFileId,
};
use morino_service_tests::process::SpawnedDaemon;
use morino_ui_core::ipc::async_runtime;
use morino_ui_files::{
    editor::{EditorAction, EditorIntent},
    runtime::FilesHandle,
};
use morino_ui_sessions::plugin::SessionsHandle;
use morino_ui_workspace::snapshot::{DaemonEndpointSummary, Snapshot, Status};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireWorkspaceDefinition,
    host_paths::{
        OPERATION_HOST_BROWSE_DIRECTORIES, OPERATION_HOST_CREATE_DIRECTORY,
        WireHostBrowseDirectoriesRequest, WireHostBrowseDirectoriesResult,
        WireHostCreateDirectoryRequest, WireHostCreateDirectoryResult,
    },
    ids::WirePath,
    local_tls::{OPERATION_LOCAL_TLS_SETTINGS, WireLocalTlsSettings, WireLocalTlsStatus},
    pairing::{
        OPERATION_PAIRING_DECIDE, OPERATION_PAIRING_REVOKE, OPERATION_PAIRING_STATUS,
        WirePairingAck, WirePairingDecide, WirePairingRevoke, WirePairingRevokeResult,
        WirePairingSession, WirePairingStatus,
    },
};

fn start(socket: &Path, data: &Path) -> SpawnedDaemon {
    let program = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    SpawnedDaemon::start(program, socket, data, None, "secure-listener", "test").unwrap()
}

fn tls(socket: &Path) -> Result<ClientControl, RemoteError> {
    ClientControl::connect_local_tls(socket, "secure-listener", "test")
}

#[test]
fn secure_listener_is_opt_in_live_and_persists_only_the_choice() {
    let dir = tempfile::Builder::new()
        .prefix("tls-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("d.sock");
    let data = dir.path().join("data");
    let daemon = start(&socket, &data);
    let unix = daemon.control();
    let service = unix.daemon_service_id().unwrap();
    assert!(!unix.local_tls_settings(&service, None).unwrap());
    assert!(
        matches!(tls(&socket), Err(RemoteError::Operation(error)) if error.code == ErrorCode::Rejected)
    );

    // Send the stale epoch through the wire to exercise the daemon's fence.
    let mut old_service = service.clone();
    old_service.epoch ^= 1;
    let stale_lane =
        ClientControl::connect_socket(&socket, "secure-listener-stale", "test").unwrap();
    let stale = stale_lane.client().call::<WireLocalTlsStatus>(
        OPERATION_LOCAL_TLS_SETTINGS,
        serde_json::to_value(WireLocalTlsSettings {
            schema: WIRE_SCHEMA_VERSION,
            service: (&old_service).into(),
            enabled: Some(true),
        })
        .unwrap(),
    );
    assert!(matches!(stale, Err(RemoteError::Closed(_))));
    assert_eq!(
        stale_lane.client().invalidation().unwrap().error_code,
        Some(ErrorCode::StaleService),
    );
    assert!(!unix.local_tls_settings(&service, None).unwrap());

    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let project = project.canonicalize().unwrap();
    unix.register_project(&project, "TLS project", None)
        .unwrap();
    let key = unix
        .register_workspace(WireWorkspaceDefinition {
            id: "tls-workspace".into(),
            project: WirePath::from_path(&project).unwrap(),
            checkout: None,
            name: "TLS workspace".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    assert!(unix.local_tls_settings(&service, Some(true)).unwrap());
    let encrypted = tls(&socket).unwrap();
    assert_eq!(encrypted.daemon_service_id().unwrap(), service);
    let workspace = encrypted.open_workspace_key(key.clone()).unwrap();
    assert_eq!(workspace.key(), &key);
    let registry = encrypted.registry_snapshot_at(&service).unwrap();
    assert_eq!(registry.workspaces.len(), 1);
    // Changing host settings or issuing credentials still needs Unix authority.
    assert!(
        matches!(encrypted.local_tls_settings(&service, Some(false)), Err(RemoteError::Operation(error)) if error.code == ErrorCode::Rejected)
    );
    assert!(
        matches!(encrypted.pairing_begin(&service), Err(RemoteError::Operation(error)) if error.code == ErrorCode::Rejected)
    );
    assert!(unix.local_tls_settings(&service, Some(true)).unwrap());
    assert!(
        encrypted.registry_snapshot_at(&service).is_ok(),
        "enabling again does not replace an active listener"
    );
    assert!(!unix.local_tls_settings(&service, Some(false)).unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while encrypted.client().closed_reason().is_none() {
        assert!(Instant::now() < deadline, "disabled TLS lane did not close");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(tls(&socket).is_err());
    assert_eq!(
        unix.registry_snapshot_at(&service)
            .unwrap()
            .workspaces
            .len(),
        1
    );
    drop(workspace);

    assert!(unix.local_tls_settings(&service, Some(true)).unwrap());
    drop(daemon);
    let restored = start(&socket, &data);
    let unix = restored.control();
    let new_service = unix.daemon_service_id().unwrap();
    assert_eq!(new_service.backend, service.backend);
    assert_ne!(new_service.epoch, service.epoch);
    assert!(unix.local_tls_settings(&new_service, None).unwrap());
    assert_eq!(
        tls(&socket).unwrap().daemon_service_id().unwrap(),
        new_service
    );
    assert!(!unix.local_tls_settings(&new_service, Some(false)).unwrap());
    drop(restored);
    let disabled = start(&socket, &data);
    let unix = disabled.control();
    assert!(
        !unix
            .local_tls_settings(&unix.daemon_service_id().unwrap(), None)
            .unwrap()
    );
}

#[test]
fn paired_tls_business_workflows_cover_workspaces_sessions_files_git_and_revocation() {
    use morino_api::{
        Command, CommandResult, ErrorCode, RequestPoll,
        commands::PromptMode,
        git::{
            GitCommitTarget, GitDiffContent, GitDiffSide, GitGraphQuery, GitWorktreeDiffRequest,
        },
        workspace::BrowserLinksAction,
    };
    use morino_ui_git::{
        plugin::GitHandle,
        reader::{GitAction, GitIntent, GitView},
    };
    use morino_wire::pairing::{OPERATION_PAIRING_BEGIN, WirePairingServiceRequest};

    let program = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let dir = tempfile::Builder::new()
        .prefix("paired-biz-")
        .tempdir_in("/tmp")
        .unwrap();
    let project_dir = dir.path().join("paired-project");
    std::fs::create_dir_all(project_dir.join("src")).unwrap();
    let project_root = project_dir.canonicalize().unwrap();
    std::fs::write(project_root.join("README.md"), "# Paired Demo\n").unwrap();
    std::fs::write(
        project_root.join("src/lib.rs"),
        "pub fn hello() -> &'static str { \"ok\" }\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&project_root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&["add", "README.md", "src/lib.rs"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "--no-gpg-sign",
        "-m",
        "initial commit",
    ]);

    let socket_a = dir.path().join("a.sock");
    let socket_b = dir.path().join("b.sock");
    let _daemon_a = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program.clone(),
            &socket_a,
            dir.path().join("data-a"),
            None,
            "paired-biz-a",
            "test",
        )
        .unwrap(),
    );
    let daemon_b = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            program,
            &socket_b,
            dir.path().join("data-b"),
            None,
            "paired-biz-b",
            "test",
            &[
                ("MORINO_DAEMON_FIXTURE_AGENT", "1"),
                ("HOME", dir.path().to_str().unwrap()),
            ],
        )
        .unwrap(),
    );
    let control_b = daemon_b.control();
    control_b
        .register_project(&project_root, "Paired Project", None)
        .unwrap();
    control_b
        .select_project_agent(&project_root, "fixture")
        .unwrap();
    let ws_initial = control_b
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-paired".into(),
            project: WirePath::from_path(&project_root).unwrap(),
            checkout: None,
            name: "Paired Workspace".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    // Real TLS 1.3 pairing ceremony with approval on the host daemon.
    let service_b = control_b.daemon_service_id().unwrap();
    let pairing = control_b.pairing_begin(&service_b).unwrap();
    let client_dir = dir.path().join("client");
    std::fs::create_dir_all(&client_dir).unwrap();
    let pref_dir = client_dir.clone();
    let pair_dir = client_dir.join("paired-credentials");
    let pair_input = PairInput {
        endpoints: vec!["127.0.0.1".into()],
        port: pairing.port,
        pin: pairing.pin.clone(),
        code: Some(pairing.code.clone()),
        token: None,
        device_name: "Paired Phone".into(),
        user_override: None,
    };
    let pair_thread = thread::spawn(move || pair_with_host(pair_input, &pair_dir));
    let deadline = Instant::now() + Duration::from_secs(10);
    let request_id = loop {
        let status = control_b.pairing_status(&service_b).unwrap();
        if let Some(pending) = status
            .pending
            .iter()
            .find(|p| p.device_name == "Paired Phone")
        {
            break pending.request_id.clone();
        }
        assert!(
            Instant::now() < deadline,
            "pairing approval request timed out"
        );
        thread::sleep(Duration::from_millis(25));
    };
    control_b
        .pairing_decide(&service_b, request_id, true)
        .unwrap();
    let completed = pair_thread
        .join()
        .expect("pairing thread panicked")
        .expect("pairing failed");
    let device_id = match &completed.draft.endpoint {
        ProfileEndpoint::PairedTls { device_id, .. } => device_id.clone(),
        other => panic!("expected PairedTls endpoint, got {other:?}"),
    };

    // Start production client runtime with Git, Files, and Sessions plugins.
    let installer: ClientInstaller = Box::new(|env, owner, workers| {
        let (git, git_feature) = morino_ui_git::plugin::install(env)?;
        owner.git = Some(git);
        workers.register(git_feature);
        let (files, files_feature) =
            morino_ui_files::plugin::build::<RemoteWorkspace, _>(env, ClientDraftPersistenceHost);
        owner.files = Some(files);
        workers.register(Box::new(files_feature));
        let (sessions, sessions_feature) = morino_ui_sessions::plugin::build::<RemoteWorkspace>(
            env,
            async_runtime::runtime().clone(),
            None,
        );
        owner.sessions = Some(sessions);
        workers.register(Box::new(sessions_feature));
        Ok(())
    });
    let connection = Connection::start_isolated_with(socket_a, client_dir, installer).unwrap();
    connection
        .feature::<FilesHandle<RemoteWorkspace>>()
        .unwrap()
        .install_preferences(Arc::new(DeviceFileTreePreferences::load(&pref_dir)));
    let wait_snapshot = |predicate: &dyn Fn(&Snapshot) -> bool, label: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(model) = connection.take() {
                assert!(
                    model.error.is_none(),
                    "worker failed at {label}: {:?}",
                    model.error
                );
                if predicate(&model) {
                    return model;
                }
            }
            assert!(Instant::now() < deadline, "snapshot deadline: {label}");
            thread::sleep(Duration::from_millis(10));
        }
    };
    wait_snapshot(&|m| m.connected, "daemon_a connected");

    connection
        .add_paired_and_connect(completed.draft, completed.expected_backend)
        .unwrap()
        .recv_timeout(Duration::from_secs(15))
        .unwrap()
        .unwrap();

    let paired_ready = wait_snapshot(
        &|m| {
            m.daemon_for_backend(&ws_initial.backend)
                .is_some_and(|row| {
                    row.connected
                        && matches!(row.endpoint, DaemonEndpointSummary::PairedTls { .. })
                        && row.projects.len() == 1
                        && row.workspaces.len() == 1
                        && row.workspaces[0].key == ws_initial
                })
        },
        "paired host connected with initial project and workspace",
    );
    let row_b = paired_ready
        .daemon_for_backend(&ws_initial.backend)
        .unwrap();
    let profile_id = row_b.id.clone().expect("paired profile id");
    let paired_service = row_b.service.clone().expect("paired service id");
    let registry_version = row_b.registry_version.clone().expect("registry version");
    let project_id = row_b.projects[0].id.clone();
    assert_eq!(row_b.projects[0].title, "Paired Project");

    // Workspaces + security boundary checks over PairedTls.
    let select_req = connection.select(ws_initial.clone()).unwrap();
    wait_snapshot(
        &|m| {
            m.request == select_req
                && m.status == Status::Observing
                && m.selected.as_ref() == Some(&ws_initial)
        },
        "observe initial workspace over PairedTls",
    );
    let lane: Arc<RemoteWorkspace> = connection
        .workspace_lane(&ws_initial)
        .expect("paired workspace lane");
    let links = async_runtime::block_on(async {
        tokio::time::timeout(
            Duration::from_secs(5),
            morino_ui_browser::ipc::browser_links(
                lane.requests(),
                lane.key(),
                BrowserLinksAction::List,
            ),
        )
        .await
        .expect("browser links timeout")
    })
    .expect("mTLS workspace must be authenticated for browser links");
    assert!(links.is_empty());

    assert!(
        morino_ui_workspace::registry::set_host_name(
            lane.requests(),
            &paired_service,
            registry_version,
            "Forbidden".into(),
        )
        .unwrap_err()
        .to_string()
        .contains("requires an authenticated local connection")
    );
    // An already-paired mTLS client CAN manage pairing on the remote host
    // (begin/status/decide/revoke), enabling Mac -> remote host -> phone pairing.
    let nested_session: WirePairingSession = lane
        .client()
        .call(
            OPERATION_PAIRING_BEGIN,
            serde_json::to_value(WirePairingServiceRequest {
                schema: WIRE_SCHEMA_VERSION,
                service: (&paired_service).into(),
            })
            .unwrap(),
        )
        .expect("paired device must be allowed to begin pairing on remote host");
    let nested_dir = dir.path().join("nested-client");
    std::fs::create_dir_all(&nested_dir).unwrap();
    let nested_input = PairInput {
        endpoints: vec!["127.0.0.1".into()],
        port: nested_session.port,
        pin: nested_session.pin.clone(),
        code: Some(nested_session.code.clone()),
        token: None,
        device_name: "Phone via Mac".into(),
        user_override: None,
    };
    let nested_pair_dir = nested_dir.join("paired-credentials");
    let nested_thread = thread::spawn(move || pair_with_host(nested_input, &nested_pair_dir));
    let deadline = Instant::now() + Duration::from_secs(10);
    let nested_request_id = loop {
        let status: WirePairingStatus = lane
            .client()
            .call(
                OPERATION_PAIRING_STATUS,
                serde_json::to_value(WirePairingServiceRequest {
                    schema: WIRE_SCHEMA_VERSION,
                    service: (&paired_service).into(),
                })
                .unwrap(),
            )
            .expect("paired device must be allowed to poll pairing status");
        if let Some(pending) = status
            .pending
            .iter()
            .find(|p| p.device_name == "Phone via Mac")
        {
            break pending.request_id.clone();
        }
        assert!(
            Instant::now() < deadline,
            "nested pairing request timed out"
        );
        thread::sleep(Duration::from_millis(25));
    };
    let ack: WirePairingAck = lane
        .client()
        .call(
            OPERATION_PAIRING_DECIDE,
            serde_json::to_value(WirePairingDecide {
                schema: WIRE_SCHEMA_VERSION,
                service: (&paired_service).into(),
                request_id: nested_request_id,
                approve: true,
            })
            .unwrap(),
        )
        .expect("paired device must be allowed to approve nested pairing");
    assert!(ack.ok);
    let nested_completed = nested_thread
        .join()
        .expect("nested pair thread panicked")
        .expect("nested pairing failed");
    let nested_device_id = match &nested_completed.draft.endpoint {
        ProfileEndpoint::PairedTls { device_id, .. } => device_id.clone(),
        other => panic!("expected PairedTls endpoint, got {other:?}"),
    };
    let revoked: WirePairingRevokeResult = lane
        .client()
        .call(
            OPERATION_PAIRING_REVOKE,
            serde_json::to_value(WirePairingRevoke {
                schema: WIRE_SCHEMA_VERSION,
                service: (&paired_service).into(),
                device_id: nested_device_id,
            })
            .unwrap(),
        )
        .expect("paired device must be allowed to revoke another device");
    assert!(revoked.revoked);

    // Directory proxy over PairedTls: browse, create folder, and verify listing.
    let browse_parent = format!("{}/", project_root.parent().unwrap().display());
    let browsed: WireHostBrowseDirectoriesResult = lane
        .client()
        .call(
            OPERATION_HOST_BROWSE_DIRECTORIES,
            serde_json::to_value(WireHostBrowseDirectoriesRequest {
                schema: WIRE_SCHEMA_VERSION,
                service: (&paired_service).into(),
                query: browse_parent.clone(),
                limit: 20,
            })
            .unwrap(),
        )
        .expect("browse directories over PairedTls");
    assert!(
        browsed
            .entries
            .iter()
            .any(|e| e.path.as_path() == project_root.as_path()),
        "expected project root in browse entries: {:?}",
        browsed.entries
    );
    let created_dir: WireHostCreateDirectoryResult = lane
        .client()
        .call(
            OPERATION_HOST_CREATE_DIRECTORY,
            serde_json::to_value(WireHostCreateDirectoryRequest {
                schema: WIRE_SCHEMA_VERSION,
                service: (&paired_service).into(),
                parent: project_root
                    .parent()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                name: "paired-new-project".into(),
            })
            .unwrap(),
        )
        .expect("create directory over PairedTls");
    assert!(created_dir.path.as_path().is_dir());

    // Create a second workspace directly from the paired client and switch between them.
    let created = connection
        .create_workspace(
            select_req,
            paired_service.clone(),
            project_id,
            "Paired Extra".into(),
            None,
        )
        .expect("create workspace over PairedTls");
    let deadline = Instant::now() + Duration::from_secs(20);
    let (ws_extra, _) = loop {
        if let Some(result) = created.lock().unwrap().take() {
            break result.expect("create workspace failed over PairedTls");
        }
        assert!(Instant::now() < deadline, "create workspace deadline");
        thread::sleep(Duration::from_millis(10));
    };
    wait_snapshot(
        &|m| {
            m.daemon_for_backend(&ws_initial.backend)
                .is_some_and(|row| row.workspaces.len() == 2)
        },
        "second workspace synced to paired snapshot",
    );
    let extra_req = connection.select(ws_extra.clone()).unwrap();
    wait_snapshot(
        &|m| {
            m.request == extra_req
                && m.status == Status::Observing
                && m.selected.as_ref() == Some(&ws_extra)
        },
        "observe second workspace over PairedTls",
    );
    let back_req = connection.select(ws_initial.clone()).unwrap();
    let back_snap = wait_snapshot(
        &|m| {
            m.request == back_req
                && m.status == Status::Observing
                && m.selected.as_ref() == Some(&ws_initial)
        },
        "switch back to initial workspace over PairedTls",
    );
    let current_service = back_snap.service.clone().expect("active service id");
    let lane = connection
        .workspace_lane(&ws_initial)
        .expect("re-acquired initial workspace lane");

    // Sessions workflow over PairedTls using deterministic fixture agent.
    let complete = |handle: RequestHandle<CommandResult>| -> CommandResult {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match handle.try_poll() {
                Ok(RequestPoll::Ready(result)) => return result.unwrap(),
                Ok(RequestPoll::Pending) => {}
                Err(error) if error.code == ErrorCode::Busy => {}
                Err(error) => panic!("command receipt failed: {error}"),
            }
            assert!(Instant::now() < deadline, "session command deadline");
            thread::sleep(Duration::from_millis(5));
        }
    };
    let backend = lane.backend();
    let CommandResult::SessionCreated(session_key) = complete(
        backend
            .command(Command::CreateSession {
                workspace: ws_initial.clone(),
            })
            .unwrap(),
    ) else {
        panic!("expected SessionCreated");
    };
    complete(
        backend
            .command(Command::OpenSession {
                session: session_key.clone(),
            })
            .unwrap(),
    );
    complete(
        backend
            .command(Command::SetSessionTitle {
                session: session_key.clone(),
                name: Some("Paired Chat".into()),
            })
            .unwrap(),
    );
    let sessions = connection.feature::<SessionsHandle>().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let scoped = sessions.snapshot();
        if scoped.scope.request == back_req
            && scoped
                .value
                .sessions
                .iter()
                .any(|row| row.key == session_key && row.title == "Paired Chat")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "session title not observed in SessionsHandle"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let mut detail = lane
        .observe_session_detail(session_key.clone(), NonZeroU64::new(32).unwrap())
        .unwrap();
    complete(
        backend
            .command(Command::Prompt {
                session: session_key.clone(),
                text: "Hello over PairedTls fixture-live".into(),
                mode: PromptMode::Prompt,
            })
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(snap) = detail.poll().expect("paired session detail poll") {
            let saw_assistant = snap.conversation.timeline.iter().any(|item| {
                matches!(
                    item,
                    TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg)
                        if msg.role == MessageRole::Assistant
                            && msg.blocks.iter().any(|b| {
                                matches!(b, ContentBlock::Text(text) if text.contains("fixture response"))
                            })
                )
            });
            if saw_assistant {
                break;
            }
        }
        assert!(Instant::now() < deadline, "paired session reply deadline");
        thread::sleep(Duration::from_millis(10));
    }
    drop(detail);

    // Files workflow over PairedTls: browse tree, open, edit, save, and live push.
    let files = connection
        .feature::<FilesHandle<RemoteWorkspace>>()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let files_scope = loop {
        let _ = files.try_take();
        let view = files.snapshot().value.view;
        assert!(view.error.is_none(), "paired files error: {:?}", view.error);
        if let (Some(scope), Some(tree)) = (view.scope, view.tree)
            && scope.workspace == ws_initial
            && tree.children.iter().any(|c| c.name == "README.md")
            && tree.children.iter().any(|c| c.name == "src")
        {
            break scope;
        }
        assert!(Instant::now() < deadline, "paired files tree deadline");
        thread::sleep(Duration::from_millis(10));
    };
    let editor = files.editor(&ws_initial).expect("paired file editor");
    let readme_id = WorkspaceFileId::new("README.md").unwrap();
    editor.open(files_scope.clone(), readme_id.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let incarnation = loop {
        let ev = editor.view();
        if let Some(doc) = ev
            .documents
            .iter()
            .find(|d| d.file == readme_id && d.loaded)
        {
            assert_eq!(doc.text, "# Paired Demo\n");
            assert!(doc.editable, "README.md must be editable over PairedTls");
            break doc.incarnation;
        }
        assert!(Instant::now() < deadline, "paired file open deadline");
        thread::sleep(Duration::from_millis(10));
    };
    let updated_readme = "# Paired Demo\nUpdated over PairedTls\n";
    editor
        .edit(readme_id.clone(), incarnation, updated_readme.into())
        .unwrap();
    editor
        .submit(EditorIntent {
            scope: files_scope,
            file: readme_id,
            incarnation,
            action: EditorAction::Save,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if std::fs::read_to_string(project_root.join("README.md"))
            .ok()
            .as_deref()
            == Some(updated_readme)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "paired file save did not reach host disk"
        );
        thread::sleep(Duration::from_millis(15));
    }
    std::fs::write(project_root.join("notes.txt"), "live push\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = files.try_take();
        let view = files.snapshot().value.view;
        if view
            .tree
            .as_ref()
            .is_some_and(|tree| tree.children.iter().any(|c| c.name == "notes.txt"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "paired files tree live push deadline"
        );
        thread::sleep(Duration::from_millis(15));
    }

    // Git workflow over PairedTls: branch, dirty status, commit graph, and diff.
    let git_handle = connection.feature::<GitHandle>().unwrap();
    let wait_git = |predicate: &dyn Fn(&GitView) -> bool, label: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let _ = git_handle.try_take();
            let view = git_handle.snapshot().view;
            if predicate(&view) {
                return view;
            }
            assert!(Instant::now() < deadline, "paired git deadline: {label}");
            thread::sleep(Duration::from_millis(15));
        }
    };
    git_handle.set_demand(back_req, Some(current_service));
    let git_ready = wait_git(
        &|view| {
            view.scope
                .as_ref()
                .is_some_and(|s| s.workspace == ws_initial)
                && view.status().is_some_and(|st| {
                    st.head.branch.as_deref() == Some("main")
                        && st.paths.iter().any(|p| p.path.as_bytes() == b"README.md")
                        && st.paths.iter().any(|p| p.path.as_bytes() == b"notes.txt")
                })
        },
        "dirty status on main branch",
    );
    let git_status = git_ready.status().unwrap();
    let status_version = git_status.version();
    let readme_path = git_status
        .paths
        .iter()
        .find(|p| p.path.as_bytes() == b"README.md")
        .unwrap()
        .path
        .clone();
    let git_scope = git_ready.scope.clone().unwrap();
    git_handle
        .submit(GitIntent {
            scope: git_scope.clone(),
            generation: git_ready.generation,
            action: GitAction::Graph(GitGraphQuery {
                filter: Default::default(),
                cursor: None,
                limit: 10,
                topology: false,
            }),
        })
        .unwrap();
    let graph_view = wait_git(
        &|view| view.generation > git_ready.generation && !view.loading,
        "git graph",
    );
    assert!(
        graph_view.graph_error.is_none(),
        "{:?}",
        graph_view.graph_error
    );
    let page = graph_view.graph.as_ref().unwrap();
    assert_eq!(page.value.commits[0].subject, "initial commit");
    let commit_target = GitCommitTarget {
        workspace: page.workspace.clone(),
        service: page.service.clone(),
        repository: page.repository.clone(),
        commit: page.value.commits[0].clone(),
        range_base: None,
    };
    git_handle
        .submit(GitIntent {
            scope: git_scope,
            generation: graph_view.generation,
            action: GitAction::WorktreeDiff(GitWorktreeDiffRequest {
                workspace: ws_initial.clone(),
                repository: commit_target.repository,
                path: readme_path,
                side: GitDiffSide::Unstaged,
                status_version,
                ignore_whitespace: false,
            }),
        })
        .unwrap();
    let diff_view = wait_git(
        &|view| view.generation > graph_view.generation && !view.loading,
        "git worktree diff",
    );
    assert!(diff_view.error.is_none(), "{:?}", diff_view.error);
    let diff = diff_view
        .worktree_diff
        .as_ref()
        .expect("worktree diff loaded");
    assert!(
        matches!(&diff.content, GitDiffContent::Sides { patch, .. } | GitDiffContent::Text(patch) if patch.contains("Updated over PairedTls")),
        "unexpected worktree diff content: {:?}",
        diff.content
    );

    // Revocation: host revokes the paired device; connection drops and reconnect is rejected.
    control_b.pairing_revoke(&service_b, device_id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(model) = connection.take()
            && model
                .daemon_for_backend(&ws_initial.backend)
                .is_some_and(|row| !row.connected)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "paired host did not disconnect after revoke"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let reconnect = connection
        .connect_daemon(profile_id)
        .unwrap()
        .recv_timeout(Duration::from_secs(15))
        .unwrap();
    assert!(
        reconnect.is_err(),
        "revoked PairedTls device must be rejected on reconnect"
    );
    connection.stop();
}

#[test]
fn paired_tls_joins_already_active_working_daemon_sessions_and_permissions() {
    use morino_api::{
        Command, CommandResult, ErrorCode, RequestPoll, commands::PromptMode,
        identity::RuntimeLease, observe::summary::Activity,
    };

    let program = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let dir = tempfile::Builder::new()
        .prefix("paired-busy-")
        .tempdir_in("/tmp")
        .unwrap();
    let project_dir = dir.path().join("busy-project");
    std::fs::create_dir_all(project_dir.join("src")).unwrap();
    let project_root = project_dir.canonicalize().unwrap();
    std::fs::write(project_root.join("README.md"), "# Busy Daemon\n").unwrap();
    std::fs::write(
        project_root.join("src/config.rs"),
        "pub const MAX: u32 = 1;\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&project_root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&["add", "README.md", "src/config.rs"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "--no-gpg-sign",
        "-m",
        "initial commit",
    ]);

    let socket_a = dir.path().join("a.sock");
    let socket_b = dir.path().join("b.sock");
    let _daemon_a = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program.clone(),
            &socket_a,
            dir.path().join("data-a"),
            None,
            "paired-busy-a",
            "test",
        )
        .unwrap(),
    );
    let daemon_b = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            program,
            &socket_b,
            dir.path().join("data-b"),
            None,
            "paired-busy-b",
            "test",
            &[
                ("MORINO_DAEMON_FIXTURE_AGENT", "1"),
                ("HOME", dir.path().to_str().unwrap()),
            ],
        )
        .unwrap(),
    );
    let control_b = daemon_b.control();
    control_b
        .register_project(&project_root, "Busy Project", None)
        .unwrap();
    control_b
        .select_project_agent(&project_root, "fixture")
        .unwrap();
    // Register idle workspace FIRST so default index-0 ordering would pick the wrong one.
    let ws_idle = control_b
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-idle".into(),
            project: WirePath::from_path(&project_root).unwrap(),
            checkout: None,
            name: "Idle Workspace".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let ws_busy = control_b
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-busy".into(),
            project: WirePath::from_path(&project_root).unwrap(),
            checkout: None,
            name: "Busy Workspace".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    let complete = |handle: RequestHandle<CommandResult>| -> CommandResult {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match handle.try_poll() {
                Ok(RequestPoll::Ready(result)) => return result.unwrap(),
                Ok(RequestPoll::Pending) => {}
                Err(error) if error.code == ErrorCode::Busy => {}
                Err(error) => panic!("command receipt failed: {error}"),
            }
            assert!(Instant::now() < deadline, "session command deadline");
            thread::sleep(Duration::from_millis(5));
        }
    };

    let make_installer = || -> ClientInstaller {
        Box::new(|env, owner, workers| {
            let (files, files_feature) = morino_ui_files::plugin::build::<RemoteWorkspace, _>(
                env,
                ClientDraftPersistenceHost,
            );
            owner.files = Some(files);
            workers.register(Box::new(files_feature));
            let (sessions, sessions_feature) = morino_ui_sessions::plugin::build::<RemoteWorkspace>(
                env,
                async_runtime::runtime().clone(),
                None,
            );
            owner.sessions = Some(sessions);
            workers.register(Box::new(sessions_feature));
            Ok(())
        })
    };

    // Host client creates real active work BEFORE any peer device pairs.
    let host_client_dir = dir.path().join("host-client");
    std::fs::create_dir_all(&host_client_dir).unwrap();
    let host_conn =
        Connection::start_isolated_with(socket_b.clone(), host_client_dir, make_installer())
            .unwrap();
    let wait_on = |conn: &Connection, predicate: &dyn Fn(&Snapshot) -> bool, label: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(model) = conn.take() {
                assert!(
                    model.error.is_none(),
                    "worker failed at {label}: {:?}",
                    model.error
                );
                if predicate(&model) {
                    return model;
                }
            }
            assert!(Instant::now() < deadline, "snapshot deadline: {label}");
            thread::sleep(Duration::from_millis(10));
        }
    };
    wait_on(&host_conn, &|m| m.connected, "host_conn connected");
    let host_req = host_conn.select(ws_busy.clone()).unwrap();
    wait_on(
        &host_conn,
        &|m| {
            m.request == host_req
                && m.status == Status::Observing
                && m.selected.as_ref() == Some(&ws_busy)
        },
        "host_conn observing ws_busy",
    );
    let host_lane = host_conn
        .workspace_lane(&ws_busy)
        .expect("host ws_busy lane");
    let host_backend = host_lane.backend();

    let CommandResult::SessionCreated(session_history) = complete(
        host_backend
            .command(Command::CreateSession {
                workspace: ws_busy.clone(),
            })
            .unwrap(),
    ) else {
        panic!("expected SessionCreated for history");
    };
    complete(
        host_backend
            .command(Command::OpenSession {
                session: session_history.clone(),
            })
            .unwrap(),
    );
    complete(
        host_backend
            .command(Command::SetSessionTitle {
                session: session_history.clone(),
                name: Some("History Session".into()),
            })
            .unwrap(),
    );
    let mut history_detail = host_lane
        .observe_session_detail(session_history.clone(), NonZeroU64::new(32).unwrap())
        .unwrap();
    complete(
        host_backend
            .command(Command::Prompt {
                session: session_history.clone(),
                text: "Hello history fixture-live".into(),
                mode: PromptMode::Prompt,
            })
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(snap) = history_detail.poll().expect("history detail poll") {
            let saw_reply = snap.conversation.timeline.iter().any(|item| {
                matches!(
                    item,
                    TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg)
                        if msg.role == MessageRole::Assistant
                            && msg.blocks.iter().any(|b| {
                                matches!(b, ContentBlock::Text(text) if text.contains("fixture response"))
                            })
                )
            });
            if saw_reply && snap.runtime == RuntimeState::Idle {
                break;
            }
        }
        assert!(Instant::now() < deadline, "history session did not settle");
        thread::sleep(Duration::from_millis(10));
    }
    drop(history_detail);

    let CommandResult::SessionCreated(session_pending) = complete(
        host_backend
            .command(Command::CreateSession {
                workspace: ws_busy.clone(),
            })
            .unwrap(),
    ) else {
        panic!("expected SessionCreated for pending");
    };
    complete(
        host_backend
            .command(Command::OpenSession {
                session: session_pending.clone(),
            })
            .unwrap(),
    );
    complete(
        host_backend
            .command(Command::SetSessionTitle {
                session: session_pending.clone(),
                name: Some("Pending Approval".into()),
            })
            .unwrap(),
    );
    // Prompt WITHOUT "fixture-live" raises a live permission request on the host daemon.
    complete(
        host_backend
            .command(Command::Prompt {
                session: session_pending.clone(),
                text: "Please review src/config.rs".into(),
                mode: PromptMode::Prompt,
            })
            .unwrap(),
    );
    let host_sessions = host_conn.feature::<SessionsHandle>().unwrap();
    let _ = host_sessions
        .mailbox()
        .focus(host_req, session_pending.clone());
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = host_sessions.try_take();
        let scoped = host_sessions.snapshot();
        if scoped
            .value
            .sessions
            .iter()
            .any(|row| row.key == session_pending && !row.permissions.is_empty())
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "host pending permission did not appear; rows={:?}",
            scoped
                .value
                .sessions
                .iter()
                .map(|r| (&r.key.session, &r.state, r.permissions.len()))
                .collect::<Vec<_>>()
        );
        thread::sleep(Duration::from_millis(15));
    }

    // Now pair a brand-new peer client into the already-busy host daemon over real TLS 1.3.
    let service_b = control_b.daemon_service_id().unwrap();
    let pairing = control_b.pairing_begin(&service_b).unwrap();
    let peer_dir = dir.path().join("peer-client");
    std::fs::create_dir_all(&peer_dir).unwrap();
    let pref_dir = peer_dir.clone();
    let pair_dir = peer_dir.join("paired-credentials");
    let pair_input = PairInput {
        endpoints: vec!["127.0.0.1".into()],
        port: pairing.port,
        pin: pairing.pin.clone(),
        code: Some(pairing.code.clone()),
        token: None,
        device_name: "Late-Joining Phone".into(),
        user_override: None,
    };
    let pair_thread = thread::spawn(move || pair_with_host(pair_input, &pair_dir));
    let deadline = Instant::now() + Duration::from_secs(10);
    let request_id = loop {
        let status = control_b.pairing_status(&service_b).unwrap();
        if let Some(pending) = status
            .pending
            .iter()
            .find(|p| p.device_name == "Late-Joining Phone")
        {
            break pending.request_id.clone();
        }
        assert!(Instant::now() < deadline, "pairing request timed out");
        thread::sleep(Duration::from_millis(25));
    };
    control_b
        .pairing_decide(&service_b, request_id, true)
        .unwrap();
    let completed = pair_thread.join().unwrap().unwrap();

    let peer_conn = Connection::start_isolated_with(socket_a, peer_dir, make_installer()).unwrap();
    peer_conn
        .feature::<FilesHandle<RemoteWorkspace>>()
        .unwrap()
        .install_preferences(Arc::new(DeviceFileTreePreferences::load(&pref_dir)));
    wait_on(
        &peer_conn,
        &|m| m.connected,
        "peer_conn connected to daemon_a",
    );
    peer_conn
        .add_paired_and_connect(completed.draft, completed.expected_backend)
        .unwrap()
        .recv_timeout(Duration::from_secs(15))
        .unwrap()
        .unwrap();

    // Verify member_activity highlights ws_busy over ws_idle and preferred_available_workspace picks ws_busy.
    let attention_snap = wait_on(
        &peer_conn,
        &|m| {
            m.workspace_available(&ws_idle)
                && m.workspace_available(&ws_busy)
                && m.member_activity
                    .get(&ws_busy)
                    .is_some_and(|a| a.activity == Activity::NeedsAttention)
        },
        "peer observes NeedsAttention on ws_busy",
    );
    assert_eq!(
        attention_snap.preferred_available_workspace(),
        Some(ws_busy.clone()),
        "preferred_available_workspace must pick ws_busy over earlier ws_idle"
    );

    // Select ws_busy and verify both pre-existing sessions and the pending permission appear.
    let peer_req = peer_conn.select(ws_busy.clone()).unwrap();
    wait_on(
        &peer_conn,
        &|m| {
            m.request == peer_req
                && m.status == Status::Observing
                && m.selected.as_ref() == Some(&ws_busy)
        },
        "peer observing ws_busy",
    );
    let peer_sessions = peer_conn.feature::<SessionsHandle>().unwrap();
    let _ = peer_sessions
        .mailbox()
        .focus(peer_req, session_pending.clone());
    let deadline = Instant::now() + Duration::from_secs(20);
    let target = loop {
        let _ = peer_sessions.try_take();
        let scoped = peer_sessions.snapshot();
        if scoped.scope.request == peer_req {
            let has_history = scoped
                .value
                .sessions
                .iter()
                .any(|row| row.key == session_history && row.title == "History Session");
            let pending_target = scoped
                .value
                .sessions
                .iter()
                .find(|row| row.key == session_pending && row.title == "Pending Approval")
                .and_then(|row| row.permissions.first())
                .filter(|perm| perm.request.title.contains("Allow the fixture tool?"))
                .map(|perm| perm.target.clone());
            if has_history && let Some(target) = pending_target {
                break target;
            }
        }
        assert!(
            Instant::now() < deadline,
            "peer did not observe both pre-existing sessions and pending permission"
        );
        thread::sleep(Duration::from_millis(15));
    };

    // Approve the pending permission over PairedTls and verify settlement on BOTH peer and host.
    let peer_lane = peer_conn
        .workspace_lane(&ws_busy)
        .expect("peer ws_busy lane");
    complete(
        peer_lane
            .backend()
            .command(Command::DecidePermission {
                lease: RuntimeLease {
                    service: target.service,
                    session: target.session,
                    generation: target.generation,
                },
                request: target.request,
                decision: PermissionDecision::Select("allow".into()),
            })
            .unwrap(),
    );

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = peer_sessions.try_take();
        let _ = host_sessions.try_take();
        let peer_ok = peer_sessions.snapshot().value.sessions.iter().any(|row| {
            row.key == session_pending
                && row.permissions.is_empty()
                && row.state == RuntimeState::Idle
        });
        let host_ok = host_sessions.snapshot().value.sessions.iter().any(|row| {
            row.key == session_pending
                && row.permissions.is_empty()
                && row.state == RuntimeState::Idle
        });
        if peer_ok && host_ok {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "permission settlement did not sync to both peer and host"
        );
        thread::sleep(Duration::from_millis(15));
    }

    peer_conn.stop();
    host_conn.stop();
}

#[test]
fn paired_tls_persists_credentials_and_profiles_inside_readonly_ios_container() {
    use std::os::unix::fs::PermissionsExt;

    struct UnlockGuard(PathBuf);
    impl Drop for UnlockGuard {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, Permissions::from_mode(0o755));
        }
    }

    let program = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let dir = tempfile::Builder::new()
        .prefix("ios-pair-")
        .tempdir_in("/tmp")
        .unwrap();
    let project_dir = dir.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_root = project_dir.canonicalize().unwrap();

    let anchor_socket = dir.path().join("anchor.sock");
    let _anchor_daemon = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program.clone(),
            &anchor_socket,
            dir.path().join("anchor-data"),
            None,
            "ios-pair-anchor",
            "test",
        )
        .unwrap(),
    );
    let host_socket = dir.path().join("host.sock");
    let host_daemon = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program,
            &host_socket,
            dir.path().join("host-data"),
            None,
            "ios-pair-host",
            "test",
        )
        .unwrap(),
    );
    let host_control = host_daemon.control();
    host_control
        .register_project(&project_root, "iOS Pair Project", None)
        .unwrap();
    host_control
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-ios-pair".into(),
            project: WirePath::from_path(&project_root).unwrap(),
            checkout: None,
            name: "iOS Pair Workspace".into(),
            sessions: vec![],
        })
        .unwrap();

    // Emulate a fresh physical iOS sandbox container: read-only `$HOME` and
    // no pre-created `Library/Application Support` directory.
    let container = dir.path().join("ios-container");
    let library = container.join("Library");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::set_permissions(&library, Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&container, Permissions::from_mode(0o555)).unwrap();
    let _unlock = UnlockGuard(container.clone());

    let service = host_control.daemon_service_id().unwrap();
    let pairing = host_control.pairing_begin(&service).unwrap();

    // Confirm legacy `$HOME/.morino/client` cannot persist credentials.
    let legacy_dir = container.join(".morino/client");
    let legacy_input = PairInput {
        endpoints: vec!["127.0.0.1".into()],
        port: pairing.port,
        pin: pairing.pin.clone(),
        code: Some(pairing.code.clone()),
        token: None,
        device_name: "Legacy iPhone".into(),
        user_override: None,
    };
    let legacy_thread = thread::spawn(move || pair_with_host(legacy_input, &legacy_dir));
    let deadline = Instant::now() + Duration::from_secs(10);
    let legacy_request_id = loop {
        let status = host_control.pairing_status(&service).unwrap();
        if let Some(pending) = status
            .pending
            .iter()
            .find(|p| p.device_name == "Legacy iPhone")
        {
            break pending.request_id.clone();
        }
        assert!(
            Instant::now() < deadline,
            "legacy pairing approval request timed out"
        );
        thread::sleep(Duration::from_millis(25));
    };
    host_control
        .pairing_decide(&service, legacy_request_id, true)
        .unwrap();
    let legacy_err = legacy_thread.join().unwrap().unwrap_err();
    assert!(
        legacy_err.contains("Could not save device credentials"),
        "expected credential save error for readonly $HOME/.morino, got {legacy_err:?}"
    );
    assert!(!container.join(".morino").exists());

    // Start a fresh pairing session for the real iOS client directory under `Library/Application Support/Morino`.
    let pairing = host_control.pairing_begin(&service).unwrap();
    let client_dir = ios_client_directory(&container);
    let pair_dir = client_dir.join("paired-credentials");
    let ios_input = PairInput {
        endpoints: vec!["127.0.0.1".into()],
        port: pairing.port,
        pin: pairing.pin.clone(),
        code: Some(pairing.code.clone()),
        token: None,
        device_name: "iPhone Sandbox".into(),
        user_override: None,
    };
    let ios_thread = thread::spawn(move || pair_with_host(ios_input, &pair_dir));
    let deadline = Instant::now() + Duration::from_secs(10);
    let ios_request_id = loop {
        let status = host_control.pairing_status(&service).unwrap();
        if let Some(pending) = status
            .pending
            .iter()
            .find(|p| p.device_name == "iPhone Sandbox")
        {
            break pending.request_id.clone();
        }
        assert!(
            Instant::now() < deadline,
            "iOS sandbox pairing approval request timed out"
        );
        thread::sleep(Duration::from_millis(25));
    };
    host_control
        .pairing_decide(&service, ios_request_id, true)
        .unwrap();
    let completed = ios_thread.join().unwrap().unwrap();
    let ProfileEndpoint::PairedTls {
        host,
        port,
        server_pin,
        device_id,
        endpoints,
        user_override,
    } = &completed.draft.endpoint
    else {
        panic!("expected PairedTls endpoint");
    };
    let cred_path = client_dir
        .join("paired-credentials")
        .join(format!("{device_id}.json"));
    assert!(cred_path.is_file());
    assert_eq!(
        std::fs::metadata(&cred_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let store = ProfileStore::new(client_dir.join("hosts")).unwrap();
    assert_eq!(store.load().unwrap().profiles.len(), 0);
    let conn = Connection::start_isolated(anchor_socket.clone(), client_dir.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(snap) = conn.take()
            && snap.connected
        {
            break;
        }
        assert!(Instant::now() < deadline, "client failed to connect");
        thread::sleep(Duration::from_millis(15));
    }
    conn.add_paired_and_connect(completed.draft.clone(), completed.expected_backend.clone())
        .unwrap()
        .recv_timeout(Duration::from_secs(15))
        .unwrap()
        .unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(loaded.profiles.len(), 1);
    assert!(matches!(
        &loaded.profiles[0].configuration.endpoint,
        ProfileEndpoint::PairedTls {
            host: saved_host,
            port: saved_port,
            server_pin: saved_pin,
            device_id: saved_device,
            endpoints: saved_eps,
            user_override: saved_override,
        } if saved_host == host
            && saved_port == port
            && saved_pin == server_pin
            && saved_device == device_id
            && saved_eps == endpoints
            && saved_override == user_override
    ));

    // Confirm the paired daemon connects live over PairedTls and exposes the workspace.
    let profile_id = loaded.profiles[0].id.clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(snap) = conn.take()
            && snap
                .daemon_for_backend(&completed.expected_backend)
                .is_some_and(|row| {
                    row.connected
                        && matches!(row.endpoint, DaemonEndpointSummary::PairedTls { .. })
                        && row.workspaces.len() == 1
                })
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "paired daemon did not report connected workspace over PairedTls"
        );
        thread::sleep(Duration::from_millis(15));
    }

    // Confirm a cold restart loads saved credentials and profile from the read-only container.
    let _ = profile_id;
    conn.stop();
    let cold = Connection::start_isolated(anchor_socket, client_dir.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(snap) = cold.take()
            && snap
                .daemon_for_backend(&completed.expected_backend)
                .is_some_and(|row| {
                    row.connected
                        && matches!(row.endpoint, DaemonEndpointSummary::PairedTls { .. })
                        && row.workspaces.len() == 1
                })
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "cold reconnect did not load saved iOS container credentials and workspace"
        );
        thread::sleep(Duration::from_millis(15));
    }
    assert!(!container.join(".morino").exists());
    assert_eq!(
        std::fs::create_dir(container.join(".morino"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    cold.stop();
}

#[test]
#[ignore = "requires live Cloudflare Worker relay via MORINO_LIVE_RELAY_URL and MORINO_LIVE_RELAY_SECRET"]
fn paired_relay_live_business_workflows_run_over_cloudflare_worker() {
    use morino_api::{
        Command, CommandResult, ErrorCode, RequestPoll,
        commands::PromptMode,
        git::{
            GitCommitTarget, GitDiffContent, GitDiffSide, GitGraphQuery, GitWorktreeDiffRequest,
        },
    };
    use morino_domain::workspace::WorkspaceTerminalId;
    use morino_ui_git::{
        plugin::GitHandle,
        reader::{GitAction, GitIntent, GitView},
    };
    use morino_ui_terminal::binding::BindingOwner;
    use morino_wire::{pairing::PairingPayload, pty::WirePtySize};

    let relay_url = std::env::var("MORINO_LIVE_RELAY_URL").expect("MORINO_LIVE_RELAY_URL");
    let relay_secret = std::env::var("MORINO_LIVE_RELAY_SECRET").expect("MORINO_LIVE_RELAY_SECRET");
    let program = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let dir = tempfile::Builder::new()
        .prefix("relay-live-biz-")
        .tempdir_in("/tmp")
        .unwrap();
    let project_dir = dir.path().join("relay-project");
    std::fs::create_dir_all(project_dir.join("src")).unwrap();
    let project_root = project_dir.canonicalize().unwrap();
    std::fs::write(project_root.join("README.md"), "# Relay Demo\n").unwrap();
    std::fs::write(
        project_root.join("src/lib.rs"),
        "pub fn hello() -> &'static str { \"relay\" }\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&project_root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&["add", "README.md", "src/lib.rs"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "--no-gpg-sign",
        "-m",
        "initial commit",
    ]);

    let socket_a = dir.path().join("a.sock");
    let socket_b = dir.path().join("b.sock");
    let _daemon_a = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program.clone(),
            &socket_a,
            dir.path().join("data-a"),
            None,
            "relay-biz-a",
            "test",
        )
        .unwrap(),
    );
    let daemon_b = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            program,
            &socket_b,
            dir.path().join("data-b"),
            None,
            "relay-biz-b",
            "test",
            &[
                ("MORINO_DAEMON_FIXTURE_AGENT", "1"),
                ("HOME", dir.path().to_str().unwrap()),
                ("MORINO_RELAY_URL", relay_url.as_str()),
                ("MORINO_RELAY_SECRET", relay_secret.as_str()),
            ],
        )
        .unwrap(),
    );
    let control_b = daemon_b.control();
    control_b
        .register_project(&project_root, "Relay Project", None)
        .unwrap();
    control_b
        .select_project_agent(&project_root, "fixture")
        .unwrap();
    let ws = control_b
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-relay".into(),
            project: WirePath::from_path(&project_root).unwrap(),
            checkout: None,
            name: "Relay Workspace".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    // Begin pairing on daemon_b and verify the URI includes Cloudflare relay metadata.
    let service_b = control_b.daemon_service_id().unwrap();
    let pairing = control_b.pairing_begin(&service_b).unwrap();
    let payload = PairingPayload::decode_uri(&pairing.pair_uri).unwrap();
    let relay_ep = payload
        .effective_relays()
        .into_iter()
        .next()
        .expect("pairing URI must include Cloudflare Worker relay");
    // Give daemon_b's outbound control WebSocket a moment to register at the Cloudflare edge.
    thread::sleep(Duration::from_secs(2));

    // Pair strictly over the Cloudflare Worker (empty direct endpoints, port 0).
    let client_dir = dir.path().join("client");
    std::fs::create_dir_all(&client_dir).unwrap();
    let pref_dir = client_dir.clone();
    let pair_dir = client_dir.join("paired-credentials");
    let pair_input = PairInput {
        endpoints: Vec::new(),
        port: 0,
        pin: payload.pin,
        code: Some(payload.code),
        token: Some(payload.token),
        device_name: "Relay Phone".into(),
        user_override: None,
    };
    let pair_thread =
        thread::spawn(move || pair_with_host_with_relay(pair_input, Some(relay_ep), &pair_dir));
    let deadline = Instant::now() + Duration::from_secs(25);
    let request_id = loop {
        let status = control_b.pairing_status(&service_b).unwrap();
        if let Some(pending) = status
            .pending
            .iter()
            .find(|p| p.device_name == "Relay Phone")
        {
            break pending.request_id.clone();
        }
        assert!(
            Instant::now() < deadline,
            "relay pairing approval request timed out"
        );
        thread::sleep(Duration::from_millis(50));
    };
    control_b
        .pairing_decide(&service_b, request_id, true)
        .unwrap();
    let mut completed = pair_thread
        .join()
        .expect("relay pairing thread panicked")
        .expect("relay pairing failed");
    eprintln!("[relay-live] pairing OK");
    let device_id = match &mut completed.draft.endpoint {
        ProfileEndpoint::PairedTls {
            host,
            port,
            device_id,
            endpoints,
            ..
        } => {
            // Point direct TCP/QUIC at an unreachable closed port (127.0.0.1:1) so 100% of
            // business and PTY traffic is forced through the live Cloudflare Worker.
            *host = "127.0.0.1".into();
            *port = 1;
            *endpoints = vec!["127.0.0.1".into()];
            device_id.clone()
        }
        other => panic!("expected PairedTls endpoint, got {other:?}"),
    };

    // Start production client runtime with Git, Files, and Sessions plugins.
    let installer: ClientInstaller = Box::new(|env, owner, workers| {
        let (git, git_feature) = morino_ui_git::plugin::install(env)?;
        owner.git = Some(git);
        workers.register(git_feature);
        let (files, files_feature) =
            morino_ui_files::plugin::build::<RemoteWorkspace, _>(env, ClientDraftPersistenceHost);
        owner.files = Some(files);
        workers.register(Box::new(files_feature));
        let (sessions, sessions_feature) = morino_ui_sessions::plugin::build::<RemoteWorkspace>(
            env,
            async_runtime::runtime().clone(),
            None,
        );
        owner.sessions = Some(sessions);
        workers.register(Box::new(sessions_feature));
        Ok(())
    });
    let connection = Connection::start_isolated_with(socket_a, client_dir, installer).unwrap();
    connection
        .feature::<FilesHandle<RemoteWorkspace>>()
        .unwrap()
        .install_preferences(Arc::new(DeviceFileTreePreferences::load(&pref_dir)));
    let wait_snapshot = |predicate: &dyn Fn(&Snapshot) -> bool, label: &str| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(model) = connection.take() {
                assert!(
                    model.error.is_none(),
                    "worker failed at {label}: {:?}",
                    model.error
                );
                if predicate(&model) {
                    return model;
                }
            }
            assert!(Instant::now() < deadline, "snapshot deadline: {label}");
            thread::sleep(Duration::from_millis(15));
        }
    };
    wait_snapshot(&|m| m.connected, "daemon_a connected");

    connection
        .add_paired_and_connect(completed.draft, completed.expected_backend)
        .unwrap()
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
        .unwrap();

    let paired_ready = wait_snapshot(
        &|m| {
            m.daemon_for_backend(&ws.backend).is_some_and(|row| {
                row.connected
                    && matches!(row.endpoint, DaemonEndpointSummary::PairedTls { .. })
                    && row.workspaces.iter().any(|w| w.key == ws)
            })
        },
        "paired host connected via live Cloudflare Worker",
    );
    let profile_id = paired_ready
        .daemon_for_backend(&ws.backend)
        .unwrap()
        .id
        .clone()
        .expect("paired profile id");
    let select_req = connection.select(ws.clone()).unwrap();
    let observed = wait_snapshot(
        &|m| {
            m.request == select_req
                && m.status == Status::Observing
                && m.selected.as_ref() == Some(&ws)
        },
        "observe workspace over live Cloudflare Worker",
    );
    let current_service = observed.service.clone().expect("active service id");
    let lane = connection
        .workspace_lane(&ws)
        .expect("relay workspace lane");
    eprintln!("[relay-live] workspace observe OK");

    // 1. Sessions workflow over live Cloudflare Worker.
    let complete = |handle: RequestHandle<CommandResult>| -> CommandResult {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match handle.try_poll() {
                Ok(RequestPoll::Ready(result)) => return result.unwrap(),
                Ok(RequestPoll::Pending) => {}
                Err(error) if error.code == ErrorCode::Busy => {}
                Err(error) => panic!("command receipt failed: {error}"),
            }
            assert!(Instant::now() < deadline, "relay session command deadline");
            thread::sleep(Duration::from_millis(10));
        }
    };
    let backend = lane.backend();
    let CommandResult::SessionCreated(session_key) = complete(
        backend
            .command(Command::CreateSession {
                workspace: ws.clone(),
            })
            .unwrap(),
    ) else {
        panic!("expected SessionCreated");
    };
    complete(
        backend
            .command(Command::OpenSession {
                session: session_key.clone(),
            })
            .unwrap(),
    );
    let mut detail = lane
        .observe_session_detail(session_key.clone(), NonZeroU64::new(32).unwrap())
        .unwrap();
    complete(
        backend
            .command(Command::Prompt {
                session: session_key,
                text: "Hello over Cloudflare Relay fixture-live".into(),
                mode: PromptMode::Prompt,
            })
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(snap) = detail.poll().expect("relay session detail poll") {
            let saw_assistant = snap.conversation.timeline.iter().any(|item| {
                matches!(
                    item,
                    TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg)
                        if msg.role == MessageRole::Assistant
                            && msg.blocks.iter().any(|b| {
                                matches!(b, ContentBlock::Text(text) if text.contains("fixture response"))
                            })
                )
            });
            if saw_assistant {
                break;
            }
        }
        assert!(Instant::now() < deadline, "relay session reply deadline");
        thread::sleep(Duration::from_millis(15));
    }
    drop(detail);
    eprintln!("[relay-live] sessions OK");

    // 2. Files workflow: browse tree, open, edit, save over live Cloudflare Worker.
    let files = connection
        .feature::<FilesHandle<RemoteWorkspace>>()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let files_scope = loop {
        let _ = files.try_take();
        let view = files.snapshot().value.view;
        assert!(view.error.is_none(), "relay files error: {:?}", view.error);
        if let (Some(scope), Some(tree)) = (view.scope, view.tree)
            && scope.workspace == ws
            && tree.children.iter().any(|c| c.name == "README.md")
        {
            break scope;
        }
        assert!(Instant::now() < deadline, "relay files tree deadline");
        thread::sleep(Duration::from_millis(15));
    };
    let editor = files.editor(&ws).expect("relay file editor");
    let readme_id = WorkspaceFileId::new("README.md").unwrap();
    editor.open(files_scope.clone(), readme_id.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let incarnation = loop {
        let ev = editor.view();
        if let Some(doc) = ev
            .documents
            .iter()
            .find(|d| d.file == readme_id && d.loaded)
        {
            assert_eq!(doc.text, "# Relay Demo\n");
            assert!(doc.editable);
            break doc.incarnation;
        }
        assert!(Instant::now() < deadline, "relay file open deadline");
        thread::sleep(Duration::from_millis(15));
    };
    let updated_readme = "# Relay Demo\nUpdated over Cloudflare Relay\n";
    editor
        .edit(readme_id.clone(), incarnation, updated_readme.into())
        .unwrap();
    editor
        .submit(EditorIntent {
            scope: files_scope,
            file: readme_id,
            incarnation,
            action: EditorAction::Save,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if std::fs::read_to_string(project_root.join("README.md"))
            .ok()
            .as_deref()
            == Some(updated_readme)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "relay file save did not reach host disk"
        );
        thread::sleep(Duration::from_millis(20));
    }
    eprintln!("[relay-live] files OK");

    // 3. Git workflow: status, graph, and diff over live Cloudflare Worker.
    let git_handle = connection.feature::<GitHandle>().unwrap();
    let wait_git = |predicate: &dyn Fn(&GitView) -> bool, label: &str| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let _ = git_handle.try_take();
            let view = git_handle.snapshot().view;
            if predicate(&view) {
                return view;
            }
            assert!(Instant::now() < deadline, "relay git deadline: {label}");
            thread::sleep(Duration::from_millis(20));
        }
    };
    git_handle.set_demand(select_req, Some(current_service));
    let git_ready = wait_git(
        &|view| {
            view.scope.as_ref().is_some_and(|s| s.workspace == ws)
                && view.status().is_some_and(|st| {
                    st.head.branch.as_deref() == Some("main")
                        && st.paths.iter().any(|p| p.path.as_bytes() == b"README.md")
                })
        },
        "relay git status",
    );
    let git_status = git_ready.status().unwrap();
    let status_version = git_status.version();
    let readme_path = git_status
        .paths
        .iter()
        .find(|p| p.path.as_bytes() == b"README.md")
        .unwrap()
        .path
        .clone();
    let git_scope = git_ready.scope.clone().unwrap();
    git_handle
        .submit(GitIntent {
            scope: git_scope.clone(),
            generation: git_ready.generation,
            action: GitAction::Graph(GitGraphQuery {
                filter: Default::default(),
                cursor: None,
                limit: 10,
                topology: false,
            }),
        })
        .unwrap();
    let graph_view = wait_git(
        &|view| view.generation > git_ready.generation && !view.loading,
        "relay git graph",
    );
    let page = graph_view.graph.as_ref().unwrap();
    let commit_target = GitCommitTarget {
        workspace: page.workspace.clone(),
        service: page.service.clone(),
        repository: page.repository.clone(),
        commit: page.value.commits[0].clone(),
        range_base: None,
    };
    git_handle
        .submit(GitIntent {
            scope: git_scope,
            generation: graph_view.generation,
            action: GitAction::WorktreeDiff(GitWorktreeDiffRequest {
                workspace: ws.clone(),
                repository: commit_target.repository,
                path: readme_path,
                side: GitDiffSide::Unstaged,
                status_version,
                ignore_whitespace: false,
            }),
        })
        .unwrap();
    let diff_view = wait_git(
        &|view| view.generation > graph_view.generation && !view.loading,
        "relay git worktree diff",
    );
    let diff = diff_view
        .worktree_diff
        .as_ref()
        .expect("relay worktree diff loaded");
    assert!(
        matches!(&diff.content, GitDiffContent::Sides { patch, .. } | GitDiffContent::Text(patch) if patch.contains("Updated over Cloudflare Relay")),
        "unexpected relay diff content: {:?}",
        diff.content
    );
    eprintln!("[relay-live] git OK");

    // 4. PTY terminal workflow over a second concurrent WebSocket stream through the Worker.
    let terminal_id = WorkspaceTerminalId::new();
    let remote_pty = lane
        .pty_opener()
        .open_terminal(
            WirePtySize {
                rows: 24,
                columns: 80,
                pixel_width: 640,
                pixel_height: 480,
            },
            &terminal_id,
        )
        .expect("open PTY over live Cloudflare Worker");
    let mut cursor = 0_u64;
    let mut pty_output = Vec::new();
    remote_pty
        .write(b"printf 'MORINO_%s_OK\\n' RELAY_PTY\n")
        .expect("write PTY input over relay");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(chunk) = remote_pty.read(cursor) {
            cursor = chunk.next;
            pty_output.extend_from_slice(&chunk.bytes);
            if String::from_utf8_lossy(&pty_output).contains("MORINO_RELAY_PTY_OK") {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "did not observe PTY output over relay; got: {:?}",
            String::from_utf8_lossy(&pty_output)
        );
        thread::sleep(Duration::from_millis(40));
    }
    drop(remote_pty);
    eprintln!("[relay-live] pty OK");

    // 5. Revocation: revoke on daemon_b -> Worker edge disconnects and blocks reconnect.
    control_b.pairing_revoke(&service_b, device_id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if let Some(model) = connection.take()
            && model
                .daemon_for_backend(&ws.backend)
                .is_some_and(|row| !row.connected)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "relay host did not disconnect after revoke"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let reconnect = connection
        .connect_daemon(profile_id)
        .unwrap()
        .recv_timeout(Duration::from_secs(20))
        .unwrap();
    assert!(
        reconnect.is_err(),
        "revoked relay device must be rejected on reconnect"
    );
    eprintln!("[relay-live] revoke OK");
    connection.stop();
}
