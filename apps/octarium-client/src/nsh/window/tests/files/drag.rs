//! Real Editor Actor activation/placement regressions; no physical PTY evidence.
use octarium_ui_window::dock::tiling::{Edge, LeafId};

use crate::nsh::window::tests::files::*;

#[test]
fn inactive_file_drag_waits_for_actor_ack_and_moves_only_the_captured_file() {
    run(|| {
        let (state, editor, scope, _) = fixture();
        open(&state, &editor, &scope, "x");
        open(&state, &editor, &scope, "y");
        let before_documents = editor.view().documents;
        let capture = state.capture_tab_drag(PaneItem::file(file("x"))).unwrap();
        let tree = state.topology.get();
        let placements = state.placements.get();
        assert_eq!(state.drop_tab_at(&capture, LeafId(0), Edge::Right), None);
        assert!(state.files_window().activating.get());
        assert!(state.drag_activation.borrow().is_some());
        // Even a fast Actor reply cannot publish navigation before its poll.
        assert_eq!(state.topology.get(), tree);
        assert!(state.placements.get() == placements);
        wait(|| {
            state.poll_drag_activation();
            state.drag_activation.borrow().is_none()
        });
        assert!(!state.files_window().activating.get());
        assert_eq!(editor.view().active, Some(file("x")));
        let leaves = state.topology.get().leaves();
        assert_eq!(leaves.len(), 2);
        let target = *leaves.iter().find(|leaf| **leaf != LeafId(0)).unwrap();
        assert_eq!(
            Pane::new(&state).items().get(),
            vec![PaneItem::file(file("y"))]
        );
        assert_eq!(
            Pane::new(&state).selected().get(),
            Some(PaneItem::file(file("y")))
        );
        let destination = state.for_leaf(target.0);
        assert_eq!(
            Pane::new(&destination).items().get(),
            vec![PaneItem::file(file("x"))]
        );
        assert_eq!(
            Pane::new(&destination).selected().get(),
            Some(PaneItem::file(file("x")))
        );
        assert!(editor.view().documents == before_documents);
        let current = state.placements.get();
        for (identity, original) in &placements.resources {
            let expected = match &identity.identity {
                crate::nsh::window::pane::placement::ResourceIdentity::File {
                    file: moved, ..
                } if moved == &file("x") => target,
                _ => *original,
            };
            assert_eq!(current.resources.get(identity), Some(&expected));
        }
        assert!(!state.primary_surface.get());
        assert!(!destination.primary_surface.get());
        assert!(state.closes.get().requests.is_empty());
    });
}

#[test]
fn drag_rejects_same_request_but_replaced_full_file_scope() {
    run(|| {
        let (state, editor, mut scope, source) = fixture();
        open(&state, &editor, &scope, "x");
        open(&state, &editor, &scope, "y");
        let capture = state.capture_tab_drag(PaneItem::file(file("x"))).unwrap();
        let tree = state.topology.get();
        let placements = state.placements.get();
        scope.incarnation += 1;
        // Reattach the actual actor, not just the cached client projection.
        editor.attach(scope.clone(), source).unwrap();
        wait(|| editor.view().scope.as_ref() == Some(&scope));
        octarium_ui_files::store::write(&state.stores, |files| {
            files.view.scope = Some(scope.clone());
        });
        assert!(
            !state.drag_fresh(&capture),
            "old full-scope capture must be stale"
        );
        assert_eq!(state.drop_tab_at(&capture, LeafId(0), Edge::Right), None);
        assert!(!state.files_window().activating.get());
        assert_eq!(state.topology.get(), tree);
        assert!(state.placements.get() == placements);
    });
}

#[test]
fn completed_old_activation_ack_cannot_publish_after_full_scope_replacement() {
    run(|| {
        let (state, editor, mut scope, source) = fixture();
        open(&state, &editor, &scope, "x");
        open(&state, &editor, &scope, "y");
        let capture = state.capture_tab_drag(PaneItem::file(file("x"))).unwrap();
        let tree = state.topology.get();
        let placements = state.placements.get();
        assert_eq!(state.drop_tab_at(&capture, LeafId(0), Edge::Right), None);
        // Observe the real Actor's accepted activation without publishing the
        // client's still-pending navigation. The subsequent Attach is an Actor
        // barrier, so the old activation receipt is complete before its poll.
        wait(|| editor.view().active == Some(file("x")));
        scope.incarnation += 1;
        editor.attach(scope.clone(), source).unwrap();
        wait(|| editor.view().scope.as_ref() == Some(&scope));
        octarium_ui_files::store::write(&state.stores, |files| {
            files.view.scope = Some(scope.clone());
        });
        state.poll_drag_activation();
        assert!(state.drag_activation.borrow().is_none());
        assert!(!state.files_window().activating.get());
        assert_eq!(state.topology.get(), tree);
        assert!(state.placements.get() == placements);
    });
}

fn terminal(state: &ViewState) {
    use octarium_ui_terminal::view::{TerminalActions, TerminalTabState};
    let no = computed(|| false);
    let noop: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(|| {});
    state
        .terminal_window()
        .mounts
        .projections_for_test()
        .update(|p| {
            p.insert(
                10,
                octarium_ui_terminal::view::TabProjection {
                    request: 10,
                    workspace: state.model.with(|model| model.selected.clone()).unwrap(),
                    state: computed(|| TerminalTabState::NotStarted),
                    agent_kind: None,
                    agent: computed(|| None),
                    program_status: None,
                    actions: TerminalActions {
                        can_launch: no,
                        can_attach: no,
                        can_close: no,
                        confirmation_open: no,
                        close_decision: computed(|| None),
                        can_confirm_close: no,
                        can_cancel_close: no,
                        confirm_close: noop.clone(),
                        cancel_close: noop.clone(),
                        launch: noop.clone(),
                        attach: noop.clone(),
                        close: noop,
                    },
                },
            );
        });
}

#[test]
fn terminal_drag_selects_the_remaining_file_without_moving_its_resource() {
    run(|| {
        let (state, editor, scope, _) = fixture();
        open(&state, &editor, &scope, "y");
        terminal(&state);
        let pane = Pane::new(&state);
        pane.open_terminal_binding(10);
        assert_eq!(pane.selected().get(), Some(PaneItem::terminal(10)));
        let before = state.placements.get();
        let capture = state.capture_tab_drag(PaneItem::terminal(10)).unwrap();
        let target = state.drop_tab_at(&capture, LeafId(0), Edge::Right).unwrap();
        assert_eq!(pane.items().get(), vec![PaneItem::file(file("y"))]);
        assert_eq!(pane.selected().get(), Some(PaneItem::file(file("y"))));
        assert_eq!(
            state
                .placements
                .with(|p| p.destinations[&(scope.workspace.clone(), LeafId(0))]
                    .selected
                    .clone()),
            Some(PaneItem::file(file("y")))
        );
        assert!(!state.primary_surface.get());
        let destination = state.for_leaf(target.0);
        assert_eq!(
            Pane::new(&destination).items().get(),
            vec![PaneItem::terminal(10)]
        );
        assert_eq!(
            Pane::new(&destination).selected().get(),
            Some(PaneItem::terminal(10))
        );
        assert_eq!(editor.view().active, Some(file("y")));
        let after = state.placements.get();
        for (resource, leaf) in &before.resources {
            if matches!(
                resource.identity,
                crate::nsh::window::pane::placement::ResourceIdentity::File { .. }
            ) {
                assert_eq!(after.resources.get(resource), Some(leaf));
            }
        }
        assert_eq!(
            state.terminal_window().mounts.projections_for_test().get()[&10].request,
            10
        );
        assert!(state.closes.get().requests.is_empty());
    });
}
