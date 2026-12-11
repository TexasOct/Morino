//! Headless Core proof of the App's actual flat mounting helper. OS input,
//! native IME and accessibility acceptance remain separate gates.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use nsh_base::input;
use nsh_core::prelude::*;
use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Points, Size,
    element::{Root, reactive::create_root},
};
use octarium_ui_theme::style::dimension;
use octarium_ui_window::dock::{
    projection::*,
    tiling::{Axis, LeafId, Projection},
};

use crate::nsh::window::{ViewState, pane::projection::Pane};

type NativeInputs = Rc<RefCell<HashMap<LeafId, (ElementRef, Signal<String>)>>>;
#[derive(Clone)]
struct Probe {
    state: ViewState,
    size: Signal<(f32, f32)>,
    inputs: NativeInputs,
    projection: Memo<Projection>,
}
type Action = Box<dyn FnOnce()>;
thread_local! {
    static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
    static DRIVER: Cell<Option<NodeId>> = const { Cell::new(None) };
    static ALIVE: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}
#[component]
fn Driver() -> impl IntoElement {
    let alive = signal(true);
    ALIVE.with(|slot| slot.set(Some(alive)));
    view()
        .w_full()
        .h_full()
        .child(view().w(px(40.0)).h(px(40.0)).on_press(|| {
            let action = ACTION.with(|slot| slot.borrow_mut().take()).unwrap();
            action();
        }))
        .child(when(move || alive.get(), || TilesFixture::element(())))
}
#[component]
fn TilesFixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    let size = signal((1600.0, 1000.0));
    let projection = octarium_ui_window::dock::projection::projection(
        state.clone(),
        size,
        computed(|| dimension::BORDER),
        240.0,
    );
    let inputs = Rc::new(RefCell::new(HashMap::new()));
    PROBE.with(|slot| {
        *slot.borrow_mut() = Some(Probe {
            state: state.clone(),
            size,
            inputs: inputs.clone(),
            projection,
        })
    });
    view()
        .relative()
        .w_full()
        .h_full()
        .child(retained(state, projection, move |leaf| {
            let reference = element_ref();
            let draft = signal(String::new());
            inputs
                .borrow_mut()
                .insert(leaf.leaf_id(), (reference, draft));
            input()
                .element_ref(&reference)
                .value(move || draft.get())
                .on_change(move |text: &str| draft.set(text.into()))
                .into_element()
        }))
}
/// Dispatch assertions/mutations through a real retained component callback,
/// entering the Core's runtime rather than a second unrelated reactive graph.
fn run<T: 'static>(core: &mut Core<ApproxTextEngine>, action: impl FnOnce() -> T + 'static) -> T {
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    ACTION.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || *output.borrow_mut() = Some(action())))
    });
    let id = DRIVER
        .with(|slot| slot.get())
        .expect("mounted driver layout");
    assert!(core.component_event(id, EventKind::Press, &EventPayload::None));
    result.borrow_mut().take().expect("driver ran")
}
fn probe() -> Probe {
    PROBE.with(|p| p.borrow().clone().unwrap())
}
#[component]
fn HorizontalHandlesFixture() -> impl IntoElement {
    keyboard_handles(Axis::Horizontal)
}

#[component]
fn VerticalHandlesFixture() -> impl IntoElement {
    keyboard_handles(Axis::Vertical)
}

fn keyboard_handles(axis: Axis) -> impl IntoElement {
    use octarium_domain::settings::locale::SupportedLocale;
    use octarium_i18n::I18n;

    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    state.split_leaf(axis).unwrap();
    let gap = computed(|| dimension::BORDER);
    let projection = projection(state.clone(), signal((1600.0, 1000.0)), gap, 240.0);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    view()
        .relative()
        .w_full()
        .h_full()
        .child(handles(state, projection, gap, copy.read_only()))
}

#[test]
fn splitter_arrows_yield_to_native_editor_before_focus_cleanup() {
    use nsh_core::keymap::Keystroke;

    for (root, arrows) in [
        (Root::of::<HorizontalHandlesFixture>(), ["left", "right"]),
        (Root::of::<VerticalHandlesFixture>(), ["up", "down"]),
    ] {
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(1600.0), Points(1000.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&root);
        let initial = core.commit().unwrap();
        let grip = initial
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props } if props.focusable == Some(true) => Some(*id),
                _ => None,
            })
            .expect("mounted focusable splitter");
        core.set_states(grip, nsh_core::tailwind::state::FOCUSED);
        core.component_event(grip, EventKind::Focus, &EventPayload::None);
        let focused = core.commit().unwrap();
        let keys = focused
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Keymap(keys) => Some(keys.clone()),
                _ => None,
            })
            .expect("focused splitter installs arrow bindings");
        for arrow in arrows {
            let stroke = Keystroke::parse_with(arrow, true).unwrap();
            for repeat in [false, true] {
                assert!(
                    keys.find(stroke, false, repeat).consumed(),
                    "splitter owns {arrow}"
                );
                // AppKit already focused the NSTextView, but the engine has not
                // delivered the old splitter's Blur/removed its keymap yet.
                let editing = keys.find(stroke, true, repeat);
                assert!(
                    !editing.consumed() && editing.fired().is_none(),
                    "native editor owns {arrow}; splitter must neither consume nor resize"
                );
            }
            for modifier in ["shift", "alt", "cmd"] {
                let stroke = Keystroke::parse_with(&format!("{modifier}+{arrow}"), true).unwrap();
                assert!(
                    !keys.find(stroke, true, false).consumed(),
                    "native editor owns modified arrows"
                );
            }
        }
        core.set_states(grip, 0);
        core.component_event(grip, EventKind::Blur, &EventPayload::None);
        // NSH holds a lone Blur until the next frame to coalesce focus moves.
        core.run_frame(nsh_core::time::now());
        let mut keys = (*keys).clone();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let MountItem::Keymap(next) = item {
                    keys = (*next).clone();
                }
            }
        }
        assert!(keys.is_empty(), "blur removes the splitter claim");
    }
}

#[test]
fn flat_native_inputs_keep_ids_drafts_and_window_owned_signals_through_topology_changes() {
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1600.0), Points(1000.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Driver>(|| ()));
    let initial = core.commit().unwrap();
    let driver = initial
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("mounted driver press listener");
    DRIVER.with(|slot| slot.set(Some(driver)));
    let (first_node, second, third) = run(&mut core, || {
        let probe = probe();
        let first = probe.inputs.borrow()[&LeafId(0)];
        first.1.set("retained draft".into());
        let first_node = first.0.node().unwrap();
        // The callback-local owner dies before the new leaf is rendered.
        let (callback, second) = create_root(|| probe.state.split_leaf(Axis::Horizontal).unwrap());
        callback.dispose();
        let third = probe
            .state
            .for_leaf(second.0)
            .split_leaf(Axis::Vertical)
            .unwrap();
        assert_eq!(
            probe.state.for_leaf(second.0).selected.try_get(),
            Some(None)
        );
        (first_node, second, third)
    });
    core.commit();
    let second_node = run(&mut core, move || {
        let probe = probe();
        let input = probe.inputs.borrow()[&second];
        input.1.set("second draft".into());
        let boundary = probe
            .state
            .topology
            .get()
            .project(1600.0, 1000.0, dimension::BORDER, 240.0)
            .boundaries[0]
            .id;
        probe
            .state
            .topology
            .update(|tree| tree.resize(boundary, 0.6));
        let admitted = probe.projection.get();
        let composer =
            crate::nsh::window::tests::session_hosts::fixture_session(&probe.state, second)
                .composer;
        composer.composing().set(true);
        assert!(
            probe.state.navigation_blocked(),
            "a composing host blocks navigation"
        );
        probe.size.set((400.0, 400.0));
        assert_eq!(
            probe.projection.get(),
            admitted,
            "marked hosts must not hide on compact resize"
        );
        composer.composing().set(false);
        assert_eq!(probe.projection.get().leaves.len(), 1);
        input.0.node().unwrap()
    });
    core.commit();
    let resized = run(&mut core, || {
        let probe = probe();
        let tree = probe.state.topology.get();
        probe.size.set((1600.0, 1000.0));
        tree
    });
    core.commit();
    run(&mut core, move || {
        let probe = probe();
        assert_eq!(probe.state.topology.get(), resized);
        assert_eq!(probe.inputs.borrow()[&LeafId(0)].0.node(), Some(first_node));
        assert_eq!(probe.inputs.borrow()[&second].0.node(), Some(second_node));
        assert_eq!(probe.inputs.borrow()[&LeafId(0)].1.get(), "retained draft");
        assert_eq!(probe.inputs.borrow()[&second].1.get(), "second draft");
        let pane = Pane::new(&probe.state.for_leaf(third.0));
        pane.close_leaf_with(crate::nsh::window::closing::CloseKind::Confirm(
            Default::default(),
        ));
        let id = probe.state.closes.get().requests[0].id;
        pane.confirm_close(id).unwrap();
    });
    let batch = core.commit().unwrap();
    assert!(!batch.items.iter().any(
        |item| matches!(item, MountItem::Delete { id } if *id == first_node || *id == second_node)
    ));
    let retired_selection = run(&mut core, move || {
        let probe = probe();
        assert_eq!(probe.inputs.borrow().len(), 3);
        let selection = probe.state.for_leaf(third.0).selected;
        assert_eq!(selection.try_get(), Some(None));
        ALIVE.with(|slot| slot.get().unwrap().set(false));
        selection
    });
    core.commit();
    run(&mut core, move || {
        let probe = probe();
        assert!(retired_selection.try_get().is_none());
        assert!(probe.inputs.borrow()[&second].1.try_get().is_none());
    });
    PROBE.with(|slot| *slot.borrow_mut() = None);
}
