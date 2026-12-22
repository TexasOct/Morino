use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use octarium_api::{
    Backend, Command, CommandResult, ErrorCode, Query, QueryResult, commands::SessionOpenSource,
    requests::RequestPoll,
};
use octarium_domain::SessionId;

use super::{FakeRuntime, RuntimeService, WorkerSpawner, fs, harness, local_catalog};

#[test]
fn explicit_saved_source_is_read_outside_the_creation_directory() {
    let mut h = harness();
    let key = h.session_key("explicit-old-source");
    let (original, bytes) = h.saved_fixture(&key.session.0);
    let path = h
        ._dir
        .path()
        .join("previous-history")
        .join("original.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::rename(original, &path).unwrap();
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::SavedFile(path.clone()),
            workspace_root: h.project_root.canonicalize().unwrap(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(open.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::SessionOpened(ref opened))) if opened == &key)
    );
    let history = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(QueryResult::History(batch))) = history.try_poll().unwrap() else {
        panic!("exact saved history");
    };
    assert_eq!(batch.entries.len(), 8);
    assert_eq!(batch.leaf_id.as_deref(), Some("tail"));
    assert_eq!(
        batch.entries[6].meta.raw.value()["payload"],
        serde_json::json!([1,{"unknown":true}])
    );
    let retained = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(retained.summary().session_file.as_ref(), Some(&path));
    assert_eq!(
        retained.summary().name.as_deref(),
        Some("Exact saved title")
    );
    assert_eq!(
        retained.summary().workspace_root,
        h.project_root.canonicalize().unwrap()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());

    let repeat = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(repeat.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::SessionOpened(ref opened))) if opened == &key)
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .session_file
            .as_ref(),
        Some(&path)
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .as_deref(),
        Some("tail")
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn missing_saved_source_stays_saved_and_settles_as_a_scoped_read_failure() {
    let mut h = harness();
    let key = h.session_key("missing-explicit-source");
    let path = h._dir.path().join("previous-history").join("missing.jsonl");
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::SavedFile(path.clone()),
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(open.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::SessionOpened(ref opened))) if opened == &key)
    );
    let history = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(history.try_poll().unwrap(), RequestPoll::Ready(Err(ref error)) if error.code == ErrorCode::ReadFailed)
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .session_file
            .as_ref(),
        Some(&path)
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(!path.exists());
    assert!(!h.worker.has_opening_work());
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .workspace_root,
        h.project_root
    );
}

#[test]
fn explicit_pathless_source_is_not_replaced_by_a_discovered_saved_file() {
    let mut h = harness();
    let key = h.session_key("explicit-pathless");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let discover = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(discover.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Sessions(ref records))) if records.iter().any(|record| record.key == key && record.summary.session_file.as_ref() == Some(&path)))
    );
    h.worker.state.sessions.opening.native.insert(
        key.session.clone(),
        octarium_agent_protocol::NativeSessionRef::file(&path),
    );
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(open.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::SessionOpened(ref opened))) if opened == &key)
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .session_file
            .is_none()
    );
    let history = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(history.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::History(ref batch))) if batch.entries.is_empty() && batch.leaf_id.is_none())
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}

#[test]
fn foreign_scope_and_relative_saved_source_refuse_before_retention() {
    for foreign in [true, false] {
        let mut h = harness();
        let mut key = h.session_key("refused-explicit-source");
        if foreign {
            key.workspace.workspace =
                crate::domain::workspace::WorkspaceId::parse("other").unwrap();
        }
        let command = h
            .backend
            .command(Command::OpenSessionAt {
                session: key.clone(),
                source: SessionOpenSource::SavedFile("relative.jsonl".into()),
                workspace_root: h.project_root.clone(),
            })
            .unwrap();
        h.worker.run_once();
        let expected = if foreign {
            ErrorCode::WrongBackend
        } else {
            ErrorCode::InvalidInput
        };
        assert!(
            matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(ref error)) if error.code == expected)
        );
        assert!(!h.worker.state.sessions.contains(&key.session));
        assert!(h.jobs.lock().unwrap().is_empty());
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    }
}

#[test]
fn changed_or_relative_workspace_roots_refuse_before_retention() {
    for relative in [true, false] {
        let mut h = harness();
        let key = h.session_key("refused-root");
        let root = if relative {
            std::path::PathBuf::from(".")
        } else {
            let root = h._dir.path().join("other-project");
            fs::create_dir_all(&root).unwrap();
            root
        };
        let command = h
            .backend
            .command(Command::OpenSessionAt {
                session: key.clone(),
                source: SessionOpenSource::Pathless,
                workspace_root: root,
            })
            .unwrap();
        h.worker.run_once();
        let expected = if relative {
            ErrorCode::InvalidInput
        } else {
            ErrorCode::WrongBackend
        };
        assert!(
            matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(ref error)) if error.code == expected)
        );
        assert!(!h.worker.state.sessions.contains(&key.session));
        assert!(h.jobs.lock().unwrap().is_empty());
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    }
}

#[test]
fn close_preparation_refuses_reopened_identity_and_foreign_runtime_before_effects() {
    let mut h = harness();
    let key = h.session_key("observed-close");
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
    ));
    let incarnation = h.worker.state.sessions.opening.open_epochs[&key.session];
    let preparation = h
        .backend
        .command(Command::PrepareSessionCloseAt {
            session: key.clone(),
            incarnation,
            lease: None,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared {
        token,
        session,
        lease,
    })) = preparation.try_poll().unwrap()
    else {
        panic!("exact preparation");
    };
    assert_eq!(session, key);
    assert!(lease.is_none());
    let commit = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        commit.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    let reopen = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        reopen.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
    ));
    let replacement = h.worker.state.sessions.opening.open_epochs[&key.session];
    assert!(replacement > incarnation);
    let stale = h
        .backend
        .command(Command::PrepareSessionCloseAt {
            session: key.clone(),
            incarnation,
            lease: None,
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(stale.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
    );
    let mut foreign = key.clone();
    foreign.session = crate::domain::SessionId::new("other");
    let bad_lease = octarium_api::identity::RuntimeLease {
        service: h.backend.identity(),
        session: foreign,
        generation: 41,
    };
    let refuse = h
        .backend
        .command(Command::PrepareSessionCloseAt {
            session: key.clone(),
            incarnation: replacement,
            lease: Some(bad_lease),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(refuse.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleGeneration)
    );
    assert!(h.worker.state.lifecycle.session_closes.is_empty());
    assert!(h.worker.state.sessions.contains(&key.session));
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn staged_discovery_rejects_changed_or_duplicate_provenance_without_partial_publication() {
    use octarium_agent_protocol::{
        AgentKey, NativeSessionIdentity, NativeSessionRef, SavedSession, SavedSessionBinding,
    };
    let mut h = harness();
    let key = h.session_key("staged-local");
    let native = NativeSessionRef::opaque("first", "native");
    let saved = SavedSession {
        summary: octarium_domain::SessionSummary {
            id: key.session.clone(),
            session_file: None,
            workspace_root: h.project_root.clone(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: Default::default(),
            unread_activity: false,
        },
        native: native.clone(),
        binding: Some(SavedSessionBinding {
            agent: AgentKey::new("first"),
            native: NativeSessionIdentity::new(octarium_domain::SessionId::new("native"), native),
        }),
    };
    h.worker
        .merge_catalog_sessions(vec![saved.clone()])
        .unwrap();
    let mut changed = saved.clone();
    changed.summary.id = octarium_domain::SessionId::new("new-provisional");
    changed.native = NativeSessionRef::opaque("first", "changed-locator");
    changed.binding.as_mut().unwrap().native.locator = changed.native.clone();
    assert!(h.worker.merge_catalog_sessions(vec![changed]).is_err());
    assert!(
        h.worker
            .merge_catalog_sessions(vec![saved.clone(), saved.clone()])
            .is_err()
    );
    assert_eq!(h.worker.state.sessions.opening.discovered.len(), 1);
    assert_eq!(
        h.worker.state.sessions.opening.discovered[&key.session],
        saved
    );
    assert_eq!(h.worker.state.services.catalog.sessions.len(), 1);
    assert!(h.worker.state.sessions.opening.native.is_empty());
    assert!(h.worker.state.sessions.is_empty());
}

/// A cold durable binding without an opening-cache entry or discovery fallback.
struct ConfirmedSourceCatalog {
    pi: octarium_pi::agent::catalog::PiCatalog,
    confirmed: Option<octarium_agent_protocol::NativeSessionIdentity>,
    refuse_admission: bool,
}
impl octarium_agent_protocol::AgentCatalog for ConfirmedSourceCatalog {
    fn confirmed_identity(
        &self,
        _: &SessionId,
    ) -> Option<octarium_agent_protocol::NativeSessionIdentity> {
        self.confirmed.clone()
    }
    fn admit_sessions(
        &self,
        sessions: Vec<octarium_agent_protocol::SavedSession>,
    ) -> Result<
        Vec<octarium_agent_protocol::SavedSession>,
        octarium_agent_protocol::AgentCatalogError,
    > {
        if self.refuse_admission {
            return Err(octarium_agent_protocol::AgentCatalogError::Conflict {
                detail: "controlled admission failure".into(),
            });
        }
        Ok(sessions)
    }
    fn storage_root(
        &self,
        workspace: &Path,
    ) -> Result<PathBuf, octarium_agent_protocol::AgentCatalogError> {
        self.pi.storage_root(workspace)
    }
    fn saved_sessions(
        &self,
        _: &Path,
        _: &Path,
    ) -> Result<
        Vec<octarium_agent_protocol::SavedSession>,
        octarium_agent_protocol::AgentCatalogError,
    > {
        panic!("confirmed binding must bypass discovery")
    }
    fn open_saved(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &octarium_agent_protocol::NativeSessionRef,
    ) -> Result<octarium_agent_protocol::SavedOpening, octarium_agent_protocol::AgentCatalogError>
    {
        self.pi.open_saved(workspace, expected, native)
    }
    fn model_catalog(
        &self,
        workspace: &Path,
    ) -> Result<octarium_agent_protocol::ModelCatalog, octarium_agent_protocol::AgentCatalogError>
    {
        self.pi.model_catalog(workspace)
    }
    fn read_captured(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &octarium_agent_protocol::NativeSessionRef,
        bytes: &[u8],
    ) -> Result<octarium_agent_protocol::CapturedHistory, octarium_agent_protocol::AgentCatalogError>
    {
        self.pi.read_captured(workspace, expected, native, bytes)
    }
    fn retained_history(
        &self,
        entries: &[octarium_domain::session::history::EntryMeta],
        leaf: Option<String>,
    ) -> Result<
        octarium_domain::session::history::HistoryBatch,
        octarium_agent_protocol::AgentCatalogError,
    > {
        self.pi.retained_history(entries, leaf)
    }
    fn native_ref(
        &self,
        workspace: &Path,
        path: &Path,
    ) -> Option<octarium_agent_protocol::NativeSessionRef> {
        self.pi.native_ref(workspace, path)
    }
}

#[test]
fn rejected_explicit_source_leaves_cold_binding_cache_unchanged_then_plain_open_restores() {
    use octarium_agent_protocol::{NativeSessionIdentity, NativeSessionRef};
    let mut h = harness();
    let key = h.session_key("cold-binding");
    let (a, a_bytes) = h.saved_fixture(&key.session.0);
    let b = h.project_root.join("wrong-source.jsonl");
    fs::write(&b, &a_bytes).unwrap();
    let catalog = Arc::new(ConfirmedSourceCatalog {
        pi: octarium_pi::agent::catalog::PiCatalog::with_model_reader(Arc::new(|_| {
            Ok(local_catalog("a"))
        })),
        confirmed: Some(NativeSessionIdentity::new(
            key.session.clone(),
            NativeSessionRef::file(&a),
        )),
        refuse_admission: false,
    });
    let runtime = std::mem::replace(
        &mut h.worker.state.services.runtime,
        RuntimeService::with_runtime(
            h.backend.identity(),
            FakeRuntime::default(),
            WorkerSpawner::queued(h.jobs.clone()),
            h._dir.path().join("unused"),
        ),
    );
    h.worker.state.services.runtime = runtime.with_agent_catalog(catalog);
    let before = h.worker.state.sessions.opening.native.clone();
    let result = h.worker.open_session_at(
        key.clone(),
        SessionOpenSource::SavedFile(b.clone()),
        h.project_root.clone(),
    );
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Rejected),
        "{result:?}"
    );
    assert_eq!(h.worker.state.sessions.opening.native, before);
    assert!(h.worker.state.sessions.is_empty());
    assert!(h.worker.state.sessions.opening.sessions.is_empty());
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let opening = h
        .worker
        .state
        .sessions
        .opening
        .snapshot(&key.session)
        .unwrap();
    assert!(
        !opening.history_loading && opening.history_error.is_none(),
        "{opening:?}"
    );
    let history = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.run_once();
    let result = history.try_poll().unwrap();
    assert!(
        matches!(result, RequestPoll::Ready(Ok(QueryResult::History(ref batch))) if batch.entries.len() == 8),
        "{result:?}"
    );
    assert_eq!(fs::read(a).unwrap(), a_bytes);
    assert_eq!(fs::read(b).unwrap(), a_bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}

#[test]
fn cold_service_restores_persisted_pi_binding_without_scan_or_spawn() {
    use octarium_agent_protocol::{
        AgentKey, AgentRegistry, NativeSessionIdentity, NativeSessionRef,
    };
    use octarium_agents::AgentDirectory;
    use octarium_store::{
        persistence::{SessionBinding, SplitStorePaths},
        workspaces::WorkspaceRegistryAdapter,
    };

    use super::{
        FileServiceAdapter, FixtureWorker, LocalBackend, LocalBackendConfig, WorkspaceService,
    };

    let h = harness();
    let key = h.session_key("persistent-cold-binding");
    let (original, bytes) = h.saved_fixture(&key.session.0);
    let path = h._dir.path().join("outside-session-root.jsonl");
    fs::rename(original, &path).unwrap();
    let registry = h.worker.state.services.registry.clone();
    let paths = SplitStorePaths::new(h._dir.path());
    let generation = registry.key().generation.clone();
    let workspace = h.workspace.clone();
    let root = h.project_root.canonicalize().unwrap();
    let old_epoch = h.backend.identity();
    let capabilities = h.backend.capabilities();
    let directory = |store: WorkspaceRegistryAdapter| {
        let mut agents = AgentRegistry::new();
        let mut pi = octarium_pi::test_support::registration();
        pi.catalog = Some(Arc::new(
            octarium_pi::agent::catalog::PiCatalog::with_model_reader(Arc::new(|_| {
                Ok(local_catalog("a"))
            })),
        ));
        agents.register(pi).unwrap();
        AgentDirectory::new(agents, AgentKey::new("pi"))
            .unwrap()
            .scoped(store, workspace.clone())
    };
    {
        let warm = directory(registry.clone());
        warm.bind(&key.session).unwrap();
        registry
            .confirm_session_binding(SessionBinding::new(
                key.session.clone(),
                workspace.workspace.clone(),
                AgentKey::new("pi"),
                NativeSessionIdentity::new(key.session.clone(), NativeSessionRef::file(&path)),
            ))
            .unwrap();
    }
    drop(registry);
    drop(h.worker);
    drop(h.backend);
    let cold =
        WorkspaceRegistryAdapter::open_published(paths, generation, workspace.backend.clone())
            .unwrap();
    let agents = directory(cold.clone());
    assert_eq!(
        agents.native_identity(&key.session).unwrap().locator,
        NativeSessionRef::file(&path)
    );
    let jobs = Default::default();
    let trace = Arc::new(std::sync::Mutex::new(super::RuntimeTrace::default()));
    let catalog = agents.composite_catalog();
    let runtime = RuntimeService::with_catalog_runtime(
        super::super::allocate_service_id(workspace.backend.clone()),
        FakeRuntime {
            trace: trace.clone(),
            ..Default::default()
        },
        WorkerSpawner::queued(Arc::clone(&jobs)),
        h._dir.path().join("empty-cold-session-root"),
        catalog.clone(),
    )
    .with_agent_directory(Some(Arc::new(agents)))
    .with_opening_executor(WorkerSpawner::queued(Arc::clone(&jobs)))
    .with_discovery_executor(WorkerSpawner::new(|_| panic!("cold restore scanned")));
    let files = FileServiceAdapter::new(
        WorkspaceService::for_workspace(&root, workspace.workspace.clone()).unwrap(),
        workspace.clone(),
    );
    let config = LocalBackendConfig {
        backend_id: workspace.backend.clone(),
        workspace,
        capabilities,
        offline_reader: Arc::new(move |root| {
            catalog.model_catalog(root).map_err(|e| e.to_string())
        }),
    };
    let (backend, inner) = LocalBackend::new(config, runtime, files, cold);
    let mut worker = FixtureWorker { inner, jobs };
    assert_ne!(backend.identity(), old_epoch);
    assert!(worker.state.sessions.is_empty());
    assert!(worker.state.sessions.opening.native.is_empty());
    let open = backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    worker.run_once();
    assert!(
        matches!(open.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::SessionOpened(ref got))) if got == &key)
    );
    let history = backend
        .query(Query::History {
            session: key,
            since: None,
        })
        .unwrap();
    worker.run_once();
    let RequestPoll::Ready(Ok(QueryResult::History(batch))) = history.try_poll().unwrap() else {
        panic!("exact persisted history");
    };
    assert_eq!(batch.entries.len(), 8);
    assert_eq!(batch.leaf_id.as_deref(), Some("tail"));
    assert_eq!(
        batch.entries[6].meta.raw.value()["payload"],
        serde_json::json!([1,{"unknown":true}])
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(trace.lock().unwrap().start_calls, 0);
    assert!(trace.lock().unwrap().commands.is_empty());
}

#[test]
fn failed_saved_admission_keeps_native_cache_and_resources_unchanged() {
    use octarium_agent_protocol::{NativeSessionRef, SavedSession};
    let mut h = harness();
    let key = h.session_key("refused-admission");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let runtime = std::mem::replace(
        &mut h.worker.state.services.runtime,
        RuntimeService::with_runtime(
            h.backend.identity(),
            FakeRuntime::default(),
            WorkerSpawner::queued(h.jobs.clone()),
            h._dir.path().join("unused"),
        ),
    );
    h.worker.state.services.runtime =
        runtime.with_agent_catalog(Arc::new(ConfirmedSourceCatalog {
            pi: octarium_pi::agent::catalog::PiCatalog::with_model_reader(Arc::new(|_| {
                Ok(local_catalog("a"))
            })),
            confirmed: None,
            refuse_admission: true,
        }));
    let summary = octarium_domain::SessionSummary {
        id: key.session.clone(),
        session_file: Some(path.clone()),
        workspace_root: h.project_root.clone(),
        name: None,
        name_display: None,
        first_message: None,
        last_activity: 0,
        runtime_state: Default::default(),
        unread_activity: false,
    };
    h.worker.state.sessions.opening.discovered.insert(
        key.session.clone(),
        SavedSession {
            summary,
            native: NativeSessionRef::file(&path),
            binding: None,
        },
    );
    let before = h.worker.state.sessions.opening.native.clone();
    let discovered = h.worker.state.sessions.opening.discovered.clone();
    let result = h.worker.open_session_at(
        key.clone(),
        SessionOpenSource::SavedFile(path.clone()),
        h.project_root.clone(),
    );
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::WriteFailed),
        "{result:?}"
    );
    assert_eq!(h.worker.state.sessions.opening.native, before);
    assert_eq!(h.worker.state.sessions.opening.discovered, discovered);
    assert!(h.worker.state.sessions.is_empty());
    assert!(h.worker.state.services.catalog.sessions.is_empty());
    assert!(h.worker.state.sessions.opening.sessions.is_empty());
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn discovered_source_requires_exact_staged_candidate_before_retention() {
    let mut h = harness();
    let key = h.session_key("exact-candidate");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let discover = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(QueryResult::Sessions(records))) = discover.try_poll().unwrap()
    else {
        panic!("discovery")
    };
    let expected = records
        .iter()
        .find(|record| record.key == key)
        .unwrap()
        .summary
        .clone();
    let before = h.worker.state.sessions.opening.native.clone();
    for scenario in ["changed", "missing", "wrong-agent"] {
        let mut summary = expected.clone();
        if scenario == "changed" {
            summary.name = Some("changed provenance".into());
        }
        let saved = if scenario == "missing" {
            h.worker
                .state
                .sessions
                .opening
                .discovered
                .remove(&key.session)
        } else {
            None
        };
        let initial = octarium_api::commands::SessionInitialState {
            agent: (scenario == "wrong-agent").then(|| "not-registered".into()),
            ..Default::default()
        };
        let result = h.worker.open_session_initialized(
            key.clone(),
            SessionOpenSource::Discovered(summary),
            h.project_root.clone(),
            initial,
        );
        assert!(result.is_err(), "{scenario}: {result:?}");
        if let Some(saved) = saved {
            h.worker
                .state
                .sessions
                .opening
                .discovered
                .insert(key.session.clone(), saved);
        }
        assert_eq!(h.worker.state.sessions.opening.native, before);
        assert!(h.worker.state.sessions.is_empty());
        assert!(h.worker.state.sessions.opening.sessions.is_empty());
        assert!(h.jobs.lock().unwrap().is_empty());
    }
    assert_eq!(fs::read(path).unwrap(), bytes);
}
