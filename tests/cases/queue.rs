//! Real daemon binary + real daemon-owned queue + real Codex adapter process.
//!
//! The provider process is the deterministic Codex app-server fixture, but every
//! frame crosses the production daemon IPC, backend queue custody, adapter host
//! and follow-up scheduler. No backend test mocks are involved.
use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, Query, QueryResult, RequestHandle,
    RequestPoll,
    commands::{PromptMode, QueueItemAction, QueueItemDisposition},
    snapshots::SessionSnapshot,
};
use octarium_client::{LocalDaemon, RemoteWorkspace};
use octarium_protocol::ClientIdentity;
use octarium_service_tests::process::SpawnedDaemon;
use octarium_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

#[track_caller]
fn complete<T: Clone>(request: RequestHandle<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match request.try_poll() {
            Ok(RequestPoll::Ready(result)) => return result.unwrap(),
            Ok(RequestPoll::Pending) => {}
            Err(error) if error.code == ErrorCode::Busy => {}
            Err(error) => panic!("original receipt observation failed: {error:?}"),
        }
        assert!(Instant::now() < deadline, "request deadline");
        thread::sleep(Duration::from_millis(2));
    }
}

fn call(backend: &BackendHandle, command: Command) -> CommandResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match backend.command(command.clone()) {
            Ok(request) => return complete(request),
            Err(error) if error.code == ErrorCode::Busy => {
                assert!(Instant::now() < deadline, "command admission deadline");
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("command admission failed: {error:?}"),
        }
    }
}

fn query(backend: &BackendHandle, query: Query) -> QueryResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match backend.query(query.clone()) {
            Ok(request) => return complete(request),
            Err(error) if error.code == ErrorCode::Busy => {
                assert!(Instant::now() < deadline, "query admission deadline");
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("query admission failed: {error:?}"),
        }
    }
}

fn snapshot(backend: &BackendHandle, session: &octarium_api::SessionKey) -> SessionSnapshot {
    let QueryResult::Session(snapshot) = query(
        backend,
        Query::Session {
            session: session.clone(),
        },
    ) else {
        panic!("expected a session snapshot");
    };
    *snapshot
}

fn wait_for(
    backend: &BackendHandle,
    session: &octarium_api::SessionKey,
    predicate: impl Fn(&SessionSnapshot) -> bool,
) -> SessionSnapshot {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let snapshot = snapshot(backend, session);
        if predicate(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "queue did not settle: users={:?} queue={:?} runtime={:?}",
            users(&snapshot),
            snapshot
                .queue
                .iter()
                .map(|item| (item.text.as_str(), item.mode, item.mutable))
                .collect::<Vec<_>>(),
            snapshot.runtime
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn users(snapshot: &SessionSnapshot) -> Vec<String> {
    use octarium_domain::session::{
        conversation::TimelineItem,
        message::{ContentBlock, MessageRole},
    };
    snapshot
        .conversation
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                if message.role == MessageRole::User =>
            {
                Some(
                    message
                        .blocks
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::Text(text) => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(""),
                )
            }
            _ => None,
        })
        .collect()
}

#[test]
fn real_daemon_codex_process_send_now_promotes_tail_and_queued_turns_alternate_in_order() {
    let directory = tempfile::Builder::new()
        .prefix("queue-daemon-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../agents/codex/tests/support/app-server.mjs");
    let launcher = directory.path().join("codex-fixture");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexec node '{}' follow-up-send-now \"$@\"\n",
            script.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = directory.path().join("d.sock");
    let daemon = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            std::env::var_os("OCTARIUM_TEST_DAEMON")
                .expect("run through scripts/test_client_daemon.py -- <test command>"),
            &socket,
            directory.path().join("data"),
            None,
            "queue-client",
            "test",
            &[
                (
                    "OCTARIUM_CODEX_PATH",
                    launcher.to_str().expect("UTF-8 launcher path"),
                ),
                (
                    "HOME",
                    directory.path().to_str().expect("UTF-8 home path"),
                ),
            ],
        )
        .unwrap(),
    );
    let control = daemon.control();
    control.register_project(&root, "Queue", None).unwrap();
    control.select_project_agent(&root, "codex").unwrap();
    let definition = control
        .register_workspace(WireWorkspaceDefinition {
            id: "queue-e2e".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Queue".into(),
            sessions: vec![],
        })
        .unwrap();
    let workspace = RemoteWorkspace::open_key(
        &socket,
        definition.workspace.to_api().unwrap(),
        ClientIdentity {
            name: "queue-e2e".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let backend = workspace.backend();

    let CommandResult::SessionCreated(session) = call(
        &backend,
        Command::CreateSession {
            workspace: workspace.key().clone(),
        },
    ) else {
        panic!("session creation");
    };

    // The offline Codex model catalog settles before the first prompt.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let QueryResult::Settings(settings) = query(
            &backend,
            Query::Settings {
                session: session.clone(),
            },
        ) else {
            panic!("expected settings");
        };
        if settings.catalog_loaded {
            break;
        }
        assert!(Instant::now() < deadline, "Codex catalog did not settle");
        thread::sleep(Duration::from_millis(5));
    }

    let CommandResult::Delivered(_) = call(
        &backend,
        Command::Prompt {
            session: session.clone(),
            text: "first".into(),
            mode: PromptMode::Prompt,
        },
    ) else {
        panic!("first prompt was not delivered");
    };
    wait_for(&backend, &session, |s| {
        users(s) == ["first"] && s.settings.operation.is_none()
    });

    for text in ["second", "third"] {
        let CommandResult::Delivered(_) = call(
            &backend,
            Command::Prompt {
                session: session.clone(),
                text: text.into(),
                mode: PromptMode::FollowUp,
            },
        ) else {
            panic!("{text} was not queued");
        };
    }
    let queued = wait_for(&backend, &session, |s| {
        s.queue.len() == 2 && s.queue.iter().all(|item| item.mutable)
    });
    assert_eq!(
        queued
            .queue
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>(),
        ["second", "third"]
    );

    let lease = queued.settings.confirmed_lease.clone().unwrap();
    let CommandResult::QueueItemChanged(receipt) = call(
        &backend,
        Command::ChangeQueueItem {
            lease,
            item: queued.queue[1].item.clone(),
            action: QueueItemAction::SendNow,
        },
    ) else {
        panic!("send-now receipt");
    };
    assert_eq!(receipt.action, QueueItemAction::SendNow);
    assert_eq!(receipt.disposition, QueueItemDisposition::Applied);
    assert!(receipt.error.is_none());
    let reordered = wait_for(&backend, &session, |s| {
        s.queue.len() == 2
            && s.queue.iter().all(|item| item.mutable)
            && s.queue[0].text == "third"
    });
    assert_eq!(
        reordered
            .queue
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>(),
        ["third", "second"]
    );

    // Release the held first turn. The daemon must dispatch exactly one queued
    // message per settled turn, alternating user prompts with agent turns.
    std::fs::write(root.join("continue-turn-1"), "ok").unwrap();
    let complete = wait_for(&backend, &session, |s| {
        s.queue.is_empty() && users(s).len() >= 3 && !s.runtime.blocks_archive()
    });
    assert_eq!(users(&complete), ["first", "third", "second"]);

    workspace.shutdown().unwrap();
}
