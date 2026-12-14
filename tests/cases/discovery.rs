//! Discovery and observation use one real daemon connection throughout.
use octarium_protocol::ClientIdentity;
use octarium_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

use std::{thread, time::Duration};

use octarium_api::{Command, CommandResult, ErrorCode, Query, QueryResult, RequestHandle};
use octarium_client::service_tests::{ClientDraftPersistenceHost, Connection, SessionDetail};
use octarium_client::{LocalDaemon, MAX_SUBSCRIPTION_EVENTS, RemoteError, RemoteWorkspace};
use octarium_service_tests::process::SpawnedDaemon;
use octarium_ui_core::ipc::async_runtime;

fn assert_background_activity_row(
    snapshot: octarium_ui_workspace::snapshot::Snapshot,
    key: &octarium_api::WorkspaceKey,
) {
    let activity = snapshot
        .member_activity
        .get(key)
        .expect("background workspace in activity snapshot");
    assert!(
        activity.running > 0
            || activity.activity == octarium_api::observe::summary::Activity::Active,
        "a live turn keeps the workspace active whether it streams or waits"
    );
}

#[test]
fn unix_daemon_browser_links_sync_and_survive_restart() {
    use octarium_api::workspace::BrowserLinksAction as Action;
    use octarium_domain::workspace::{BrowserTabId, BrowserUrl};

    let dir = tempfile::Builder::new()
        .prefix("browser-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("project");
    std::fs::create_dir(&project).unwrap();
    let socket = root.join("d.sock");
    let start = || {
        SpawnedDaemon::from_local(
            LocalDaemon::start_with_environment(
                std::env::var_os("OCTARIUM_TEST_DAEMON")
                    .expect("use scripts/test_client_daemon.py"),
                &socket,
                root.join("data"),
                None,
                "browser-links",
                "test",
                &[("HOME", root.to_str().unwrap())],
            )
            .unwrap(),
        )
    };
    let daemon = start();
    let control = daemon.control();
    control.register_project(&project, "Browser", None).unwrap();
    let key = control
        .register_workspace(WireWorkspaceDefinition {
            id: "browser".into(),
            project: WirePath::from_path(&project).unwrap(),
            checkout: None,
            name: "Browser".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let open = |name: &str| {
        RemoteWorkspace::open_key(
            &socket,
            key.clone(),
            ClientIdentity {
                name: name.into(),
                version: "test".into(),
            },
        )
        .unwrap()
    };
    let (a, b) = (open("browser-a"), open("browser-b"));
    let call = |lane: &RemoteWorkspace, action| {
        async_runtime::block_on(async move {
            tokio::time::timeout(
                std::time::Duration::from_secs(8),
                octarium_ui_browser::ipc::browser_links(lane.requests(), lane.key(), action),
            )
            .await
            .unwrap()
        })
    };
    assert!(call(&b, Action::List).unwrap().is_empty());
    let id = BrowserTabId::new();
    let shared = call(
        &a,
        Action::Share {
            id: id.clone(),
            expected_revision: None,
            url: BrowserUrl::parse("https://example.com/docs?token=private#draft").unwrap(),
        },
    )
    .unwrap();
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].url.as_str(), "https://example.com/docs");
    assert_eq!(call(&b, Action::List).unwrap(), shared);

    let before = a.daemon_service_id().unwrap();
    drop((a, b));
    drop(daemon);
    let _restarted = start();
    let (a, b) = (open("browser-a-restarted"), open("browser-b-restarted"));
    let after = a.daemon_service_id().unwrap();
    assert_eq!(before.backend, after.backend);
    assert_ne!(before.epoch, after.epoch);
    assert_eq!(call(&b, Action::List).unwrap(), shared);

    let revision = shared[0].revision;
    assert!(
        call(
            &b,
            Action::Remove {
                id: id.clone(),
                expected_revision: revision - 1
            }
        )
        .is_err()
    );
    assert_eq!(call(&a, Action::List).unwrap(), shared);
    assert!(
        call(
            &b,
            Action::Remove {
                id,
                expected_revision: revision
            }
        )
        .unwrap()
        .is_empty()
    );
    assert!(call(&a, Action::List).unwrap().is_empty());
}

#[track_caller]
fn complete<T: Clone>(request: RequestHandle<T>) -> T {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        match request.try_poll() {
            Ok(octarium_api::RequestPoll::Ready(result)) => return result.unwrap(),
            Ok(octarium_api::RequestPoll::Pending) => {}
            // The receipt mutex can be held by its original completion worker.
            // Observe the SAME receipt again; never resubmit the operation or
            // retry a terminal Ready(Err(Busy)) result.
            Err(error) if error.code == octarium_api::ErrorCode::Busy => {}
            Err(error) => panic!("original receipt observation failed: {error}"),
        }
        assert!(std::time::Instant::now() < deadline, "request deadline");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn unix_daemon_reports_background_permission_to_a_client_without_a_workspace_lease() {
    background_activity(false);
}

#[test]
fn unix_daemon_reports_running_session_in_background_workspace_sidebar() {
    background_activity(true);
}

fn background_activity(streaming: bool) {
    use octarium_api::{
        commands::PromptMode,
        observe::summary::{Activity, reduce_activity},
    };
    use octarium_wire::catalog::{
        OPERATION_COMMAND, WireCommand, WireCommandRequest, WireCommandResult,
    };

    use octarium_ui_workspace::workspace::Members;

    let directory = tempfile::Builder::new()
        .prefix("members-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let socket = directory.path().join("d.sock");
    let daemon = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            std::env::var_os("OCTARIUM_TEST_DAEMON").expect("use scripts/test_client_daemon.py"),
            &socket,
            directory.path().join("data"),
            None,
            "summary-client",
            "test",
            &[
                ("OCTARIUM_DAEMON_FIXTURE_AGENT", "1"),
                (
                    "OCTARIUM_DAEMON_FIXTURE_STREAM_APPEND",
                    directory.path().join("release").to_str().unwrap(),
                ),
                ("HOME", directory.path().to_str().unwrap()),
            ],
        )
        .unwrap(),
    );
    let control = daemon.control();
    control.register_project(&root, "Summary", None).unwrap();
    control.select_project_agent(&root, "fixture").unwrap();
    let definition = control
        .register_workspace(WireWorkspaceDefinition {
            id: "members-a".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "A".into(),
            sessions: vec![],
        })
        .unwrap();
    let key = definition.workspace.to_api().unwrap();
    let foreground = control
        .register_workspace(WireWorkspaceDefinition {
            id: "members-b".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "B".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let mut members = control
        .client()
        .register_members(&control.daemon_service_id().unwrap())
        .unwrap();
    let wait_for_activity = |members: &mut Members, wanted| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(inventory) = members.poll().expect("live member subscription")
                && let Some(row) = inventory.workspaces.iter().find(|row| row.workspace == key)
                && reduce_activity(Some(row)).activity == wanted
            {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "missing {wanted:?}");
            thread::sleep(Duration::from_millis(5));
        }
    };
    wait_for_activity(&mut members, Activity::Idle);

    // A different connection owns all business operations. The summary
    // client neither acquires a workspace nor subscribes to its detail.
    let workspace = RemoteWorkspace::open_key(
        &socket,
        key.clone(),
        ClientIdentity {
            name: "execution-client".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let backend = workspace.backend();
    let CommandResult::SessionCreated(session) = complete(
        backend
            .command(Command::CreateSession {
                workspace: key.clone(),
            })
            .unwrap(),
    ) else {
        panic!("session created");
    };
    complete(
        backend
            .command(Command::OpenSession {
                session: session.clone(),
            })
            .unwrap(),
    );
    let command = WireCommand::try_from(&Command::SetSessionTitle {
        session: session.clone(),
        name: Some("unauthorized".into()),
    })
    .unwrap();
    let result = control.client().call::<WireCommandResult>(
        OPERATION_COMMAND,
        serde_json::to_value(WireCommandRequest::new(definition.workspace, command)).unwrap(),
    );
    assert!(
        matches!(result, Err(RemoteError::Operation(error)) if error.code == ErrorCode::Denied)
    );

    // Exercise the production runtime too: switch away from A while it has a
    // live session, then raise the permission request from the separate client.
    let window =
        Connection::start_isolated_with(
            socket,
            directory.path().join("client"),
            Box::new(|env, owner, workers| {
                let (handle, feature) = octarium_ui_git::plugin::install(env)?;
                owner.git = Some(handle);
                workers.register(feature);
                let (files, files_feature) = octarium_ui_files::plugin::build::<RemoteWorkspace, _>(
                    env,
                    ClientDraftPersistenceHost,
                );
                owner.files = Some(files);
                workers.register(Box::new(files_feature));
                let (sessions, sessions_feature) = octarium_ui_sessions::plugin::build::<
                    RemoteWorkspace,
                >(
                    env, async_runtime::runtime().clone(), None
                );
                owner.sessions = Some(sessions);
                workers.register(Box::new(sessions_feature));
                Ok(())
            }),
        )
        .unwrap();
    let wait_model = |predicate: &dyn Fn(&octarium_ui_workspace::snapshot::Snapshot) -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(model) = window.take() {
                assert!(model.error.is_none(), "worker failed: {:?}", model.error);
                if predicate(&model) {
                    return model;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing runtime snapshot"
            );
            thread::sleep(Duration::from_millis(5));
        }
    };
    wait_model(&|model| model.connected && model.workspaces.iter().any(|row| row.key == key));
    let a = window.select(key.clone()).unwrap();
    let sessions = window
        .feature::<octarium_ui_sessions::runtime::SessionsHandle>()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let scoped = sessions.take_for_snapshot();
        if scoped.scope.request == a && scoped.value.sessions.iter().any(|row| row.key == session) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "missing session row");
        thread::sleep(Duration::from_millis(5));
    }
    let b = window.select(foreground.clone()).unwrap();
    let before = wait_model(&|model| model.request == b && model.service.is_some());
    let wanted = if streaming {
        Activity::Active
    } else {
        Activity::NeedsAttention
    };

    complete(
        backend
            .command(Command::Prompt {
                session,
                text: if streaming {
                    "fixture-stream-append"
                } else {
                    "Ask for permission"
                }
                .into(),
                mode: PromptMode::Prompt,
            })
            .unwrap(),
    );
    workspace.shutdown().unwrap();
    wait_for_activity(&mut members, wanted);
    let after = wait_model(&|model| {
        model
            .member_activity
            .get(&key)
            .is_some_and(|row| row.activity == wanted && row.running == 1)
    });
    assert_eq!(after.request, b);
    assert_eq!(after.selected.as_ref(), Some(&foreground));
    assert_eq!(after.service, before.service);
    assert!(sessions.snapshot().value.sessions.is_empty());
    assert!(
        window
            .feature::<octarium_ui_files::runtime::FilesHandle<RemoteWorkspace>>()
            .unwrap()
            .snapshot()
            .value
            .view
            .scope
            .as_ref()
            .is_none_or(|scope| scope.workspace == foreground)
    );
    assert!(
        window
            .feature::<octarium_ui_git::runtime::GitHandle>()
            .unwrap()
            .snapshot()
            .view
            .scope
            .as_ref()
            .is_none_or(|scope| scope.workspace == foreground)
    );
    assert_background_activity_row(after, &key);
    window.stop();
    drop(members);
    let mut reopened = control
        .client()
        .register_members(&control.daemon_service_id().unwrap())
        .unwrap();
    wait_for_activity(&mut reopened, wanted);
}

/// The exact detail readers share one socket and source hub, not one cursor.
#[test]
fn unix_daemon_reopens_only_the_detail_stream_that_lost_updates() {
    use std::{num::NonZeroU64, time::Instant};

    use octarium_api::observe::{CloseReason, ResyncReason, Status};

    fn wait_for(detail: &mut SessionDetail, wanted: Option<&str>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(view) = detail.poll().expect("live session detail") {
                assert_eq!(view.summary.id, view.key.session);
                assert!(view.conversation.timeline.len() <= 3);
                if view.summary.name.as_deref() == wanted {
                    return;
                }
            }
            assert!(
                Instant::now() < deadline,
                "missing detail {wanted:?}, status {:?}",
                detail.status()
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    let directory = tempfile::Builder::new()
        .prefix("detail-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let socket = directory.path().join("d.sock");
    let daemon = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            std::env::var_os("OCTARIUM_TEST_DAEMON").expect("use scripts/test_client_daemon.py"),
            &socket,
            directory.path().join("data"),
            None,
            "session-detail",
            "test",
            &[
                ("OCTARIUM_DAEMON_FIXTURE_AGENT", "1"),
                ("HOME", directory.path().to_str().unwrap()),
            ],
        )
        .unwrap(),
    );
    let control = daemon.control();
    control.register_project(&root, "Detail", None).unwrap();
    control.select_project_agent(&root, "fixture").unwrap();
    let definition = control
        .register_workspace(WireWorkspaceDefinition {
            id: "detail".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Detail".into(),
            sessions: vec![],
        })
        .unwrap();
    let workspace = RemoteWorkspace::open_key(
        &socket,
        definition.workspace.to_api().unwrap(),
        ClientIdentity {
            name: "detail-client".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let backend = workspace.backend();
    let create = || {
        let CommandResult::SessionCreated(key) = complete(
            backend
                .command(Command::CreateSession {
                    workspace: workspace.key().clone(),
                })
                .unwrap(),
        ) else {
            panic!("create retained session");
        };
        key
    };
    let a_key = create();
    let b_key = create();
    let limit = NonZeroU64::new(3).unwrap();
    let rename = |key: &octarium_api::SessionKey, name: &str| {
        complete(
            backend
                .command(Command::SetSessionTitle {
                    session: key.clone(),
                    name: Some(name.into()),
                })
                .unwrap(),
        );
    };
    rename(&a_key, "a-start");
    rename(&b_key, "b-start");

    let lane = control.client();
    let mut unleased = lane
        .observe_session_detail(&backend.identity(), a_key.clone(), limit)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match unleased.poll() {
            Err(RemoteError::Operation(error)) if error.code == ErrorCode::Denied => break,
            Ok(None) => {}
            other => panic!("unleased detail was not denied: {other:?}"),
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }

    let service = lane.acquire_workspace(&definition.workspace).unwrap();
    // This lane has no workspace body subscription. The command lane above
    // is separate, so its legacy stream cannot supply these views.
    let mut a = lane
        .observe_session_detail(&service, a_key.clone(), limit)
        .unwrap();
    let mut b = lane
        .observe_session_detail(&service, b_key.clone(), limit)
        .unwrap();
    wait_for(&mut a, Some("a-start"));
    wait_for(&mut b, Some("b-start"));
    let a_original = a.id().clone();
    let b_original = b.id().clone();
    let b_status = b.status();
    let original_a_source = a.viewport_source().expect("detail baseline has a stamp");
    assert!(
        workspace
            .verify_viewport_source(&a_key, &original_a_source)
            .unwrap()
    );
    assert!(
        !workspace
            .verify_viewport_source(&b_key, &original_a_source)
            .unwrap()
    );

    // Wait for each A frame to reach its client queue, but do not drain it.
    // This overflows only A on the client, not the daemon source or B.
    let updates = MAX_SUBSCRIPTION_EVENTS + 1;
    let mut b_title = "b-start".to_owned();
    for i in 0..updates {
        let previous = a.received_revision();
        rename(&a_key, &format!("a-{i}"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while a.received_revision() <= previous {
            assert!(Instant::now() < deadline, "A frame did not reach its queue");
            thread::sleep(Duration::from_millis(2));
        }
        if let Some(view) = b.poll().unwrap() {
            // B can publish independent settings updates while A is renamed.
            assert_eq!(view.key, b_key);
            assert_eq!(view.summary.name.as_deref(), Some(b_title.as_str()));
        }
        if i % 8 == 0 || i + 1 == updates {
            b_title = format!("b-{i}");
            rename(&b_key, &b_title);
            wait_for(&mut b, Some(&b_title));
        }
    }
    assert!(a.poll().unwrap().is_none());
    assert_eq!(a.status(), Status::ResyncRequired(ResyncReason::Overflow));
    assert_eq!(b.id(), &b_original);
    assert_ne!(b.status(), b_status);
    drop(a);
    let mut a = lane
        .observe_session_detail(&service, a_key.clone(), limit)
        .unwrap();
    assert_ne!(a.id(), &a_original);
    wait_for(&mut a, Some(&format!("a-{}", updates - 1)));
    rename(&b_key, "b-still-live");
    wait_for(&mut b, Some("b-still-live"));
    assert_eq!(b.id(), &b_original);
    let latest_a_source = a.viewport_source().unwrap();
    let latest_b_source = b.viewport_source().unwrap();
    assert_ne!(latest_a_source, original_a_source);
    assert!(
        !workspace
            .verify_viewport_source(&a_key, &original_a_source)
            .unwrap()
    );
    let check = |key: &octarium_api::SessionKey,
                 source: &octarium_api::snapshots::ViewportSource| {
        serde_json::to_value(octarium_wire::observe::WireVerifyViewportSource {
            session: key.into(),
            service: (&source.service).into(),
            publication: source.publication,
        })
        .unwrap()
    };
    let operation = octarium_wire::observe::OPERATION_VERIFY_VIEWPORT_SOURCE;
    let request = lane.reserve_request().unwrap();
    let args = check(&a_key, &latest_a_source);
    assert!(
        lane.call_at::<bool>(request.sequence, operation, args.clone())
            .unwrap()
    );
    lane.release_workspace(&definition.workspace).unwrap();
    assert!(
        matches!(lane.call_at::<bool>(request.sequence, operation, args.clone()),
        Err(RemoteError::Operation(error)) if error.code == ErrorCode::Unsupported)
    );
    assert!(matches!(lane.call::<bool>(operation, args),
        Err(RemoteError::Operation(error)) if error.code == ErrorCode::Denied));
    // Reacquiring the same retained service must not revive the old grants.
    assert_eq!(
        lane.acquire_workspace(&definition.workspace).unwrap(),
        service
    );
    // Revocation while a detail frame is being queued can end the stream
    // with a resync barrier. Neither terminal state carries an old grant.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(
        a.status(),
        Status::Closed(CloseReason::Revoked) | Status::ResyncRequired(_)
    ) {
        a.poll().unwrap();
        assert!(
            Instant::now() < deadline,
            "old grant survived reacquisition: {:?}",
            a.status()
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(a.viewport_source().is_none());
    let mut fresh = lane
        .observe_session_detail(&service, a_key.clone(), limit)
        .unwrap();
    assert_ne!(fresh.id(), a.id());
    rename(&a_key, "a-after-reacquire");
    wait_for(&mut fresh, Some("a-after-reacquire"));
    assert!(fresh.viewport_source().is_some());
    a.poll().unwrap();
    assert!(a.viewport_source().is_none());
    let latest_a_source = fresh.viewport_source().unwrap();
    drop((a, b, fresh));
    lane.release_workspace(&definition.workspace).unwrap();
    // A new client can check a stamp before opening any detail stream.
    let reopened = RemoteWorkspace::open_key(
        &socket,
        workspace.key().clone(),
        ClientIdentity {
            name: "detail-reopened".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    assert!(
        reopened
            .verify_viewport_source(&a_key, &latest_a_source)
            .unwrap()
    );
    rename(&a_key, "changed-without-a-detail-observer");
    assert!(
        !reopened
            .verify_viewport_source(&a_key, &latest_a_source)
            .unwrap()
    );
    assert!(
        reopened
            .verify_viewport_source(&b_key, &latest_b_source)
            .unwrap()
    );
    reopened.shutdown().unwrap();
    workspace.shutdown().unwrap();
}

#[test]
fn unix_daemon_sends_streaming_body_only_to_the_detail_observer() {
    use std::time::Instant;

    use octarium_api::commands::PromptMode;
    use octarium_domain::session::{message::ContentBlock, projection::StreamingBlock};
    use octarium_wire::lifecycle::WireSubscribeResult;

    let directory = tempfile::Builder::new()
        .prefix("delta-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let socket = directory.path().join("d.sock");
    let release = directory.path().join("append");
    let daemon = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            std::env::var_os("OCTARIUM_TEST_DAEMON")
                .expect("use scripts/test_client_daemon.py -- <test command>"),
            &socket,
            directory.path().join("data"),
            None,
            "delta-test",
            "test",
            &[
                ("OCTARIUM_DAEMON_FIXTURE_AGENT", "1"),
                (
                    "OCTARIUM_DAEMON_FIXTURE_STREAM_APPEND",
                    release.to_str().unwrap(),
                ),
                ("HOME", directory.path().to_str().unwrap()),
            ],
        )
        .unwrap(),
    );
    let control = daemon.control();
    control.register_project(&root, "Delta", None).unwrap();
    control.select_project_agent(&root, "fixture").unwrap();
    let definition = control
        .register_workspace(WireWorkspaceDefinition {
            id: "delta-test".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Delta".into(),
            sessions: vec![],
        })
        .unwrap();
    let workspace = RemoteWorkspace::open_key(
        &socket,
        definition.workspace.to_api().unwrap(),
        ClientIdentity {
            name: "delta-test".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let backend = workspace.backend();
    let CommandResult::SessionCreated(key) = complete(
        backend
            .command(Command::CreateSession {
                workspace: workspace.key().clone(),
            })
            .unwrap(),
    ) else {
        panic!("created session")
    };
    complete(
        backend
            .command(Command::OpenSession {
                session: key.clone(),
            })
            .unwrap(),
    );
    let mut detail = workspace
        .observe_session_detail(key.clone(), std::num::NonZeroU64::new(300).unwrap())
        .unwrap();
    complete(
        backend
            .command(Command::Prompt {
                session: key.clone(),
                text: "fixture-stream-append".into(),
                mode: PromptMode::Prompt,
            })
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut released = false;
    let expected = ContentBlock::Text(format!("{}🦀", "雪".repeat(1024)));
    loop {
        let observed = backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
        if let Some(row) = observed.sessions.iter().find(|row| row.key == key) {
            assert!(row.conversation.timeline.is_empty());
            assert!(row.conversation.streaming.is_none());
            assert_eq!(row.transcript, Default::default());
            assert!(row.reading_window.is_none());
        }
        if let Some(view) = detail.poll().unwrap()
            && let Some(StreamingBlock::Text(text)) = view
                .conversation
                .streaming
                .as_ref()
                .and_then(|draft| draft.blocks.get(&0))
        {
            if released && StreamingBlock::Text(text.clone()).matches_content(&expected) {
                assert!(observed.sessions.iter().any(|row| row.key == key));
                break;
            }
            if !released && text.len() == "雪".len() * 1024 {
                // Bootstrap a new control stream while the daemon holds live
                // text, not just before the session has produced any output.
                let (reply, _fresh) = workspace
                    .client()
                    .subscribe_workspace_control(
                        &definition.workspace,
                        all_subscription_resources(&definition.workspace),
                    )
                    .unwrap();
                let WireSubscribeResult::Snapshot { snapshot } = reply.result else {
                    panic!("expected a workspace control baseline");
                };
                let fresh = snapshot.to_api().unwrap();
                let row = fresh.sessions.iter().find(|row| row.key == key).unwrap();
                assert!(row.conversation.timeline.is_empty());
                assert!(row.conversation.streaming.is_none());
                assert_eq!(row.transcript, Default::default());
                std::fs::write(&release, b"append").unwrap();
                released = true;
            }
        }
        assert!(Instant::now() < deadline, "missing streamed detail body");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn unix_dormant_slash_discovery_keeps_workspace_observation_and_rpc_alive() {
    let directory = tempfile::Builder::new()
        .prefix("slash-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let socket = directory.path().join("d.sock");
    let daemon = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            std::env::var_os("OCTARIUM_TEST_DAEMON")
                .expect("use scripts/test_client_daemon.py -- <test command>"),
            &socket,
            directory.path().join("data"),
            None,
            "slash-test",
            "test",
            &[
                ("OCTARIUM_DAEMON_FIXTURE_AGENT", "1"),
                ("HOME", directory.path().to_str().unwrap()),
            ],
        )
        .unwrap(),
    );
    let control = daemon.control();
    control.register_project(&root, "Slash", None).unwrap();
    control.select_project_agent(&root, "fixture").unwrap();
    let definition = control
        .register_workspace(WireWorkspaceDefinition {
            id: "slash-test".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Slash".into(),
            sessions: vec![],
        })
        .unwrap();
    let workspace = RemoteWorkspace::open_key(
        &socket,
        definition.workspace.to_api().unwrap(),
        ClientIdentity {
            name: "slash-test".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let backend = workspace.backend();
    let CommandResult::SessionCreated(session) = complete(
        backend
            .command(Command::CreateSession {
                workspace: workspace.key().clone(),
            })
            .unwrap(),
    ) else {
        panic!("created session")
    };
    complete(
        backend
            .command(Command::OpenSession {
                session: session.clone(),
            })
            .unwrap(),
    );
    let observer = backend.snapshot_subscribe(vec![], None).unwrap();
    let revision = observer.snapshot.cursor.revision;
    for _ in 0..3 {
        let CommandResult::SessionCommandsDiscovered { commands, .. } = complete(
            backend
                .command(Command::DiscoverSessionCommands {
                    session: session.clone(),
                })
                .unwrap(),
        ) else {
            panic!("discovered commands")
        };
        assert!(commands.is_empty());
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let cached = backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
            if cached
                .sessions
                .iter()
                .any(|row| row.key == session && row.commands.is_some())
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "catalog event was not merged"
            );
            assert!(workspace.invalidation().is_none());
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            workspace.invalidation().is_none(),
            "{:?}",
            workspace.invalidation()
        );
        workspace.resnapshot().unwrap();
        assert!(matches!(
            complete(
                backend
                    .query(Query::SessionCommands {
                        session: session.clone()
                    })
                    .unwrap()
            ),
            QueryResult::SessionCommands(_)
        ));
    }
    let snapshot = backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
    assert!(snapshot.cursor.revision > revision);
    assert!(
        snapshot
            .sessions
            .iter()
            .any(|snapshot| snapshot.key == session && snapshot.commands.is_some())
    );
    assert!(workspace.invalidation().is_none());
}

fn all_subscription_resources(
    workspace: &octarium_wire::ids::WireWorkspaceKey,
) -> Vec<octarium_wire::lifecycle::WireSubscriptionResource> {
    vec![
        octarium_wire::lifecycle::WireSubscriptionResource::Registry,
        octarium_wire::lifecycle::WireSubscriptionResource::TerminalAgents,
        octarium_wire::lifecycle::WireSubscriptionResource::QueueRecoveries,
        octarium_wire::lifecycle::WireSubscriptionResource::Workspace(workspace.clone()),
    ]
}
