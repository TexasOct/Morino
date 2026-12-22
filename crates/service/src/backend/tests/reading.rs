use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};
use octarium_api::{
    CommandResult, ErrorCode, MessageKey, SessionReadState, UnreadCount,
    commands::Command,
    events::{BackendEvent, SubscriptionPoll},
    identity::{ServiceId, SessionKey},
    requests::RequestPoll,
    snapshots::SessionSnapshot,
};
use octarium_domain::{
    HistoryApplyMode,
    session::{
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageRole, NormalizedMessage},
    },
};
use serde_json::json;

use super::*;
use crate::{
    persistence::{SessionBinding, SplitStorePaths},
    pi::{process::RuntimeEventKind, protocol::decode_record},
};

fn bind_confirmed(h: &mut Harness, session: &SessionId) -> (u64, SessionId) {
    let registry = h.worker.state.services.registry.clone();
    let (_, epoch) = registry
        .bind_session_launch(&h.workspace.workspace, session.clone(), Some("pi"), "pi")
        .unwrap();
    // FakeRuntime confirms request.session on attach; use that same immutable
    // identity through both the durable catalog and runtime confirmation paths.
    let native = session.clone();
    registry
        .confirm_session_binding(SessionBinding::new(
            session.clone(),
            h.workspace.workspace.clone(),
            AgentKey::new("pi"),
            NativeSessionIdentity::new(
                native.clone(),
                NativeSessionRef::file(h._dir.path().join(format!("{}.jsonl", session.0))),
            ),
        ))
        .unwrap();
    // Feed the durable identity through the real catalog -> runtime opening ->
    // retained-resource adoption path; registry facts alone are not residency.
    let mut agents = octarium_agent_protocol::AgentRegistry::new();
    let mut pi = octarium_pi::test_support::registration();
    pi.catalog = Some(Arc::new(
        octarium_pi::agent::catalog::PiCatalog::with_model_reader(Arc::new(|_| {
            Ok(local_catalog("a"))
        })),
    ));
    agents.register(pi).unwrap();
    let directory = octarium_agents::AgentDirectory::new(agents, AgentKey::new("pi"))
        .unwrap()
        .scoped(registry, h.workspace.clone());
    let runtime = std::mem::replace(
        &mut h.worker.state.services.runtime,
        RuntimeService::with_runtime(
            h.backend.identity(),
            FakeRuntime::default(),
            WorkerSpawner::queued(h.jobs.clone()),
            h._dir.path().join("unused"),
        ),
    );
    h.worker.state.services.runtime = runtime.with_agent_catalog(directory.composite_catalog());
    (epoch, native)
}

fn open(h: &mut Harness, id: &str) -> (SessionKey, u64, SessionId) {
    let session = SessionId::new(id);
    let (epoch, native) = bind_confirmed(h, &session);
    let key = h.session_key(id);
    let request = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
    ));
    (key, epoch, native)
}

fn message_entry(id: &str, parent: Option<&str>) -> SessionEntry {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(id.into())],
        serde_json::json!({"source": id}),
    );
    message.source_entry_id = Some(id.into());
    SessionEntry {
        meta: EntryMeta::new(
            Some(id.into()),
            parent.map(str::to_owned),
            None,
            serde_json::json!({"entry": id}),
        ),
        kind: SessionEntryKind::Message(message),
    }
}

fn other_entry(id: &str, parent: Option<&str>) -> SessionEntry {
    SessionEntry {
        meta: EntryMeta::new(
            Some(id.into()),
            parent.map(str::to_owned),
            None,
            serde_json::json!({"entry": id}),
        ),
        kind: SessionEntryKind::Usage,
    }
}

fn apply(h: &mut Harness, session: &SessionId, entries: Vec<SessionEntry>, leaf: &str) {
    apply_with(h, session, entries, leaf, HistoryApplyMode::Incremental);
}

fn apply_with(
    h: &mut Harness,
    session: &SessionId,
    entries: Vec<SessionEntry>,
    leaf: &str,
    mode: HistoryApplyMode,
) {
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(session)
        .unwrap()
        .conversation_mut()
        .apply_history_batch(
            HistoryBatch {
                entries,
                leaf_id: Some(leaf.into()),
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            },
            mode,
        );
}

fn message_key(
    h: &Harness,
    session: &SessionId,
    epoch: u64,
    native: &SessionId,
    entry: &str,
) -> MessageKey {
    MessageKey {
        session: SessionKey {
            workspace: h.workspace.clone(),
            session: session.clone(),
        },
        source_epoch: epoch,
        native_session: native.clone(),
        entry_id: entry.into(),
    }
}

fn mark(
    h: &mut Harness,
    service: ServiceId,
    through: MessageKey,
) -> Result<CommandResult, octarium_api::BackendError> {
    let request = h
        .backend
        .command(Command::MarkRead { service, through })
        .unwrap();
    h.worker.run_once();
    match request.try_poll().unwrap() {
        RequestPoll::Ready(result) => result,
        _ => panic!("mark read must settle in one worker step"),
    }
}

fn service(h: &Harness) -> ServiceId {
    h.worker.inner.inner.identity.service.clone()
}

fn mark_entry(
    h: &mut Harness,
    session: &SessionId,
    epoch: u64,
    native: &SessionId,
    entry: &str,
) -> Result<CommandResult, octarium_api::BackendError> {
    let service = service(h);
    let through = message_key(h, session, epoch, native, entry);
    mark(h, service, through)
}

fn attach(h: &mut Harness, key: &SessionKey) -> u64 {
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&key.session, RecordedSelection::default())
        .unwrap();
    h.run_jobs();
    h.worker.inner.pump();
    h.worker
        .state
        .services
        .runtime
        .generation(&key.session)
        .unwrap()
}

fn deliver(h: &mut Harness, key: &SessionKey, generation: u64, records: Vec<serde_json::Value>) {
    h.worker.inner.pump();
    h.trace
        .lock()
        .unwrap()
        .events
        .extend(records.into_iter().map(|raw| RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation,
            kind: RuntimeEventKind::Record(decode_record(raw)),
        }));
    h.worker.state.services.runtime.request_poll();
    h.run_jobs();
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_secs(5));
    h.worker.inner.pump();
}

fn published(h: &Harness, session: &SessionId) -> Arc<SessionSnapshot> {
    h.backend
        .snapshot_subscribe(vec![], None)
        .unwrap()
        .snapshot
        .sessions
        .into_iter()
        .find(|snapshot| snapshot.key.session == *session)
        .expect("published session")
}

fn branch(h: &mut Harness, session: &SessionId) -> Arc<SessionSnapshot> {
    h.worker.publish_session(session).unwrap();
    published(h, session)
}

#[test]
fn registry_readmission_cannot_relabel_a_retained_old_branch() {
    for replace_native in [false, true] {
        let mut h = harness();
        let (key, old_epoch, old_native) = open(&mut h, "reading-readmission");
        let session = key.session.clone();
        apply(
            &mut h,
            &session,
            vec![message_entry("old-root", None)],
            "old-root",
        );
        assert_eq!(
            branch(&mut h, &session).read_state.unread,
            UnreadCount::Count(1)
        );
        let owner = h
            .worker
            .state
            .sessions
            .get(&session)
            .unwrap()
            .retained_owner();
        let registry = h.worker.state.services.registry.clone();
        let definition = registry.registered(&h.workspace.workspace).unwrap().0;
        registry.remove_workspace(&definition.id).unwrap();
        registry.register_workspace(definition).unwrap();
        let (_, new_epoch) = registry
            .bind_session_launch(&h.workspace.workspace, session.clone(), Some("pi"), "pi")
            .unwrap();
        assert_ne!(old_epoch, new_epoch);
        let new_native = if replace_native {
            SessionId::new("replacement-native")
        } else {
            old_native
        };
        registry
            .confirm_session_binding(SessionBinding::new(
                session.clone(),
                h.workspace.workspace.clone(),
                AgentKey::new("pi"),
                NativeSessionIdentity::new(
                    new_native.clone(),
                    NativeSessionRef::file(h._dir.path().join("readmitted.jsonl")),
                ),
            ))
            .unwrap();
        assert!(
            owner.same_owner(
                &h.worker
                    .state
                    .sessions
                    .get(&session)
                    .unwrap()
                    .retained_owner()
            )
        );
        h.worker
            .refresh_session_read_registry(Instant::now() + Duration::from_secs(1));
        assert_eq!(
            published(&h, &session).read_state,
            SessionReadState::default()
        );
        let through = message_key(&h, &session, new_epoch, &new_native, "old-root");
        let authority = service(&h);
        assert_eq!(
            mark(&mut h, authority, through.clone()).unwrap_err().code,
            ErrorCode::Rejected
        );
        assert_eq!(registry.session_read_cursor(&session).unwrap(), None);

        // A separately persisted fact remains visible, but is never proof that
        // the resident old branch belongs to the readmitted source.
        registry
            .compare_and_set_session_read_cursor(&session, None, through.clone())
            .unwrap();
        h.worker
            .refresh_session_read_registry(Instant::now() + Duration::from_secs(2));
        let state = published(&h, &session).read_state.clone();
        assert_eq!(state.read_through, Some(through));
        assert_eq!(state.latest, None);
        assert_eq!(state.unread, UnreadCount::Unknown);
    }
}

#[test]
fn full_branch_projects_unread_and_mark_read_advances_idempotently() {
    let mut h = harness();
    let (key, epoch, native) = open(&mut h, "reading-advance");
    let session = key.session.clone();
    apply(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            other_entry("usage", Some("root")),
            message_entry("leaf", Some("usage")),
            other_entry("tail", Some("leaf")),
        ],
        "tail",
    );
    let snapshot = branch(&mut h, &session);
    assert_eq!(
        snapshot.read_state,
        SessionReadState {
            read_through: None,
            unread: UnreadCount::Count(2),
            latest: Some(message_key(&h, &session, epoch, &native, "leaf")),
        }
    );

    let first = mark_entry(&mut h, &session, epoch, &native, "leaf").unwrap();
    assert!(matches!(first, CommandResult::Applied { .. }));
    let snapshot = published(&h, &session);
    assert_eq!(
        snapshot.read_state.read_through,
        Some(message_key(&h, &session, epoch, &native, "leaf"))
    );
    assert_eq!(snapshot.read_state.unread, UnreadCount::Count(0));
    assert_eq!(snapshot.read_state.latest, snapshot.read_state.read_through);

    let revision = h
        .worker
        .state
        .services
        .registry
        .session_read_registry()
        .unwrap()
        .revision;
    let idempotent = mark_entry(&mut h, &session, epoch, &native, "leaf").unwrap();
    match idempotent {
        CommandResult::Applied { revision: applied } => assert_eq!(applied, revision),
        other => panic!("expected an idempotent applied result: {other:?}"),
    }
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_read_cursor(&session)
            .unwrap(),
        Some(message_key(&h, &session, epoch, &native, "leaf"))
    );

    let backward = mark_entry(&mut h, &session, epoch, &native, "root");
    assert_eq!(backward.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_read_cursor(&session)
            .unwrap(),
        Some(message_key(&h, &session, epoch, &native, "leaf")),
        "a rejected backward move leaves durable and cached state unchanged"
    );
    assert_eq!(
        published(&h, &session).read_state.unread,
        UnreadCount::Count(0)
    );
}

#[test]
fn mark_read_rejects_wrong_authority_and_source_identity() {
    let mut h = harness();
    let (key, epoch, native) = open(&mut h, "reading-authority");
    let session = key.session.clone();
    apply(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        "leaf",
    );
    let target = message_key(&h, &session, epoch, &native, "leaf");

    let mut stale = service(&h);
    stale.epoch += 1;
    assert_eq!(
        mark(&mut h, stale, target.clone()).unwrap_err().code,
        ErrorCode::StaleService
    );
    let mut wrong_backend = service(&h);
    wrong_backend.backend = octarium_api::identity::BackendId::parse("other").unwrap();
    assert_eq!(
        mark(&mut h, wrong_backend, target.clone())
            .unwrap_err()
            .code,
        ErrorCode::WrongBackend
    );
    let current = service(&h);
    let mut wrong_workspace = target.clone();
    wrong_workspace.session.workspace.workspace = octarium_domain::workspace::WorkspaceId::new();
    assert_eq!(
        mark(&mut h, current.clone(), wrong_workspace)
            .unwrap_err()
            .code,
        ErrorCode::WrongBackend
    );
    let mut empty = target.clone();
    empty.entry_id.clear();
    assert_eq!(
        mark(&mut h, current.clone(), empty).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let current = service(&h);
    for source in [
        MessageKey {
            source_epoch: epoch + 1,
            ..target.clone()
        },
        MessageKey {
            native_session: SessionId::new("other-native"),
            ..target.clone()
        },
        MessageKey {
            session: h.session_key("not-open"),
            ..target.clone()
        },
    ] {
        assert_eq!(
            mark(&mut h, current.clone(), source).unwrap_err().code,
            ErrorCode::Rejected
        );
    }
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_read_cursor(&session)
            .unwrap(),
        None
    );
}

#[test]
fn mark_read_rejects_off_branch_unknown_truncated_and_duplicate_targets() {
    let mut h = harness();
    let (key, epoch, native) = open(&mut h, "reading-branches");
    let session = key.session.clone();
    apply(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
            message_entry("side", Some("root")),
        ],
        "leaf",
    );
    assert_eq!(
        mark_entry(&mut h, &session, epoch, &native, "side")
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );

    let unknown = h.session_key("reading-unknown");
    let unknown_session = unknown.session.clone();
    let request = h
        .backend
        .command(Command::OpenSession {
            session: unknown.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let (epoch, native) = bind_confirmed(&mut h, &unknown_session);
    assert_eq!(
        mark_entry(&mut h, &unknown_session, epoch, &native, "any")
            .unwrap_err()
            .code,
        ErrorCode::Rejected
    );

    let (key, epoch, native) = open(&mut h, "reading-truncated");
    let session = key.session.clone();
    apply(
        &mut h,
        &session,
        vec![message_entry("root", Some("missing"))],
        "root",
    );
    assert_eq!(
        mark_entry(&mut h, &session, epoch, &native, "root")
            .unwrap_err()
            .code,
        ErrorCode::Rejected
    );

    let (key, epoch, native) = open(&mut h, "reading-duplicate");
    let session = key.session.clone();
    apply_with(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
            message_entry("leaf", Some("root")),
        ],
        "leaf",
        HistoryApplyMode::Full,
    );
    assert_eq!(
        mark_entry(&mut h, &session, epoch, &native, "leaf")
            .unwrap_err()
            .code,
        ErrorCode::Rejected
    );
}

#[test]
fn write_failure_does_not_advance_published_or_durable_read_state() {
    let mut h = harness();
    let (key, epoch, native) = open(&mut h, "reading-write-failure");
    let session = key.session.clone();
    apply(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        "leaf",
    );
    let root = message_key(&h, &session, epoch, &native, "root");
    let current = service(&h);
    mark(&mut h, current, root.clone()).unwrap();

    let path = find_state_file(h._dir.path()).expect("durable registry state");
    let parent = path.parent().unwrap();
    let permissions = fs::metadata(parent).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
    }
    let failed = mark_entry(&mut h, &session, epoch, &native, "leaf");
    #[cfg(unix)]
    fs::set_permissions(parent, permissions).unwrap();

    #[cfg(unix)]
    {
        assert_eq!(failed.unwrap_err().code, ErrorCode::WriteFailed);
        assert_eq!(
            h.worker
                .state
                .services
                .registry
                .session_read_cursor(&session)
                .unwrap(),
            Some(root.clone())
        );
        assert_eq!(published(&h, &session).read_state.read_through, Some(root));
        assert_eq!(
            published(&h, &session).read_state.unread,
            UnreadCount::Count(1)
        );
    }
    #[cfg(not(unix))]
    let _ = (failed, permissions);
}

fn find_state_file(root: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(root).ok()? {
        let path = entry.ok()?.path();
        if path.is_dir() {
            if let Some(found) = find_state_file(&path) {
                return Some(found);
            }
        } else if path
            .file_name()
            .is_some_and(|name| name == octarium_store::persistence::BACKEND_REGISTRY_FILE_NAME)
        {
            return Some(path);
        }
    }
    None
}

#[test]
fn two_subscribers_and_an_independent_adapter_observe_refreshed_read_state() {
    let mut h = harness();
    let (key, epoch, native) = open(&mut h, "reading-subscribers");
    let session = key.session.clone();
    apply(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        "leaf",
    );
    let first_reader = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let second_reader = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let first = message_key(&h, &session, epoch, &native, "root");
    let current = service(&h);
    mark(&mut h, current, first.clone()).unwrap();
    for reader in [&first_reader.subscription, &second_reader.subscription] {
        let mut seen = None;
        while let SubscriptionPoll::Event(event) = reader.try_poll().unwrap() {
            if let BackendEvent::SessionChanged(snapshot) = event.value
                && snapshot.key.session == session
            {
                seen = Some(snapshot.read_state.clone());
                break;
            }
        }
        assert_eq!(seen.unwrap().read_through, Some(first.clone()));
    }

    let second = crate::workspaces::WorkspaceRegistryAdapter::open_published(
        SplitStorePaths::new(h._dir.path()),
        "gen-one",
        h.workspace.backend.clone(),
    )
    .unwrap();
    let leaf = message_key(&h, &session, epoch, &native, "leaf");
    second
        .compare_and_set_session_read_cursor(&session, Some(&first), leaf.clone())
        .unwrap();
    h.worker
        .refresh_session_read_registry(Instant::now() + Duration::from_millis(250));
    let snapshot = published(&h, &session);
    assert_eq!(snapshot.read_state.read_through, Some(leaf));
    assert_eq!(snapshot.read_state.unread, UnreadCount::Count(0));
    assert_eq!(
        h.worker.state.services.reading.registry.sessions[&session]
            .read_through
            .as_ref(),
        Some(&message_key(&h, &session, epoch, &native, "leaf"))
    );
}

#[test]
fn stream_end_and_title_events_do_not_add_canonical_unread() {
    let mut h = harness();
    let (key, _epoch, _native) = open(&mut h, "reading-stream");
    let session = key.session.clone();
    let generation = attach(&mut h, &key);
    apply(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        "leaf",
    );
    h.worker
        .refresh_session_read_registry(Instant::now() + Duration::from_millis(250));
    let before = branch(&mut h, &session);
    assert_eq!(before.read_state.unread, UnreadCount::Count(2));

    deliver(
        &mut h,
        &key,
        generation,
        vec![
            json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"streamed"}}),
            json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"complete"}]}}),
            json!({"type":"session_info_changed","name":"A title"}),
        ],
    );
    let after = published(&h, &session);
    assert_eq!(after.read_state.unread, UnreadCount::Count(2));
    assert_eq!(after.read_state.latest, before.read_state.latest);
    assert_eq!(
        after.conversation.canonical_branch_messages(),
        Some(vec!["root".into(), "leaf".into()]),
        "stream completion and title updates do not become canonical branch messages"
    );
}

#[test]
fn persisted_cursor_off_the_current_branch_is_unknown_and_conflicts_on_mark_read() {
    let mut h = harness();
    let (key, epoch, native) = open(&mut h, "reading-rebase");
    let session = key.session.clone();
    apply(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            message_entry("old", Some("root")),
        ],
        "old",
    );
    mark_entry(&mut h, &session, epoch, &native, "old").unwrap();
    apply_with(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            message_entry("new", Some("root")),
        ],
        "new",
        HistoryApplyMode::Full,
    );
    h.worker
        .refresh_session_read_registry(Instant::now() + Duration::from_millis(250));
    let snapshot = branch(&mut h, &session);
    assert_eq!(snapshot.read_state.unread, UnreadCount::Unknown);
    assert_eq!(
        snapshot.read_state.read_through,
        Some(message_key(&h, &session, epoch, &native, "old")),
        "the persisted cursor is retained even when it cannot be located"
    );
    let error = mark_entry(&mut h, &session, epoch, &native, "new").unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        published(&h, &session).read_state.unread,
        UnreadCount::Unknown
    );
}

#[test]
fn mark_read_cache_update_does_not_hide_another_residents_refresh() {
    let mut h = harness();
    let (key_a, epoch_a, native_a) = open(&mut h, "reading-resident-a");
    let (key_b, epoch_b, native_b) = open(&mut h, "reading-resident-b");
    let session_a = key_a.session.clone();
    let session_b = key_b.session.clone();
    for (session, name) in [(&session_a, "a"), (&session_b, "b")] {
        apply(
            &mut h,
            session,
            vec![
                message_entry(&format!("{name}-root"), None),
                message_entry(&format!("{name}-leaf"), Some(&format!("{name}-root"))),
            ],
            &format!("{name}-leaf"),
        );
    }
    h.worker
        .refresh_session_read_registry(Instant::now() + Duration::from_secs(1));
    branch(&mut h, &session_a);
    branch(&mut h, &session_b);

    let second = crate::workspaces::WorkspaceRegistryAdapter::open_published(
        SplitStorePaths::new(h._dir.path()),
        "gen-one",
        h.workspace.backend.clone(),
    )
    .unwrap();
    let b_root = message_key(&h, &session_b, epoch_b, &native_b, "b-root");
    let b_leaf = message_key(&h, &session_b, epoch_b, &native_b, "b-leaf");

    // A rejected command must not install the freshly read B cursor before refresh.
    second
        .compare_and_set_session_read_cursor(&session_b, None, b_root.clone())
        .unwrap();
    let a_off_branch = mark_entry(&mut h, &session_a, epoch_a, &native_a, "not-on-a");
    assert_eq!(a_off_branch.unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(
        h.worker.state.services.reading.registry.sessions[&session_b].read_through, None,
        "a failed command leaves the resident cache untouched"
    );
    h.worker
        .refresh_session_read_registry(Instant::now() + Duration::from_secs(2));
    assert_eq!(
        published(&h, &session_b).read_state.read_through,
        Some(b_root.clone()),
        "the periodic full-index comparison publishes B despite A's rejection"
    );

    // A successful command updates only A's cache entry; B is still refreshed later.
    second
        .compare_and_set_session_read_cursor(&session_b, Some(&b_root), b_leaf.clone())
        .unwrap();
    let a_root = message_key(&h, &session_a, epoch_a, &native_a, "a-root");
    let a_service = service(&h);
    mark(&mut h, a_service, a_root.clone()).unwrap();
    assert_eq!(
        h.worker.state.services.reading.registry.sessions[&session_a].read_through,
        Some(a_root)
    );
    assert_eq!(
        h.worker.state.services.reading.registry.sessions[&session_b].read_through,
        Some(b_root),
        "mark_read must not mark the other resident's changed cursor fresh"
    );
    h.worker
        .refresh_session_read_registry(Instant::now() + Duration::from_secs(3));
    assert_eq!(
        published(&h, &session_b).read_state.read_through,
        Some(b_leaf)
    );
}

#[test]
fn mark_read_through_latest_clears_unread_activity_and_keeps_it_cleared() {
    let mut h = harness();
    let (key, epoch, native) = open(&mut h, "reading-clears-unread");
    let session = key.session.clone();
    apply(
        &mut h,
        &session,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        "leaf",
    );
    h.worker
        .refresh_session_read_registry(Instant::now() + Duration::from_secs(1));
    branch(&mut h, &session);

    let generation = attach(&mut h, &key);
    // Route AgentSettled through the real resource path to raise unread_activity.
    let settled = h
        .worker
        .state
        .sessions
        .get_mut(&session)
        .unwrap()
        .route_runtime_event(octarium_agent_protocol::AgentEnvelope {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: session.clone(),
            generation,
            kind: octarium_agent_protocol::AgentEvent::Session(
                octarium_domain::session::event::SessionEvent::AgentSettled,
            ),
        });
    assert_eq!(settled, octarium_sessions::resource::RoutedEvent::Applied);
    h.worker.publish_session(&session).unwrap();
    assert!(published(&h, &session).summary.unread_activity);

    let root = message_key(&h, &session, epoch, &native, "root");
    let current = service(&h);
    mark(&mut h, current.clone(), root).unwrap();
    assert!(
        published(&h, &session).summary.unread_activity,
        "marking an earlier message leaves unread_activity set"
    );

    let leaf = message_key(&h, &session, epoch, &native, "leaf");
    mark(&mut h, current, leaf).unwrap();
    let after = published(&h, &session);
    assert_eq!(after.read_state.unread, UnreadCount::Count(0));
    assert!(!after.summary.unread_activity);

    // Republishing keeps unread_activity cleared.
    h.worker.publish_session(&session).unwrap();
    assert!(!published(&h, &session).summary.unread_activity);
}
