use octarium_api::workspace::{
    drafts::{
        ClientWindowId, WorkspaceDraft, WorkspaceDraftAcceptance, WorkspaceDraftAgent,
        WorkspaceDraftContent, WorkspaceDraftExecution, WorkspaceDraftHandoff, WorkspaceDraftId,
        WorkspaceDraftIntent, WorkspaceDraftPayload, WorkspaceDraftProposal,
        WorkspaceDraftReservation, WorkspaceDraftSettings, WorkspaceDraftTarget,
        WorkspaceProvisioningId,
    },
    provisioning::WorkspaceReservationState,
};
use octarium_domain::workspace::ProjectId;

use super::*;

fn source(key: &SessionKey) -> WorkspaceDraft {
    let draft = WorkspaceDraftId::generate().unwrap();
    let operation = WorkspaceProvisioningId::generate().unwrap();
    let target = WorkspaceDraftTarget {
        worktree_base: None,
        backend: key.workspace.backend.clone(),
        project: ProjectId::from_persisted_path(Path::new("/tmp/project")).unwrap(),
        agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
        settings: WorkspaceDraftSettings::default(),
    };
    let payload = WorkspaceDraftPayload {
        text: "already sent to the agent".into(),
        attachments: Vec::new(),
    };
    WorkspaceDraft {
        window: ClientWindowId::generate().unwrap(),
        draft: draft.clone(),
        revision: 6,
        content: WorkspaceDraftContent {
            target: Some(target.clone()),
            payload: payload.clone(),
            project_selection: None,
        },
        intent: Some(WorkspaceDraftIntent {
            operation: operation.clone(),
            draft,
            source_revision: 1,
            target: target.clone(),
            payload,
        }),
        provisioning: Some(WorkspaceDraftProposal {
            operation: operation.clone(),
            workspace: key.workspace.workspace.clone(),
            session: key.session.clone(),
        }),
        reservation: Some(WorkspaceDraftReservation {
            state: WorkspaceReservationState::Reserved,
            revision: 7,
            destination: key.clone(),
            membership_epoch: 7,
            effective_agent: "pi".into(),
            effective_settings: target.settings,
        }),
        execution: Some(WorkspaceDraftExecution {
            backend: key.workspace.backend.clone(),
            service_epoch: 2,
            sequence: 3,
        }),
        acceptance: Some(WorkspaceDraftAcceptance {
            operation,
            destination: key.clone(),
            service_epoch: u128::MAX,
            generation: 5,
            opening_incarnation: 3,
            request_id: "native-prompt".into(),
            dispatch_revision: 8,
        }),
        source_unchanged: true,
        settled: Vec::new(),
    }
}

#[test]
fn handoff_alone_is_invisible_to_composer_and_survives_a_stale_reader_commit() {
    let directory = tempdir().unwrap();
    let (store, key, receipt) = fixture(directory.path());
    let before = store.load(&key).unwrap();
    assert_eq!(before, SessionDraft::default());
    let source = source(&key);
    let handoff = WorkspaceDraftHandoff::from_source(&source).unwrap();
    store.retain_workspace_handoff(&handoff).unwrap();
    assert_eq!(store.load(&key).unwrap(), before);
    let path = store.document_path(&key);
    let bytes = fs::read(&path).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["version"], HANDOFF_VERSION);
    assert_eq!(value["revision"], 0);
    assert_eq!(
        value["handoff"]["acceptance"]["service_epoch"],
        u128::MAX.to_string()
    );
    assert!(!String::from_utf8_lossy(&bytes).contains(&source.content.payload.text));
    let (reopened, _, _) = fixture(directory.path());
    let saved = reopened
        .commit(&key, before.revision(), payload(), vec![receipt.clone()])
        .unwrap();
    assert_eq!(saved.revision(), 1);
    let cleared = reopened
        .commit(
            &key,
            saved.revision(),
            ConversationDrafts::default(),
            vec![],
        )
        .unwrap();
    assert_eq!(cleared.imported(), &[receipt]);
    let bytes = fs::read(&path).unwrap();
    reopened.retain_workspace_handoff(&handoff).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        reopened.load_document(&key).unwrap().unwrap().handoff,
        Some(handoff)
    );
}

#[test]
fn handoff_preserves_an_existing_composer_and_rejects_substitution() {
    let directory = tempdir().unwrap();
    let (store, key, receipt) = fixture(directory.path());
    let previous = store
        .commit_document(
            &key,
            SessionDraft::new(0, payload(), vec![receipt.clone()])
                .with_claimed_imports(vec![receipt.clone()])
                .with_receipt_imports(vec![receipt]),
        )
        .unwrap();
    let path = store.document_path(&key);
    let before: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(before["version"], PAYLOAD_VERSION);
    assert!(before.get("handoff").is_none());
    let mut original = source(&key);
    let proof = WorkspaceDraftHandoff::from_source(&original).unwrap();
    store.retain_workspace_handoff(&proof).unwrap();
    assert_eq!(store.load(&key).unwrap(), previous);
    assert_eq!(
        store.commit_document(&key, previous.clone()).unwrap(),
        previous
    );
    let after = fs::read(&path).unwrap();
    original.window = ClientWindowId::generate().unwrap();
    let changed = WorkspaceDraftHandoff::from_source(&original).unwrap();
    assert_eq!(
        store.retain_workspace_handoff(&changed).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(fs::read(&path).unwrap(), after);
    original.acceptance = None;
    assert!(WorkspaceDraftHandoff::from_source(&original).is_err());
    let foreign = SessionDraftStore::new(
        directory.path(),
        DraftScope::new(
            BackendId::parse("foreign").unwrap(),
            key.workspace.workspace.clone(),
        ),
    );
    assert_eq!(
        foreign.retain_workspace_handoff(&proof).unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn strict_handoff_schema_refuses_to_replace_damaged_evidence() {
    let directory = tempdir().unwrap();
    let (store, key, _) = fixture(directory.path());
    let proof = WorkspaceDraftHandoff::from_source(&source(&key)).unwrap();
    store.retain_workspace_handoff(&proof).unwrap();
    let path = store.document_path(&key);
    let valid: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for case in 0..9 {
        let mut damaged = valid.clone();
        match case {
            0 => damaged["version"] = PAYLOAD_VERSION.into(),
            1 => damaged["version"] = 3.into(),
            2 => {
                damaged.as_object_mut().unwrap().remove("handoff");
            }
            3 => damaged["handoff"] = serde_json::Value::Null,
            4 => damaged["drafts"]["prompt"] = "payload is impossible at revision zero".into(),
            5 => {
                damaged["handoff"]["acceptance"]["destination"]["session"] =
                    "another-session".into()
            }
            6 => damaged["handoff"]["acceptance"]["dispatch_revision"] = 7.into(),
            7 => damaged["handoff"]["acceptance"]["service_epoch"] = 1.into(),
            _ => damaged["handoff"]["source_revision"] = 0.into(),
        }
        let bytes = serde_json::to_vec(&damaged).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(store.load(&key).is_err(), "case {case}");
        assert!(
            store.retain_workspace_handoff(&proof).is_err(),
            "case {case}"
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}
