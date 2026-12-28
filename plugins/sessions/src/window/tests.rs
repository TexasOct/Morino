use std::sync::Arc;

use morino_api::BackendId;
use morino_domain::{RuntimeState, SessionId, workspace::WorkspaceId};

use super::*;
use crate::{
    controller::{AgentView, CompletionView, ComposerView, QueueView, SettingsView, StopView},
    reading::row::RowRecord,
};

fn key(name: &str) -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("host-model").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        session: SessionId::new(name),
    }
}

fn row_with_incarnation(key: SessionKey, incarnation: Option<u64>) -> SessionRow {
    let title = key.session.0.clone();
    SessionRow::from_record(RowRecord {
        key,
        title,
        state: RuntimeState::Idle,
        revision: 1,
        generation: Some(1),
        incarnation,
        transcript: Arc::default(),
        reading_namespace: 0,
        composer: ComposerView::default(),
        completion: CompletionView::default(),
        agent: AgentView::default(),
        session_settings: Arc::new(SettingsView::default()),
        subagents: Default::default(),
        stop: StopView::default(),
        queue: QueueView::default(),
        pending_local_queue: Vec::new(),
        recovery_status: String::new(),
        permissions: Vec::new(),
        extension: None,
        permission_timeout: None,
        history_error: None,
    })
}

#[test]
fn projection_keeps_only_exact_host_and_composer_authority() {
    let key = key("kept");
    let id = HostId {
        key: key.clone(),
        incarnation: Some(1),
    };
    let service = ServiceId {
        backend: key.workspace.backend.clone(),
        epoch: 7,
    };
    let mut kept = row_with_incarnation(key.clone(), Some(1));
    kept.composer.text = "kept draft".into();
    let mut sessions = vec![kept, row_with_incarnation(key.clone(), Some(2))];
    for index in 0..64 {
        let mut unrelated = key.clone();
        unrelated.session = SessionId::new(format!("other-{index}"));
        sessions.push(row_with_incarnation(unrelated, Some(1)));
    }
    let projected = HostModel::project(
        41,
        true,
        Some(&key.workspace),
        Some(&service),
        29,
        Some("published refusal"),
        &sessions,
        &id,
        false,
    );
    assert_eq!(projected.sessions.len(), 1);
    assert_eq!(projected.sessions[0].key, key);
    assert_eq!(projected.sessions[0].incarnation, Some(1));
    assert_eq!(projected.sessions[0].composer.text, "kept draft");
    assert_eq!(projected.request(), 41);
    assert!(projected.connected());
    assert_eq!(projected.workspace(), Some(&key.workspace));
    assert_eq!(projected.service(), Some(&service));
    assert_eq!(projected.permission_submission(), 29);
    assert_eq!(projected.error(), Some("published refusal"));

    sessions[0].composer.text = "later draft".into();
    assert_eq!(projected.sessions[0].composer.text, "kept draft");
    assert!(
        HostModel::project(
            41,
            true,
            Some(&key.workspace),
            Some(&service),
            29,
            None,
            &sessions,
            &id,
            true,
        )
        .sessions
        .is_empty()
    );
    assert!(
        HostModel::project(
            41,
            true,
            None,
            Some(&service),
            29,
            None,
            &sessions,
            &id,
            false,
        )
        .sessions
        .is_empty()
    );
    sessions[0].incarnation = Some(3);
    assert!(
        HostModel::project(
            41,
            true,
            Some(&key.workspace),
            Some(&service),
            29,
            None,
            &sessions,
            &id,
            false,
        )
        .sessions
        .is_empty()
    );
}
