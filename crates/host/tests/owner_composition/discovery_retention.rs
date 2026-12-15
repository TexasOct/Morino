//! Catalog discovery is not durable session retention.
use octarium_agent_protocol::{
    AgentRegistration, AgentRegistry, NativeSessionIdentity, NativeSessionRef,
};
use octarium_agents::test_support::Fake;
use octarium_api::BackendError;
use octarium_domain::workspace::{WorkspaceDefinition, WorkspaceId};

use super::*;

fn retry<T>(mut operation: impl FnMut() -> Result<T, BackendError>) -> T {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match operation() {
            Ok(value) => return value,
            Err(error) if error.code == ErrorCode::Busy => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn archived_project_discovery_is_read_only_and_retains_only_the_selected_native() {
    let f = fixture();
    let (definition, _) = f.registry.registered(&f.workspace.workspace).unwrap();
    let version = f.registry.snapshot().version.unwrap();
    f.registry
        .set_project_archived(
            &definition.project_id,
            &version.generation,
            version.revision,
            true,
        )
        .unwrap();
    let trace = Arc::new(Trace::default());
    let mut agents = AgentRegistry::new();
    for key in ["first", "second"] {
        let fake = Arc::new(Fake {
            key,
            saved: if key == "second" {
                (0..513)
                    .map(|i| SessionId::new(format!("native-{i}")))
                    .collect()
            } else {
                vec![]
            },
            trace: trace.clone(),
        });
        agents
            .register(AgentRegistration::new(fake.clone(), fake.clone()).with_catalog(fake))
            .unwrap();
    }
    let mut owner = LocalBackendOwner::open(
        &f.store,
        &f.drafts,
        None,
        RuntimeDependencies::from_registry(agents, AgentKey::new("first")).unwrap(),
        NonZeroUsize::new(2).unwrap(),
    )
    .unwrap();
    let token = owner.acquire_workspace(f.workspace.clone()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let handle = loop {
        match owner.poll_workspace(&token).unwrap() {
            WorkspaceAcquirePoll::Ready { handle, .. } => break handle,
            WorkspaceAcquirePoll::Pending => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            WorkspaceAcquirePoll::Failed(error) => panic!("{error}"),
        }
    };
    let path = f.paths.backend_state_path("agents");
    let before = std::fs::read(&path).unwrap();
    let discover = || {
        let result = retry(|| {
            handle.query(Query::DiscoverSessions {
                workspace: f.workspace.clone(),
            })
        })
        .wait_timeout(Duration::from_secs(5))
        .unwrap();
        let RequestPoll::Ready(Ok(QueryResult::Sessions(sessions))) = result else {
            panic!("discovery: {result:?}")
        };
        sessions
    };
    let first = discover();
    assert_eq!(first.len(), 513);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let second = discover();
    assert_eq!(
        first.iter().map(|s| &s.key).collect::<Vec<_>>(),
        second.iter().map(|s| &s.key).collect::<Vec<_>>()
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let selected = first[0].key.clone();
    let result = retry(|| {
        handle.command(Command::OpenSession {
            session: selected.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(5))
    .unwrap();
    assert!(
        matches!(
            result,
            RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
        ),
        "{result:?}"
    );
    let persisted: octarium_store::persistence::BackendStateV2 =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        persisted.workspaces[&f.workspace.workspace].session_ids,
        vec![selected.session.clone()]
    );
    assert!(persisted.archived_projects.contains(&definition.project_id));
    assert_eq!(persisted.session_bindings.len(), 1);
    let binding = &persisted.session_bindings[&selected.session];
    assert_eq!(binding.agent.as_str(), "second");
    assert_eq!(binding.native.session_id.0, "native-0");
    assert!(trace.launches.lock().unwrap().is_empty());
    owner.begin_shutdown(Duration::from_secs(3)).unwrap();
    loop {
        match owner.poll_shutdown().unwrap() {
            OwnerShutdownPoll::Complete => break,
            OwnerShutdownPoll::Pending => std::thread::sleep(Duration::from_millis(2)),
            OwnerShutdownPoll::Failed(error) => panic!("{error}"),
        }
    }
}

#[test]
fn full_workspace_rejects_new_retention_atomically_but_restores_existing_native() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let bound = SessionId::new("already-bound");
    f.registry
        .admit_native_sessions(
            &f.workspace.workspace,
            vec![(
                bound.clone(),
                AgentKey::new("second"),
                NativeSessionIdentity::new(
                    SessionId::new("existing-native"),
                    NativeSessionRef::opaque("second", "existing-native"),
                ),
            )],
        )
        .unwrap();
    for index in 1..512 {
        f.registry
            .assign_session(
                &f.workspace.workspace,
                SessionId::new(format!("member-{index}")),
            )
            .unwrap();
    }
    let mut owner = LocalBackendOwner::open(
        &f.store,
        &f.drafts,
        None,
        RuntimeDependencies::from_registry(
            registry(&trace, [&[], &["new-native"]]),
            AgentKey::new("first"),
        )
        .unwrap(),
        NonZeroUsize::new(2).unwrap(),
    )
    .unwrap();
    let token = owner.acquire_workspace(f.workspace.clone()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let handle = loop {
        match owner.poll_workspace(&token).unwrap() {
            WorkspaceAcquirePoll::Ready { handle, .. } => break handle,
            WorkspaceAcquirePoll::Pending => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            WorkspaceAcquirePoll::Failed(error) => panic!("{error}"),
        }
    };
    let path = f.paths.backend_state_path("agents");
    let before = std::fs::read(&path).unwrap();
    let result = retry(|| {
        handle.query(Query::DiscoverSessions {
            workspace: f.workspace.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(5))
    .unwrap();
    let RequestPoll::Ready(Ok(QueryResult::Sessions(candidates))) = result else {
        panic!("{result:?}")
    };
    assert_eq!(candidates.len(), 1);
    let result = retry(|| {
        handle.command(Command::OpenSession {
            session: candidates[0].key.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(5))
    .unwrap();
    let RequestPoll::Ready(Err(error)) = result else {
        panic!("{result:?}")
    };
    assert_eq!(error.code, ErrorCode::WriteFailed);
    assert!(error.to_string().contains("TooManySessions"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let discoveries = trace.discoveries.lock().unwrap().len();
    let result = retry(|| {
        handle.command(Command::OpenSession {
            session: octarium_api::SessionKey {
                workspace: f.workspace.clone(),
                session: bound.clone(),
            },
        })
    })
    .wait_timeout(Duration::from_secs(5))
    .unwrap();
    assert!(
        matches!(
            result,
            RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
        ),
        "{result:?}"
    );
    assert_eq!(trace.discoveries.lock().unwrap().len(), discoveries);
    let persisted: octarium_store::persistence::BackendStateV2 =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        persisted.workspaces[&f.workspace.workspace]
            .session_ids
            .len(),
        512
    );
    assert_eq!(persisted.session_bindings.len(), 1);
    assert_eq!(
        persisted.session_bindings[&bound].native.session_id.0,
        "existing-native"
    );
    assert!(trace.launches.lock().unwrap().is_empty());
    owner.begin_shutdown(Duration::from_secs(3)).unwrap();
    loop {
        match owner.poll_shutdown().unwrap() {
            OwnerShutdownPoll::Complete => break,
            OwnerShutdownPoll::Pending => std::thread::sleep(Duration::from_millis(2)),
            OwnerShutdownPoll::Failed(error) => panic!("{error}"),
        }
    }
}

#[test]
fn discovery_reports_changed_native_locator_without_rebinding_or_launching() {
    for changed in [false, true] {
        let f = fixture();
        let trace = Arc::new(Trace::default());
        f.registry
            .admit_native_sessions(
                &f.workspace.workspace,
                vec![(
                    SessionId::new("bound-local"),
                    AgentKey::new("second"),
                    NativeSessionIdentity::new(
                        SessionId::new("native"),
                        NativeSessionRef::opaque(
                            "second",
                            if changed {
                                "previous-location"
                            } else {
                                "native"
                            },
                        ),
                    ),
                )],
            )
            .unwrap();
        let mut owner = LocalBackendOwner::open(
            &f.store,
            &f.drafts,
            None,
            RuntimeDependencies::from_registry(
                registry(&trace, [&[], &["native"]]),
                AgentKey::new("first"),
            )
            .unwrap(),
            NonZeroUsize::new(2).unwrap(),
        )
        .unwrap();
        let token = owner.acquire_workspace(f.workspace.clone()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let handle = loop {
            match owner.poll_workspace(&token).unwrap() {
                WorkspaceAcquirePoll::Ready { handle, .. } => break handle,
                WorkspaceAcquirePoll::Pending => {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(2));
                }
                WorkspaceAcquirePoll::Failed(error) => panic!("{error}"),
            }
        };
        let path = f.paths.backend_state_path("agents");
        let before = std::fs::read(&path).unwrap();
        let outcome = retry(|| {
            handle.query(Query::DiscoverSessions {
                workspace: f.workspace.clone(),
            })
        })
        .wait_timeout(Duration::from_secs(5))
        .unwrap();
        if changed {
            let RequestPoll::Ready(Err(error)) = outcome else {
                panic!("expected discovery conflict: {outcome:?}")
            };
            assert_eq!(error.code, ErrorCode::ReadFailed);
            assert!(
                error
                    .detail
                    .contains("Native locator changed during discovery"),
                "{error:?}"
            );
        } else {
            let RequestPoll::Ready(Ok(QueryResult::Sessions(sessions))) = outcome else {
                panic!("expected stable discovery: {outcome:?}")
            };
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].key.session, SessionId::new("bound-local"));
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(trace.launches.lock().unwrap().is_empty());
        owner.begin_shutdown(Duration::from_secs(3)).unwrap();
        loop {
            match owner.poll_shutdown().unwrap() {
                OwnerShutdownPoll::Complete => break,
                OwnerShutdownPoll::Pending => std::thread::sleep(Duration::from_millis(2)),
                OwnerShutdownPoll::Failed(error) => panic!("{error}"),
            }
        }
    }
}

#[test]
fn exact_retention_rejects_alias_changed_locator_and_foreign_owner_before_commit() {
    let f = fixture();
    let agent = AgentKey::new("second");
    let native = NativeSessionIdentity::new(
        SessionId::new("native"),
        NativeSessionRef::opaque("second", "native"),
    );
    let local = SessionId::new("bound-local");
    f.registry
        .admit_native_sessions(
            &f.workspace.workspace,
            vec![(local.clone(), agent.clone(), native.clone())],
        )
        .unwrap();
    let path = f.paths.backend_state_path("agents");
    let before = std::fs::read(&path).unwrap();
    for (proposed, candidate) in [
        (SessionId::new("competing-local"), native.clone()),
        (
            local.clone(),
            NativeSessionIdentity::new(
                native.session_id.clone(),
                NativeSessionRef::opaque("second", "changed"),
            ),
        ),
        (
            local.clone(),
            NativeSessionIdentity::new(
                SessionId::new("other-native"),
                NativeSessionRef::opaque("second", "other-native"),
            ),
        ),
    ] {
        assert!(
            f.registry
                .admit_native_sessions(
                    &f.workspace.workspace,
                    vec![(proposed, agent.clone(), candidate)]
                )
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    let foreign = WorkspaceDefinition {
        id: WorkspaceId::new(),
        project_id: f.project.clone(),
        checkout: None,
        name: "Foreign".into(),
        session_ids: vec![],
    };
    f.registry.register_workspace(foreign.clone()).unwrap();
    let before = std::fs::read(&path).unwrap();
    assert!(
        f.registry
            .admit_native_sessions(&foreign.id, vec![(local, agent, native)])
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
