//! Real-daemon multi-client E2E coverage for `workspace.surface_sync.v1`.
#![cfg(unix)]

use std::{
    collections::BTreeMap,
    fs::Permissions,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};

use morino_api::{
    BackendHandle, BackendId, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll,
    ServiceId, WorkspaceKey,
};
use morino_client::{
    LocalDaemon, RemoteClient, RemoteWorkspace,
    service_tests::{Connection, LocalProfile, SurfaceObserver, scripted_registry_daemon},
};
use morino_domain::workspace::{
    BrowserTabId, ClientFormFactor, DesktopLayoutSnapshot, DesktopPaneSnapshot, DesktopSplitAxis,
    DesktopStageSnapshot, DesktopTilingNode, DrawerLayoutSnapshot, FormFactorWorkspaceLayout,
    MobileLayoutSnapshot, ProjectId, SidebarOrderState, SyncedTabKey, SyncedTabPayload,
    SyncedTerminalStatus, WorkspaceFileId, WorkspaceId, WorkspaceTabsState, WorkspaceTerminalId,
};
use morino_protocol::ClientIdentity;
use morino_service_tests::process::SpawnedDaemon;
use morino_ui_core::{ipc::async_runtime::block_on, runtime::activity::PlatformSignal};
use morino_ui_terminal::binding::BindingOwner as _;
use morino_ui_workspace::snapshot::Snapshot;
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireWorkspaceDefinition,
    files::{OPERATION_FILE_ACCESS, WireFileAccess, WireFileOperation, WireFileReply},
    ids::{WireBackendId, WirePath, WireServiceId, WireWorkspaceKey},
    pty::WirePtySize,
    surface::{FEATURE_WORKSPACE_SURFACE_SYNC, WireSurfaceMutation, WireSurfaceSnapshot},
};

struct DaemonFixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    socket: PathBuf,
    data: PathBuf,
    codex_launcher: PathBuf,
    daemon: Option<SpawnedDaemon>,
    workspace: WorkspaceKey,
}

impl DaemonFixture {
    fn start(prefix: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in("/tmp")
            .unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let socket = dir.path().join("d.sock");
        let data = dir.path().join("data");
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../agents/codex/tests/support/app-server.mjs");
        let codex_launcher = dir.path().join("codex-fixture");
        std::fs::write(
            &codex_launcher,
            format!(
                "#!/bin/sh\nexec node '{}' follow-up-send-now \"$@\"\n",
                script.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&codex_launcher, Permissions::from_mode(0o700)).unwrap();

        let daemon = Self::spawn_daemon(dir.path(), &socket, &data, &codex_launcher);
        let control = daemon.control();
        assert!(
            control
                .bootstrap()
                .capabilities
                .features
                .iter()
                .any(|f| f == FEATURE_WORKSPACE_SURFACE_SYNC),
            "daemon must advertise {FEATURE_WORKSPACE_SURFACE_SYNC}"
        );
        control.register_project(&root, "Surface", None).unwrap();
        control.select_project_agent(&root, "codex").unwrap();
        let registered = control
            .register_workspace(WireWorkspaceDefinition {
                id: "surface-e2e".into(),
                project: WirePath::from_path(&root).unwrap(),
                checkout: None,
                name: "Surface".into(),
                sessions: vec![],
            })
            .unwrap();
        let workspace = registered.workspace.to_api().unwrap();
        Self {
            _dir: dir,
            root,
            socket,
            data,
            codex_launcher,
            daemon: Some(daemon),
            workspace,
        }
    }

    fn spawn_daemon(
        home: &Path,
        socket: &Path,
        data: &Path,
        codex_launcher: &Path,
    ) -> SpawnedDaemon {
        let program = std::env::var_os("MORINO_TEST_DAEMON")
            .expect("run through scripts/test_client_daemon.py -- <test command>");
        SpawnedDaemon::from_local(
            LocalDaemon::start_with_environment(
                program,
                socket,
                data,
                None,
                "surface-sync-e2e",
                "test",
                &[
                    ("SHELL", "/bin/sh"),
                    ("HOME", home.to_str().expect("UTF-8 home path")),
                    (
                        "MORINO_CODEX_PATH",
                        codex_launcher.to_str().expect("UTF-8 codex launcher"),
                    ),
                ],
            )
            .unwrap(),
        )
    }

    fn restart(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            daemon.shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.socket.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        self.daemon = Some(Self::spawn_daemon(
            self._dir.path(),
            &self.socket,
            &self.data,
            &self.codex_launcher,
        ));
    }

    fn connect_client(&self, name: &str) -> (Arc<RemoteClient>, ServiceId) {
        let hello = morino_client::hello_for_socket(&self.socket, name, "test").unwrap();
        let transport = morino_transport::connect_unix(&self.socket).unwrap();
        let (client, bootstrap) =
            RemoteClient::connect_with_output(transport, &hello, None).unwrap();
        (client, bootstrap.service.to_api().unwrap())
    }

    fn open_workspace(&self, name: &str) -> RemoteWorkspace {
        RemoteWorkspace::open_key(
            &self.socket,
            self.workspace.clone(),
            ClientIdentity {
                name: name.into(),
                version: "test".into(),
            },
        )
        .unwrap()
    }
}

#[track_caller]
fn complete<T: Clone>(request: RequestHandle<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match request.try_poll() {
            Ok(RequestPoll::Ready(result)) => return result.unwrap(),
            Ok(RequestPoll::Pending) => {}
            Err(error) if error.code == ErrorCode::Busy => {}
            Err(error) => panic!("request observation failed: {error:?}"),
        }
        assert!(Instant::now() < deadline, "request deadline");
        thread::sleep(Duration::from_millis(5));
    }
}

fn call(backend: &BackendHandle, command: Command) -> CommandResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match backend.command(command.clone()) {
            Ok(request) => return complete(request),
            Err(error) if error.code == ErrorCode::Busy => {
                assert!(Instant::now() < deadline, "command admission deadline");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("command admission failed: {error:?}"),
        }
    }
}

fn wait_surface(
    observer: &mut SurfaceObserver,
    last: &mut Option<WireSurfaceSnapshot>,
    predicate: impl Fn(&WireSurfaceSnapshot) -> bool,
) -> WireSurfaceSnapshot {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match observer.poll() {
            Ok(Some(snapshot)) => {
                *last = Some(snapshot);
            }
            Ok(None) => {}
            Err(()) => panic!("surface observer stream failed"),
        }
        if let Some(current) = last.as_ref()
            && predicate(current)
        {
            return current.clone();
        }
        assert!(
            Instant::now() < deadline,
            "surface snapshot did not converge; last={last:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_connection_snapshot(
    connection: &Connection,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(snapshot) = connection.take()
            && predicate(&snapshot)
        {
            return snapshot;
        }
        assert!(Instant::now() < deadline, "connection snapshot deadline");
        thread::sleep(Duration::from_millis(10));
    }
}

fn empty_tabs() -> WorkspaceTabsState {
    WorkspaceTabsState::default()
}

fn file_access(ws: &RemoteWorkspace, operation: WireFileOperation) -> WireFileReply {
    let req = WireFileAccess {
        schema: WIRE_SCHEMA_VERSION,
        workspace: WireWorkspaceKey::from(ws.key()),
        operation,
        client_intent_id: None,
    };
    block_on(
        ws.requests()
            .call_async(OPERATION_FILE_ACCESS, serde_json::to_value(req).unwrap()),
    )
    .unwrap()
}

fn default_pty_size() -> WirePtySize {
    WirePtySize {
        rows: 24,
        columns: 80,
        pixel_width: 640,
        pixel_height: 480,
    }
}

fn open_file_mutation(ws: &WorkspaceKey, path: &str, focus: bool) -> WireSurfaceMutation {
    let file = WorkspaceFileId::new(path).unwrap();
    let display_name = file
        .as_path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    WireSurfaceMutation::OpenTab {
        workspace: WireWorkspaceKey::from(ws),
        key: SyncedTabKey::File { file },
        title: display_name.clone(),
        payload: SyncedTabPayload::File {
            relative_path: path.to_owned(),
            display_name,
            deleted: false,
        },
        focus,
        form_factor: Some(ClientFormFactor::Desktop),
    }
}

fn open_browser_mutation(
    ws: &WorkspaceKey,
    id: &BrowserTabId,
    url: &str,
    page_title: Option<&str>,
    focus: bool,
) -> WireSurfaceMutation {
    WireSurfaceMutation::OpenTab {
        workspace: WireWorkspaceKey::from(ws),
        key: SyncedTabKey::Browser {
            browser: id.clone(),
        },
        title: page_title.unwrap_or("Browser").to_owned(),
        payload: SyncedTabPayload::Browser {
            url: url.to_owned(),
            page_title: page_title.map(str::to_owned),
        },
        focus,
        form_factor: Some(ClientFormFactor::Desktop),
    }
}

#[test]
fn closed_tabs_across_all_five_kinds_never_resurrect_and_persist_across_restart() {
    let mut fixture = DaemonFixture::start("surface-close-");
    let (writer_client, _) = fixture.connect_client("writer");
    let (peer_client, peer_service) = fixture.connect_client("peer");
    let mut peer_obs = peer_client
        .observe_surface(&peer_service, ClientFormFactor::Desktop)
        .unwrap();
    let mut last_snap = None;

    let ws_conn = fixture.open_workspace("writer-ws");
    let backend = ws_conn.backend();

    // 1. Session tab (daemon-authoritative open/close).
    let CommandResult::SessionCreated(session_key) = call(
        &backend,
        Command::CreateSession {
            workspace: fixture.workspace.clone(),
        },
    ) else {
        panic!("expected SessionCreated");
    };
    let session_tab = SyncedTabKey::Session {
        session: session_key.session.clone(),
    };

    // 2. Terminal tab (daemon-authoritative open/close).
    let terminal_id = WorkspaceTerminalId::new();
    let pty = ws_conn
        .pty_opener()
        .open_terminal(default_pty_size(), &terminal_id)
        .unwrap();
    let terminal_tab = SyncedTabKey::Terminal {
        terminal: terminal_id.clone(),
    };

    // 3-5. File, Git, Browser tabs (client surface mutations).
    let file_tab = SyncedTabKey::File {
        file: WorkspaceFileId::new("notes.md").unwrap(),
    };
    let browser_id = BrowserTabId::new();
    let browser_tab = SyncedTabKey::Browser {
        browser: browser_id.clone(),
    };
    writer_client
        .mutate_surface(open_file_mutation(&fixture.workspace, "notes.md", false))
        .unwrap();
    writer_client
        .mutate_surface(WireSurfaceMutation::OpenTab {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            key: SyncedTabKey::Git,
            title: "Git".into(),
            payload: SyncedTabPayload::Git,
            focus: false,
            form_factor: Some(ClientFormFactor::Desktop),
        })
        .unwrap();
    writer_client
        .mutate_surface(open_browser_mutation(
            &fixture.workspace,
            &browser_id,
            "https://example.com",
            Some("Example"),
            false,
        ))
        .unwrap();

    // Client mutation bypass attempts for Session and Terminal MUST be rejected.
    assert!(
        writer_client
            .mutate_surface(WireSurfaceMutation::OpenTab {
                workspace: WireWorkspaceKey::from(&fixture.workspace),
                key: session_tab.clone(),
                title: "bypass".into(),
                payload: SyncedTabPayload::Session,
                focus: true,
                form_factor: Some(ClientFormFactor::Desktop),
            })
            .is_err()
    );
    assert!(
        writer_client
            .mutate_surface(WireSurfaceMutation::CloseTab {
                workspace: WireWorkspaceKey::from(&fixture.workspace),
                key: terminal_tab.clone(),
            })
            .is_err()
    );

    // Peer converges to all 5 open tabs.
    let ws_id = fixture.workspace.workspace.clone();
    wait_surface(&mut peer_obs, &mut last_snap, |snap| {
        let Some(ws) = snap.workspaces.get(&ws_id) else {
            return false;
        };
        ws.contains(&session_tab)
            && ws.contains(&terminal_tab)
            && ws.contains(&file_tab)
            && ws.contains(&SyncedTabKey::Git)
            && ws.contains(&browser_tab)
    });

    // Close all 5 tabs through their authoritative owners.
    let CommandResult::SessionClosePrepared { token, .. } = call(
        &backend,
        Command::PrepareSessionClose {
            session: session_key.clone(),
        },
    ) else {
        panic!("expected SessionClosePrepared");
    };
    let _ = call(&backend, Command::CommitSessionClose { token });
    pty.close().unwrap();
    drop(pty);
    for key in [file_tab, SyncedTabKey::Git, browser_tab] {
        writer_client
            .mutate_surface(WireSurfaceMutation::CloseTab {
                workspace: WireWorkspaceKey::from(&fixture.workspace),
                key,
            })
            .unwrap();
    }

    wait_surface(&mut peer_obs, &mut last_snap, |snap| {
        let ws = snap.workspaces.get(&ws_id);
        ws.is_none_or(|state| state.tabs.is_empty() && state.focus.active_tab.is_none())
    });

    // Closed terminal MUST be absent from pty.list.v1 and lookup_existing MUST NOT resurrect it.
    let listed = ws_conn.pty_opener().list_terminals().unwrap();
    assert!(
        !listed
            .iter()
            .any(|item| item.identity.as_deref() == Some(terminal_id.as_str()))
    );
    let lookup_err = ws_conn
        .pty_opener()
        .lookup_existing(&terminal_id, None)
        .err()
        .expect("closed terminal lookup must fail");
    assert_eq!(lookup_err.code, ErrorCode::NotFound);

    // Restart daemon on the same data dir and verify zero resurrection.
    drop(peer_obs);
    drop(ws_conn);
    drop(writer_client);
    drop(peer_client);
    fixture.restart();

    let (reconnected, reconnected_service) = fixture.connect_client("after-restart");
    let mut after_obs = reconnected
        .observe_surface(&reconnected_service, ClientFormFactor::Desktop)
        .unwrap();
    let mut after_snap = None;
    let settled = wait_surface(&mut after_obs, &mut after_snap, |_| true);
    let empty = empty_tabs();
    let ws_after = settled.workspaces.get(&ws_id).unwrap_or(&empty);
    assert!(
        ws_after.tabs.is_empty(),
        "restarted daemon resurrected tabs: {:?}",
        ws_after.tabs
    );
    assert_eq!(ws_after.focus.active_tab, None);
}

#[test]
fn focus_relocates_deterministically_by_mru_and_defocuses_when_empty() {
    let fixture = DaemonFixture::start("surface-mru-");
    let (client, service) = fixture.connect_client("mru");
    let mut obs = client
        .observe_surface(&service, ClientFormFactor::Desktop)
        .unwrap();
    let mut last_snap = None;

    let file_a = SyncedTabKey::File {
        file: WorkspaceFileId::new("a.rs").unwrap(),
    };
    let browser_id = BrowserTabId::new();
    let browser_b = SyncedTabKey::Browser {
        browser: browser_id.clone(),
    };

    client
        .mutate_surface(open_file_mutation(&fixture.workspace, "a.rs", false))
        .unwrap();
    client
        .mutate_surface(WireSurfaceMutation::OpenTab {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            key: SyncedTabKey::Git,
            title: "Git".into(),
            payload: SyncedTabPayload::Git,
            focus: false,
            form_factor: Some(ClientFormFactor::Desktop),
        })
        .unwrap();
    client
        .mutate_surface(open_browser_mutation(
            &fixture.workspace,
            &browser_id,
            "https://example.org",
            None,
            false,
        ))
        .unwrap();

    // Focus order: File A -> Browser B -> Git -> File A (MRU: File A > Git > Browser B).
    for target in [&file_a, &browser_b, &SyncedTabKey::Git, &file_a] {
        client
            .mutate_surface(WireSurfaceMutation::SetFocus {
                workspace: WireWorkspaceKey::from(&fixture.workspace),
                form_factor: Some(ClientFormFactor::Desktop),
                active_tab: Some(target.clone()),
            })
            .unwrap();
    }

    let ws_id = fixture.workspace.workspace.clone();
    wait_surface(&mut obs, &mut last_snap, |snap| {
        snap.bucket
            .workspace_focus
            .get(&ws_id)
            .is_some_and(|focus| focus.active_tab.as_ref() == Some(&file_a))
    });

    client
        .mutate_surface(WireSurfaceMutation::CloseTab {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            key: file_a,
        })
        .unwrap();
    wait_surface(&mut obs, &mut last_snap, |snap| {
        snap.bucket
            .workspace_focus
            .get(&ws_id)
            .is_some_and(|focus| focus.active_tab.as_ref() == Some(&SyncedTabKey::Git))
    });

    client
        .mutate_surface(WireSurfaceMutation::CloseTab {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            key: SyncedTabKey::Git,
        })
        .unwrap();
    wait_surface(&mut obs, &mut last_snap, |snap| {
        snap.bucket
            .workspace_focus
            .get(&ws_id)
            .is_some_and(|focus| focus.active_tab.as_ref() == Some(&browser_b))
    });

    client
        .mutate_surface(WireSurfaceMutation::CloseTab {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            key: browser_b,
        })
        .unwrap();
    wait_surface(&mut obs, &mut last_snap, |snap| {
        snap.workspaces
            .get(&ws_id)
            .is_some_and(|ws| ws.tabs.is_empty())
            && snap
                .bucket
                .workspace_focus
                .get(&ws_id)
                .is_none_or(|focus| focus.active_tab.is_none())
    });
}

#[test]
fn live_title_and_state_sync_for_terminal_osc_exit_browser_and_files() {
    let fixture = DaemonFixture::start("surface-live-");
    let (writer, _) = fixture.connect_client("writer");
    let (peer, peer_service) = fixture.connect_client("peer");
    let mut peer_obs = peer
        .observe_surface(&peer_service, ClientFormFactor::Desktop)
        .unwrap();
    let mut last_snap = None;
    let ws_conn = fixture.open_workspace("ws");
    let ws_id = fixture.workspace.workspace.clone();

    // Terminal OSC 2 title & Exited state.
    let terminal_id = WorkspaceTerminalId::new();
    let pty = ws_conn
        .pty_opener()
        .open_terminal(default_pty_size(), &terminal_id)
        .unwrap();
    let terminal_tab = SyncedTabKey::Terminal {
        terminal: terminal_id.clone(),
    };
    pty.write(b"printf '\\033]2;build-watch\\007\\n'\n")
        .unwrap();
    wait_surface(&mut peer_obs, &mut last_snap, |snap| {
        snap.workspaces
            .get(&ws_id)
            .and_then(|ws| ws.tab(&terminal_tab))
            .is_some_and(|record| {
                matches!(
                    &record.payload,
                    SyncedTabPayload::Terminal {
                        osc_title: Some(title),
                        status: SyncedTerminalStatus::Running,
                        ..
                    } if title == "build-watch"
                )
            })
    });
    pty.write(b"exit 7\n").unwrap();
    wait_surface(&mut peer_obs, &mut last_snap, |snap| {
        snap.workspaces
            .get(&ws_id)
            .and_then(|ws| ws.tab(&terminal_tab))
            .is_some_and(|record| {
                matches!(
                    &record.payload,
                    SyncedTabPayload::Terminal {
                        status: SyncedTerminalStatus::Exited { code: 7 },
                        ..
                    }
                )
            })
    });
    let _ = pty.close();

    // Browser URL and page_title sync.
    let browser_id = BrowserTabId::new();
    let browser_tab = SyncedTabKey::Browser {
        browser: browser_id.clone(),
    };
    writer
        .mutate_surface(open_browser_mutation(
            &fixture.workspace,
            &browser_id,
            "https://example.com",
            None,
            false,
        ))
        .unwrap();
    writer
        .mutate_surface(WireSurfaceMutation::UpdateTab {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            key: browser_tab.clone(),
            title: Some("Docs".into()),
            payload: Some(SyncedTabPayload::Browser {
                url: "https://example.com/docs".into(),
                page_title: Some("Docs".into()),
            }),
        })
        .unwrap();
    wait_surface(&mut peer_obs, &mut last_snap, |snap| {
        snap.workspaces
            .get(&ws_id)
            .and_then(|ws| ws.tab(&browser_tab))
            .is_some_and(|record| {
                record.title == "Docs"
                    && matches!(
                        &record.payload,
                        SyncedTabPayload::Browser { url, page_title }
                            if url == "https://example.com/docs" && page_title.as_deref() == Some("Docs")
                    )
            })
    });

    // File rename and delete propagation through real `files.access`.
    std::fs::write(fixture.root.join("alpha.txt"), "hello").unwrap();
    let alpha_key = SyncedTabKey::File {
        file: WorkspaceFileId::new("alpha.txt").unwrap(),
    };
    let beta_key = SyncedTabKey::File {
        file: WorkspaceFileId::new("beta.txt").unwrap(),
    };
    writer
        .mutate_surface(open_file_mutation(&fixture.workspace, "alpha.txt", true))
        .unwrap();
    wait_surface(&mut peer_obs, &mut last_snap, |snap| {
        snap.bucket
            .workspace_focus
            .get(&ws_id)
            .is_some_and(|focus| focus.active_tab.as_ref() == Some(&alpha_key))
    });

    let rename_reply = file_access(
        &ws_conn,
        WireFileOperation::Rename {
            path: WirePath::new("alpha.txt").unwrap(),
            new_name: "beta.txt".into(),
        },
    );
    assert!(rename_reply.outcome.is_ok(), "{rename_reply:?}");
    wait_surface(&mut peer_obs, &mut last_snap, |snap| {
        snap.workspaces
            .get(&ws_id)
            .is_some_and(|ws| !ws.contains(&alpha_key) && ws.contains(&beta_key))
            && snap
                .bucket
                .workspace_focus
                .get(&ws_id)
                .is_some_and(|focus| focus.active_tab.as_ref() == Some(&beta_key))
    });

    let delete_reply = file_access(
        &ws_conn,
        WireFileOperation::Delete {
            path: WirePath::new("beta.txt").unwrap(),
        },
    );
    assert!(delete_reply.outcome.is_ok(), "{delete_reply:?}");
    wait_surface(&mut peer_obs, &mut last_snap, |snap| {
        snap.workspaces
            .get(&ws_id)
            .and_then(|ws| ws.tab(&beta_key))
            .is_some_and(|record| {
                matches!(
                    &record.payload,
                    SyncedTabPayload::File { deleted: true, .. }
                )
            })
    });
}

#[test]
fn desktop_and_mobile_layout_and_sidebar_order_buckets_are_strictly_isolated() {
    let fixture = DaemonFixture::start("surface-buckets-");
    let (desktop_a, service_a) = fixture.connect_client("desktop-a");
    let (desktop_b, service_b) = fixture.connect_client("desktop-b");
    let (mobile_c, service_c) = fixture.connect_client("mobile-c");
    let (mobile_d, service_d) = fixture.connect_client("mobile-d");
    let mut obs_a = desktop_a
        .observe_surface(&service_a, ClientFormFactor::Desktop)
        .unwrap();
    let mut obs_b = desktop_b
        .observe_surface(&service_b, ClientFormFactor::Desktop)
        .unwrap();
    let mut obs_c = mobile_c
        .observe_surface(&service_c, ClientFormFactor::Mobile)
        .unwrap();
    let mut obs_d = mobile_d
        .observe_surface(&service_d, ClientFormFactor::Mobile)
        .unwrap();
    let (mut last_a, mut last_b, mut last_c, mut last_d) = (None, None, None, None);

    let browser_id = BrowserTabId::new();
    let browser_tab = SyncedTabKey::Browser {
        browser: browser_id.clone(),
    };
    desktop_a
        .mutate_surface(WireSurfaceMutation::OpenTab {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            key: SyncedTabKey::Git,
            title: "Git".into(),
            payload: SyncedTabPayload::Git,
            focus: true,
            form_factor: Some(ClientFormFactor::Desktop),
        })
        .unwrap();
    desktop_a
        .mutate_surface(open_browser_mutation(
            &fixture.workspace,
            &browser_id,
            "https://example.com",
            None,
            false,
        ))
        .unwrap();

    let ws_id = fixture.workspace.workspace.clone();
    for (obs, last) in [
        (&mut obs_a, &mut last_a),
        (&mut obs_b, &mut last_b),
        (&mut obs_c, &mut last_c),
        (&mut obs_d, &mut last_d),
    ] {
        wait_surface(obs, last, |snap| {
            snap.workspaces
                .get(&ws_id)
                .is_some_and(|ws| ws.contains(&SyncedTabKey::Git) && ws.contains(&browser_tab))
        });
    }

    // Mobile C focuses browser tab; mobile D syncs to browser tab while desktop A & B remain on Git.
    mobile_c
        .mutate_surface(WireSurfaceMutation::SetFocus {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            form_factor: Some(ClientFormFactor::Mobile),
            active_tab: Some(browser_tab.clone()),
        })
        .unwrap();
    wait_surface(&mut obs_d, &mut last_d, |snap| {
        snap.bucket
            .workspace_focus
            .get(&ws_id)
            .is_some_and(|f| f.active_tab.as_ref() == Some(&browser_tab))
    });
    wait_surface(&mut obs_b, &mut last_b, |snap| {
        snap.bucket
            .workspace_focus
            .get(&ws_id)
            .is_some_and(|f| f.active_tab.as_ref() == Some(&SyncedTabKey::Git))
    });

    let desktop_layout = FormFactorWorkspaceLayout::Desktop(DesktopLayoutSnapshot {
        stages: vec![DesktopStageSnapshot {
            stage_id: 1,
            tiling: DesktopTilingNode::Split {
                axis: DesktopSplitAxis::Horizontal,
                ratio: 0.6,
                first: Box::new(DesktopTilingNode::Leaf { leaf_id: 1 }),
                second: Box::new(DesktopTilingNode::Leaf { leaf_id: 2 }),
            },
            panes: vec![
                DesktopPaneSnapshot {
                    leaf_id: 1,
                    items: vec![SyncedTabKey::Git],
                    selected: Some(SyncedTabKey::Git),
                },
                DesktopPaneSnapshot {
                    leaf_id: 2,
                    items: vec![browser_tab.clone()],
                    selected: Some(browser_tab.clone()),
                },
            ],
            active_leaf: Some(1),
            maximized_leaf: None,
        }],
        active_stage: Some(1),
        drawer: DrawerLayoutSnapshot::default(),
        revision: 0,
    });
    let mobile_layout = FormFactorWorkspaceLayout::Mobile(MobileLayoutSnapshot {
        tab_order: vec![browser_tab.clone(), SyncedTabKey::Git],
        drawer: DrawerLayoutSnapshot::default(),
        revision: 0,
    });
    let proj_d = ProjectId::from_persisted_path(Path::new("/tmp/desktop-proj")).unwrap();
    let proj_m = ProjectId::from_persisted_path(Path::new("/tmp/mobile-proj")).unwrap();
    let desktop_sidebar = SidebarOrderState {
        project_order: vec![proj_d.clone()],
        workspace_order: BTreeMap::from([(
            proj_d.clone(),
            vec![WorkspaceId::parse("d-1").unwrap()],
        )]),
        revision: 0,
    };
    let mobile_sidebar = SidebarOrderState {
        project_order: vec![proj_m.clone()],
        workspace_order: BTreeMap::from([(
            proj_m.clone(),
            vec![WorkspaceId::parse("m-1").unwrap()],
        )]),
        revision: 0,
    };

    // Form-factor mismatch must be rejected.
    assert!(
        mobile_c
            .mutate_surface(WireSurfaceMutation::SaveLayout {
                workspace: WireWorkspaceKey::from(&fixture.workspace),
                form_factor: ClientFormFactor::Mobile,
                layout: desktop_layout.clone(),
            })
            .is_err()
    );

    desktop_a
        .mutate_surface(WireSurfaceMutation::SaveLayout {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            form_factor: ClientFormFactor::Desktop,
            layout: desktop_layout,
        })
        .unwrap();
    desktop_a
        .mutate_surface(WireSurfaceMutation::SaveSidebarOrder {
            form_factor: ClientFormFactor::Desktop,
            sidebar: desktop_sidebar,
        })
        .unwrap();
    mobile_c
        .mutate_surface(WireSurfaceMutation::SaveLayout {
            workspace: WireWorkspaceKey::from(&fixture.workspace),
            form_factor: ClientFormFactor::Mobile,
            layout: mobile_layout,
        })
        .unwrap();
    mobile_c
        .mutate_surface(WireSurfaceMutation::SaveSidebarOrder {
            form_factor: ClientFormFactor::Mobile,
            sidebar: mobile_sidebar,
        })
        .unwrap();

    // Desktop B sees Desktop A's layout & sidebar, isolated from Mobile C.
    let snap_b = wait_surface(&mut obs_b, &mut last_b, |snap| {
        snap.bucket.workspace_layouts.get(&ws_id).is_some_and(
            |l| matches!(l, FormFactorWorkspaceLayout::Desktop(d) if d.stages.len() == 1),
        ) && snap.bucket.sidebar.project_order == vec![proj_d.clone()]
    });
    assert_eq!(snap_b.form_factor, ClientFormFactor::Desktop);

    // Mobile C sees Mobile layout & sidebar, isolated from Desktop A.
    let snap_c = wait_surface(&mut obs_c, &mut last_c, |snap| {
        snap.bucket.workspace_layouts.get(&ws_id).is_some_and(|l| {
            matches!(l, FormFactorWorkspaceLayout::Mobile(m) if m.tab_order == vec![browser_tab.clone(), SyncedTabKey::Git])
        }) && snap.bucket.sidebar.project_order == vec![proj_m.clone()]
    });
    assert_eq!(snap_c.form_factor, ClientFormFactor::Mobile);

    // Headless runtime `Connection` populates surface snapshot & bumps revalidate_seq on wake.
    let client_dir = tempfile::tempdir().unwrap();
    let conn = Connection::start_isolated(fixture.socket.clone(), client_dir.path().to_path_buf())
        .unwrap();
    let backend_id = fixture.workspace.backend.clone();
    let initial = wait_connection_snapshot(&conn, |s| {
        s.connected
            && s.surface_sync_backends.contains(&backend_id)
            && s.surface_snapshots.contains_key(&backend_id)
    });
    let seq_before = initial.revalidate_seq;
    conn.send_platform_signal(PlatformSignal::PowerWoke {
        sleep_duration: Some(Duration::from_secs(30)),
    });
    wait_connection_snapshot(&conn, |s| s.revalidate_seq > seq_before);
    conn.stop();
}

#[test]
fn older_daemon_without_surface_sync_capability_degrades_safely() {
    let backend_id = BackendId::parse("legacy-backend").unwrap();
    let (_socket_dir, socket, _server) = scripted_registry_daemon(
        WireServiceId {
            backend: WireBackendId {
                value: backend_id.as_str().into(),
            },
            epoch: 3,
        },
        || {},
    );
    let client_dir = tempfile::tempdir().unwrap();
    let conn = Connection::start_in(
        LocalProfile::attach(socket),
        client_dir.path().to_path_buf(),
        Arc::new(AtomicBool::new(true)),
    )
    .unwrap();
    let snap = wait_connection_snapshot(&conn, |s| s.connected);
    assert!(snap.surface_sync_backends.is_empty());
    assert!(snap.surface_snapshots.is_empty());
    assert!(!conn.send_surface_mutation(
        &backend_id,
        WireSurfaceMutation::SetFocus {
            workspace: WireWorkspaceKey {
                backend: backend_id.as_str().into(),
                workspace: "ws".into(),
            },
            form_factor: Some(ClientFormFactor::Desktop),
            active_tab: None,
        },
    ));
    conn.stop();
}

#[test]
fn host_agents_sync_broadcasts_across_connected_clients_on_connect_and_mutation() {
    use morino_wire::host_agents::{
        FEATURE_HOST_AGENTS_SYNC, WireHostTerminalAgentReorderRequest,
        WireHostTerminalAgentUpsertRequest,
    };

    let fixture = DaemonFixture::start("morino-host-agents-sync-");
    let control = fixture.daemon.as_ref().unwrap().control();
    let service = control.bootstrap().service.to_api().unwrap();
    let backend_id = fixture.workspace.backend.clone();
    assert!(
        control
            .bootstrap()
            .capabilities
            .features
            .iter()
            .any(|feature| feature == FEATURE_HOST_AGENTS_SYNC),
        "daemon must advertise {FEATURE_HOST_AGENTS_SYNC}"
    );

    let client_a_dir = tempfile::tempdir().unwrap();
    let client_b_dir = tempfile::tempdir().unwrap();
    let conn_a =
        Connection::start_isolated(fixture.socket.clone(), client_a_dir.path().to_path_buf())
            .unwrap();
    let conn_b =
        Connection::start_isolated(fixture.socket.clone(), client_b_dir.path().to_path_buf())
            .unwrap();

    // Both clients automatically receive initial host agents snapshot on connect.
    let initial_a = wait_connection_snapshot(&conn_a, |s| {
        s.connected
            && s.host_agents_sync_backends.contains(&backend_id)
            && s.host_agents_snapshots.contains_key(&backend_id)
    });
    let initial_b = wait_connection_snapshot(&conn_b, |s| {
        s.connected
            && s.host_agents_sync_backends.contains(&backend_id)
            && s.host_agents_snapshots.contains_key(&backend_id)
    });
    assert!(
        !initial_a.host_agents_snapshots[&backend_id]
            .terminal_agents
            .is_empty()
    );
    assert_eq!(
        initial_a.host_agents_snapshots[&backend_id]
            .terminal_agents
            .len(),
        initial_b.host_agents_snapshots[&backend_id]
            .terminal_agents
            .len()
    );

    // Mutate terminal agent visibility & ordering on the daemon.
    let mut kilo = initial_a.host_agents_snapshots[&backend_id]
        .terminal_agents
        .iter()
        .find(|agent| agent.id == "Kilo Code")
        .cloned()
        .expect("built-in Kilo Code entry");
    kilo.enabled = false;
    control
        .host_terminal_agent_upsert(
            &service,
            WireHostTerminalAgentUpsertRequest {
                schema: WIRE_SCHEMA_VERSION,
                service: (&service).into(),
                agent: kilo,
            },
        )
        .unwrap();
    control
        .host_terminal_agent_reorder(
            &service,
            WireHostTerminalAgentReorderRequest {
                schema: WIRE_SCHEMA_VERSION,
                service: (&service).into(),
                ids: vec!["Pi".into()],
            },
        )
        .unwrap();

    let matches_mutation = |s: &Snapshot| {
        s.host_agents_snapshots
            .get(&backend_id)
            .is_some_and(|agents| {
                let kilo_disabled = agents
                    .terminal_agents
                    .iter()
                    .find(|a| a.id == "Kilo Code")
                    .is_some_and(|a| !a.enabled);
                let pi_first = agents
                    .terminal_agents
                    .iter()
                    .find(|a| a.id == "Pi")
                    .is_some_and(|a| a.order == 0);
                kilo_disabled && pi_first
            })
    };
    wait_connection_snapshot(&conn_a, matches_mutation);
    wait_connection_snapshot(&conn_b, matches_mutation);

    conn_a.stop();
    conn_b.stop();
}
