//! Menus expose the captured move's availability and revoke during IME.
use super::*;
use crate::nsh::window::feature_states;

fn resize(ui: &mut MenuHarness, width: f32, height: f32) {
    ACTION.with(|a| *a.borrow_mut() = Some(Box::new(move |_, size| size.set((width, height)))));
    ui.press("Drive tab commands");
}

#[test]
fn starting_composition_closes_the_context_menu_and_ending_it_does_not_reopen() {
    for terminal in [false, true] {
        let mut ui = ui();
        open(&mut ui, "a", true);
        let old_close = ui.labels["Close tab"];
        run(&mut ui, move |_state| {
            if terminal {
                feature_states()
                    .terminal()
                    .mounts()
                    .composing_for_test()
                    .set(true);
            } else {
                feature_states().files().window().composing.set(true);
            }
        });
        assert!(ui.menu_items().is_empty());
        run(&mut ui, move |_state| {
            if terminal {
                feature_states()
                    .terminal()
                    .mounts()
                    .composing_for_test()
                    .set(false);
            } else {
                feature_states().files().window().composing.set(false);
            }
        });
        assert!(ui.menu_items().is_empty());
        ui.core
            .component_event(old_close, EventKind::Press, &EventPayload::None);
        ui.settle();
        run(&mut ui, |state| {
            assert!(state.closes.get_untracked().requests.is_empty())
        });
        open(&mut ui, "a", false);
        assert!(ui.menu_items().contains("Close tab"));
    }
}

#[test]
fn ime_navigation_guard_does_not_dim_dock_tabs_or_panel_menus() {
    let mut ui = ui();
    let mut copy = I18n::new(SupportedLocale::EnUs);
    let tab = ui
        .labels
        .iter()
        .find(|(label, _)| label.starts_with("Open session a"))
        .unwrap()
        .1;
    let targets = [
        *tab,
        ui.labels[&copy.tr(MessageId::ShellAddTab, &[])],
        ui.labels[&copy.tr(MessageId::WorkspacePanelOptions, &[])],
    ];
    let opacity = targets.map(|id| ui.styles[&id].opacity);
    run(&mut ui, |_state| {
        feature_states().files().window().composing.set(true)
    });
    for (id, opacity) in targets.into_iter().zip(opacity) {
        assert!(ui.accessibility[&id].state.disabled);
        assert_eq!(ui.styles[&id].opacity, opacity, "IME dimmed {id:?}");
    }
    run(&mut ui, |_state| {
        feature_states().files().window().composing.set(false)
    });
    for (id, opacity) in targets.into_iter().zip(opacity) {
        assert!(!ui.accessibility[&id].state.disabled);
        assert_eq!(ui.styles[&id].opacity, opacity);
    }
}

#[test]
fn minimum_geometry_disables_only_the_directions_that_would_make_an_undersized_pane() {
    let mut ui = ui();
    resize(&mut ui, dimension::SPLIT_PANE_MIN * 1.5, 1000.0);
    open(&mut ui, "a", false);
    let horizontal = [
        "Move tab into a new pane on the left",
        "Move tab into a new pane on the right",
    ]
    .map(|caption| ui.labels[caption]);
    for id in horizontal {
        assert!(ui.accessibility[&id].state.disabled);
    }
    for caption in [
        "Move tab into a new pane above",
        "Move tab into a new pane below",
    ] {
        assert!(!ui.accessibility[&ui.labels[caption]].state.disabled);
    }
    for id in horizontal {
        ui.core
            .component_event(id, EventKind::Press, &EventPayload::None);
        ui.settle();
    }
    run(&mut ui, |state| {
        assert_eq!(state.topology.get_untracked().leaves().len(), 1)
    });
}

#[test]
fn changed_selection_placement_or_geometry_disables_the_original_transaction_without_recapture() {
    for mode in 0..3 {
        let mut ui = ui();
        open(&mut ui, "a", false);
        let split = ui.labels["Move tab into a new pane on the right"];
        assert!(!ui.accessibility[&split].state.disabled);
        ACTION.with(|a| {
            *a.borrow_mut() = Some(Box::new(move |state, size| match mode {
                0 => {
                    let a = feature_states()
                        .sessions_store()
                        .map(octarium_ui_sessions::store::rows)
                        .unwrap_or_default()[0]
                        .key
                        .clone();
                    state.select_session(a);
                }
                1 => state.placements.update(|p| {
                    for destination in p.destinations.values_mut() {
                        destination.items.swap(0, 1);
                    }
                }),
                _ => size.set((1500.0, 1000.0)),
            }))
        });
        ui.press("Drive tab commands");
        assert!(ui.accessibility[&split].state.disabled);
        ui.core
            .component_event(split, EventKind::Press, &EventPayload::None);
        ui.settle();
        run(&mut ui, |state| {
            assert_eq!(state.topology.get_untracked().leaves().len(), 1)
        });
    }
}
