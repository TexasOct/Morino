use std::sync::Condvar;

use super::*;

fn receipt(ticket: &OpenTicket) -> OpenReceipt {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(value) = ticket.receipt() {
            return value;
        }
        assert!(Instant::now() < deadline, "ticket timed out");
        thread::sleep(Duration::from_millis(4));
    }
}

#[test]
fn active_file_requires_the_published_observation_scope() {
    let (editor, scope) = mounted_editor();
    let published = editor
        .view()
        .active
        .expect("mounted editor has an active file");
    assert_eq!(editor.active_file(&scope), Some(published));
    let replacement = FilesScope {
        incarnation: scope.incarnation + 1,
        ..scope
    };
    assert_eq!(editor.active_file(&replacement), None);
}

#[test]
fn tracked_prepare_is_correlated_alias_safe_and_does_not_activate() {
    let (editor, scope) = mounted_editor();
    let before = editor.view().active;
    let alias = WorkspaceFileId::new("second-alias.rs").unwrap();
    let ticket = editor.prepare_open(scope.clone(), alias.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let receipt = loop {
        if let Some(receipt) = ticket.receipt() {
            break receipt;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(4));
    };
    assert_eq!(receipt.scope, scope);
    assert_eq!(receipt.token, ticket.token);
    assert_eq!(receipt.requested, alias);
    assert_eq!(
        receipt.result.unwrap().file,
        WorkspaceFileId::new("canonical.rs").unwrap()
    );
    assert_eq!(editor.view().documents.len(), 1);
    assert_eq!(editor.view().active, before);
    // Observation is repeatable until the unique ticket owner drops it.
    assert!(ticket.receipt().is_some());
}

#[test]
fn tracked_failure_drop_out_of_order_and_overflow_are_honest() {
    let scope = scope();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let entered = Arc::new(AtomicU64::new(0));
    let gate_io = gate.clone();
    let entered_io = entered.clone();
    let base = execute();
    let execute: Execute = Arc::new(move |op| match op {
        Operation::Resolve(file) if file == WorkspaceFileId::new("slow").unwrap() => {
            entered_io.fetch_add(1, Ordering::SeqCst);
            let mut released = gate_io.0.lock().unwrap();
            while !*released {
                released = gate_io.1.wait(released).unwrap();
            }
            Ok(Reply::Resolved(file))
        }
        Operation::Resolve(file) if file == WorkspaceFileId::new("error").unwrap() => {
            Err("resolver denied".into())
        }
        other => base(other),
    });
    let editor = Editor::spawn(
        scope.clone(),
        execute,
        Arc::new(Drafts::default()),
        Arc::new(AtomicU64::new(1)),
    )
    .unwrap();
    let slow = editor
        .prepare_open(scope.clone(), WorkspaceFileId::new("slow").unwrap())
        .unwrap();
    wait(&editor, |_| entered.load(Ordering::SeqCst) > 0);
    let fast = editor
        .prepare_open(scope.clone(), WorkspaceFileId::new("fast").unwrap())
        .unwrap();
    assert_ne!(slow.token, fast.token);
    assert_eq!(
        receipt(&fast).result.unwrap().file,
        WorkspaceFileId::new("canonical.rs").unwrap()
    );
    assert!(slow.receipt().is_none());
    let failed = editor
        .prepare_open(scope.clone(), WorkspaceFileId::new("error").unwrap())
        .unwrap();
    assert_eq!(receipt(&failed).result, Err("resolver denied".into()));
    let weak = Arc::downgrade(&slow.state);
    drop(slow);
    assert_eq!(weak.strong_count(), 0);
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert_eq!(editor.view().active, None);
    editor.0.open_sequence.store(u64::MAX, Ordering::Release);
    assert_eq!(
        editor
            .prepare_open(scope.clone(), WorkspaceFileId::new("overflow").unwrap())
            .err()
            .as_deref(),
        Some("Editor open token exhausted")
    );
    assert_eq!(editor.0.open_sequence.load(Ordering::Acquire), u64::MAX);
}
#[test]
fn activation_requires_exact_identity_and_acknowledges_published_view() {
    let (editor, scope) = mounted_editor();
    let view = editor.view();
    let d = &view.documents[0];
    let activation = editor
        .activate_observed(EditorIntent {
            scope: scope.clone(),
            file: d.file.clone(),
            incarnation: d.incarnation + 1,
            action: EditorAction::Activate,
        })
        .unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    while activation.result().is_none() {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(4));
    }
    assert!(activation.result().unwrap().is_err());
    assert_eq!(editor.view().active, view.active);
    let ticket = editor
        .activate_observed(EditorIntent {
            scope,
            file: d.file.clone(),
            incarnation: d.incarnation,
            action: EditorAction::Activate,
        })
        .unwrap();
    while ticket.result().is_none() {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(4));
    }
    assert_eq!(ticket.result(), Some(Ok(())));
    assert_eq!(editor.view().active, Some(d.file.clone()));
}
#[test]
fn tracked_first_prepare_does_not_activate_and_legacy_open_still_does() {
    let scope = scope();
    let editor = Editor::spawn(
        scope.clone(),
        execute(),
        Arc::new(Drafts::default()),
        Arc::new(AtomicU64::new(1)),
    )
    .unwrap();
    let ticket = editor
        .prepare_open(scope.clone(), WorkspaceFileId::new("first.rs").unwrap())
        .unwrap();
    wait(&editor, |v| v.documents.first().is_some_and(|d| d.editable));
    assert!(ticket.receipt().unwrap().result.is_ok());
    assert_eq!(editor.view().active, None);
    drop(ticket);
    editor
        .open(scope, WorkspaceFileId::new("legacy-alias.rs").unwrap())
        .unwrap();
    wait(&editor, |v| {
        v.active == Some(WorkspaceFileId::new("canonical.rs").unwrap())
    });
    assert_eq!(editor.view().documents.len(), 1);
}

#[test]
fn prepared_buffer_close_decisions_survive_detach_without_activation() {
    for decision in [
        EditorAction::SaveAndClose,
        EditorAction::DiscardAndClose,
        EditorAction::CancelClose,
    ] {
        let scope = scope();
        let editor = Editor::spawn(
            scope.clone(),
            execute(),
            Arc::new(Drafts::default()),
            Arc::new(AtomicU64::new(1)),
        )
        .unwrap();
        let ticket = editor
            .prepare_open(scope, WorkspaceFileId::new("prepared.rs").unwrap())
            .unwrap();
        let opened = receipt(&ticket).result.unwrap();
        wait(&editor, |view| view.documents[0].editable);
        editor
            .edit(opened.file.clone(), opened.incarnation, "retain me".into())
            .unwrap();
        wait(&editor, |view| view.documents[0].dirty);
        let close = editor
            .close_retained(opened.file.clone(), opened.incarnation)
            .unwrap();
        wait(&editor, |_| close.status() == CloseStatus::DecisionRequired);
        assert_eq!(editor.view().active, None);
        editor.detach();
        wait(&editor, |view| view.scope.is_none());
        close.decide(&editor, decision).unwrap();
        if decision == EditorAction::CancelClose {
            wait(&editor, |_| close.status() == CloseStatus::Cancelled);
            let view = editor.view();
            assert_eq!(view.documents[0].text, "retain me");
            assert!(view.documents[0].dirty);
            assert!(!view.documents[0].close_requested);
            let retry = editor
                .close_retained(opened.file, opened.incarnation)
                .unwrap();
            wait(&editor, |_| retry.status() == CloseStatus::DecisionRequired);
            retry
                .decide(&editor, EditorAction::DiscardAndClose)
                .unwrap();
            wait(&editor, |_| retry.status() == CloseStatus::Closed);
        } else {
            wait(&editor, |_| close.status() == CloseStatus::Closed);
        }
        wait(&editor, |view| view.documents.is_empty());
        assert_eq!(editor.view().active, None);
    }
}

#[test]
fn prepared_identity_cannot_activate_after_exact_close_and_reopen() {
    let (editor, scope) = mounted_editor();
    let prepared = editor
        .prepare_open(scope.clone(), WorkspaceFileId::new("alias.rs").unwrap())
        .unwrap();
    let opened = receipt(&prepared).result.unwrap();
    let close = editor
        .close_retained(opened.file.clone(), opened.incarnation)
        .unwrap();
    wait(&editor, |_| close.status() == CloseStatus::Closed);
    wait(&editor, |view| view.documents.is_empty());
    editor.open(scope.clone(), opened.file.clone()).unwrap();
    let replacement = wait(&editor, |view| {
        view.documents
            .first()
            .is_some_and(|document| document.editable)
    });
    assert_ne!(replacement.documents[0].incarnation, opened.incarnation);
    let activation = editor
        .activate_observed(EditorIntent {
            scope,
            file: opened.file,
            incarnation: opened.incarnation,
            action: EditorAction::Activate,
        })
        .unwrap();
    wait(&editor, |_| activation.result().is_some());
    assert!(activation.result().unwrap().is_err());
    assert_eq!(editor.view().active, replacement.active);
    assert_eq!(
        editor.view().documents[0].incarnation,
        replacement.documents[0].incarnation
    );
    assert_eq!(close.status(), CloseStatus::Closed);
}

fn distinct_editor() -> (Editor, FilesScope) {
    let scope = scope();
    let fallback = execute();
    let editor = Editor::spawn(
        scope.clone(),
        Arc::new(move |operation| match operation {
            Operation::Resolve(file) => Ok(Reply::Resolved(file)),
            operation => fallback(operation),
        }),
        Arc::new(Drafts::default()),
        Arc::new(AtomicU64::new(1)),
    )
    .unwrap();
    (editor, scope)
}

fn legacy_open(editor: &Editor, scope: &FilesScope, name: &str) -> DocumentView {
    let file = WorkspaceFileId::new(name).unwrap();
    editor.open(scope.clone(), file.clone()).unwrap();
    let view = wait(editor, |view| {
        view.active.as_ref() == Some(&file)
            && view.documents.iter().any(|d| d.file == file && d.editable)
    });
    view.documents.into_iter().find(|d| d.file == file).unwrap()
}

#[test]
fn abandoned_prepared_survivor_stays_retained_unselected_after_active_close() {
    let (editor, scope) = distinct_editor();
    let active = legacy_open(&editor, &scope, "active.rs");
    let ticket = editor
        .prepare_open(scope, WorkspaceFileId::new("prepared.rs").unwrap())
        .unwrap();
    let prepared = receipt(&ticket).result.unwrap();
    wait(&editor, |view| {
        view.documents
            .iter()
            .any(|d| d.file == prepared.file && d.editable)
    });
    drop(ticket);
    assert_eq!(editor.view().active, Some(active.file.clone()));
    editor
        .edit(
            prepared.file.clone(),
            prepared.incarnation,
            "retained dirty".into(),
        )
        .unwrap();
    wait(&editor, |view| {
        view.documents
            .iter()
            .any(|d| d.file == prepared.file && d.dirty)
    });
    let close = editor
        .close_retained(active.file.clone(), active.incarnation)
        .unwrap();
    let view = wait(&editor, |view| {
        close.status() == CloseStatus::Closed
            && !view.documents.iter().any(|d| d.file == active.file)
    });
    assert_eq!(
        view.active, None,
        "prepared custody is not selection admission"
    );
    assert_eq!(view.documents.len(), 1);
    assert_eq!(view.documents[0].file, prepared.file);
    assert_eq!(view.documents[0].incarnation, prepared.incarnation);
    assert_eq!(view.documents[0].text, "retained dirty");
    assert!(view.documents[0].dirty);
    assert_eq!(close.status(), CloseStatus::Closed);
}

#[test]
fn fallback_selects_only_previously_admitted_survivors_for_each_activation_route() {
    for route in 0..4 {
        let (editor, scope) = distinct_editor();
        let survivor = if route == 0 {
            legacy_open(&editor, &scope, "survivor.rs")
        } else {
            let ticket = editor
                .prepare_open(scope.clone(), WorkspaceFileId::new("survivor.rs").unwrap())
                .unwrap();
            let opened = receipt(&ticket).result.unwrap();
            wait(&editor, |view| {
                view.documents
                    .iter()
                    .any(|d| d.file == opened.file && d.editable)
            });
            let intent = EditorIntent {
                scope: scope.clone(),
                file: opened.file.clone(),
                incarnation: opened.incarnation,
                action: EditorAction::Activate,
            };
            if route == 1 {
                let activation = editor.activate_observed(intent).unwrap();
                wait(&editor, |_| activation.result().is_some());
                assert_eq!(activation.result(), Some(Ok(())));
            } else if route == 2 {
                editor.submit(intent).unwrap();
            } else {
                // Legacy open must also admit an already-prepared canonical buffer.
                editor.open(scope.clone(), opened.file.clone()).unwrap();
            }
            let view = wait(&editor, |view| view.active.as_ref() == Some(&opened.file));
            view.documents
                .into_iter()
                .find(|d| d.file == opened.file)
                .unwrap()
        };
        let active = legacy_open(&editor, &scope, "active.rs");
        let abandoned = editor
            .prepare_open(scope.clone(), WorkspaceFileId::new("abandoned.rs").unwrap())
            .unwrap();
        let prepared = receipt(&abandoned).result.unwrap();
        drop(abandoned);
        let close = editor
            .close_retained(active.file.clone(), active.incarnation)
            .unwrap();
        let view = wait(&editor, |view| {
            close.status() == CloseStatus::Closed
                && !view.documents.iter().any(|d| d.file == active.file)
        });
        assert_eq!(view.active, Some(survivor.file), "activation route {route}");
        assert!(
            view.documents
                .iter()
                .any(|d| d.file == prepared.file && d.incarnation == prepared.incarnation)
        );
        assert_eq!(close.status(), CloseStatus::Closed);
    }
}

#[test]
fn fallback_eligibility_does_not_leak_into_reprepared_incarnation() {
    let (editor, scope) = distinct_editor();
    let original = legacy_open(&editor, &scope, "survivor.rs");
    let active = legacy_open(&editor, &scope, "active.rs");
    let original_close = editor
        .close_retained(original.file.clone(), original.incarnation)
        .unwrap();
    wait(&editor, |view| {
        original_close.status() == CloseStatus::Closed
            && !view.documents.iter().any(|d| d.file == original.file)
    });
    let ticket = editor.prepare_open(scope, original.file.clone()).unwrap();
    let replacement = receipt(&ticket).result.unwrap();
    assert_ne!(replacement.incarnation, original.incarnation);
    drop(ticket);
    let close = editor
        .close_retained(active.file.clone(), active.incarnation)
        .unwrap();
    let view = wait(&editor, |view| {
        close.status() == CloseStatus::Closed
            && !view.documents.iter().any(|d| d.file == active.file)
    });
    assert_eq!(view.active, None);
    assert_eq!(view.documents.len(), 1);
    assert_eq!(view.documents[0].file, replacement.file);
    assert_eq!(view.documents[0].incarnation, replacement.incarnation);
    assert_eq!(original_close.status(), CloseStatus::Closed);
}
