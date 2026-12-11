//! A tab may dispose its own keyed row while its drag-release callback is running.
//! Use production responders; native hit-testing/PTY delivery remain separate gates.
use crate::nsh::window::feature_states;
use std::{cell::Cell, rc::Rc};

use nsh_core::{
    EventKind, EventPayload, Point, PointerType, ROOT_ID, TouchEvent, TouchPhase, TouchPoint,
    element::{Root, reactive::Owner},
};
use octarium_domain::workspace::{FocusTarget, LayoutFocus};
use octarium_ui_terminal::view::{TerminalActions, TerminalTabState};
use octarium_ui_theme::design::dimension;

use super::*;
use octarium_ui_window::menu::tests::MenuHarness;

thread_local! {
    static ROW_OWNER: Cell<Option<Owner>> = const { Cell::new(None) };
    static LAUNCHES: Cell<usize> = const { Cell::new(0) };
    static FOCUSES: Cell<usize> = const { Cell::new(0) };
    static VERIFIED: Cell<bool> = const { Cell::new(false) };
}

#[component]
fn TerminalDragFixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    let (state, _, _) = populate(state);
    let no = computed(|| false);
    let noop: Rc<dyn Fn()> = Rc::new(|| {});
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
                        can_launch: computed(|| true),
                        can_attach: no,
                        can_close: no,
                        confirmation_open: no,
                        close_decision: computed(|| None),
                        can_confirm_close: no,
                        can_cancel_close: no,
                        confirm_close: noop.clone(),
                        cancel_close: noop.clone(),
                        launch: Rc::new(|| LAUNCHES.set(LAUNCHES.get() + 1)),
                        attach: noop.clone(),
                        close: noop,
                    },
                },
            );
        });
    let pane = Pane::new(&state);
    pane.open_terminal_binding(10);
    let items = pane.items();
    let workspace = state.model.with_untracked(|m| m.selected.clone().unwrap());
    let focused_state = state.clone();
    let focused_workspace = workspace.clone();
    state.register_content_focus(
        workspace,
        octarium_ui_terminal::kernel::TerminalTabs::item(10, None),
        FocusTarget::Terminal,
        Rc::new(move || {
            FOCUSES.set(FOCUSES.get() + 1);
            focused_state.observe_content_focus(
                &focused_workspace,
                &octarium_ui_terminal::kernel::TerminalTabs::item(10, None),
                FocusTarget::Terminal,
            );
        }),
    );
    let root = element_ref();
    let topology = state.topology;
    let projection = computed(move || {
        topology.with(|t| t.display(1600.0, 1200.0, 6.0, dimension::SPLIT_PANE_MIN))
    });
    let gap = computed(|| 6.0);
    let size = signal((1600.0, 1200.0));
    let row_state = state.clone();
    let verify_state = state.clone();
    view()
        .w(px(1800.0))
        .h(px(1400.0))
        .relative()
        .child(
            view()
                .absolute()
                .left(px(100.0))
                .top(px(80.0))
                .w(px(1600.0))
                .h(px(1200.0))
                .element_ref(&root)
                .child(each(
                    move || items.get(),
                    Clone::clone,
                    move |item, _| {
                        if item.get_untracked()
                            == octarium_ui_terminal::kernel::TerminalTabs::item(10, None)
                        {
                            ROW_OWNER.set(Some(Owner::current()));
                        }
                        gesture::tab(
                            row_state.clone(),
                            computed(|| true),
                            move || item.get_untracked(),
                            nsh_base::button()
                                .w(px(200.0))
                                .h(px(38.0))
                                .accessibility_label(format!("drag {:?}", item.get_untracked())),
                        )
                    },
                ))
                .child(gesture::overlay(
                    state,
                    root,
                    projection,
                    gap,
                    size.read_only(),
                )),
        )
        .child(view().label("verify terminal move").on_press(move || {
            let state = &verify_state;
            let workspace = state.model.with_untracked(|m| m.selected.clone().unwrap());
            let tree = state.topology.get_untracked();
            assert_eq!(tree.leaves().len(), 2);
            assert!(tree.contains(LeafId(0)) && tree.contains(LeafId(1)));
            assert_eq!(tree.active(), LeafId(1));
            let destination = Pane::new(&state.for_leaf(1));
            assert_eq!(
                destination.items().get(),
                vec![octarium_ui_terminal::kernel::TerminalTabs::item(10, None)]
            );
            assert_eq!(
                destination.selected().get(),
                Some(octarium_ui_terminal::kernel::TerminalTabs::item(10, None))
            );
            let source = Pane::new(state);
            assert_eq!(source.items().get().len(), 2);
            assert!(source.selected().get().is_some_and(|item| {
                octarium_ui_sessions::window::identity::key(&item).is_some()
            }));
            assert!(state.closes.get().requests.is_empty());
            assert_eq!(LAUNCHES.get(), 1, "drop must finish terminal activation");
            assert!(feature_states().terminal().focus.pending_for_test());
            state.try_terminal_focus(10, true);
            state.try_terminal_focus(10, true);
            assert_eq!(FOCUSES.get(), 1);
            assert!(!feature_states().terminal().focus.pending_for_test());
            assert_eq!(
                state.focused_content.get(),
                Some((
                    workspace,
                    LayoutFocus {
                        leaf: 1,
                        target: FocusTarget::Terminal
                    }
                ))
            );
            assert!(
                !ROW_OWNER.get().unwrap().is_live(),
                "source tab must be gone"
            );
            VERIFIED.set(true);
        }))
}

fn touch(app: &mut MenuHarness, phase: TouchPhase, page: (f32, f32), timestamp: f64) {
    let item = octarium_ui_terminal::kernel::TerminalTabs::item(10, None);
    let target = app.labels[&format!("drag {item:?}")];
    let wrapper = app.parents[&target];
    app.core.component_event(
        ROOT_ID,
        EventKind::Touch,
        &EventPayload::Touch(Box::new(TouchEvent {
            phase,
            timestamp,
            activated: None,
            modifiers: Default::default(),
            points: vec![TouchPoint {
                id: 7,
                target,
                path: if phase == TouchPhase::Start {
                    vec![wrapper]
                } else {
                    Vec::new()
                },
                page: Point::new(Points(page.0), Points(page.1)),
                location: Point::new(Points(10.0), Points(10.0)),
                changed: true,
                pointer_type: PointerType::Mouse,
                pressure: if matches!(phase, TouchPhase::Start | TouchPhase::Move) {
                    0.5
                } else {
                    0.0
                },
                tilt_x: 0.0,
                tilt_y: 0.0,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
        })),
    );
}

fn drag_terminal(page: (f32, f32), measured_before_release: bool) {
    ROW_OWNER.set(None);
    LAUNCHES.set(0);
    FOCUSES.set(0);
    VERIFIED.set(false);
    let mut app = MenuHarness::new(&Root::new::<TerminalDragFixture>(|| ()), 1800.0, 1400.0);
    assert!(ROW_OWNER.get().is_some());
    touch(&mut app, TouchPhase::Start, (150.0, 95.0), 16.0);
    touch(&mut app, TouchPhase::Move, page, 32.0);
    if measured_before_release {
        // Resolve measurement while the source row is still the responder;
        // release then exercises the synchronous disposal boundary.
        app.settle();
    }
    touch(&mut app, TouchPhase::End, page, 48.0);
    app.settle();
    app.press("verify terminal move");
    assert!(
        VERIFIED.get(),
        "drop or verification panicked inside the listener"
    );
}

#[test]
fn terminal_drag_finishes_activation_before_its_source_row_is_disposed() {
    for page in [
        (101.0, 680.0),
        (1699.0, 680.0),
        (900.0, 119.0),
        (900.0, 1279.0),
    ] {
        drag_terminal(page, true);
    }
}

#[test]
fn terminal_release_before_measurement_finishes_activation_once() {
    drag_terminal((1699.0, 680.0), false);
}
