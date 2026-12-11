//! A popup may yield its one explicit command; it cannot yield later navigation.
use super::*;
use crate::nsh::window::feature_states;

#[test]
fn pending_popup_focus_is_revoked_by_navigation_ime_other_overlay_or_retirement() {
    use std::time::{Duration, SystemTime};
    for header in [false, true] {
        for mode in 0..6 {
            let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
            let _entered = clock.enter();
            let mut ui = ui();
            prepare(&mut ui);
            let calls = Rc::new(Cell::new(0));
            let count = calls.clone();
            run(&mut ui, move |state| {
                let workspace = state.model.with_untracked(|m| m.selected.clone()).unwrap();
                state.register_content_focus(
                    workspace,
                    octarium_ui_terminal::kernel::TerminalTabs::item(10, None),
                    octarium_domain::workspace::FocusTarget::Terminal,
                    Rc::new(move || count.set(count.get() + 1)),
                );
                if header {
                    Pane::new(&state).open_terminal_binding(10);
                }
            });
            if header {
                ui.press("Panel options");
            } else {
                open_terminal(&mut ui);
            }
            let caption = start_or_attach(&ui, false);
            ui.press(&caption);
            run(&mut ui, move |state| match mode {
                0 => {
                    let b = feature_states()
                        .sessions_store()
                        .map(octarium_ui_sessions::store::rows)
                        .unwrap_or_default()[1]
                        .key
                        .clone();
                    state.select_session(b);
                    Pane::new(&state).open_terminal_binding(10);
                }
                1 => {
                    feature_states().files().window().composing.set(true);
                    feature_states().files().window().composing.set(false);
                }
                2 => {
                    feature_states()
                        .terminal()
                        .mounts()
                        .composing_for_test()
                        .set(true);
                    feature_states()
                        .terminal()
                        .mounts()
                        .composing_for_test()
                        .set(false);
                }
                3 => {
                    let overlay = octarium_ui_theme::occlusion::Lease::new();
                    batch(|| {
                        overlay.set(true);
                        overlay.set(false);
                    });
                }
                4 => feature_states()
                    .terminal()
                    .mounts()
                    .projections_for_test()
                    .update(|p| {
                        p.remove(&10);
                    }),
                _ => state
                    .model
                    .update(|m| m.service.as_mut().unwrap().epoch += 1),
            });
            clock.advance_to(clock.now() + Duration::from_secs(1));
            ui.settle();
            run(&mut ui, |state| {
                state.try_terminal_focus(10, true);
                assert!(!feature_states().terminal().focus.pending_for_test());
            });
            assert_eq!(calls.get(), 0, "header={header}, cancellation={mode}");
            assert_eq!(
                CALLS.with(Cell::get),
                1,
                "cancel focus, not the admitted terminal action"
            );
        }
    }
}

#[test]
fn released_popup_focus_still_requires_its_projected_terminal() {
    use std::time::{Duration, SystemTime};

    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut ui = ui();
    prepare(&mut ui);
    open_terminal(&mut ui);
    let caption = start_or_attach(&ui, false);
    ui.press(&caption);
    clock.advance_to(clock.now() + Duration::from_secs(1));
    ui.settle();
    run(&mut ui, |state| {
        assert!(!feature_states().terminal().focus.blocked_for_test());
        state.try_terminal_focus(10, true);
        assert!(feature_states().terminal().focus.pending_for_test());
        feature_states()
            .terminal()
            .mounts()
            .projections_for_test()
            .update(|p| {
                p.remove(&10);
            });
        state.try_terminal_focus(10, true);
        assert!(!feature_states().terminal().focus.pending_for_test());
    });
    assert_eq!(CALLS.with(Cell::get), 1);
}
