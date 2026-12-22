use std::fs;

use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};
use octarium_api::{BackendId, ErrorCode, MessageKey, SessionKey, WorkspaceKey};
use octarium_domain::{SessionId, workspace::WorkspaceDefinition};
use tempfile::tempdir;

use super::{backend_id, open, read_state, register_project_with_workspace, shard_bytes};
use crate::{
    persistence::{BackendState, SessionBinding, SplitStorePaths},
    workspaces::api::WorkspaceRegistryAdapter,
};

const GENERATION: &str = "gen-cursors";
const AGENT: &str = "pi";

struct Fixture {
    _dir: tempfile::TempDir,
    adapter: WorkspaceRegistryAdapter,
    paths: SplitStorePaths,
    workspace: WorkspaceDefinition,
    session: SessionId,
    epoch: u64,
    native: SessionId,
}

fn fixture() -> Fixture {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let (adapter, paths) = open(dir.path(), GENERATION);
    let workspace = register_project_with_workspace(&adapter, root.clone(), "Cursor project", None);
    let session = SessionId::new("local-session");
    let (_, epoch) = adapter
        .bind_session_launch(&workspace.id, session.clone(), Some(AGENT), AGENT)
        .unwrap();
    let native = SessionId::new("native-session");
    let binding = SessionBinding::new(
        session.clone(),
        workspace.id.clone(),
        AgentKey::new(AGENT),
        NativeSessionIdentity::new(
            native.clone(),
            NativeSessionRef::file(root.join("native.jsonl")),
        ),
    );
    adapter.confirm_session_binding(binding).unwrap();
    Fixture {
        _dir: dir,
        adapter,
        paths,
        workspace,
        session,
        epoch,
        native,
    }
}

fn key(fixture: &Fixture, entry_id: &str) -> MessageKey {
    MessageKey {
        session: SessionKey {
            workspace: WorkspaceKey {
                backend: backend_id(),
                workspace: fixture.workspace.id.clone(),
            },
            session: fixture.session.clone(),
        },
        source_epoch: fixture.epoch,
        native_session: fixture.native.clone(),
        entry_id: entry_id.into(),
    }
}

fn durable(fixture: &Fixture) -> BackendState {
    read_state(&fixture.paths, GENERATION)
}

#[test]
fn old_empty_registry_reads_without_a_cursor_field() {
    let fixture = fixture();
    assert_eq!(
        fixture
            .adapter
            .session_read_cursor(&fixture.session)
            .unwrap(),
        None
    );
    let document = durable(&fixture);
    assert!(document.session_read_cursors.is_empty());
    assert!(
        !fs::read_to_string(fixture.paths.backend_bindings_path(GENERATION))
            .unwrap()
            .contains("sessionReadCursors"),
        "an empty cursor map stays absent from legacy-shaped documents"
    );
}

#[test]
fn cursor_persists_through_the_durable_registry() {
    let fixture = fixture();
    let cursor = key(&fixture, "entry-1");
    let octarium_api::commands::CommandResult::Applied { revision } = fixture
        .adapter
        .compare_and_set_session_read_cursor(&fixture.session, None, cursor.clone())
        .unwrap()
    else {
        panic!("expected an applied read cursor");
    };
    assert!(revision > 0);
    assert_eq!(
        fixture
            .adapter
            .session_read_cursor(&fixture.session)
            .unwrap(),
        Some(cursor.clone())
    );
    assert_eq!(
        durable(&fixture).session_read_cursors.get(&fixture.session),
        Some(&cursor)
    );

    let reopened =
        WorkspaceRegistryAdapter::open_published(fixture.paths.clone(), GENERATION, backend_id())
            .unwrap();
    assert_eq!(
        reopened.session_read_cursor(&fixture.session).unwrap(),
        Some(cursor)
    );
}

#[test]
fn second_adapter_cas_uses_the_latest_durable_cursor() {
    let fixture = fixture();
    let second =
        WorkspaceRegistryAdapter::open_published(fixture.paths.clone(), GENERATION, backend_id())
            .unwrap();
    let first = key(&fixture, "entry-1");
    let second_key = key(&fixture, "entry-2");
    fixture
        .adapter
        .compare_and_set_session_read_cursor(&fixture.session, None, first.clone())
        .unwrap();

    let error = second
        .compare_and_set_session_read_cursor(&fixture.session, None, second_key.clone())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.detail.contains("SessionReadCursorMismatch"));
    assert_eq!(
        fixture
            .adapter
            .session_read_cursor(&fixture.session)
            .unwrap(),
        Some(first.clone()),
        "a rejected CAS never overwrites the durable cursor"
    );

    second
        .compare_and_set_session_read_cursor(&fixture.session, Some(&first), second_key.clone())
        .unwrap();
    assert_eq!(
        fixture
            .adapter
            .session_read_cursor(&fixture.session)
            .unwrap(),
        Some(second_key.clone()),
        "reads refresh stale adapter memory from durable state"
    );
    assert_eq!(
        second.session_read_cursor(&fixture.session).unwrap(),
        Some(second_key)
    );
}

#[test]
fn identical_cas_is_an_idempotent_non_writing_noop() {
    let fixture = fixture();
    let cursor = key(&fixture, "entry-1");
    fixture
        .adapter
        .compare_and_set_session_read_cursor(&fixture.session, None, cursor.clone())
        .unwrap();
    let before = shard_bytes(&fixture.paths, GENERATION);
    let octarium_api::commands::CommandResult::Applied { revision } = fixture
        .adapter
        .compare_and_set_session_read_cursor(&fixture.session, Some(&cursor), cursor.clone())
        .unwrap()
    else {
        panic!("expected an applied read cursor");
    };
    assert_eq!(revision, durable(&fixture).revision);
    assert_eq!(shard_bytes(&fixture.paths, GENERATION), before);
    assert_eq!(
        fixture
            .adapter
            .session_read_cursor(&fixture.session)
            .unwrap(),
        Some(cursor)
    );
}

#[test]
fn read_scope_returns_the_confirmed_membership_and_native_identity() {
    let fixture = fixture();
    assert_eq!(
        fixture
            .adapter
            .session_read_scope(&fixture.session)
            .unwrap(),
        Some((fixture.epoch, fixture.native.clone()))
    );
    assert_eq!(
        fixture
            .adapter
            .session_read_scope(&SessionId::new("unknown"))
            .unwrap(),
        None
    );
}

#[test]
fn invalid_backend_workspace_native_epoch_and_entry_ids_are_rejected() {
    let fixture = fixture();
    let valid = key(&fixture, "entry-1");

    let mut wrong_backend = valid.clone();
    wrong_backend.session.workspace.backend = BackendId::parse("other").unwrap();
    let mut wrong_workspace = valid.clone();
    wrong_workspace.session.workspace.workspace = octarium_domain::workspace::WorkspaceId::new();
    let mut wrong_native = valid.clone();
    wrong_native.native_session = SessionId::new("other-native");
    let mut wrong_epoch = valid.clone();
    wrong_epoch.source_epoch += 1;
    let mut empty_entry = valid.clone();
    empty_entry.entry_id.clear();
    let mut long_entry = valid.clone();
    long_entry.entry_id = "x".repeat(octarium_api::MAX_ENTRY_ID_UTF16 + 1);

    for (index, invalid) in [
        wrong_backend,
        wrong_workspace,
        wrong_native,
        wrong_epoch,
        empty_entry,
        long_entry,
    ]
    .into_iter()
    .enumerate()
    {
        let error = fixture
            .adapter
            .compare_and_set_session_read_cursor(&fixture.session, None, invalid.clone())
            .unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::InvalidInput,
            "case {index}: {invalid:?}"
        );
        assert!(
            error.detail.contains("InvalidSessionReadCursor"),
            "case {index}: {invalid:?}"
        );
    }
    assert_eq!(
        fixture
            .adapter
            .session_read_cursor(&fixture.session)
            .unwrap(),
        None
    );
    assert!(durable(&fixture).session_read_cursors.is_empty());
}

#[test]
fn membership_removal_and_rebinding_prune_the_old_cursor() {
    let fixture = fixture();
    let cursor = key(&fixture, "entry-1");
    fixture
        .adapter
        .compare_and_set_session_read_cursor(&fixture.session, None, cursor)
        .unwrap();

    let mut definition = fixture.adapter.registered(&fixture.workspace.id).unwrap().0;
    definition.session_ids.clear();
    fixture.adapter.update_workspace(definition).unwrap();
    assert_eq!(
        fixture
            .adapter
            .session_read_cursor(&fixture.session)
            .unwrap(),
        None
    );
    assert!(durable(&fixture).session_read_cursors.is_empty());

    fixture
        .adapter
        .assign_session(&fixture.workspace.id, fixture.session.clone())
        .unwrap();
    let (_, new_epoch) = fixture
        .adapter
        .bind_session_launch(
            &fixture.workspace.id,
            fixture.session.clone(),
            Some(AGENT),
            AGENT,
        )
        .unwrap();
    assert_ne!(new_epoch, fixture.epoch);
    let new_native = SessionId::new("new-native");
    let binding = SessionBinding::new(
        fixture.session.clone(),
        fixture.workspace.id.clone(),
        AgentKey::new(AGENT),
        NativeSessionIdentity::new(
            new_native.clone(),
            NativeSessionRef::file(fixture._dir.path().join("new-native.jsonl")),
        ),
    );
    fixture.adapter.confirm_session_binding(binding).unwrap();
    assert_eq!(
        fixture
            .adapter
            .session_read_scope(&fixture.session)
            .unwrap(),
        Some((new_epoch, new_native))
    );
    assert_eq!(
        fixture
            .adapter
            .session_read_cursor(&fixture.session)
            .unwrap(),
        None,
        "an old cursor cannot attach to the re-admitted native session"
    );
}

#[cfg(unix)]
#[test]
fn failed_cursor_write_keeps_memory_and_disk_on_the_previous_cursor() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture();
    let first = key(&fixture, "entry-1");
    fixture
        .adapter
        .compare_and_set_session_read_cursor(&fixture.session, None, first.clone())
        .unwrap();
    let path = fixture.paths.backend_bindings_path(GENERATION);
    let before = fs::read(&path).unwrap();
    let parent = path.parent().unwrap();
    let permissions = fs::metadata(parent).unwrap().permissions();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
    let error = fixture
        .adapter
        .compare_and_set_session_read_cursor(
            &fixture.session,
            Some(&first),
            key(&fixture, "entry-2"),
        )
        .unwrap_err();
    fs::set_permissions(parent, permissions).unwrap();

    assert_eq!(error.code, ErrorCode::WriteFailed);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        fixture
            .adapter
            .session_read_cursor(&fixture.session)
            .unwrap(),
        Some(first)
    );
}

#[test]
fn read_registry_is_one_consistent_durable_snapshot() {
    let fixture = fixture();
    let cursor = key(&fixture, "entry-1");
    fixture
        .adapter
        .compare_and_set_session_read_cursor(&fixture.session, None, cursor.clone())
        .unwrap();

    let index = fixture.adapter.session_read_registry().unwrap();
    let document = durable(&fixture);
    assert_eq!(index.revision, document.revision);
    let source = index.sessions.get(&fixture.session).unwrap();
    assert_eq!(source.session.session, fixture.session);
    assert_eq!(source.session.workspace.workspace, fixture.workspace.id);
    assert_eq!(source.session.workspace.backend, backend_id());
    assert_eq!(source.source_epoch, fixture.epoch);
    assert_eq!(source.native_session, fixture.native);
    assert_eq!(source.read_through, Some(cursor));
}

#[test]
fn read_registry_omits_sessions_without_a_confirmed_binding() {
    let fixture = fixture();
    let unconfirmed = SessionId::new("unconfirmed-session");
    fixture
        .adapter
        .bind_session_launch(
            &fixture.workspace.id,
            unconfirmed.clone(),
            Some(AGENT),
            AGENT,
        )
        .unwrap();
    let index = fixture.adapter.session_read_registry().unwrap();
    assert!(index.sessions.contains_key(&fixture.session));
    assert!(!index.sessions.contains_key(&unconfirmed));
    assert!(!index.sessions.contains_key(&SessionId::new("unknown")));
    assert_eq!(
        fixture
            .adapter
            .session_membership_epoch(&fixture.session)
            .unwrap(),
        Some(fixture.epoch)
    );
    assert!(
        fixture
            .adapter
            .session_membership_epoch(&unconfirmed)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        fixture
            .adapter
            .session_membership_epoch(&SessionId::new("unknown"))
            .unwrap(),
        None
    );
}

#[test]
fn second_adapter_reads_the_refreshed_read_registry() {
    let fixture = fixture();
    let second =
        WorkspaceRegistryAdapter::open_published(fixture.paths.clone(), GENERATION, backend_id())
            .unwrap();
    assert_eq!(
        fixture
            .adapter
            .session_read_registry()
            .unwrap()
            .sessions
            .get(&fixture.session)
            .unwrap()
            .read_through,
        None
    );

    let cursor = key(&fixture, "entry-2");
    second
        .compare_and_set_session_read_cursor(&fixture.session, None, cursor.clone())
        .unwrap();
    let refreshed = fixture.adapter.session_read_registry().unwrap();
    assert_eq!(
        refreshed
            .sessions
            .get(&fixture.session)
            .unwrap()
            .read_through,
        Some(cursor)
    );
    assert_eq!(refreshed.revision, durable(&fixture).revision);
}
