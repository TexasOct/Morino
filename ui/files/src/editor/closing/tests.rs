use std::time::{Duration, Instant};

use super::*;
use crate::editor::{
    EditorIntent,
    tests::{mounted_editor, wait},
};

fn settled(receipt: &FileClose, expected: CloseStatus) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while receipt.status() != expected {
        assert!(
            Instant::now() < deadline,
            "close receipt: {:?}, expected: {expected:?}",
            receipt.status()
        );
        std::thread::sleep(Duration::from_millis(4));
    }
}

#[test]
fn exact_clean_close_publishes_completion_before_document_disappears() {
    let (editor, scope) = mounted_editor();
    let document = editor.view().documents[0].clone();
    let receipt = editor
        .close(EditorIntent {
            scope,
            file: document.file.clone(),
            incarnation: document.incarnation,
            action: EditorAction::Close,
        })
        .unwrap();
    settled(&receipt, CloseStatus::Closed);
    wait(&editor, |view| view.documents.is_empty());
    assert_eq!(receipt.status(), CloseStatus::Closed);
}

#[test]
fn dirty_close_decision_survives_detach_and_save_closes_original_buffer() {
    let (editor, _) = mounted_editor();
    let document = editor.view().documents[0].clone();
    editor
        .edit(
            document.file.clone(),
            document.incarnation,
            "changed".into(),
        )
        .unwrap();
    wait(&editor, |view| view.documents[0].dirty);
    let receipt = editor
        .close_retained(document.file.clone(), document.incarnation)
        .unwrap();
    settled(&receipt, CloseStatus::DecisionRequired);
    editor.detach();
    wait(&editor, |view| view.scope.is_none());
    receipt.decide(&editor, EditorAction::SaveAndClose).unwrap();
    settled(&receipt, CloseStatus::Closed);
    wait(&editor, |view| view.documents.is_empty());
    assert!(
        receipt
            .decide(&editor, EditorAction::DiscardAndClose)
            .is_err()
    );
}

#[test]
fn keeping_dirty_buffer_is_definitive_and_a_fresh_close_can_discard() {
    let (editor, _) = mounted_editor();
    let document = editor.view().documents[0].clone();
    editor
        .edit(
            document.file.clone(),
            document.incarnation,
            "keep me".into(),
        )
        .unwrap();
    wait(&editor, |view| view.documents[0].dirty);
    let receipt = editor
        .close_retained(document.file.clone(), document.incarnation)
        .unwrap();
    settled(&receipt, CloseStatus::DecisionRequired);
    receipt.decide(&editor, EditorAction::CancelClose).unwrap();
    settled(&receipt, CloseStatus::Cancelled);
    let view = wait(&editor, |view| !view.documents[0].close_requested);
    assert_eq!(view.documents[0].text, "keep me");
    assert!(view.documents[0].dirty);
    let retry = editor
        .close_retained(document.file, document.incarnation)
        .unwrap();
    settled(&retry, CloseStatus::DecisionRequired);
    retry
        .decide(&editor, EditorAction::DiscardAndClose)
        .unwrap();
    settled(&retry, CloseStatus::Closed);
}

#[test]
fn failed_save_keeps_buffer_and_new_close_can_discard() {
    use std::sync::atomic::AtomicU64;

    use crate::editor::{
        access::{Operation, Reply},
        tests::{Drafts, execute, scope},
    };
    let scope = scope();
    let normal = execute();
    let editor = Editor::spawn(
        scope.clone(),
        Arc::new(move |operation| match operation {
            Operation::Save(request) => Ok(Reply::Saved(
                request.generation,
                Err(octarium_domain::files::FileOperationError::WriteFailed(
                    "disk full".into(),
                )),
            )),
            other => normal(other),
        }),
        Arc::new(Drafts::default()),
        Arc::new(AtomicU64::new(1)),
    )
    .unwrap();
    editor
        .open(
            scope,
            octarium_domain::workspace::WorkspaceFileId::new("failed.rs").unwrap(),
        )
        .unwrap();
    let document =
        wait(&editor, |v| v.documents.first().is_some_and(|d| d.editable)).documents[0].clone();
    editor
        .edit(
            document.file.clone(),
            document.incarnation,
            "unsaved".into(),
        )
        .unwrap();
    wait(&editor, |v| v.documents[0].dirty);
    let receipt = editor
        .close_retained(document.file.clone(), document.incarnation)
        .unwrap();
    settled(&receipt, CloseStatus::DecisionRequired);
    receipt.decide(&editor, EditorAction::SaveAndClose).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(receipt.status(), CloseStatus::Failed(_)) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(4));
    }
    assert_eq!(editor.view().documents[0].text, "unsaved");
    let retry = editor
        .close_retained(document.file, document.incarnation)
        .unwrap();
    settled(&retry, CloseStatus::DecisionRequired);
    retry
        .decide(&editor, EditorAction::DiscardAndClose)
        .unwrap();
    settled(&retry, CloseStatus::Closed);
}

#[test]
fn stale_incarnation_and_duplicate_close_never_close_a_replacement() {
    let (editor, _) = mounted_editor();
    let document = editor.view().documents[0].clone();
    editor
        .edit(document.file.clone(), document.incarnation, "dirty".into())
        .unwrap();
    wait(&editor, |view| view.documents[0].dirty);
    let stale = editor
        .close_retained(document.file.clone(), document.incarnation + 1)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(stale.status(), CloseStatus::Failed(_)) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(4));
    }
    let receipt = editor
        .close_retained(document.file.clone(), document.incarnation)
        .unwrap();
    settled(&receipt, CloseStatus::DecisionRequired);
    let duplicate = editor
        .close_retained(document.file, document.incarnation)
        .unwrap();
    while !matches!(duplicate.status(), CloseStatus::Failed(_)) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(4));
    }
    assert_eq!(receipt.status(), CloseStatus::DecisionRequired);
    assert_eq!(editor.view().documents.len(), 1);
}
