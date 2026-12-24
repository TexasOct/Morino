use octarium_domain::files::DraftSourceState;

use super::*;

#[test]
fn retry_during_loading_is_not_duplicated_and_late_draft_cannot_replace_edited_text() {
    let scope = scope();
    let file = WorkspaceFileId::new("file.rs").unwrap();
    let mut document = Document::new(
        scope.workspace.clone(),
        file.clone(),
        1,
        Arc::new(Drafts::default()),
        Arc::new(|_| {}),
    )
    .unwrap();
    let Operation::Load { request, .. } = document.load().unwrap() else {
        panic!()
    };
    assert!(document.action(EditorAction::RetryLoad).is_none());
    document.outcome(Ok(Reply::Loaded(
        request.generation,
        Ok(loaded(file.clone())),
    )));
    document.edit("newer user text".into(), 10);
    document.outcome(Ok(Reply::Restored(
        request.generation,
        FileDraft {
            workspace_id: scope.workspace.workspace,
            session_id: None,
            file_id: file,
            revision: 1,
            text: "stale draft".into(),
            baseline_text: Some("base".into()),
            baseline_fingerprint: Some(fingerprint(1)),
            line_ending: LineEnding::CrLf,
            source_state: DraftSourceState::Dirty,
        },
    )));
    assert_eq!(document.view().text, "newer user text");
    assert!(document.view().dirty);
}
