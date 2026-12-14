use super::*;
use octarium_api::{SessionKey, workspace::provisioning::WorkspaceReservationState};
use octarium_domain::{SessionId, workspace::ProjectId};
use tempfile::tempdir;

fn run(job: Result<WorkspaceDraftJob, BackendError>) -> Outcome {
    crate::store::tests::runtime().block_on(job?)
}
fn saved(job: Result<WorkspaceDraftJob, BackendError>) -> WorkspaceDraft {
    run(job).unwrap().unwrap()
}
fn content(text: &str) -> WorkspaceDraftContent {
    WorkspaceDraftContent {
        target: Some(WorkspaceDraftTarget {
            worktree_base: None,
            backend: crate::store::tests::workspace("local", "workspace").backend,
            project: ProjectId::from_persisted_path(Path::new("/tmp/project")).unwrap(),
            agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
            settings: Default::default(),
        }),
        payload: WorkspaceDraftPayload {
            text: text.into(),
            attachments: vec![
                WorkspaceDraftAttachment::TextFile {
                    name: "a.txt".into(),
                    text: "body".into()
                };
                2
            ],
        },
        project_selection: None,
    }
}

#[test]
fn dropped_receipt_survives_reopen_and_stale_writer_cannot_overwrite() {
    let root = tempdir().unwrap();
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let window = store.primary_window();
    let draft = WorkspaceDraftId::generate().unwrap();
    assert!(run(store.load(window.clone())).unwrap().is_none());
    drop(
        store
            .save(window.clone(), draft.clone(), 0, content("第一条"))
            .unwrap(),
    );
    let doc = saved(store.load(window.clone()));
    assert_eq!(doc.content, content("第一条"));
    let reopened = WorkspaceDraftStore::open(root.path()).unwrap();
    assert_eq!(reopened.primary_window(), window);
    assert_eq!(saved(reopened.load(window.clone())), doc);
    let updated = saved(reopened.save(window.clone(), draft.clone(), 1, content("second")));
    for (id, revision) in [
        (draft.clone(), 0),
        (draft, 1),
        (WorkspaceDraftId::generate().unwrap(), 2),
    ] {
        assert_eq!(
            run(store.save(window.clone(), id, revision, content("stale")))
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
    }
    assert_eq!(saved(store.load(window)), updated);
    assert!(
        run(store.load(ClientWindowId::generate().unwrap()))
            .unwrap()
            .is_none()
    );
}

#[test]
fn uncertain_execution_cannot_be_reissued_and_new_edits_survive_settlement() {
    let root = tempdir().unwrap();
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let w = store.primary_window();
    let d = WorkspaceDraftId::generate().unwrap();
    let operation = WorkspaceProvisioningId::generate().unwrap();
    let key = SessionKey {
        workspace: crate::store::tests::workspace("local", "workspace"),
        session: SessionId::new("draft-session"),
    };
    saved(store.save(w.clone(), d.clone(), 0, content("original")));
    let frozen = saved(store.freeze(w.clone(), d.clone(), 1, operation.clone()));
    assert!(
        run(store.freeze(
            w.clone(),
            d.clone(),
            2,
            WorkspaceProvisioningId::generate().unwrap()
        ))
        .is_err()
    );
    let original = WorkspaceDraftProvisioningOriginal {
        intent: frozen.intent.unwrap(),
        workspace: key.workspace.workspace.clone(),
        session: key.session.clone(),
    };
    saved(store.prepare_provisioning(w.clone(), d.clone(), 2, original.clone()));
    let reservation = WorkspaceDraftReservation {
        state: WorkspaceReservationState::Reserved,
        revision: 7,
        destination: key.clone(),
        membership_epoch: 7,
        effective_agent: "pi".into(),
        effective_settings: Default::default(),
    };
    saved(store.retain_reservation(w.clone(), d.clone(), 3, reservation.clone()));
    let execution = WorkspaceDraftExecution {
        backend: key.workspace.backend.clone(),
        service_epoch: u128::MAX,
        sequence: 9,
    };
    drop(
        store
            .begin_execution(w.clone(), d.clone(), 4, execution.clone())
            .unwrap(),
    );
    assert_eq!(
        saved(store.load(w.clone())).execution,
        Some(execution.clone())
    );
    drop(store);
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    assert_eq!(
        run(store.begin_execution(w.clone(), d.clone(), 5, execution))
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let edited = saved(store.save(w.clone(), d.clone(), 5, content("later")));
    assert_eq!(
        saved(store.prepare_provisioning(w.clone(), d.clone(), 2, original.clone())),
        edited
    );
    assert_eq!(
        saved(store.retain_reservation(w.clone(), d.clone(), 3, reservation)),
        edited
    );
    let ack = WorkspaceDraftAcceptance {
        operation: operation.clone(),
        destination: key,
        service_epoch: u128::MAX,
        generation: 5,
        opening_incarnation: 3,
        request_id: "prompt".into(),
        dispatch_revision: 8,
    };
    let accepted = saved(store.retain_acceptance(w.clone(), d.clone(), 6, ack.clone()));
    assert_eq!(
        saved(store.retain_acceptance(w.clone(), d.clone(), 6, ack)),
        accepted
    );
    let handoff = WorkspaceDraftHandoff::from_source(&accepted).unwrap();
    let settled = saved(store.settle_source(w.clone(), d.clone(), 7, handoff, true));
    assert_eq!(settled.content, content("later"));
    assert_eq!(
        settled.settled_original(&operation).unwrap().intent,
        original.intent
    );
    assert!(run(store.freeze(w.clone(), d, 8, operation)).is_err());
    assert_eq!(saved(store.load(w)), settled);
}

#[test]
fn corrupt_document_is_never_replaced_with_a_fresh_draft() {
    let root = tempdir().unwrap();
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let w = store.primary_window();
    let path = root
        .path()
        .join(DIRECTORY)
        .join(format!("{}.json", w.as_str()));
    saved(store.save(
        w.clone(),
        WorkspaceDraftId::generate().unwrap(),
        0,
        content("old"),
    ));
    std::fs::write(&path, b"{").unwrap();
    assert!(run(store.load(w.clone())).is_err());
    assert!(run(store.save(w, WorkspaceDraftId::generate().unwrap(), 0, content("new"))).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"{");
}

#[test]
fn first_send_rejects_substitution_and_keeps_both_appends_after_receipt_drop() {
    let root = tempdir().unwrap();
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let window = store.primary_window();
    let draft = WorkspaceDraftId::generate().unwrap();
    let before = saved(store.save(window.clone(), draft.clone(), 0, content("first")));
    let mut original = WorkspaceDraftProvisioningOriginal {
        intent: WorkspaceDraftIntent {
            operation: WorkspaceProvisioningId::generate().unwrap(),
            draft,
            source_revision: before.revision,
            target: before.content.target.clone().unwrap(),
            payload: before.content.payload.clone(),
        },
        workspace: crate::store::tests::workspace("local", "workspace").workspace,
        session: SessionId::new("draft-session"),
    };
    original.intent.payload.text = "changed".into();
    assert!(run(store.freeze_with_proposal(window.clone(), original.clone())).is_err());
    assert_eq!(saved(store.load(window.clone())), before);
    original.intent.payload.text = "first".into();
    drop(
        store
            .freeze_with_proposal(window.clone(), original.clone())
            .unwrap(),
    );
    let pending = saved(store.load(window.clone()));
    assert_eq!(pending.revision, before.revision + 2);
    assert!(run(store.freeze_with_proposal(window.clone(), original.clone())).is_err());
    let reopened = WorkspaceDraftStore::open(root.path()).unwrap();
    assert_eq!(saved(reopened.load(window)), pending);
    assert_eq!(pending.intent, Some(original.intent));
    let proposal = pending.provisioning.unwrap();
    assert_eq!(proposal.workspace, original.workspace);
    assert_eq!(proposal.session, original.session);
}
