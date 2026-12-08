use octarium_domain::files::{DraftSourceState, FileDraft};
use octarium_domain::workspace::{WorkspaceFileId, WorkspaceId};

use super::DraftStore;
use crate::files::service::LineEnding;

#[test]
fn invalid_and_unwritable_records_do_not_replace_a_saved_draft() {
    let dir = tempfile::tempdir().unwrap();
    let store = DraftStore::new(dir.path().join("drafts"));
    let workspace = WorkspaceId::new();
    let file = WorkspaceFileId::new("src/main.rs").unwrap();
    let mut draft = FileDraft {
        workspace_id: workspace.clone(),
        session_id: None,
        file_id: file.clone(),
        revision: 1,
        text: "retained".into(),
        baseline_text: None,
        baseline_fingerprint: None,
        line_ending: LineEnding::Lf,
        source_state: DraftSourceState::Dirty,
    };
    store.save(&draft).unwrap();
    draft.text = "\n".repeat(crate::files::service::MAX_EDITABLE_LOGICAL_LINES);
    assert!(store.save(&draft).is_err());
    assert_eq!(
        store.load(&workspace, &file).unwrap().unwrap().text,
        "retained"
    );
    let blocked = dir.path().join("not-a-directory");
    std::fs::write(&blocked, "occupied").unwrap();
    assert!(
        DraftStore::new(blocked)
            .save(&draft_with_text(draft, "valid"))
            .is_err()
    );
}

fn draft_with_text(mut draft: FileDraft, text: &str) -> FileDraft {
    draft.text = text.into();
    draft
}

#[test]
fn isolated_round_trip_and_revision_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let store = DraftStore::new(dir.path());
    let a = WorkspaceId::new();
    let b = WorkspaceId::new();
    let file = WorkspaceFileId::new("src/main.rs").unwrap();
    let draft = |workspace_id, text: &str| FileDraft {
        workspace_id,
        session_id: None,
        file_id: file.clone(),
        revision: 4,
        text: text.into(),
        baseline_text: None,
        baseline_fingerprint: None,
        line_ending: LineEnding::Lf,
        source_state: DraftSourceState::Dirty,
    };
    store.save(&draft(a.clone(), "A")).unwrap();
    store.save(&draft(b.clone(), "B")).unwrap();
    store.remove_through_revision(&a, &file, 3).unwrap();
    assert_eq!(store.load(&a, &file).unwrap().unwrap().text, "A");
    store.remove_through_revision(&a, &file, 4).unwrap();
    assert!(store.load(&a, &file).unwrap().is_none());
    assert_eq!(store.load_workspace(&b).0[0].text, "B");
    // Saving edits made after restoration must clear the older snapshot.
    store.save(&draft(a.clone(), "older snapshot")).unwrap();
    store.remove_through_revision(&a, &file, 5).unwrap();
    assert!(store.load(&a, &file).unwrap().is_none());
    // A later capture must survive an earlier save's delayed cleanup.
    let mut newer = draft(a.clone(), "newer snapshot");
    newer.revision = 7;
    store.save(&newer).unwrap();
    store.remove_through_revision(&a, &file, 5).unwrap();
    assert_eq!(
        store.load(&a, &file).unwrap().unwrap().text,
        "newer snapshot"
    );
}

#[test]
fn conflict_draft_with_timestamp_round_trips_through_json_and_redb() {
    let dir = tempfile::tempdir().unwrap();
    let store = DraftStore::new(dir.path().join("drafts"));
    let workspace = WorkspaceId::new();
    let file = WorkspaceFileId::new("Cargo.toml").unwrap();
    let fp = crate::files::FileFingerprint {
        size: 5648,
        modified_nanos: Some(1_796_170_509_678_411_599),
        identity: Some((1, 2)),
        content_digest: [7; 32],
    };
    let draft = FileDraft {
        workspace_id: workspace.clone(),
        session_id: None,
        file_id: file.clone(),
        revision: 12,
        text: "conflict text".into(),
        baseline_text: Some("base".into()),
        baseline_fingerprint: Some(fp.clone()),
        line_ending: LineEnding::Lf,
        source_state: DraftSourceState::Conflict { actual: fp },
    };
    store.save(&draft).unwrap();
    let loaded = store.load(&workspace, &file).unwrap().unwrap();
    assert_eq!(loaded.revision, 12);
    assert_eq!(loaded.text, "conflict text");
    assert!(matches!(
        loaded.source_state,
        DraftSourceState::Conflict {
            actual: crate::files::FileFingerprint {
                modified_nanos: Some(1_796_170_509_678_411_599),
                ..
            }
        }
    ));
}
