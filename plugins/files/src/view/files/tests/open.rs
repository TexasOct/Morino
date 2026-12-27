use morino_domain::workspace::WorkspaceFileId;

use super::*;

#[test]
fn unavailable_editor_uses_global_feedback_without_inline_error_or_render_replay() {
    let mut ui = Mounted::new();
    OPEN_REFUSAL.set(true);
    ui.update(|model| {
        model.update(|model| {
            model.files.tree.as_mut().unwrap().children[0].kind = TreeProjectionKind::File;
        })
    });
    let target = ui.target("Open file src");
    ui.press(target);
    assert!(!ui.has("Workspace editor unavailable"));
    FEEDBACK.with(|messages| {
        assert_eq!(
            &*messages.borrow(),
            &[UiText::from_ref(
                crate::i18n::FilesMessage::ShellEditorUnavailable
            )]
        )
    });
    ui.update(|model| {
        model.update(|model| {
            model.files.tree.as_mut().unwrap().children[0].name = "renamed".into();
        })
    });
    FEEDBACK.with(|messages| assert_eq!(messages.borrow().len(), 1));
    ui.press(target);
    FEEDBACK.with(|messages| {
        assert_eq!(
            messages.borrow().len(),
            2,
            "a new refused action remains observable"
        )
    });
    ui.update(|model| model.update(|model| model.files.scope.as_mut().unwrap().incarnation += 1));
    let _ = ui
        .core
        .component_event(target, EventKind::Press, &EventPayload::None);
    FEEDBACK.with(|messages| {
        assert_eq!(
            messages.borrow().len(),
            2,
            "stale callbacks must not publish"
        )
    });
}

#[test]
fn actual_file_activation_opens_workspace_editor_without_a_selected_session() {
    let mut ui = Mounted::new();
    ui.update(|model| {
        model.update(|model| {
            let item = &mut model.files.tree.as_mut().unwrap().children[0];
            item.name = "notes.rs".into();
            item.kind = TreeProjectionKind::File;
        })
    });
    let target = ui.target("Open file src");
    ui.press(target);
    OPENED.with(|opened| {
        let opened = opened.borrow();
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].1.as_path(), std::path::Path::new("src"));
        assert_eq!(opened[0].0.request, 1);
    });
    ui.update(|model| {
        model.update(|model| {
            model.active_file = Some(WorkspaceFileId::new("src").unwrap());
            model.composing = true;
        })
    });
    assert_eq!(ui.target("Open file src"), target);
    assert!(ui.accessibility[&target].state.selected);
    assert!(ui.accessibility[&target].state.disabled);
    let _ = ui
        .core
        .component_event(target, EventKind::Press, &EventPayload::None);
    OPENED.with(|opened| assert_eq!(opened.borrow().len(), 1));
    ui.update(|model| model.update(|model| model.composing = false));
    assert_eq!(ui.target("Open file src"), target);
    assert!(!ui.accessibility[&target].state.disabled);
    // A stale node callback cannot retarget a file into a new workspace scope.
    ui.update(|model| model.update(|model| model.files.scope.as_mut().unwrap().incarnation += 1));
    let _ = ui
        .core
        .component_event(target, EventKind::Press, &EventPayload::None);
    OPENED.with(|opened| assert_eq!(opened.borrow().len(), 1));
}
