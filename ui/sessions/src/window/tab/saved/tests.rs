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
    let saved = SavedTab::new(
        crate::window::identity::KIND_ID,
        super::super::SAVED_SCHEMA,
        serde_json::json!({ "session": key, "title": "One", "agent": null }),
    );
    assert_eq!(restore_saved_tab(&saved), Some(key));
}

#[test]
fn only_session_payloads_belong_to_this_kind() {
    let key = session("one");
    let foreign = SavedTab::new(
        octarium_ui_plugin_wire::KindId::from_static("git"),
        1,
        serde_json::json!({ "session": key }),
    );
    assert!(restore_saved_tab(&foreign).is_none());
    let newer = SavedTab::new(
        crate::window::identity::KIND_ID,
        super::super::SAVED_SCHEMA + 1,
        serde_json::json!({ "session": key }),
    );
    assert!(restore_saved_tab(&newer).is_none());
}
