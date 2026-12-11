use crate::nsh::window::feature_states;
use std::cell::Cell;

use nsh_core::element::reactive::{Runtime, create_root};

use crate::nsh::window::focus::*;

fn run(test: impl FnOnce(ViewState, octarium_api::SessionKey, octarium_api::SessionKey)) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(|| {
        let state = ViewState::fixture_unavailable();
        crate::nsh::window::states::mount_test_window(&state);
        state
    });
    let (state, a, b) = crate::nsh::window::drag::tests::populate(state);
    test(state, a, b);
    owner.dispose();
}

#[test]
fn explicit_terminal_focus_waits_for_registration_and_consumes_only_on_ack() {
    run(|state, _, selected| {
        let workspace = selected.workspace;
        let item = octarium_ui_terminal::kernel::TerminalTabs::item(42, None);
        state.placements.update(|p| {
            let d = p
                .destinations
                .entry((workspace.clone(), state.leaf_id()))
                .or_default();
            d.items.push(item.clone());
            d.selected = Some(item.clone());
        });
        state.primary_surface.set(false);
        state.request_terminal_focus(42);
        state.try_terminal_focus(41, true);
        assert!(feature_states().terminal().focus.pending_for_test());
        state.try_terminal_focus(42, true);
        assert!(feature_states().terminal().focus.pending_for_test());
        let calls = Rc::new(Cell::new(0));
        let count = calls.clone();
        let observed = state.clone();
        let w = workspace.clone();
        let i = item.clone();
        state.register_content_focus(
            workspace,
            item,
            FocusTarget::Terminal,
            Rc::new(move || {
                count.set(count.get() + 1);
                if count.get() == 2 {
                    observed.observe_content_focus(&w, &i, FocusTarget::Terminal);
                }
            }),
        );
        state.try_terminal_focus(42, true);
        assert!(feature_states().terminal().focus.pending_for_test());
        assert_eq!(calls.get(), 1, "dispatch is not acknowledgement");
        state.try_terminal_focus(42, true);
        assert!(!feature_states().terminal().focus.pending_for_test());
        state.try_terminal_focus(42, true);
        assert_eq!(calls.get(), 2);
        state.request_terminal_focus(42);
        feature_states()
            .terminal()
            .focus
            .update_blockers(true, || true);
        state.try_terminal_focus(42, true);
        assert!(!feature_states().terminal().focus.pending_for_test());
        state.request_terminal_focus(42);
        assert!(!feature_states().terminal().focus.pending_for_test());
        feature_states()
            .terminal()
            .focus
            .update_blockers(false, || false);
        state.request_terminal_focus(42);
        state.active().activate();
        assert!(
            !feature_states().terminal().focus.pending_for_test(),
            "subsequent navigation cancels intent"
        );
        state.request_terminal_focus(42);
        state.model.update(|m| m.request += 1);
        state.try_terminal_focus(42, true);
        assert!(!feature_states().terminal().focus.pending_for_test());
        assert_eq!(calls.get(), 2);
        state.request_terminal_focus(42);
        state.try_terminal_focus(42, false);
        assert!(!feature_states().terminal().focus.pending_for_test());
        assert_eq!(calls.get(), 2);
    });
}

#[test]
fn replaced_registration_survives_old_owner_cleanup() {
    run(|state, _, selected| {
        let first = state.clone();
        let key = selected.clone();
        let (old_owner, ()) = create_root(move || {
            first.register_content_focus(
                key.workspace.clone(),
                octarium_ui_sessions::window::identity::item(&key),
                FocusTarget::Composer,
                Rc::new(|| {}),
            )
        });
        let calls = Rc::new(Cell::new(0));
        let count = calls.clone();
        let second = state.clone();
        let key = selected.clone();
        let (new_owner, ()) = create_root(move || {
            second.register_content_focus(
                key.workspace.clone(),
                octarium_ui_sessions::window::identity::item(&key),
                FocusTarget::Composer,
                Rc::new(move || count.set(count.get() + 1)),
            )
        });
        old_owner.dispose();
        let focus = LayoutFocus {
            leaf: 0,
            target: FocusTarget::Composer,
        };
        assert!(
            !state.restore_content_focus(&selected.workspace, &focus),
            "dispatch without acknowledgement is not success"
        );
        assert_eq!(calls.get(), 1);
        state.observe_content_focus(
            &selected.workspace,
            &octarium_ui_sessions::window::identity::item(&selected.clone()),
            FocusTarget::Composer,
        );
        assert!(state.restore_content_focus(&selected.workspace, &focus));
        assert_eq!(
            state.focused_content.get_untracked(),
            Some((selected.workspace.clone(), focus))
        );
        new_owner.dispose();
        assert!(state.content_focus.borrow().is_empty());
    });
}

#[test]
fn focus_observation_rejects_other_workspace_and_unselected_tab() {
    run(|state, unselected, selected| {
        state.observe_content_focus(
            &selected.workspace,
            &octarium_ui_sessions::window::identity::item(&unselected),
            FocusTarget::Composer,
        );
        assert!(state.focused_content.get_untracked().is_none());
        let other = WorkspaceKey {
            backend: selected.workspace.backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::parse("other").unwrap(),
        };
        state.observe_content_focus(
            &other,
            &octarium_ui_sessions::window::identity::item(&selected),
            FocusTarget::Composer,
        );
        assert!(state.focused_content.get_untracked().is_none());
    });
}
