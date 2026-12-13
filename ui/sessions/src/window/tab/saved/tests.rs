use std::sync::Arc;

use octarium_api::{BackendError, BackendId};
use octarium_domain::{SessionId, workspace::WorkspaceId};

use super::*;

#[test]
fn retiring_a_missing_tab_requires_observed_scope_and_no_native_draft_work() {
    let workspace = WorkspaceKey {
        backend: BackendId::parse("saved-tab").unwrap(),
        workspace: WorkspaceId::parse("current").unwrap(),
    };
    let service = ServiceId {
        backend: workspace.backend.clone(),
        epoch: 1,
    };
    let key = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("missing"),
    };
    let mut row = SessionRow::from_snapshot(
        &crate::controller::test_snapshot(&key),
        Arc::new(Vec::new()),
        0,
    );
    row.incarnation = Some(1);
    row.generation = None;
    row.state = RuntimeState::Dormant;
    row.composer.durable_revision = Some(0);
    row.composer.all_drafts_empty = true;
    let mut error = BackendError::new(ErrorCode::SourceMissing, "missing");
    error.resource = Some(Box::new(ResourceKey::Session(key)));
    row.history_error = Some(error);

    assert!(SavedTabRestore::should_retire(
        &workspace,
        Some(&service),
        &row,
        || false
    ));
    assert!(!SavedTabRestore::should_retire(
        &workspace,
        Some(&service),
        &row,
        || true
    ));
    assert!(!SavedTabRestore::should_retire(
        &workspace,
        None,
        &row,
        || unreachable!()
    ));
    let foreign = WorkspaceKey {
        workspace: WorkspaceId::parse("foreign").unwrap(),
        ..workspace
    };
    assert!(!SavedTabRestore::should_retire(
        &foreign,
        Some(&service),
        &row,
        || unreachable!()
    ));
}

fn session(name: &str) -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("saved-tab").unwrap(),
            workspace: WorkspaceId::parse("current").unwrap(),
        },
        session: SessionId::new(name),
    }
}

#[test]
fn a_saved_session_restores_as_a_session_tab() {
    let key = session("one");
    let saved = crate::window::identity::resource(&key);
    assert_eq!(crate::window::identity::session(&saved), Some(key));
}

#[test]
fn only_session_payloads_belong_to_this_kind() {
    let saved = crate::window::identity::resource(&session("one"));
    let foreign = PanelResource::new("git", saved.key);
    assert!(crate::window::identity::session(&foreign).is_none());
    let malformed = PanelResource::new(crate::surface::SESSION_KIND, "{}");
    assert!(crate::window::identity::session(&malformed).is_none());
}
