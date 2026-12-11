//! Actual tab context/header menus over retained session resources and geometry.
//! These headless interactions do not substitute for native pointer/IME testing.
use crate::nsh::window::feature_states;
use octarium_ui_theme::style::dimension;

mod boundaries;
mod rename;
mod terminal;

use nsh_core::{EventKind, EventPayload, element::Root};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_window::dock::tiling::LeafId;

use super::*;
use octarium_ui_window::menu::tests::MenuHarness;

use crate::nsh::window::drag;

type Action = Box<dyn FnOnce(ViewState, Signal<(f32, f32)>)>;
thread_local! {
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
    static CONNECTION: RefCell<Option<crate::runtime::Connection>> = const { RefCell::new(None) };
}

#[component]
fn Fixture() -> impl IntoElement {
    let occlusion = octarium_ui_theme::occlusion::Occlusion::install();
    let connection = CONNECTION.with(|connection| connection.borrow_mut().take());
    let state = ViewState::fixture_unavailable();
    state.model.update(|m| {
        m.connected = true;
        m.service = Some(ServiceId {
            backend: BackendId::parse("tab-drag").unwrap(),
            epoch: 7,
        });
    });
    crate::nsh::window::states::mount_test_window(&state);
    let (mut state, _, _) = drag::tests::populate(state);
    // Keep the established retained-tab fixture resources. Command admission is
    // tested separately with a genuinely acquired observation; these tests only
    // open/cancel the production menu form and must not request new sessions.
    state.connection = connection.map(Rc::new);
    terminal::install(&state);
    let focus_state = state.clone();
    effect(move || {
        focus_state.update_terminal_focus_blockers(occlusion, false);
    });
    let pane = Pane::new(&state);
    let layout = Layout::new(&state, &pane);
    let root = element_ref();
    let topology = state.topology;
    let size = signal((1600.0, 1000.0));
    let projection = computed(move || {
        topology.with(|t| {
            let (width, height) = size.get();
            t.display(width, height, dimension::BORDER, dimension::SPLIT_PANE_MIN)
        })
    });
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let drive = state.clone();
    view()
        .element_ref(&root)
        .relative()
        .w_full()
        .h_full()
        .child(text(move || {
            format!("native-occluded:{}", occlusion.blocked())
        }))
        .child(tabs(
            state.clone(),
            layout,
            pane,
            computed(|| true),
            copy.read_only(),
        ))
        .child(
            nsh_base::button()
                .accessibility_label("Drive tab commands")
                .on_press(move || {
                    ACTION.with(|a| a.borrow_mut().take().unwrap())(drive.clone(), size)
                }),
        )
        .child(crate::nsh::ui::shell::naming::naming(
            state.clone(),
            copy.read_only(),
        ))
        .child(drag::overlay(
            state,
            root,
            projection,
            computed(|| dimension::BORDER),
            size.read_only(),
        ))
}
pub(in crate::nsh::ui::dock::tabs) fn ui() -> MenuHarness {
    MenuHarness::without_motion(&Root::new::<Fixture>(|| ()), 1600.0, 1000.0)
}
pub(in crate::nsh::ui::dock::tabs) fn run(
    ui: &mut MenuHarness,
    action: impl FnOnce(ViewState) + 'static,
) {
    // Framework handlers catch panics; return assertions to the Rust test.
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    ACTION.with(|a| {
        *a.borrow_mut() = Some(Box::new(move |state, _| {
            *output.borrow_mut() = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || action(state),
            )));
        }));
    });
    ui.press("Drive tab commands");
    let result = result.borrow_mut().take().expect("tab test action ran");
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
fn open(ui: &mut MenuHarness, session: &str, keyboard: bool) {
    let label = ui
        .labels
        .keys()
        .find(|label| label.starts_with(&format!("Open session {session}")))
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "actual accessible session tab; labels={:?}",
                ui.labels.keys().collect::<Vec<_>>()
            )
        });
    open_label(ui, &label, keyboard);
}
fn open_label(ui: &mut MenuHarness, label: &str, keyboard: bool) {
    let mut host = ui.labels[label];
    ui.focus(host);
    while !ui.context_hosts.contains(&host) {
        host = ui.parents[&host];
    }
    // NSH's adopted slot listener opens the menu even though the button's
    // unrelated return flag is false. Assert the mounted inventory instead.
    ui.core.component_event(
        host,
        EventKind::ContextMenu,
        &EventPayload::ContextMenu(nsh_core::ContextMenuEvent::new(
            nsh_core::Point::new(px(4.0), px(5.0)),
            nsh_core::Point::new(px(44.0), px(85.0)),
            Default::default(),
            (!keyboard).then_some(nsh_core::PointerType::Mouse),
        )),
    );
    ui.settle();
    assert!(ui.menu_items().contains("Close tab"));
}

#[test]
fn secondary_and_keyboard_menus_capture_inactive_tab_without_activating_or_creating() {
    for keyboard in [false, true] {
        let mut ui = ui();
        assert!(
            ui.texts
                .values()
                .any(|text| text == "native-occluded:false")
        );
        open(&mut ui, "a", keyboard);
        assert!(ui.texts.values().any(|text| text == "native-occluded:true"));
        assert_eq!(ui.menu_items().len(), 6);
        assert!(ui.accessibility[&ui.labels["Rename…"]].state.disabled);
        for label in ui.menu_items() {
            assert_eq!(ui.image_count(ui.labels[&label]), 2);
        }
        run(&mut ui, |state| {
            assert_eq!(
                state.selected.get_untracked().unwrap().session,
                SessionId::new("b")
            );
            assert_eq!(
                feature_states()
                    .sessions_store()
                    .map(octarium_ui_sessions::store::len)
                    .unwrap_or_default(),
                2
            );
            assert_eq!(state.session_hosts().len(), 2);
            assert_eq!(state.topology.get_untracked().leaves().len(), 1);
            assert!(state.closes.get_untracked().requests.is_empty());
        });
        ui.press("Close tab");
        run(&mut ui, |state| {
            let queue = state.closes.get_untracked();
            assert_eq!(queue.requests.len(), 1);
            assert_eq!(queue.requests[0].capture.resources.len(), 1);
            let Some(key) = octarium_ui_sessions::window::identity::key(
                &queue.requests[0].capture.resources[0].0,
            ) else {
                panic!("must close the captured session");
            };
            assert_eq!(key.session, SessionId::new("a"));
            assert_eq!(
                state.selected.get_untracked().unwrap().session,
                SessionId::new("b")
            );
            assert_eq!(
                state.session_hosts().len(),
                2,
                "no optimistic resource close"
            );
        });
    }
}

#[test]
fn all_four_context_splits_move_only_the_captured_existing_session_and_keep_its_host() {
    for caption in [
        "Move tab into a new pane on the left",
        "Move tab into a new pane on the right",
        "Move tab into a new pane above",
        "Move tab into a new pane below",
    ] {
        let mut ui = ui();
        let original = Rc::new(RefCell::new(None));
        let output = original.clone();
        run(&mut ui, move |state| {
            *output.borrow_mut() = Some(
                state
                    .session_hosts()
                    .into_iter()
                    .find(|h| h.id.key.session == SessionId::new("a"))
                    .unwrap(),
            );
        });
        open(&mut ui, "a", false);
        assert!(!ui.accessibility[&ui.labels[caption]].state.disabled);
        ui.press(caption);
        let original = original.borrow().clone().unwrap();
        run(&mut ui, move |state| {
            assert_eq!(state.topology.get_untracked().leaves().len(), 2);
            let source = Pane::new(&state.for_leaf(0));
            let source_items = source.items().get_untracked();
            assert_eq!(source_items.len(), 1);
            assert!(
                octarium_ui_sessions::window::identity::key(&source_items[0])
                    .is_some_and(|key| key.session == SessionId::new("b"))
            );
            let target = state
                .topology
                .get_untracked()
                .leaves()
                .into_iter()
                .find(|id| *id != LeafId(0))
                .unwrap();
            let moved = Pane::new(&state.for_leaf(target.0)).items().get_untracked();
            assert_eq!(
                moved,
                vec![octarium_ui_sessions::window::identity::item(
                    &original.id.key.clone()
                )]
            );
            assert_eq!(
                state.for_leaf(target.0).selected_host().unwrap().id,
                original.id
            );
            assert!(original.live());
            assert_eq!(state.session_hosts().len(), 2);
            assert_eq!(
                feature_states()
                    .sessions_store()
                    .map(octarium_ui_sessions::store::len)
                    .unwrap_or_default(),
                2
            );
            assert!(state.closes.get_untracked().requests.is_empty());
        });
    }
}

// #[test]
// fn queued_context_callbacks_refuse_replaced_incarnation_authority_or_membership() {
//     for mode in 0..4 {
//         let mut ui = ui();
//         open(&mut ui, "a", false);
//         let close = ui.labels["Close tab"];
//         let split = ui.labels["Move tab into a new pane on the right"];
//         run(&mut ui, move |state| match mode {
//             0 => if let Some(signal) = feature_states().sessions_store() {
//             0 =>     signal.update(|store| {
//                 store.rows[0].incarnation = Some(2);
//             });
//             0 => }
//                 }
//             }),
//         });
//         for id in [close, split] {
//             ui.core
//                 .component_event(id, EventKind::Press, &EventPayload::None);
//             ui.settle();
//         }
//         run(&mut ui, |state| {
//             assert!(state.closes.get_untracked().requests.is_empty());
//             assert_eq!(state.topology.get_untracked().leaves().len(), 1);
//             assert_eq!(feature_states().sessions_store().map(octarium_ui_sessions::store::len).unwrap_or_default(), 2);
//         });
//     }
// }

#[test]
fn header_inventory_uses_the_same_move_commands_and_rejects_a_stale_selection_transaction() {
    let mut ui = ui();
    ui.press("Panel options");
    let move_right = ui.labels["Move tab into a new pane on the right"];
    assert!(!ui.accessibility[&move_right].state.disabled);
    run(&mut ui, |state| {
        let a = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default()[0]
            .key
            .clone();
        state.select_session(a);
    });
    assert!(ui.accessibility[&move_right].state.disabled);
    ui.core
        .component_event(move_right, EventKind::Press, &EventPayload::None);
    ui.settle();
    run(&mut ui, |state| {
        assert_eq!(state.topology.get_untracked().leaves().len(), 1);
        assert_eq!(
            state.selected.get_untracked().unwrap().session,
            SessionId::new("a")
        );
    });
}
