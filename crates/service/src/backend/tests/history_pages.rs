use std::{collections::VecDeque, num::NonZeroUsize, sync::mpsc};

use morino_agent_protocol::{
    AgentCatalog, AgentCatalogError, AgentEnvelope, AgentEvent, AgentKey, AgentObservation,
    AgentRegistry, AgentResponse, CapturedHistory, HistoryAnchor, HistoryOpenLimits,
    HistoryPageError, HistoryPageSource, ModelCatalog, NativeSessionIdentity, NativeSessionRef,
    ResponsePayload, SavedOpening, SavedSession, SessionIntent, SessionOperation,
    SessionRecoverySupport,
};
use morino_agents::test_support::{Fake, Trace};
use morino_api::{
    self as api, Capabilities, LocalLifetimePolicy, MessageKey, identity::SessionKey,
    snapshots::ViewportSource,
};
use morino_domain::{
    TimelineItem,
    session::{
        conversation::HistoryApplyMode,
        event::SessionEvent,
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageRole, NormalizedMessage},
        projection::PreviewUsage,
    },
    workspace::ProjectId,
};
use morino_logging::LoggingOptions;
use morino_pi::agent::catalog::PiCatalog;
use morino_store::workspaces::SessionReadSource;
use serde_json::Value;

use super::*;

/// Delegates catalog/profile answers to the real Pi directory while keeping
/// runtime startup on the deterministic `FakeRuntime` supplied by the harness.
struct NoPrepareDirectory(morino_agents::AgentDirectory);

impl morino_sessions::agents::SessionAgentDirectory for NoPrepareDirectory {
    fn profile(&self, id: &SessionId) -> Option<Arc<dyn morino_agent_protocol::AgentProfile>> {
        self.0.profile(id)
    }
    fn session_root(
        &self,
        id: &SessionId,
        workspace: &std::path::Path,
    ) -> Result<std::path::PathBuf, morino_agent_protocol::AgentCatalogError> {
        self.0.session_root(id, workspace)
    }
    fn bound_catalog(
        &self,
        id: &SessionId,
    ) -> Result<Arc<dyn AgentCatalog>, morino_agent_protocol::AgentCatalogError> {
        self.0.bound_catalog(id)
    }
    fn history_catalog(
        &self,
        id: &SessionId,
    ) -> Result<
        (Arc<dyn AgentCatalog>, NativeSessionIdentity),
        morino_agent_protocol::AgentCatalogError,
    > {
        self.0.history_catalog(id)
    }
    fn candidate_key(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<AgentKey, api::BackendError> {
        self.0.candidate_key(id, requested)
    }
    fn candidate_catalog(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<Arc<dyn AgentCatalog>, api::BackendError> {
        self.0.candidate_catalog(id, requested)
    }
    fn preselected_registration(
        &self,
        agent: &str,
    ) -> Result<morino_agent_protocol::AgentRegistration, api::BackendError> {
        self.0.preselected_registration(agent)
    }
    fn bind_selected(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<AgentKey, api::BackendError> {
        self.0.bind_selected(id, requested)
    }
    fn bind_new_with_project_agent(
        &self,
        id: &SessionId,
        agent: &str,
    ) -> Result<AgentKey, api::BackendError> {
        self.0.bind_new_with_project_agent(id, agent)
    }
    fn key(&self, id: &SessionId) -> Result<AgentKey, api::BackendError> {
        self.0.key(id)
    }
    fn descriptors(&self) -> Vec<api::snapshots::AgentOption> {
        self.0.descriptors()
    }
    fn default_key(&self) -> AgentKey {
        self.0.default_key()
    }
    fn project_catalog(
        &self,
        registry: &morino_store::workspaces::WorkspaceRegistryAdapter,
        project: &ProjectId,
    ) -> Result<ModelCatalog, String> {
        self.0.project_catalog(registry, project)
    }
    fn project_settings(
        &self,
        registry: &morino_store::workspaces::WorkspaceRegistryAdapter,
        project: &ProjectId,
        agent: Option<&str>,
    ) -> Result<api::snapshots::ProjectAgentSettings, String> {
        self.0.project_settings(registry, project, agent)
    }
    fn choose_project(
        &self,
        registry: &morino_store::workspaces::WorkspaceRegistryAdapter,
        project: &ProjectId,
        key: &str,
    ) -> Result<(), api::BackendError> {
        self.0.choose_project(registry, project, key)
    }
}
use crate::{persistence::SplitStorePaths, workspaces::registry::ProjectIdExt};

struct Catalog(Fake);
impl AgentCatalog for Catalog {
    fn validate_history_identity(
        &self,
        _: &NativeSessionIdentity,
    ) -> Result<(), AgentCatalogError> {
        Ok(())
    }
    fn read_captured(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
        _: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        self.0.storage_root(workspace)
    }
    fn saved_sessions(
        &self,
        workspace: &Path,
        storage: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        self.0.saved_sessions(workspace, storage)
    }
    fn model_catalog(&self, workspace: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        self.0.model_catalog(workspace)
    }
    fn open_saved(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        self.0.open_saved(workspace, expected, native)
    }
    fn confirmed_identity(&self, local: &SessionId) -> Option<NativeSessionIdentity> {
        Some(NativeSessionIdentity::new(
            local.clone(),
            NativeSessionRef::opaque("generic", &local.0),
        ))
    }
    fn open_history_pages(
        &self,
        workspace: &Path,
        identity: &NativeSessionIdentity,
        limits: HistoryOpenLimits,
    ) -> Result<Box<dyn HistoryPageSource>, HistoryPageError> {
        self.0.open_history_pages(workspace, identity, limits)
    }
}
fn opened() -> Harness {
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(Catalog(Fake {
        key: "generic",
        saved: vec![SessionId::new("saved")],
        trace,
    }));
    let mut h = harness_with_catalog_policy(None, None, None, Some(catalog));
    let open = h
        .backend
        .command(Command::OpenSession {
            session: h.session_key("saved"),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    h
}

/// Replaces the harness composition with the real Pi file backend bound to
/// `path`, keeping the deterministic queued jobs and trace.
pub(super) fn bind_pi_file_backend(h: &mut Harness, key: &SessionKey, path: &Path) {
    use morino_agents::AgentDirectory;
    use morino_store::persistence::SessionBinding;

    let registry = h.worker.state.services.registry.clone();
    let mut agents = AgentRegistry::new();
    let mut pi = morino_pi::test_support::registration();
    pi.catalog = Some(Arc::new(PiCatalog::with_model_reader(Arc::new(|_| {
        Ok(local_catalog("a"))
    }))));
    agents.register(pi).unwrap();
    let directory = AgentDirectory::new(agents, AgentKey::new("pi"))
        .unwrap()
        .scoped(registry.clone(), h.workspace.clone());
    directory.bind(&key.session).unwrap();
    registry
        .confirm_session_binding(SessionBinding::new(
            key.session.clone(),
            h.workspace.workspace.clone(),
            AgentKey::new("pi"),
            NativeSessionIdentity::new(key.session.clone(), NativeSessionRef::file(path)),
        ))
        .unwrap();
    let catalog = directory.composite_catalog();
    let runtime = RuntimeService::with_catalog_runtime(
        super::super::allocate_service_id(h.workspace.backend.clone()),
        FakeRuntime {
            trace: h.trace.clone(),
            ..Default::default()
        },
        WorkerSpawner::queued(h.jobs.clone()),
        h._dir.path().join("sessions"),
        catalog,
    )
    .with_agent_directory(Some(Arc::new(NoPrepareDirectory(directory))))
    .with_opening_executor(WorkerSpawner::queued(h.jobs.clone()));
    let files = FileServiceAdapter::new(
        WorkspaceService::for_workspace(&h.project_root, h.workspace.workspace.clone()).unwrap(),
        h.workspace.clone(),
    );
    let config = LocalBackendConfig {
        backend_id: h.workspace.backend.clone(),
        workspace: h.workspace.clone(),
        capabilities: h.backend.capabilities(),
        offline_reader: Arc::new(|_| Ok(read_test_offline_settings())),
    };
    let (backend, inner) = LocalBackend::new(config, runtime, files, registry);
    h.backend = backend;
    h.worker = FixtureWorker {
        inner,
        jobs: h.jobs.clone(),
    };
}

fn run_jobs(h: &mut Harness) {
    for job in std::mem::take(&mut *h.jobs.lock().unwrap()) {
        job();
    }
    h.worker.inner.pump();
}
fn with_held_history_registry(h: &mut Harness, run: impl FnOnce(&mut Harness)) {
    let registry = h.worker.state.services.registry.clone();
    std::thread::scope(|scope| {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let holder = scope.spawn(move || {
            registry.hold_state_for_test(ready_tx, release_rx, Duration::from_secs(2))
        });
        ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        run(h);
        assert!(!holder.is_finished(), "page waited for the registry writer");
        release_tx
            .send(())
            .expect("registry writer must still hold the lock");
    });
}

#[test]
fn removing_resource_revokes_viewport_stamp_without_republishing() {
    let mut h = harness();
    let key = h.session_key("viewport-custody-removal");
    let (path, _) = h.saved_fixture(&key.session.0);
    bind_pi_file_backend(&mut h, &key, &path);
    let registry = h.worker.state.services.registry.clone();
    let epoch = registry.try_active_member_epoch(&key).unwrap().unwrap();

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
    let detail = h.backend.session_detail(&key, epoch, None).unwrap();
    let source = ViewportSource {
        service: h.backend.identity(),
        publication: detail.publication,
    };
    assert!(
        h.backend
            .with_viewport_source(&key, epoch, &source, &mut || {})
            .unwrap()
    );

    // Keep both the old publication and the removed resource alive.
    let _removed = h.worker.state.sessions.remove(&key.session).unwrap();
    assert_eq!(registry.try_active_member_epoch(&key).unwrap(), Some(epoch));
    assert_eq!(
        h.backend
            .session_detail(&key, epoch, None)
            .unwrap()
            .publication,
        source.publication
    );
    assert!(
        !h.backend
            .with_viewport_source(&key, epoch, &source, &mut || {
                panic!("removed resource must not authorize the old stamp");
            })
            .unwrap()
    );
}

#[test]
fn history_pages_ignore_registry_contention_but_reject_changed_ownership() {
    let mut h = harness();
    let id = "pi-history-registry-busy-canary";
    let key = h.session_key(id);
    let (path, _) = h.saved_fixture(id);
    let header = serde_json::json!({"type":"session", "version":3, "id":id, "cwd":h.project_root});
    let records = (0..520usize).map(|index| {
        serde_json::json!({
            "type": "message", "id": format!("entry-{index}"),
            "parentId": index.checked_sub(1).map(|parent| format!("entry-{parent}")),
            "message": {"role": "user", "content": "test"}
        })
    });
    let bytes = std::iter::once(header)
        .chain(records)
        .map(|record| format!("{record}\n"))
        .collect::<String>();
    fs::write(&path, bytes).unwrap();
    bind_pi_file_backend(&mut h, &key, &path);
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

    let guard = morino_logging::start(
        LoggingOptions::new()
            .with_directory(h._dir.path().join("logs"))
            .unwrap()
            .with_stderr(false)
            .with_filter("warn,morino=info")
            .unwrap(),
    )
    .unwrap();
    let logger = guard.logger();
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());

    let query = |h: &Harness, before: Option<String>| {
        h.backend
            .query(Query::SessionHistoryPage {
                session: key.clone(),
                before,
                anchor: None,
                strict_anchor: false,
            })
            .unwrap()
    };
    let held_query = |h: &mut Harness, before| {
        let request = query(h, before);
        let mut page = None;
        with_held_history_registry(h, |h| {
            h.worker.inner.run_once();
            assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
            run_jobs(h);
            let result = request.try_poll().unwrap();
            let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(result))) = result else {
                panic!("page did not complete while the registry was held: {result:?}");
            };
            page = Some(result);
        });
        page.unwrap()
    };
    let tail = held_query(&mut h, None);
    let cursor = tail.next_older.clone().expect("tail leaves older history");
    let older = held_query(&mut h, Some(cursor.clone()));
    assert_eq!(older.view, tail.view);
    assert_eq!(
        older.entries.first().unwrap().meta.id.as_deref(),
        Some("entry-0")
    );
    assert!(older.next_older.is_none());

    // Leave a successful background read queued for publication. It was
    // authorized when read, but may no longer be authorized when delivered.
    let unpublished = query(&h, Some(cursor.clone()));
    h.worker.inner.run_once();
    // The previous pump can also have queued reader cleanup. Execute the
    // opening lane without pumping the coordinator that publishes its results.
    for job in std::mem::take(&mut *h.jobs.lock().unwrap()) {
        job();
    }
    assert!(matches!(
        unpublished.try_poll().unwrap(),
        RequestPoll::Pending
    ));

    // Rebind the exact same native identity under a new membership epoch. The
    // old cursor and viewport publication no longer name authorized facts.
    let registry = h.worker.state.services.registry.clone();
    let binding = registry.session_binding(&key.session).unwrap();
    let old_epoch = registry.try_active_member_epoch(&key).unwrap().unwrap();
    let detail = h.backend.session_detail(&key, old_epoch, None).unwrap();
    let source = ViewportSource {
        service: h.backend.identity(),
        publication: detail.publication,
    };
    let mut called = false;
    assert!(
        h.backend
            .with_viewport_source(&key, old_epoch, &source, &mut || {
                called = true;
            })
            .unwrap()
    );
    assert!(called);
    let (mut definition, _) = registry.registered(&key.workspace.workspace).unwrap();
    definition.session_ids.retain(|id| id != &key.session);
    registry.update_workspace(definition).unwrap();
    registry
        .admit_native_sessions(
            &binding.workspace_id,
            vec![(binding.session_id, binding.agent, binding.native)],
        )
        .unwrap();
    let new_epoch = registry.try_active_member_epoch(&key).unwrap().unwrap();
    assert_ne!(new_epoch, old_epoch);
    assert!(
        !h.backend
            .with_viewport_source(&key, new_epoch, &source, &mut || {
                panic!("rebound membership cannot verify the old publication");
            })
            .unwrap()
    );
    h.worker.inner.receive_opening(&mut vec![]);
    assert!(matches!(
        unpublished.try_poll().unwrap(),
        RequestPoll::Ready(Err(error)) if error.code == ErrorCode::HistoryResetRequired
    ));
    let stale = query(&h, Some(cursor.clone()));
    h.worker.inner.run_once();
    run_jobs(&mut h);
    assert!(matches!(
        stale.try_poll().unwrap(),
        RequestPoll::Ready(Err(error)) if error.code == ErrorCode::HistoryResetRequired
    ));
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_secs(2)).is_completed());
    let records = fs::read_dir(logger.directory().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .flat_map(|path| {
            let text = fs::read_to_string(path).unwrap();
            assert!(!text.contains(id) && !text.contains(&cursor));
            text.lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        })
        .filter(|record| {
            record["event"] == "history.page.read"
                && matches!(
                    record["fields"]["cause"].as_str(),
                    Some("registry_busy" | "scope_changed")
                )
        })
        .collect::<Vec<_>>();
    assert_eq!(records.len(), 2);
    for (request, stage) in [(&unpublished, "publish"), (&stale, "read")] {
        let fields = records
            .iter()
            .map(|record| &record["fields"])
            .find(|fields| fields["backend_sequence"] == request.id().sequence)
            .expect("scope rejection must correlate with the original query");
        assert_eq!(fields["stage"], stage);
        assert_eq!(fields["cause"], "scope_changed");
    }
}

#[test]
fn saved_page_completes_for_another_session_while_preview_fifo_is_blocked() {
    let mut h = opened();
    let preview = open_and_attach(&mut h, "page-pressure-preview");
    let saved = h.session_key("saved");
    let generation = h.worker.attached_generation(&preview).unwrap();
    let mut trace = h.trace.lock().unwrap();
    for i in 0..129 {
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(format!("owned preview {i}"))],
            Value::Null,
        );
        message.producer_message_id = Some(format!("page-pressure-{i}"));
        trace.neutral_events.push(AgentEnvelope {
            session_id: preview.session.clone(),
            generation,
            observation: AgentObservation::synthetic(),
            kind: AgentEvent::Session(SessionEvent::MessageStart { message }),
        });
    }
    drop(trace);
    h.drain_runtime();
    assert_eq!(h.worker.pending_preview_count(&preview.session), 1);
    let usage = h.worker.state.sessions.sessions[&preview.session]
        .conversation()
        .preview_usage();
    assert_eq!(usage.previews, 128);

    let reply = h
        .backend
        .query(Query::SessionHistoryPage {
            session: saved.clone(),
            before: None,
            anchor: None,
            strict_anchor: false,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(reply.try_poll().unwrap(), RequestPoll::Pending));
    run_jobs(&mut h);
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) = reply.try_poll().unwrap()
    else {
        panic!("the saved history query depended on an unrelated FIFO head");
    };
    assert_eq!(page.session, saved);
    assert_eq!(h.worker.pending_preview_count(&preview.session), 1);
    assert_eq!(
        h.worker.state.sessions.sessions[&preview.session]
            .conversation()
            .preview_usage(),
        usage
    );
}

#[test]
fn native_page_is_async_and_does_not_attach_runtime() {
    let mut h = opened();
    let key = h.session_key("saved");
    let read = h
        .backend
        .query(Query::SessionHistoryPage {
            session: key.clone(),
            before: None,
            anchor: None,
            strict_anchor: false,
        })
        .unwrap();
    h.worker.inner.run_once();
    let pending = read.try_poll().unwrap();
    assert!(matches!(pending, RequestPoll::Pending), "{pending:?}");
    run_jobs(&mut h);
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) = read.try_poll().unwrap()
    else {
        panic!("page did not complete");
    };
    assert_eq!(page.session, key);
    assert!(page.entries.is_empty() && page.next_older.is_none());
    let weak = Arc::downgrade(&page);
    let id = read.id().clone();
    drop(page);
    drop(read);
    let outcome = h
        .backend
        .query(Query::RequestOutcome {
            request: id.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        outcome.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
            api::requests::RetainedOutcome::TransientCompleted,
        )))
    ));
    assert_eq!(
        h.backend.cancel(&id).unwrap(),
        api::Cancellation::AlreadyCompleted
    );
    assert!(weak.upgrade().is_none(), "service still owns the page body");
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}
#[test]
fn completed_but_unclaimed_pages_still_hold_admission_capacity() {
    let mut h = opened();
    for _ in 0..4 {
        let request = h
            .backend
            .query(Query::SessionHistoryPage {
                session: h.session_key("saved"),
                before: None,
                anchor: None,
                strict_anchor: false,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
        // Complete IO but deliberately do not pump/adopt the result channel.
        for job in std::mem::take(&mut *h.jobs.lock().unwrap()) {
            job();
        }
    }
    let fifth = h
        .backend
        .query(Query::SessionHistoryPage {
            session: h.session_key("saved"),
            before: None,
            anchor: None,
            strict_anchor: false,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(fifth.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::QueueFull)
    );
    run_jobs(&mut h);
    let next = h
        .backend
        .query(Query::SessionHistoryPage {
            session: h.session_key("saved"),
            before: None,
            anchor: None,
            strict_anchor: false,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(next.try_poll().unwrap(), RequestPoll::Pending));
    run_jobs(&mut h);
    assert!(matches!(
        next.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(_)))
    ));
}
#[test]
fn pi_saved_pages_preserve_all_records_without_attaching_or_modifying_source() {
    let mut h = harness();
    let key = h.session_key("pi-paged");
    let (path, _) = h.saved_fixture(&key.session.0);
    let records: Vec<_> = (0usize..1068)
        .map(|index| {
            serde_json::json!({
                "type": "message", "id": format!("entry-{index}"),
                "parentId": index.checked_sub(1usize).map(|previous| format!("entry-{previous}")),
                "message": {"role": "user", "content": if index == 500 { "雪".repeat(735_000) } else { format!("saved 雪 {index}") }}
            })
        })
        .collect();
    let header = serde_json::json!({"type":"session", "version":3, "id":key.session.0, "cwd":h.project_root});
    let bytes = std::iter::once(&header)
        .chain(records.iter())
        .map(|value| format!("{value}\n"))
        .collect::<String>()
        .into_bytes();
    fs::write(&path, &bytes).unwrap();
    bind_pi_file_backend(&mut h, &key, &path);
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
    let mut before = None;
    let mut all = Vec::new();
    let mut view = None;
    let mut pages = 0;
    let mut page_lengths = Vec::new();
    loop {
        let read = h
            .backend
            .query(Query::SessionHistoryPage {
                session: key.clone(),
                before,
                anchor: None,
                strict_anchor: false,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(read.try_poll().unwrap(), RequestPoll::Pending));
        for job in std::mem::take(&mut *h.jobs.lock().unwrap()) {
            job();
        }
        h.worker.inner.pump();
        let actual = read.try_poll().unwrap();
        let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) = actual else {
            panic!("page failed: {actual:?}");
        };
        assert_eq!(page.session, key);
        assert_eq!(page.service, h.backend.identity());
        assert!(page.incarnation > 0);
        assert!(page.entries.len() <= 512);
        if let Some(expected) = &view {
            assert_eq!(&page.view, expected);
        } else {
            view = Some(page.view.clone());
        }
        all.splice(
            0..0,
            page.entries.iter().map(|entry| entry.meta.raw.clone()),
        );
        page_lengths.push(page.entries.len());
        pages += 1;
        before = page.next_older.clone();
        if before.is_none() {
            break;
        }
    }
    assert_eq!(pages, 4);
    assert_eq!(page_lengths.iter().sum::<usize>(), records.len());
    assert!(page_lengths.iter().all(|&len| len > 0 && len <= 512));
    assert_eq!(all, records);
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(
        !h.worker.inner.finish_retirement().unwrap(),
        "reader cleanup must be accounted before retirement finishes"
    );
    assert!(!h.jobs.lock().unwrap().is_empty());
    for job in std::mem::take(&mut *h.jobs.lock().unwrap()) {
        job();
    }
    h.worker.inner.pump();
    assert!(h.worker.inner.finish_retirement().unwrap());
}

/// A page read is an independent same-file read, not producer custody proof.
///
/// A freshly appended Pi assistant record that has no producer correspondence
/// with the live preview must not release or modify that preview: the page read
/// alone cannot prove the preview and the record are the same message.
#[test]
fn fresh_pi_native_page_does_not_release_matching_live_preview() {
    use std::io::Write;

    use morino_pi::{process::RuntimeEventKind, protocol::DecodedRecord};

    let mut h = harness();
    let key = h.session_key("pi-custody");
    let (path, _) = h.saved_fixture(&key.session.0);
    let header = serde_json::json!({
        "type": "session", "version": 3, "id": key.session.0, "cwd": h.project_root
    });
    let root = serde_json::json!({
        "type": "message", "id": "root", "parentId": null,
        "message": {"role": "user", "content": "saved root"}
    });
    let initial = std::iter::once(&header)
        .chain(std::iter::once(&root))
        .map(|value| format!("{value}\n"))
        .collect::<String>()
        .into_bytes();
    fs::write(&path, &initial).unwrap();
    bind_pi_file_backend(&mut h, &key, &path);

    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(
            open.try_poll().unwrap(),
            RequestPoll::Ready(Ok(api::CommandResult::SessionOpened(session))) if session == key
        ),
        "opening the saved fixture"
    );
    let attach = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(attach.try_poll().unwrap(), RequestPoll::Pending));
    h.settle_start(&key.session);
    h.worker.inner.pump();
    let lease = match attach.try_poll().unwrap() {
        RequestPoll::Ready(Ok(api::CommandResult::RuntimeAttached { lease })) => lease,
        observed => panic!("runtime attached receipt: {observed:?}"),
    };
    assert_eq!(lease.session, key);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 0);
    assert_eq!(h.worker.attached_generation(&key), Some(lease.generation));
    let generation = lease.generation;

    let thought = "saved page synthetic thought";
    let answer = "saved page synthetic answer";
    let assistant = serde_json::json!({
        "role": "assistant",
        "content": [
            {"type": "thinking", "thinking": thought},
            {"type": "text", "text": answer}
        ]
    });
    let DecodedRecord::Event(decoded) = morino_pi::protocol::decode_record(serde_json::json!({
        "type": "message_start",
        "message": assistant.clone()
    })) else {
        panic!("message_start must decode as a runtime event");
    };
    h.worker.inner.pump();
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(DecodedRecord::Event(decoded)),
    });
    h.worker.state.services.runtime.request_poll();
    h.run_jobs();
    h.worker.inner.pump();

    let before = public_snapshot(&mut h, &key);
    assert_eq!(before.generation, Some(generation));
    let draft = before
        .conversation
        .streaming
        .as_ref()
        .expect("the live message_start owns the current preview");
    assert!(
        before.conversation.suspended_streams.is_empty(),
        "one live preview has no suspended sibling"
    );
    assert_eq!(draft.blocks.len(), 2);
    assert!(
        draft
            .blocks
            .get(&0)
            .is_some_and(|block| block.matches_content(&ContentBlock::Thinking(thought.into()))),
        "slot 0 holds the exact typed thinking block"
    );
    assert!(
        draft
            .blocks
            .get(&1)
            .is_some_and(|block| block.matches_content(&ContentBlock::Text(answer.into()))),
        "slot 1 holds the exact typed text block"
    );
    let metadata = draft.message.as_ref().expect("preview metadata");
    assert_eq!(metadata.producer_message_id, None);
    assert_eq!(metadata.source_entry_id, None);
    assert!(
        !before
            .conversation
            .history_entries
            .iter()
            .any(|entry| entry.id.as_deref() == Some("saved-answer")),
        "the answer is not retained canonical history before the page read"
    );
    assert!(
        !before.conversation.timeline.iter().any(|item| matches!(
            item,
            TimelineItem::HistoryMessage(message)
                if message.source_entry_id.as_deref() == Some("saved-answer")
        )),
        "the answer is not retained in the timeline before the page read"
    );
    let usage = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .preview_usage();
    assert_eq!(
        usage,
        PreviewUsage {
            previews: 1,
            payload_bytes: thought.len() + answer.len(),
        }
    );

    let before_streaming = before.conversation.streaming.clone();
    let before_suspended = before.conversation.suspended_streams.clone();
    let before_timeline = before.conversation.timeline.clone();
    let before_last = before.conversation.last_entry_id.clone();
    let before_leaf = before.conversation.leaf_id.clone();
    let before_commands = h.trace.lock().unwrap().commands.len();
    let before_get_entries = h.command_count("get_entries");
    let incarnation = before
        .opening
        .as_ref()
        .expect("the saved opening is retained")
        .incarnation;

    let appended = format!(
        "{}\n",
        serde_json::json!({
            "type": "message",
            "id": "saved-answer",
            "parentId": "root",
            "message": assistant
        })
    );
    let mut writer = fs::OpenOptions::new().append(true).open(&path).unwrap();
    writer.write_all(appended.as_bytes()).unwrap();
    drop(writer);
    let expected = [initial.as_slice(), appended.as_bytes()].concat();
    assert_eq!(fs::read(&path).unwrap(), expected);

    let read = h
        .backend
        .query(Query::SessionHistoryPage {
            session: key.clone(),
            before: None,
            anchor: None,
            strict_anchor: false,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(read.try_poll().unwrap(), RequestPoll::Pending));
    run_jobs(&mut h);
    let actual = read.try_poll().unwrap();
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) = actual else {
        panic!("fresh-page read failed: {actual:?}");
    };
    assert_eq!(page.session, key);
    assert_eq!(page.service, h.backend.identity());
    assert_eq!(page.incarnation, incarnation);
    assert_eq!(page.entries.len(), 2);
    assert_eq!(page.entries[0].meta.id.as_deref(), Some("root"));
    assert_eq!(page.entries[1].meta.id.as_deref(), Some("saved-answer"));
    assert_eq!(page.entries[1].meta.parent_id.as_deref(), Some("root"));
    let SessionEntryKind::Message(message) = &page.entries[1].kind else {
        panic!("the appended record is an assistant message");
    };
    assert_eq!(message.role, MessageRole::Assistant);
    assert_eq!(message.source_entry_id.as_deref(), Some("saved-answer"));
    assert_eq!(message.producer_message_id, None);
    assert_eq!(
        message.blocks,
        vec![
            ContentBlock::Thinking(thought.into()),
            ContentBlock::Text(answer.into()),
        ],
        "the page normalizes the record into ordered typed blocks"
    );
    assert_eq!(fs::read(&path).unwrap(), expected);

    let after = public_snapshot(&mut h, &key);
    assert_eq!(after.generation, Some(generation));
    assert_eq!(
        after.opening.as_ref().map(|opening| opening.incarnation),
        Some(incarnation)
    );
    assert_eq!(
        after.conversation.streaming, before_streaming,
        "the page read must not release or alter the current preview"
    );
    assert_eq!(
        after.conversation.suspended_streams, before_suspended,
        "the page read must not suspend a new preview"
    );
    assert_eq!(
        after.conversation.timeline, before_timeline,
        "the page read must not add a retained timeline entry"
    );
    assert_eq!(after.conversation.last_entry_id, before_last);
    assert_eq!(after.conversation.leaf_id, before_leaf);
    let draft = after
        .conversation
        .streaming
        .as_ref()
        .expect("the live preview remains current after the page read");
    assert!(
        draft
            .blocks
            .get(&0)
            .is_some_and(|block| block.matches_content(&ContentBlock::Thinking(thought.into())))
    );
    assert!(
        draft
            .blocks
            .get(&1)
            .is_some_and(|block| block.matches_content(&ContentBlock::Text(answer.into())))
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .preview_usage(),
        usage
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.worker.attached_generation(&key), Some(generation));
    assert_eq!(h.trace.lock().unwrap().commands.len(), before_commands);
    assert_eq!(h.command_count("get_entries"), before_get_entries);
}

#[test]
fn late_page_cannot_cross_incarnation_and_retirement() {
    for retiring in [false, true] {
        let mut h = opened();
        let key = h.session_key("saved");
        let read = h
            .backend
            .query(Query::SessionHistoryPage {
                session: key.clone(),
                before: None,
                anchor: None,
                strict_anchor: false,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(read.try_poll().unwrap(), RequestPoll::Pending));
        if retiring {
            h.worker.inner.begin_retirement();
        } else {
            *h.worker
                .state
                .sessions
                .opening
                .open_epochs
                .get_mut(&key.session)
                .unwrap() += 1;
        }
        run_jobs(&mut h);
        assert!(matches!(
            read.try_poll().unwrap(),
            RequestPoll::Ready(Err(_))
        ));
    }
}

struct RuntimeHistoryCatalog {
    fake: Fake,
    runtime_history: bool,
}

impl AgentCatalog for RuntimeHistoryCatalog {
    fn validate_history_identity(
        &self,
        _: &NativeSessionIdentity,
    ) -> Result<(), AgentCatalogError> {
        Ok(())
    }
    fn requires_runtime_history(&self, _: &SessionId) -> bool {
        self.runtime_history
    }
    fn read_captured(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
        _: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        self.fake.storage_root(workspace)
    }
    fn saved_sessions(
        &self,
        workspace: &Path,
        storage: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        self.fake.saved_sessions(workspace, storage)
    }
    fn model_catalog(&self, workspace: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        self.fake.model_catalog(workspace)
    }
    fn open_saved(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        self.fake.open_saved(workspace, expected, native)
    }
    fn confirmed_identity(&self, local: &SessionId) -> Option<NativeSessionIdentity> {
        Some(NativeSessionIdentity::new(
            local.clone(),
            NativeSessionRef::opaque("acp", &local.0),
        ))
    }
    fn open_history_pages(
        &self,
        _: &Path,
        _: &NativeSessionIdentity,
        _: HistoryOpenLimits,
    ) -> Result<Box<dyn HistoryPageSource>, HistoryPageError> {
        Err(AgentCatalogError::Unsupported.into())
    }
    fn retained_history(
        &self,
        entries: &[EntryMeta],
        leaf: Option<String>,
    ) -> Result<HistoryBatch, AgentCatalogError> {
        let entries = entries
            .iter()
            .map(|meta| {
                let value = meta.raw.value();
                let text = value["text"].as_str().unwrap_or_default().to_owned();
                let mut message = NormalizedMessage::new(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text(text)],
                    Value::Null,
                );
                message.source_entry_id = meta.id.clone();
                SessionEntry {
                    meta: meta.clone(),
                    kind: SessionEntryKind::Message(message),
                }
            })
            .collect();
        Ok(HistoryBatch {
            entries,
            leaf_id: leaf,
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        })
    }
}

fn make_runtime_entry(id: &str, parent: Option<&str>, text: &str) -> SessionEntry {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.to_owned())],
        Value::Null,
    );
    message.source_entry_id = Some(id.to_owned());
    SessionEntry {
        meta: EntryMeta::new(
            Some(id.to_owned()),
            parent.map(str::to_owned),
            None,
            serde_json::json!({"text": text}),
        ),
        kind: SessionEntryKind::Message(message),
    }
}

fn runtime_history_batch(count: usize) -> HistoryBatch {
    let mut entries = Vec::with_capacity(count);
    for index in 0..count {
        let id = format!("e-{index}");
        let parent = index.checked_sub(1).map(|prev| format!("e-{prev}"));
        entries.push(make_runtime_entry(
            &id,
            parent.as_deref(),
            &format!("message-{index}"),
        ));
    }
    HistoryBatch {
        entries,
        leaf_id: count.checked_sub(1).map(|last| format!("e-{last}")),
        usage: None,
        hooks: Vec::new(),
        hook_retention: None,
    }
}

fn open_backend_at_dir(
    root: &Path,
    catalog: Arc<dyn AgentCatalog>,
    generation_name: &str,
) -> Harness {
    let project_root = root.join("project");
    fs::create_dir_all(&project_root).unwrap();
    let session_root = root.join("sessions");
    fs::create_dir_all(&session_root).unwrap();
    let backend_id = BackendId::parse("local-test").unwrap();
    let paths = SplitStorePaths::new(root);
    let registry =
        WorkspaceRegistryAdapter::open_or_init(paths, generation_name, backend_id.clone()).unwrap();
    let workspace_id = WorkspaceId::parse("ws-main").unwrap();
    if registry.snapshot().workspaces.is_empty() {
        let api::commands::CommandResult::ProjectRegistered(project) = registry
            .register_project(project_root.clone(), "Project".into(), None)
            .unwrap()
        else {
            panic!("expected project");
        };
        registry
            .register_workspace(WorkspaceDefinition {
                id: workspace_id.clone(),
                project_id: project.id,
                checkout: None,
                name: "Main".into(),
                session_ids: vec![],
            })
            .unwrap();
    }
    let workspace = WorkspaceKey {
        backend: backend_id,
        workspace: workspace_id,
    };
    let service = crate::backend::allocate_service_id(workspace.backend.clone());
    let jobs: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let trace = Arc::new(Mutex::new(RuntimeTrace::default()));
    let runtime = RuntimeService::with_runtime(
        service,
        FakeRuntime {
            trace: trace.clone(),
            ..Default::default()
        },
        WorkerSpawner::queued(Arc::clone(&jobs)),
        session_root,
    )
    .with_agent_catalog(catalog);
    let project_id = <ProjectId as ProjectIdExt>::from_canonical_root(&project_root).unwrap();
    let files = FileServiceAdapter::new(
        WorkspaceService::for_workspace(project_id.as_path(), workspace.workspace.clone()).unwrap(),
        workspace.clone(),
    );
    let config = LocalBackendConfig {
        backend_id: workspace.backend.clone(),
        workspace: workspace.clone(),
        offline_reader: Arc::new(|_| Ok(read_test_offline_settings())),
        capabilities: Capabilities {
            sessions: true,
            settings: true,
            extensions: true,
            files: true,
            file_save: true,
            workspace_registry: true,
            request_capacity: NonZeroUsize::new(REQUEST_CAPACITY).unwrap(),
            subscription_capacity: NonZeroUsize::new(256).unwrap(),
            lifetime: LocalLifetimePolicy::desktop(),
        },
    };
    let (backend, worker) = LocalBackend::new(config, runtime, files, registry);
    Harness {
        _dir: tempdir().unwrap(),
        backend,
        worker: FixtureWorker {
            inner: worker,
            jobs: jobs.clone(),
        },
        workspace,
        project_root,
        jobs,
        trace,
    }
}

#[test]
fn runtime_history_catalog_falls_back_to_daemon_retained_pages_and_bookmarks() {
    for runtime_history in [true, false] {
        let trace = Arc::new(Trace::default());
        let catalog = Arc::new(RuntimeHistoryCatalog {
            fake: Fake {
                key: "acp",
                saved: vec![SessionId::new("saved")],
                trace,
            },
            runtime_history,
        });
        let mut h = harness_with_catalog_policy(None, None, None, Some(catalog));
        let key = h.session_key("saved");
        if runtime_history {
            h.worker
                .state
                .services
                .registry
                .admit_native_sessions(
                    &h.workspace.workspace,
                    vec![(
                        key.session.clone(),
                        AgentKey::new("acp"),
                        NativeSessionIdentity::new(
                            key.session.clone(),
                            NativeSessionRef::opaque("acp", &key.session.0),
                        ),
                    )],
                )
                .unwrap();
        }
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
        h.worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .conversation_mut()
            .apply_history_batch(
                HistoryBatch {
                    entries: vec![
                        make_runtime_entry("e1", None, "first"),
                        make_runtime_entry("e2", Some("e1"), "second"),
                        make_runtime_entry("e3", Some("e2"), "third"),
                    ],
                    leaf_id: Some("e3".into()),
                    usage: None,
                    hooks: Vec::new(),
                    hook_retention: None,
                },
                HistoryApplyMode::Full,
            );

        let page_req = h
            .backend
            .query(Query::SessionHistoryPage {
                session: key.clone(),
                before: None,
                anchor: None,
                strict_anchor: false,
            })
            .unwrap();
        h.worker.inner.run_once();
        run_jobs(&mut h);
        let page_res = page_req.try_poll().unwrap();
        if runtime_history {
            let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) = page_res else {
                panic!("expected retained page for runtime_history catalog, got {page_res:?}");
            };
            let ids: Vec<_> = page
                .entries
                .iter()
                .filter_map(|e| e.meta.id.as_deref())
                .collect();
            assert_eq!(ids, vec!["e1", "e2", "e3"]);
            assert!(page.next_older.is_none());

            let source_epoch = h
                .worker
                .state
                .services
                .registry
                .try_active_member_epoch(&key)
                .unwrap()
                .unwrap();
            let native_session = h.worker.state.sessions.sessions[&key.session]
                .native_session_id()
                .expect("native saved identity")
                .clone();
            h.worker.state.services.reading.registry.sessions.insert(
                key.session.clone(),
                SessionReadSource {
                    session: key.clone(),
                    source_epoch,
                    native_session: native_session.clone(),
                    read_through: None,
                },
            );
            let bookmark_req = h
                .backend
                .query(Query::SessionHistoryAround {
                    target: MessageKey {
                        session: key.clone(),
                        source_epoch,
                        native_session,
                        entry_id: "e1".into(),
                    },
                })
                .unwrap();
            h.worker.inner.run_once();
            run_jobs(&mut h);
            let bookmark_res = bookmark_req.try_poll().unwrap();
            let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(bookmark))) = bookmark_res
            else {
                panic!("expected retained bookmark page, got {bookmark_res:?}");
            };
            assert!(
                bookmark
                    .entries
                    .iter()
                    .any(|e| e.meta.id.as_deref() == Some("e1"))
            );
        } else {
            assert!(matches!(
                page_res,
                RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Unsupported
            ));
        }
    }
}

#[test]
fn runtime_history_persists_cache_and_hydrates_on_cold_reopen_before_runtime_attach() {
    let shared_dir = tempdir().unwrap();
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(RuntimeHistoryCatalog {
        fake: Fake {
            key: "acp",
            saved: vec![SessionId::new("saved")],
            trace,
        },
        runtime_history: true,
    });
    let locator = NativeSessionRef::opaque("acp", "saved");
    let key = {
        let mut h = open_backend_at_dir(shared_dir.path(), catalog.clone(), "gen-one");
        let key = h.session_key("saved");
        h.worker
            .state
            .services
            .registry
            .admit_native_sessions(
                &h.workspace.workspace,
                vec![(
                    key.session.clone(),
                    AgentKey::new("acp"),
                    NativeSessionIdentity::new(key.session.clone(), locator.clone()),
                )],
            )
            .unwrap();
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
        let attach = h
            .backend
            .command(Command::EnsureSessionRuntime {
                session: key.clone(),
            })
            .unwrap();
        h.worker.run_once();
        h.settle_start(&key.session);
        assert!(matches!(
            attach.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        let generation = h.worker.attached_generation(&key).unwrap();
        let req = h
            .worker
            .send_history_read(
                &key.session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap()
            .unwrap();
        h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
            session_id: key.session.clone(),
            generation,
            observation: AgentObservation::synthetic(),
            kind: AgentEvent::Response(Box::new(AgentResponse {
                id: Some(req),
                command: Some(SessionOperation::ReadHistory),
                success: true,
                error: None,
                payload: ResponsePayload::History(Some(runtime_history_batch(600))),
                selection_metadata: None,
                output: None,
            })),
        });
        h.worker.state.services.runtime.request_poll();
        run_jobs(&mut h);
        h.worker
            .state
            .services
            .runtime
            .drain(Duration::from_secs(5));
        h.worker.inner.pump();
        assert_eq!(
            h.worker.state.sessions.sessions[&key.session]
                .conversation()
                .history_entries
                .len(),
            600
        );
        h.worker.state.history.durable_writer.flush();
        assert!(
            h.worker
                .state
                .history
                .durable_history
                .exists(&key.session, &locator)
        );
        key
    };

    // Cold daemon reopen on the same store directory, before attaching runtime.
    let mut h2 = open_backend_at_dir(shared_dir.path(), catalog, "gen-one");
    let open = h2
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h2.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    run_jobs(&mut h2);
    assert!(
        h2.worker
            .state
            .services
            .runtime
            .generation(&key.session)
            .is_none()
    );
    assert_eq!(
        h2.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        600
    );

    let tail_req = h2
        .backend
        .query(Query::SessionHistoryPage {
            session: key.clone(),
            before: None,
            anchor: None,
            strict_anchor: false,
        })
        .unwrap();
    h2.worker.inner.run_once();
    run_jobs(&mut h2);
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(tail))) =
        tail_req.try_poll().unwrap()
    else {
        panic!("expected cached tail page before runtime attach");
    };
    assert!(!tail.entries.is_empty());
    let older_cursor = tail
        .next_older
        .clone()
        .expect("600 entries must produce an older page");
    let older_req = h2
        .backend
        .query(Query::SessionHistoryPage {
            session: key.clone(),
            before: Some(older_cursor),
            anchor: None,
            strict_anchor: false,
        })
        .unwrap();
    h2.worker.inner.run_once();
    run_jobs(&mut h2);
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(older))) =
        older_req.try_poll().unwrap()
    else {
        panic!("expected cached older page before runtime attach");
    };
    assert!(!older.entries.is_empty());

    // Authoritative runtime attach reconciles and updates the persisted cache.
    let attach = h2
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h2.worker.run_once();
    h2.settle_start(&key.session);
    assert!(matches!(
        attach.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let generation = h2.worker.attached_generation(&key).unwrap();
    let req = h2
        .worker
        .send_history_read(
            &key.session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap()
        .unwrap();
    h2.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: key.session.clone(),
        generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Response(Box::new(AgentResponse {
            id: Some(req),
            command: Some(SessionOperation::ReadHistory),
            success: true,
            error: None,
            payload: ResponsePayload::History(Some(runtime_history_batch(602))),
            selection_metadata: None,
            output: None,
        })),
    });
    h2.worker.state.services.runtime.request_poll();
    run_jobs(&mut h2);
    h2.worker
        .state
        .services
        .runtime
        .drain(Duration::from_secs(5));
    h2.worker.inner.pump();
    assert_eq!(
        h2.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        602
    );
    h2.worker.state.history.durable_writer.flush();
    let meta = h2
        .worker
        .state
        .history
        .durable_history
        .read_meta(&key.session, &locator)
        .unwrap()
        .unwrap();
    assert_eq!(meta.entry_count, 602);
}

#[test]
fn corrupt_runtime_history_cache_is_ignored_without_failing_open() {
    let shared_dir = tempdir().unwrap();
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(RuntimeHistoryCatalog {
        fake: Fake {
            key: "acp",
            saved: vec![SessionId::new("saved")],
            trace,
        },
        runtime_history: true,
    });
    let mut h = open_backend_at_dir(shared_dir.path(), catalog, "gen-one");
    let key = h.session_key("saved");
    let locator = NativeSessionRef::opaque("acp", "saved");
    h.worker
        .state
        .services
        .registry
        .admit_native_sessions(
            &h.workspace.workspace,
            vec![(
                key.session.clone(),
                AgentKey::new("acp"),
                NativeSessionIdentity::new(key.session.clone(), locator.clone()),
            )],
        )
        .unwrap();
    let cache_path = h
        .worker
        .state
        .history
        .durable_history
        .entry_path(&key.session, &locator)
        .unwrap();
    fs::create_dir_all(cache_path.parent().unwrap()).unwrap();
    fs::write(&cache_path, b"not-a-valid-redb-file").unwrap();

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
    run_jobs(&mut h);
    assert!(
        h.worker
            .state
            .sessions
            .opening
            .sessions
            .get(&key.session)
            .is_some_and(|opening| opening.history_error.is_none())
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .is_empty()
    );
    let page_req = h
        .backend
        .query(Query::SessionHistoryPage {
            session: key,
            before: None,
            anchor: None,
            strict_anchor: false,
        })
        .unwrap();
    h.worker.inner.run_once();
    run_jobs(&mut h);
    assert!(matches!(
        page_req.try_poll().unwrap(),
        RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Unsupported
    ));
}

#[test]
fn initial_tail_anchor_on_provisional_live_entry_serves_confirmed_tail() {
    let shared_dir = tempdir().unwrap();
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(RuntimeHistoryCatalog {
        fake: Fake {
            key: "acp",
            saved: vec![SessionId::new("saved")],
            trace,
        },
        runtime_history: true,
    });
    let mut h = open_backend_at_dir(shared_dir.path(), catalog, "gen-one");
    let key = h.session_key("saved");
    let locator = NativeSessionRef::opaque("acp", "saved");
    h.worker
        .state
        .services
        .registry
        .admit_native_sessions(
            &h.workspace.workspace,
            vec![(
                key.session.clone(),
                AgentKey::new("acp"),
                NativeSessionIdentity::new(key.session.clone(), locator),
            )],
        )
        .unwrap();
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
    let conversation = h
        .worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut();
    conversation.apply_history_batch(
        HistoryBatch {
            entries: vec![
                make_runtime_entry("e1", None, "one"),
                make_runtime_entry("e2", Some("e1"), "two"),
            ],
            leaf_id: Some("e2".into()),
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    let live = make_runtime_entry("live-1", Some("e2"), "live");
    conversation.apply_appended_entry(live);

    let page_req = h
        .backend
        .query(Query::SessionHistoryPage {
            session: key.clone(),
            before: None,
            anchor: Some("live-1".into()),
            strict_anchor: true,
        })
        .unwrap();
    h.worker.inner.run_once();
    run_jobs(&mut h);
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) =
        page_req.try_poll().unwrap()
    else {
        panic!("provisional live tail anchor must serve the confirmed tail");
    };
    assert_eq!(
        page.entries
            .iter()
            .filter_map(|entry| entry.meta.id.as_deref())
            .collect::<Vec<_>>(),
        vec!["e1", "e2"]
    );
    assert!(page.next_older.is_none());

    let missing = h
        .backend
        .query(Query::SessionHistoryPage {
            session: key,
            before: None,
            anchor: Some("missing".into()),
            strict_anchor: true,
        })
        .unwrap();
    h.worker.inner.run_once();
    run_jobs(&mut h);
    assert!(matches!(
        missing.try_poll().unwrap(),
        RequestPoll::Ready(Err(error)) if error.code == ErrorCode::NotFound
    ));
}

#[test]
fn runtime_history_with_only_provisional_entries_answers_unsupported_when_attached() {
    let shared_dir = tempdir().unwrap();
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(RuntimeHistoryCatalog {
        fake: Fake {
            key: "acp",
            saved: vec![SessionId::new("saved")],
            trace,
        },
        runtime_history: true,
    });
    let mut h = open_backend_at_dir(shared_dir.path(), catalog, "gen-one");
    let key = h.session_key("saved");
    let locator = NativeSessionRef::opaque("acp", "saved");
    h.worker
        .state
        .services
        .registry
        .admit_native_sessions(
            &h.workspace.workspace,
            vec![(
                key.session.clone(),
                AgentKey::new("acp"),
                NativeSessionIdentity::new(key.session.clone(), locator.clone()),
            )],
        )
        .unwrap();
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
    let attach = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    h.settle_start(&key.session);
    assert!(matches!(
        attach.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(h.worker.attached_generation(&key).is_some());

    // The current live turn emits `EntryAppended` observations that stay pending
    // until a runtime history response confirms them. The retained page source
    // only carries confirmed entries, so there is no page port to bind yet.
    let pending = make_runtime_entry("pending-1", Some("root"), "hello");
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .apply_appended_entry(pending);

    for strict_anchor in [true, false] {
        let page_req = h
            .backend
            .query(Query::SessionHistoryPage {
                session: key.clone(),
                before: None,
                anchor: Some("pending-1".into()),
                strict_anchor,
            })
            .unwrap();
        h.worker.inner.run_once();
        run_jobs(&mut h);
        assert!(matches!(
            page_req.try_poll().unwrap(),
            RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Unsupported
        ));
    }
}

#[test]
fn truncated_cold_cache_forces_head_reconciliation_and_pages_back_to_root() {
    let shared_dir = tempdir().unwrap();
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(RuntimeHistoryCatalog {
        fake: Fake {
            key: "acp",
            saved: vec![SessionId::new("saved")],
            trace: Arc::clone(&trace),
        },
        runtime_history: true,
    });
    let mut h = open_backend_at_dir(shared_dir.path(), catalog, "gen-one");
    let key = h.session_key("saved");
    let locator = NativeSessionRef::opaque("acp", "saved");
    h.worker
        .state
        .services
        .registry
        .admit_native_sessions(
            &h.workspace.workspace,
            vec![(
                key.session.clone(),
                AgentKey::new("acp"),
                NativeSessionIdentity::new(key.session.clone(), locator.clone()),
            )],
        )
        .unwrap();

    // Seed a truncated cache suffix (entries 550..600 where entry 550 still links to e-549).
    let full = runtime_history_batch(600);
    let suffix_meta: Vec<_> = full.entries[550..].iter().map(|e| e.meta.clone()).collect();
    h.worker
        .state
        .history
        .durable_history
        .replace_full(
            &key.session,
            &locator,
            0,
            Some("e-599".into()),
            &suffix_meta,
            true,
        )
        .unwrap();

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
    run_jobs(&mut h);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        50
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .as_deref(),
        Some("e-599")
    );
    assert!(
        h.worker
            .state
            .sessions
            .opening
            .sessions
            .get(&key.session)
            .is_some_and(|opening| opening.needs_full_reconciliation)
    );

    // Attach runtime and trigger refresh_settings_history: must request Head, not After("e599").
    let attach = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    h.settle_start(&key.session);
    assert!(matches!(
        attach.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let generation = h.worker.attached_generation(&key).unwrap();
    let commands_before = h.trace.lock().unwrap().commands.len();
    h.worker.refresh_settings_history(&key.session);
    let req = {
        let trace_guard = h.trace.lock().unwrap();
        let read_cmd = trace_guard.commands[commands_before..]
            .iter()
            .find(|(_, _, payload)| payload["type"] == "get_entries")
            .expect("expected get_entries command");
        assert!(
            read_cmd.2.get("after").is_none() && read_cmd.2.get("since").is_none(),
            "truncated cold cache must reconcile from Head, got: {}",
            read_cmd.2
        );
        read_cmd.1.clone()
    };

    // Runtime replies with all 600 entries.
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: key.session.clone(),
        generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Response(Box::new(AgentResponse {
            id: Some(req),
            command: Some(SessionOperation::ReadHistory),
            success: true,
            error: None,
            payload: ResponsePayload::History(Some(full)),
            selection_metadata: None,
            output: None,
        })),
    });
    h.worker.state.services.runtime.request_poll();
    run_jobs(&mut h);
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_secs(5));
    h.worker.inner.pump();

    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        600
    );
    assert!(
        !h.worker
            .state
            .sessions
            .opening
            .sessions
            .get(&key.session)
            .is_some_and(|opening| opening.needs_full_reconciliation)
    );

    // Paging reaches e0.
    let mut cursor = None;
    let mut oldest = None;
    for _ in 0..8 {
        let page_req = h
            .backend
            .query(Query::SessionHistoryPage {
                session: key.clone(),
                before: cursor,
                anchor: None,
                strict_anchor: false,
            })
            .unwrap();
        h.worker.inner.run_once();
        run_jobs(&mut h);
        let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) =
            page_req.try_poll().unwrap()
        else {
            panic!("expected retained history page");
        };
        if let Some(first) = page.entries.first().and_then(|e| e.meta.id.clone()) {
            oldest = Some(first);
        }
        cursor = page.next_older.clone();
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(oldest.as_deref(), Some("e-0"));
}

#[test]
fn cached_runtime_history_preserved_when_runtime_resumes_without_replay() {
    let shared_dir = tempdir().unwrap();
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(RuntimeHistoryCatalog {
        fake: Fake {
            key: "acp",
            saved: vec![SessionId::new("saved")],
            trace: Arc::clone(&trace),
        },
        runtime_history: true,
    });
    let mut h = open_backend_at_dir(shared_dir.path(), catalog, "gen-one");
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .negotiated_recovery = Some(SessionRecoverySupport {
        exact_native_load: true,
        history_replay: false,
        live_reattach: false,
    });
    let key = h.session_key("saved");
    let locator = NativeSessionRef::opaque("acp", "saved");
    h.worker
        .state
        .services
        .registry
        .admit_native_sessions(
            &h.workspace.workspace,
            vec![(
                key.session.clone(),
                AgentKey::new("acp"),
                NativeSessionIdentity::new(key.session.clone(), locator.clone()),
            )],
        )
        .unwrap();
    let full = runtime_history_batch(20);
    let suffix_meta: Vec<_> = full.entries[10..].iter().map(|e| e.meta.clone()).collect();
    h.worker
        .state
        .history
        .durable_history
        .replace_full(
            &key.session,
            &locator,
            0,
            Some("e-19".into()),
            &suffix_meta,
            true,
        )
        .unwrap();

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
    run_jobs(&mut h);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        10
    );

    let attach = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    h.settle_start(&key.session);
    assert!(matches!(
        attach.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let generation = h.worker.attached_generation(&key).unwrap();
    // Follow the real initial attach path: reply to get_state so projection.rs
    // issues get_entries with matching settings.context and op.history_done == false.
    let state_req = h.issued("get_state");
    h.reply(
        &key,
        generation,
        &state_req,
        true,
        Some(effective_state(&key, "low")),
    );
    let levels_req = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .rev()
        .find(|(_, _, payload)| payload["type"] == "get_available_thinking_levels")
        .map(|(_, id, _)| id.clone());
    if let Some(levels_req) = levels_req {
        h.reply(
            &key,
            generation,
            &levels_req,
            true,
            Some(serde_json::json!({"levels":["off","low","high"]})),
        );
    }
    let req = h.issued("get_entries");
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: key.session.clone(),
        generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Response(Box::new(AgentResponse {
            id: Some(req),
            command: Some(SessionOperation::ReadHistory),
            success: true,
            error: None,
            payload: ResponsePayload::History(Some(HistoryBatch {
                entries: Vec::new(),
                leaf_id: None,
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            })),
            selection_metadata: None,
            output: None,
        })),
    });
    h.worker.state.services.runtime.request_poll();
    run_jobs(&mut h);
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_secs(5));
    h.worker.inner.pump();

    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        10,
        "cached history must be preserved when runtime resumes without replay"
    );
    assert!(
        h.worker
            .state
            .sessions
            .opening
            .sessions
            .get(&key.session)
            .is_some_and(|opening| opening.needs_full_reconciliation),
        "needs_full_reconciliation remains set until an authoritative replay arrives"
    );

    // Subsequent post-turn ReadHistory returning only a new live turn entry must
    // append incrementally rather than wiping the 10 preserved cached entries.
    let commands_before = h.trace.lock().unwrap().commands.len();
    h.worker.refresh_settings_history(&key.session);
    let follow_req = h.trace.lock().unwrap().commands[commands_before..]
        .iter()
        .find(|(_, _, payload)| payload["type"] == "get_entries")
        .expect("expected post-turn get_entries command")
        .1
        .clone();
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: key.session.clone(),
        generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Response(Box::new(AgentResponse {
            id: Some(follow_req),
            command: Some(SessionOperation::ReadHistory),
            success: true,
            error: None,
            payload: ResponsePayload::History(Some(HistoryBatch {
                entries: vec![make_runtime_entry(
                    "e-live-1",
                    Some("e-19"),
                    "new live reply",
                )],
                leaf_id: Some("e-live-1".into()),
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            })),
            selection_metadata: None,
            output: None,
        })),
    });
    h.worker.state.services.runtime.request_poll();
    run_jobs(&mut h);
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_secs(5));
    h.worker.inner.pump();

    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        11,
        "new live turn on a no-replay runtime must append rather than wipe cached history"
    );
    assert!(
        h.worker
            .state
            .sessions
            .opening
            .sessions
            .get(&key.session)
            .is_some_and(|opening| opening.needs_full_reconciliation),
        "no-replay incremental append must keep needs_full_reconciliation set"
    );
}

#[test]
fn durable_history_cold_reopen_hydrates_bounded_tail_and_pages_to_root_from_disk() {
    let shared_dir = tempdir().unwrap();
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(RuntimeHistoryCatalog {
        fake: Fake {
            key: "acp",
            saved: vec![SessionId::new("saved")],
            trace,
        },
        runtime_history: true,
    });
    let mut h = open_backend_at_dir(shared_dir.path(), catalog, "gen-one");
    let key = h.session_key("saved");
    let locator = NativeSessionRef::opaque("acp", "saved");
    h.worker
        .state
        .services
        .registry
        .admit_native_sessions(
            &h.workspace.workspace,
            vec![(
                key.session.clone(),
                AgentKey::new("acp"),
                NativeSessionIdentity::new(key.session.clone(), locator.clone()),
            )],
        )
        .unwrap();

    let full = runtime_history_batch(1500);
    let metas: Vec<_> = full.entries.iter().map(|e| e.meta.clone()).collect();
    h.worker
        .state
        .history
        .durable_history
        .replace_full(
            &key.session,
            &locator,
            0,
            Some("e-1499".into()),
            &metas,
            false,
        )
        .unwrap();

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
    run_jobs(&mut h);
    assert!(
        h.worker
            .state
            .services
            .runtime
            .generation(&key.session)
            .is_none()
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        1024
    );

    let snap_req = h
        .backend
        .query(Query::Session {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    run_jobs(&mut h);
    let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = snap_req.try_poll().unwrap()
    else {
        panic!("expected session snapshot");
    };
    assert_eq!(
        snapshot.reading_window,
        Some(api::snapshots::ReadingWindow {
            timeline_start: 476,
            omitted_entries: 476,
        })
    );

    let mut cursor = None;
    let mut oldest = None;
    for _ in 0..32 {
        let page_req = h
            .backend
            .query(Query::SessionHistoryPage {
                session: key.clone(),
                before: cursor,
                anchor: None,
                strict_anchor: false,
            })
            .unwrap();
        h.worker.inner.run_once();
        run_jobs(&mut h);
        let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) =
            page_req.try_poll().unwrap()
        else {
            panic!("expected disk-backed history page");
        };
        if let Some(first) = page.entries.first().and_then(|e| e.meta.id.clone()) {
            oldest = Some(first);
        }
        cursor = page.next_older.clone();
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(oldest.as_deref(), Some("e-0"));
}

#[test]
fn durable_history_incremental_append_preserves_epoch_and_omitted_prefix() {
    let shared_dir = tempdir().unwrap();
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(RuntimeHistoryCatalog {
        fake: Fake {
            key: "acp",
            saved: vec![SessionId::new("saved")],
            trace: Arc::clone(&trace),
        },
        runtime_history: true,
    });
    let mut h = open_backend_at_dir(shared_dir.path(), catalog, "gen-one");
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .negotiated_recovery = Some(SessionRecoverySupport {
        exact_native_load: true,
        history_replay: false,
        live_reattach: false,
    });
    let key = h.session_key("saved");
    let locator = NativeSessionRef::opaque("acp", "saved");
    h.worker
        .state
        .services
        .registry
        .admit_native_sessions(
            &h.workspace.workspace,
            vec![(
                key.session.clone(),
                AgentKey::new("acp"),
                NativeSessionIdentity::new(key.session.clone(), locator.clone()),
            )],
        )
        .unwrap();

    let full = runtime_history_batch(1500);
    let metas: Vec<_> = full.entries.iter().map(|e| e.meta.clone()).collect();
    let seeded = h
        .worker
        .state
        .history
        .durable_history
        .replace_full(
            &key.session,
            &locator,
            0,
            Some("e-1499".into()),
            &metas,
            false,
        )
        .unwrap();
    assert_eq!(seeded.epoch, 1);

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
    run_jobs(&mut h);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        1024
    );

    let attach = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    h.settle_start(&key.session);
    assert!(matches!(
        attach.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let generation = h.worker.attached_generation(&key).unwrap();
    let state_req = h.issued("get_state");
    h.reply(
        &key,
        generation,
        &state_req,
        true,
        Some(effective_state(&key, "low")),
    );
    let levels_req = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .rev()
        .find(|(_, _, payload)| payload["type"] == "get_available_thinking_levels")
        .map(|(_, id, _)| id.clone());
    if let Some(levels_req) = levels_req {
        h.reply(
            &key,
            generation,
            &levels_req,
            true,
            Some(serde_json::json!({"levels":["off","low","high"]})),
        );
    }
    let initial_req = h.issued("get_entries");
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: key.session.clone(),
        generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Response(Box::new(AgentResponse {
            id: Some(initial_req),
            command: Some(SessionOperation::ReadHistory),
            success: true,
            error: None,
            payload: ResponsePayload::History(Some(HistoryBatch {
                entries: Vec::new(),
                leaf_id: None,
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            })),
            selection_metadata: None,
            output: None,
        })),
    });
    h.worker.state.services.runtime.request_poll();
    run_jobs(&mut h);
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_secs(5));
    h.worker.inner.pump();

    let commands_before = h.trace.lock().unwrap().commands.len();
    h.worker.refresh_settings_history(&key.session);
    let follow_req = h.trace.lock().unwrap().commands[commands_before..]
        .iter()
        .find(|(_, _, payload)| payload["type"] == "get_entries")
        .expect("expected post-turn get_entries command")
        .1
        .clone();
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: key.session.clone(),
        generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Response(Box::new(AgentResponse {
            id: Some(follow_req),
            command: Some(SessionOperation::ReadHistory),
            success: true,
            error: None,
            payload: ResponsePayload::History(Some(HistoryBatch {
                entries: vec![
                    make_runtime_entry("e-1500", Some("e-1499"), "new live user"),
                    make_runtime_entry("e-1501", Some("e-1500"), "new live assistant"),
                ],
                leaf_id: Some("e-1501".into()),
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            })),
            selection_metadata: None,
            output: None,
        })),
    });
    h.worker.state.services.runtime.request_poll();
    run_jobs(&mut h);
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_secs(5));
    h.worker.inner.pump();
    h.worker.state.history.durable_writer.flush();

    let meta = h
        .worker
        .state
        .history
        .durable_history
        .read_meta(&key.session, &locator)
        .unwrap()
        .unwrap();
    assert_eq!(meta.epoch, 1);
    assert_eq!(meta.entry_count, 1502);
    assert_eq!(meta.leaf_id.as_deref(), Some("e-1501"));
    assert_eq!(
        h.worker
            .state
            .history
            .durable_history
            .locate_entry(&key.session, &locator, "e-0")
            .unwrap(),
        Some(morino_domain::HistoryCursor::new(1, 1))
    );
}

#[test]
fn durable_history_page_open_preserves_deeper_store_against_shallower_truncated_slice() {
    let shared_dir = tempdir().unwrap();
    let trace = Arc::new(Trace::default());
    let catalog = Arc::new(RuntimeHistoryCatalog {
        fake: Fake {
            key: "acp",
            saved: vec![SessionId::new("saved")],
            trace,
        },
        runtime_history: true,
    });
    let mut h = open_backend_at_dir(shared_dir.path(), catalog, "gen-one");
    let key = h.session_key("saved");
    let locator = NativeSessionRef::opaque("acp", "saved");
    h.worker
        .state
        .services
        .registry
        .admit_native_sessions(
            &h.workspace.workspace,
            vec![(
                key.session.clone(),
                AgentKey::new("acp"),
                NativeSessionIdentity::new(key.session.clone(), locator.clone()),
            )],
        )
        .unwrap();

    let full = runtime_history_batch(1500);
    let metas: Vec<_> = full.entries.iter().map(|e| e.meta.clone()).collect();
    h.worker
        .state
        .history
        .durable_history
        .replace_full(
            &key.session,
            &locator,
            0,
            Some("e-1499".into()),
            &metas,
            false,
        )
        .unwrap();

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
    run_jobs(&mut h);

    // Simulate a live resource whose confirmed entries were replaced with a shallower
    // truncated tail (first entry has `parent_id.is_some()`, fewer entries, and newer leaf).
    let truncated_tail: Vec<_> = (1450..1505)
        .map(|i| {
            let parent = (i > 0).then(|| format!("e-{}", i - 1));
            make_runtime_entry(&format!("e-{i}"), parent.as_deref(), &format!("msg-{i}"))
        })
        .collect();
    let leaf_id = Some("e-1504".to_owned());
    {
        let resource = h
            .worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .expect("retained session");
        resource.apply_labeled_history_batch(
            HistoryBatch {
                entries: truncated_tail,
                leaf_id,
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            },
            HistoryApplyMode::Full,
        );
    }
    if let Some(opening) = h
        .worker
        .state
        .sessions
        .opening
        .sessions
        .get_mut(&key.session)
    {
        opening.reading = None;
    }

    let mut cursor = None;
    let mut oldest = None;
    for _ in 0..32 {
        let page_req = h
            .backend
            .query(Query::SessionHistoryPage {
                session: key.clone(),
                before: cursor,
                anchor: None,
                strict_anchor: false,
            })
            .unwrap();
        h.worker.inner.run_once();
        run_jobs(&mut h);
        let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) =
            page_req.try_poll().unwrap()
        else {
            panic!("expected disk-backed history page");
        };
        if let Some(first) = page.entries.first().and_then(|e| e.meta.id.clone()) {
            oldest = Some(first);
        }
        cursor = page.next_older.clone();
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(oldest.as_deref(), Some("e-0"));
    let meta = h
        .worker
        .state
        .history
        .durable_history
        .read_meta(&key.session, &locator)
        .unwrap()
        .unwrap();
    assert_eq!(meta.entry_count, 1500);
}

#[test]
fn native_disk_backed_session_trims_hot_window_while_preserving_branch_and_bookmarks() {
    use morino_api::MessageKey;
    use morino_domain::session::history::{EntryMeta, SessionEntry, SessionEntryKind};
    use morino_domain::session::message::{ContentBlock, MessageRole, NormalizedMessage};

    let mut h = harness();
    let key = h.session_key("hot-trim");
    let (path, _) = h.saved_fixture(&key.session.0);
    let header = serde_json::json!({"type":"session","version":3,"id":key.session.0,"cwd":h.project_root});
    fs::write(&path, format!("{header}\n")).unwrap();
    bind_pi_file_backend(&mut h, &key, &path);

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

    let entries: Vec<SessionEntry> = (0..650usize)
        .map(|i| {
            let mut msg = NormalizedMessage::new(
                MessageRole::User,
                vec![ContentBlock::Text(format!("msg-{i}"))],
                serde_json::json!({"payload": format!("raw-{i}")}),
            );
            msg.source_entry_id = Some(format!("entry-{i}"));
            SessionEntry {
                meta: EntryMeta::new(
                    Some(format!("entry-{i}")),
                    i.checked_sub(1).map(|p| format!("entry-{p}")),
                    None,
                    serde_json::json!({"payload": format!("raw-{i}")}),
                ),
                kind: SessionEntryKind::Message(msg),
            }
        })
        .collect();
    {
        let resource = h
            .worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .expect("opened session");
        resource.apply_labeled_history_batch(
            HistoryBatch {
                entries,
                leaf_id: Some("entry-649".into()),
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            },
            HistoryApplyMode::Full,
        );
    }

    h.worker.inner.trim_session_hot_window(&key.session);

    let resource = h
        .worker
        .state
        .sessions
        .sessions
        .get(&key.session)
        .expect("opened session");
    assert_eq!(resource.conversation().timeline.len(), 512);
    assert_eq!(resource.conversation().history_entries.len(), 650);
    assert!(resource.conversation().history_entries[0].raw.is_null());
    assert!(!resource.conversation().history_entries[649].raw.is_null());

    let snapshot = h.worker.inner.session_snapshot(&key).unwrap();
    assert!(
        snapshot
            .reading_window
            .is_some_and(|w| w.timeline_start >= 138),
        "expected trimmed reading_window, got {:?}",
        snapshot.reading_window
    );
    let branch = snapshot
        .conversation
        .canonical_branch_messages()
        .expect("canonical branch stays provable after trim");
    assert_eq!(branch.len(), 650);
    assert_eq!(branch[0], "entry-0");
    assert_eq!(branch[649], "entry-649");

    // Register a matching read source and confirm unread + bookmark_boundary still work on old entries.
    if let Some(source) = h
        .worker
        .state
        .services
        .reading
        .registry
        .sessions
        .get(&key.session)
        .cloned()
    {
        let read_state = h
            .worker
            .inner
            .session_read_state(&key.session, &snapshot.conversation);
        assert_eq!(
            read_state.latest.as_ref().map(|m| m.entry_id.as_str()),
            Some("entry-649")
        );
        let boundary = h
            .worker
            .inner
            .bookmark_boundary(&MessageKey {
                session: key.clone(),
                source_epoch: source.source_epoch,
                native_session: source.native_session,
                entry_id: "entry-10".into(),
            })
            .unwrap();
        assert_eq!(boundary.as_deref(), Some("entry-18"));
    }
}
