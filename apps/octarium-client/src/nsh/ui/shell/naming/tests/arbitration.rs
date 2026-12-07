//! Window presenters never stack native focus traps or drop queued close custody.
use octarium_ui_window::dock::tiling::LeafId;

use super::*;
use crate::nsh::window::closing::CloseCapture;

pub(super) fn queue_close(state: &ViewState) {
    state.closes.update(|q| {
        q.request(
            0,
            CloseCapture {
                leaf: LeafId(0),
                workspace: None,
                request: 0,
                service: None,
                resources: vec![],
                background: vec![],
                whole_leaf: true,
            },
            Default::default(),
        );
    });
}

#[test]
fn an_open_name_form_defers_close_presentation_but_retains_the_decision() {
    let peer = peer(|_| None);
    let mut h = Harness::new(peer.control.clone());
    let mut ui = ui(&mut h, 700.0, false);
    ui.press("Rename captured");
    change(&mut ui, "Keep this edit");
    run(&mut ui, |state| queue_close(&state));
    assert!(ui.has_test_id("shared-naming-dialog"));
    assert!(ui.modals.is_empty());
    assert!(!ui.has_test_id("global-close-dialog"));
    assert_eq!(ui.inputs.len(), 1);
    assert_eq!(ui.input_values.values().next().unwrap(), "Keep this edit");
    run(&mut ui, |state| {
        assert_eq!(state.closes.with_untracked(|q| q.requests.len()), 1);
        assert_eq!(
            state.naming.get_untracked().unwrap().value.get_untracked(),
            "Keep this edit"
        );
    });
    ui.press("Cancel");
    assert_ne!(
        ui.focused,
        Some(ui.labels["Rename captured"]),
        "handoff to a retained close must not focus a background trigger"
    );
    assert!(ui.inputs.is_empty());
    assert!(ui.modals.is_empty());
    assert!(
        ui.has_test_id("global-close-dialog"),
        "the retained close becomes foreground after naming exits"
    );
    run(&mut ui, |state| {
        assert!(state.naming.get_untracked().is_none());
        assert_eq!(state.closes.with_untracked(|q| q.requests.len()), 1);
        let capture = model().1;
        assert!(!state.can_rename_workspace(
            capture.request,
            &Some(capture.service),
            &capture.workspace
        ));
    });
}

#[test]
fn a_foreground_close_refuses_new_or_resumed_name_forms_until_it_is_resolved() {
    let peer = peer(|_| None);
    let mut h = Harness::new(peer.control.clone());
    let mut ui = ui(&mut h, 700.0, false);
    run(&mut ui, |state| queue_close(&state));
    ui.press("Rename captured");
    assert!(ui.inputs.is_empty());
    assert!(ui.has_test_id("global-close-dialog"));
    run(&mut ui, |state| {
        assert!(state.naming.get_untracked().is_none());
        state.closes.update(|q| q.requests.clear());
    });
    ui.press("Rename captured");
    run(&mut ui, |state| {
        let naming = state.naming.get_untracked().unwrap();
        naming
            .phase
            .set(Some(Phase::Unknown("retained original".into())));
        state.cancel_name();
        queue_close(&state);
        assert!(!state.can_resume_name());
        assert!(state.resume_name());
        assert!(!naming.visible.get_untracked());
    });
    assert!(ui.inputs.is_empty());
    assert!(ui.has_test_id("global-close-dialog"));
    run(&mut ui, |state| {
        state.closes.update(|q| q.requests.clear());
        assert!(state.can_resume_name());
        assert!(state.resume_name());
    });
    assert_eq!(ui.inputs.len(), 1);
    assert!(ui.has_test_id("shared-naming-dialog"));
    assert!(!ui.inputs.values().next().unwrap().editable);
}
