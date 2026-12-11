//! Retained binding identity and live eligibility, without starting a PTY.
use crate::nsh::window::feature_states;
use std::cell::Cell;

use octarium_ui_terminal::view::{TerminalActions, TerminalTabState};

use super::*;

mod focus;

thread_local! {
    static ELIGIBLE: RefCell<Option<Signal<bool>>> = const { RefCell::new(None) };
    static CALLS: Cell<u32> = const { Cell::new(0) };
}
pub(super) fn install(state: &ViewState) {
    let eligible = signal(true);
    ELIGIBLE.with(|value| *value.borrow_mut() = Some(eligible));
    CALLS.with(|calls| calls.set(0));
    let no = computed(|| false);
    let yes = computed(move || eligible.get());
    let noop: Rc<dyn Fn()> = Rc::new(|| {});
    let action: Rc<dyn Fn()> = Rc::new(move || {
        if eligible.get() {
            CALLS.with(|calls| calls.set(calls.get() + 1));
        }
    });
    feature_states()
        .terminal()
        .mounts()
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
                        can_launch: yes,
                        can_attach: yes,
                        can_close: no,
                        confirmation_open: no,
                        close_decision: computed(|| None),
                        can_confirm_close: no,
                        can_cancel_close: no,
                        confirm_close: noop.clone(),
                        cancel_close: noop.clone(),
                        launch: action.clone(),
                        attach: action,
                        close: noop,
                    },
                },
            );
        });
}
fn prepare(ui: &mut MenuHarness) {
    run(ui, |state| {
        Pane::new(&state).open_terminal_binding(10);
        let b = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default()[1]
            .key
            .clone();
        state.select_session(b);
    });
}
fn open_terminal(ui: &mut MenuHarness) {
    let label = ui
        .labels
        .keys()
        .find(|label| label.starts_with("Terminal · "))
        .cloned()
        .expect("retained binding tab");
    open_label(ui, &label, false);
}
fn start_or_attach(ui: &MenuHarness, attach: bool) -> String {
    ui.menu_items()
        .into_iter()
        .find(|caption| {
            if attach {
                caption.starts_with("Reconnect")
            } else {
                caption.starts_with("Start")
            }
        })
        .expect("terminal command")
}

#[test]
fn terminal_eligibility_revocation_never_activates_the_inactive_tab() {
    for attach in [false, true] {
        let mut ui = ui();
        prepare(&mut ui);
        open_terminal(&mut ui);
        let caption = start_or_attach(&ui, attach);
        let command = ui.labels[&caption];
        assert!(!ui.accessibility[&command].state.disabled);
        run(&mut ui, |_| {
            ELIGIBLE.with(|value| value.borrow().unwrap().set(false))
        });
        assert!(ui.accessibility[&command].state.disabled);
        ui.core
            .component_event(command, EventKind::Press, &EventPayload::None);
        ui.settle();
        assert_eq!(CALLS.with(Cell::get), 0);
        run(&mut ui, |state| {
            assert!(state.primary_surface.get_untracked());
            assert_eq!(
                state.selected.get_untracked().unwrap().session,
                SessionId::new("b")
            );
            assert!(state.closes.get_untracked().requests.is_empty());
        });
    }
}

#[test]
fn eligible_terminal_action_activates_only_its_captured_binding_once() {
    for attach in [false, true] {
        let mut ui = ui();
        prepare(&mut ui);
        open_terminal(&mut ui);
        let caption = start_or_attach(&ui, attach);
        ui.press(&caption);
        assert_eq!(CALLS.with(Cell::get), 1);
        run(&mut ui, |state| {
            assert!(!state.primary_surface.get_untracked());
            assert_eq!(
                Pane::new(&state).selected().get_untracked(),
                Some(octarium_ui_terminal::kernel::TerminalTabs::item(10, None))
            );
            assert_eq!(
                feature_states()
                    .terminal()
                    .mounts()
                    .projections_for_test()
                    .with_untracked(|p| p[&10].request),
                10
            );
            assert_eq!(state.session_hosts().len(), 2);
        });
    }
}

#[test]
fn explicit_terminal_command_hands_focus_over_only_after_its_popup_exits() {
    use std::time::{Duration, SystemTime};
    for header in [false, true] {
        for attach in [false, true] {
            let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
            let _entered = clock.enter();
            let mut ui = ui();
            prepare(&mut ui);
            let calls = Rc::new(Cell::new(0));
            let count = calls.clone();
            run(&mut ui, move |state| {
                let workspace = state.model.with_untracked(|m| m.selected.clone()).unwrap();
                let observed = state.clone();
                let w = workspace.clone();
                state.register_content_focus(
                    workspace,
                    octarium_ui_terminal::kernel::TerminalTabs::item(10, None),
                    octarium_domain::workspace::FocusTarget::Terminal,
                    Rc::new(move || {
                        count.set(count.get() + 1);
                        observed.observe_content_focus(
                            &w,
                            &octarium_ui_terminal::kernel::TerminalTabs::item(10, None),
                            octarium_domain::workspace::FocusTarget::Terminal,
                        );
                    }),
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
            assert_eq!(calls.get(), 0, "opening never requests native focus");
            let caption = start_or_attach(&ui, attach);
            ui.press(&caption);
            assert_eq!(CALLS.with(Cell::get), 1);
            clock.advance_to(clock.now() + Duration::from_secs(1));
            ui.settle();
            run(&mut ui, |state| state.try_terminal_focus(10, true));
            assert_eq!(
                calls.get(),
                1,
                "the explicit command survives only its own popup exit"
            );
            run(&mut ui, |state| state.try_terminal_focus(10, true));
            assert_eq!(
                calls.get(),
                1,
                "native acknowledgement consumes focus exactly once"
            );
        }
    }
}

#[test]
fn retired_terminal_projection_or_binding_cannot_inherit_an_old_menu() {
    for remove_projection in [false, true] {
        let mut ui = ui();
        prepare(&mut ui);
        open_terminal(&mut ui);
        let close = ui.labels["Close tab"];
        let split = ui.labels["Move tab into a new pane on the right"];
        let start = ui.labels[&start_or_attach(&ui, false)];
        run(&mut ui, move |state| {
            if remove_projection {
                feature_states()
                    .terminal()
                    .mounts()
                    .projections_for_test()
                    .update(|p| {
                        p.remove(&10);
                    });
            } else {
                state.placements.update(|p| {
                    for destination in p.destinations.values_mut() {
                        destination.items.retain(|item| {
                            item != &octarium_ui_terminal::kernel::TerminalTabs::item(10, None)
                        });
                    }
                });
            }
        });
        for id in [close, split, start] {
            ui.core
                .component_event(id, EventKind::Press, &EventPayload::None);
            ui.settle();
        }
        assert_eq!(CALLS.with(Cell::get), 0);
        run(&mut ui, |state| {
            assert_eq!(state.topology.get_untracked().leaves().len(), 1);
            assert!(state.closes.get_untracked().requests.is_empty());
            assert!(state.primary_surface.get_untracked());
        });
    }
}

#[test]
fn valid_terminal_move_keeps_binding_and_never_launches_another_process() {
    let mut ui = ui();
    prepare(&mut ui);
    run(&mut ui, |_state| {
        // Moving an existing process must not launch another. Main also supports
        // activating an unstarted terminal on move; owner_lifetime covers that.
        let running = computed(|| TerminalTabState::Running);
        feature_states()
            .terminal()
            .mounts()
            .projections_for_test()
            .update(|projections| {
                projections.get_mut(&10).unwrap().state = running;
            });
    });
    open_terminal(&mut ui);
    assert!(ui.accessibility[&ui.labels["Rename…"]].state.disabled);
    ui.press("Move tab into a new pane on the right");
    assert_eq!(CALLS.with(Cell::get), 0);
    run(&mut ui, |state| {
        assert_eq!(state.topology.get_untracked().leaves().len(), 2);
        let target = state
            .topology
            .get_untracked()
            .leaves()
            .into_iter()
            .find(|id| *id != LeafId(0))
            .unwrap();
        let pane = Pane::new(&state.for_leaf(target.0));
        assert_eq!(
            pane.items().get_untracked(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(10, None)]
        );
        assert_eq!(
            pane.selected().get_untracked(),
            Some(octarium_ui_terminal::kernel::TerminalTabs::item(10, None))
        );
        assert_eq!(
            feature_states()
                .terminal()
                .mounts()
                .projections_for_test()
                .with_untracked(|p| p[&10].request),
            10
        );
        assert_eq!(state.session_hosts().len(), 2);
        assert!(state.closes.get_untracked().requests.is_empty());
    });
}
