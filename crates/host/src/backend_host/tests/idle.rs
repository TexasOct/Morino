use std::{
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex, atomic::AtomicUsize},
    time::Instant,
};

use octarium_agent_protocol::AgentObservation;
use octarium_api::{
    BackendError, BackendHandle, Command, CommandResult, ErrorCode, Query, QueryResult,
    RequestPoll, SessionKey, commands::PromptMode, identity::RuntimeLease,
    snapshots::SessionSnapshot,
};
use octarium_domain::{self as domain, SessionId};
use octarium_pi::{self as pi, protocol::PiEvent};

use super::super::*;
use crate::test_support::{Runtime, Trace, event, reader, stores};

fn admitted<T>(mut attempt: impl FnMut() -> Result<T, BackendError>) -> T {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match attempt() {
            Ok(request) => return request,
            Err(error) if error.code == ErrorCode::Busy => {
                assert!(Instant::now() < deadline, "admission remained busy");
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("public request admission failed: {error:?}"),
        }
    }
}

#[test]
fn shared_registry_host_keeps_hidden_output_and_original_generation_until_explicit_release() {
    let f = stores();
    let trace = Arc::new(Mutex::new(Trace::default()));
    let factory_trace = Arc::clone(&trace);
    let dependencies = RuntimeDependencies::new(
        move || {
            Box::new(Runtime {
                trace: Arc::clone(&factory_trace),
                stop_entered: None,
                stop_gate: None,
            })
        },
        reader(),
    );
    let paths = f.paths.clone();
    let adopted = activate(&paths).unwrap();
    let registry = WorkspaceRegistryAdapter::open_published(
        paths.clone(),
        adopted.generation.clone(),
        adopted.backend_id.clone(),
    )
    .unwrap();
    let raw = f.directory.path().join("raw/../sessions");
    let mut host = LocalBackendHost::compose_configured_shared(
        paths,
        adopted,
        Some(f.workspace.clone()),
        Some(raw.clone()),
        dependencies,
        Some(registry),
    )
    .unwrap();
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let handle = host.handle().unwrap();
        let service = handle.identity();
        let RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))) = admitted(|| {
            handle.command(Command::CreateSession {
                workspace: f.workspace.clone(),
            })
        })
        .wait_timeout(Duration::from_secs(2))
        .unwrap() else {
            panic!("create pending");
        };
        wait_for(&handle, &session, |value| value.settings.catalog_loaded);
        let prompt = admitted(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "original hidden prompt".into(),
                mode: PromptMode::Prompt,
            })
        });
        let prompt_id = prompt.id().clone();
        assert!(
            matches!(prompt.wait_timeout(Duration::from_secs(2)).unwrap(), RequestPoll::Ready(Ok(CommandResult::Delivered(ref receipt))) if receipt.request == prompt_id)
        );
        wait_for(&handle, &session, |value| {
            matches!(value.runtime, domain::RuntimeState::Running)
        });
        drop(handle.snapshot_subscribe(vec![], None).unwrap());
        let record = pi::protocol::decode_record(
            serde_json::json!({"type":"message_end","message":{"role":"user","content":"complete hidden source bytes"}}),
        );
        trace.lock().unwrap().events.extend([
            pi::process::RuntimeEvent {
                observation: AgentObservation::synthetic(),
                session_id: session.session.clone(),
                generation: 41,
                kind: pi::process::RuntimeEventKind::Record(record),
            },
            event(&session.session, 41, PiEvent::AgentSettled),
        ]);
        let settled = wait_for(&handle, &session, |value| {
            matches!(value.runtime, domain::RuntimeState::Idle)
        });
        let messages = settled
            .conversation
            .timeline
            .iter()
            .filter_map(|item| {
                if let domain::session::conversation::TimelineItem::Message(message) = item {
                    Some(message.raw.value()["content"].clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(
            messages,
            vec![serde_json::json!("complete hidden source bytes")]
        );
        assert!(settled.conversation.timeline.iter().any(|item| {
            matches!(item,
                domain::TimelineItem::Message(message)
                if message.role == domain::session::message::MessageRole::User
                    && message.blocks == vec![domain::session::message::ContentBlock::Text("complete hidden source bytes".into())]
            )
        }));
        std::thread::sleep(Duration::from_millis(5200));
        assert_eq!(snapshot(&handle, &session).generation, Some(41));
        assert_eq!(handle.identity(), service);
        assert!(trace.lock().unwrap().stops.is_empty());
        let later = admitted(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "later explicit prompt".into(),
                mode: PromptMode::Prompt,
            })
        });
        assert!(matches!(
            later.wait_timeout(Duration::from_secs(2)).unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
        ));
        assert_eq!(trace.lock().unwrap().starts.len(), 1);
        let lease = RuntimeLease {
            service,
            session: session.clone(),
            generation: 41,
        };
        let release = admitted(|| {
            handle.command(Command::ReleaseSession {
                lease: lease.clone(),
            })
        });
        assert!(
            matches!(release.wait_timeout(Duration::from_secs(2)).unwrap(), RequestPoll::Ready(Ok(CommandResult::Released { lease: released })) if released == lease)
        );
        assert_eq!(snapshot(&handle, &session).generation, None);
        assert_eq!(trace.lock().unwrap().stops.len(), 1);
        assert_eq!(trace.lock().unwrap().starts[0].2, raw);
    }));
    let cleanup = host.shutdown(Duration::from_secs(3));
    assert!(host.worker.is_none(), "physical worker must be joined");
    cleanup.unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn shared_host_rejects_changed_address_before_creating_runtime_adapter() {
    let f = stores();
    let paths = f.paths.clone();
    let adopted = activate(&paths).unwrap();
    let registry = WorkspaceRegistryAdapter::open_published(
        paths.clone(),
        adopted.generation.clone(),
        adopted.backend_id.clone(),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    for changed in 0..3 {
        let mut target_paths = paths.clone();
        let mut target = adopted.clone();
        match changed {
            0 => target_paths = SplitStorePaths::new(f.directory.path().join("foreign")),
            1 => target.generation.push_str("-changed"),
            _ => target.backend_id = BackendId::parse("foreign-backend").unwrap(),
        }
        let count = Arc::clone(&calls);
        let dependencies = RuntimeDependencies::new(
            move || {
                count.fetch_add(1, Ordering::SeqCst);
                Box::new(Runtime {
                    trace: Arc::new(Mutex::new(Trace::default())),
                    stop_entered: None,
                    stop_gate: None,
                })
            },
            reader(),
        );
        let result = LocalBackendHost::compose_configured_shared(
            target_paths,
            target,
            Some(f.workspace.clone()),
            None,
            dependencies,
            Some(registry.clone()),
        );
        assert!(
            matches!(result, Err(HostError::Backend(ref detail)) if detail == "shared registry address changed")
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

fn snapshot(handle: &BackendHandle, session: &SessionKey) -> SessionSnapshot {
    let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = admitted(|| {
        handle.query(Query::Session {
            session: session.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap() else {
        panic!("session query did not complete")
    };
    *snapshot
}

fn wait_for(
    handle: &BackendHandle,
    session: &SessionKey,
    predicate: impl Fn(&SessionSnapshot) -> bool,
) -> SessionSnapshot {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let value = snapshot(handle, session);
        if predicate(&value) {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "session did not reach expected state: {value:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn explicit_session_close_persists_across_reopen_while_workspace_release_preserves_open_sessions() {
    let f = stores();
    let trace = Arc::new(Mutex::new(Trace::default()));
    let paths = f.paths.clone();
    let adopted = activate(&paths).unwrap();
    let registry = WorkspaceRegistryAdapter::open_published(
        paths.clone(),
        adopted.generation.clone(),
        adopted.backend_id.clone(),
    )
    .unwrap();
    let raw = f.directory.path().join("sessions");

    let open_host = |registry: WorkspaceRegistryAdapter, trace: Arc<Mutex<Trace>>| {
        let mut adopted = adopted.clone();
        let snap = registry.snapshot();
        adopted.published.backend_state.projects = snap
            .projects
            .into_iter()
            .map(|project| (project.id.clone(), project))
            .collect();
        adopted.published.backend_state.workspaces = snap
            .workspaces
            .into_iter()
            .map(|workspace| (workspace.id.clone(), workspace))
            .collect();
        let deps = RuntimeDependencies::new(
            move || {
                Box::new(Runtime {
                    trace: Arc::clone(&trace),
                    stop_entered: None,
                    stop_gate: None,
                })
            },
            reader(),
        );
        LocalBackendHost::compose_configured_shared(
            paths.clone(),
            adopted,
            Some(f.workspace.clone()),
            Some(raw.clone()),
            deps,
            Some(registry),
        )
        .unwrap()
    };

    let s1 = SessionKey {
        workspace: f.workspace.clone(),
        session: SessionId::new("s-persist-open"),
    };
    let s2 = SessionKey {
        workspace: f.workspace.clone(),
        session: SessionId::new("s-persist-closed-dormant"),
    };
    let s3 = SessionKey {
        workspace: f.workspace.clone(),
        session: SessionId::new("s-persist-closed-attached"),
    };
    for key in [&s1, &s2, &s3] {
        registry
            .bind_session_launch(
                &f.workspace.workspace,
                key.session.clone(),
                Some("pi"),
                "pi",
            )
            .unwrap();
    }

    let mut host = open_host(registry.clone(), Arc::clone(&trace));
    let handle = host.handle().unwrap();
    for key in [&s1, &s2, &s3] {
        let RequestPoll::Ready(Ok(CommandResult::SessionOpened(_))) = admitted(|| {
            handle.command(Command::OpenSession {
                session: key.clone(),
            })
        })
        .wait_timeout(Duration::from_secs(2))
        .unwrap() else {
            panic!("open {key:?} failed");
        };
    }

    // Start a runtime for s3 so we cover the attached close path too.
    wait_for(&handle, &s1, |value| value.settings.catalog_loaded);
    wait_for(&handle, &s2, |value| value.settings.catalog_loaded);
    wait_for(&handle, &s3, |value| value.settings.catalog_loaded);
    let prompt = admitted(|| {
        handle.command(Command::Prompt {
            session: s3.clone(),
            text: "attach s3".into(),
            mode: PromptMode::Prompt,
        })
    });
    assert!(matches!(
        prompt.wait_timeout(Duration::from_secs(2)).unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    wait_for(&handle, &s3, |value| value.generation.is_some());

    // Explicitly close dormant s2 and attached s3.
    for key in [&s2, &s3] {
        let deadline = Instant::now() + Duration::from_secs(2);
        let token = loop {
            let response = admitted(|| {
                handle.command(Command::PrepareSessionClose {
                    session: key.clone(),
                })
            })
            .wait_timeout(Duration::from_secs(2))
            .unwrap();
            match response {
                RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { token, .. })) => {
                    break token;
                }
                RequestPoll::Ready(Err(err))
                    if err.code == ErrorCode::Busy && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => panic!("prepare close {key:?} failed: {other:?}"),
            }
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let commit = loop {
            let response = admitted(|| {
                handle.command(Command::CommitSessionClose {
                    token: token.clone(),
                })
            })
            .wait_timeout(Duration::from_secs(2))
            .unwrap();
            match response {
                RequestPoll::Ready(Err(err))
                    if err.code == ErrorCode::Busy && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => break other,
            }
        };
        assert!(
            matches!(
                commit,
                RequestPoll::Ready(Ok(
                    CommandResult::Applied { .. } | CommandResult::Released { .. }
                ))
            ),
            "commit close {key:?} failed: {commit:?}"
        );
    }
    assert_eq!(
        registry
            .open_workspace_sessions(&f.workspace.workspace)
            .unwrap(),
        vec![s1.session.clone()]
    );

    // Workspace release must NOT mark remaining open session s1 as closed.
    let RequestPoll::Ready(Ok(CommandResult::Prepared(release_prep))) = admitted(|| {
        handle.command(Command::PrepareWorkspaceRelease {
            workspace: f.workspace.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap() else {
        panic!("prepare workspace release failed");
    };
    let approve_resp = admitted(|| {
        handle.command(Command::ApproveWorkspaceRelease {
            token: release_prep.token.clone(),
            leases: release_prep.leases.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap();
    assert!(
        matches!(
            approve_resp,
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ),
        "approve workspace release failed: {approve_resp:?}"
    );
    let commit_resp = admitted(|| {
        handle.command(Command::CommitWorkspaceRelease {
            token: release_prep.token.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap();
    assert!(
        matches!(
            commit_resp,
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ),
        "commit workspace release failed: {commit_resp:?}"
    );
    assert_eq!(
        registry
            .open_workspace_sessions(&f.workspace.workspace)
            .unwrap(),
        vec![s1.session.clone()],
        "workspace release must leave open_sessions untouched"
    );
    host.shutdown(Duration::from_secs(3)).unwrap();

    // Fresh host reopen hydrates only s1 as dormant without launching any agent process.
    let reopen_trace = Arc::new(Mutex::new(Trace::default()));
    let mut reopened = open_host(registry.clone(), Arc::clone(&reopen_trace));
    let reopened_handle = reopened.handle().unwrap();
    let bootstrap = reopened_handle.snapshot_subscribe(vec![], None).unwrap();
    let ids: Vec<_> = bootstrap
        .snapshot
        .sessions
        .iter()
        .map(|s| s.key.session.clone())
        .collect();
    assert_eq!(ids, vec![s1.session.clone()]);
    assert_eq!(snapshot(&reopened_handle, &s1).generation, None);
    assert!(
        reopen_trace.lock().unwrap().starts.is_empty(),
        "dormant hydration must not spawn agent runtimes"
    );

    // Explicit OpenSession on closed s2 reopens it and persists it again.
    let RequestPoll::Ready(Ok(CommandResult::SessionOpened(_))) = admitted(|| {
        reopened_handle.command(Command::OpenSession {
            session: s2.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap() else {
        panic!("explicit reopen failed");
    };
    assert_eq!(
        registry
            .open_workspace_sessions(&f.workspace.workspace)
            .unwrap(),
        vec![s1.session.clone(), s2.session.clone()]
    );
    reopened.shutdown(Duration::from_secs(3)).unwrap();
}
