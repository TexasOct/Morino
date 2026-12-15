use std::time::Duration;

use nsh_core::{element::Root, prelude::*};

use super::presentation::{CapturedClips, Clips, capture_clips, install};
use crate::nsh::harness::Harness;

fn content(regional: bool) -> AnyElement {
    if regional {
        install(Default::default());
    }
    let outer = element_ref();
    let inner = element_ref();
    view()
        .w_full()
        .h_full()
        .child(
            view()
                .element_ref(&outer)
                .relative()
                .w(px(300.))
                .max_w(percentage(1.0))
                .h(px(180.))
                .p(px(10.))
                .child(octarium_ui_kit::native::clip_scope(
                    outer,
                    || 12.,
                    move || {
                        view()
                            .element_ref(&inner)
                            .relative()
                            .w(px(260.))
                            .max_w(percentage(1.0))
                            .h(px(140.))
                            .p(px(10.))
                            .child(octarium_ui_kit::native::clip_scope(
                                inner,
                                || 0.,
                                || {
                                    octarium_ui_kit::native::present(
                                        native("coverage-probe")
                                            .prop("sentinel", serde_json::json!(7)),
                                        view().w(px(200.)).max_w(percentage(1.0)).h(px(100.)),
                                        |native| native.w(px(200.)).h(px(100.)),
                                    )
                                },
                            ))
                            .into_element()
                    },
                )),
        )
        .into_element()
}

#[component]
fn Regional() -> impl IntoElement {
    content(true)
}
#[component]
fn DefaultHost() -> impl IntoElement {
    content(false)
}

thread_local! {
    static OWNER_CHECKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[component]
fn OwnerScopes() -> impl IntoElement {
    install(Default::default());
    let owner = Owner::current();
    let inherited = Clips(vec![computed(|| Some([0., 0., 600., 400., 0.]))]);
    provide_context(inherited);
    let outer = element_ref();
    let inner = element_ref();
    let _ = octarium_ui_kit::native::clip_scope(
        outer,
        || 12.,
        move || {
            assert_eq!(Owner::current(), owner);
            assert_eq!(use_context::<Clips>().unwrap().0.len(), 2);
            let _ = octarium_ui_kit::native::clip_scope(
                inner,
                || 0.,
                move || {
                    assert_eq!(Owner::current(), owner);
                    assert_eq!(use_context::<Clips>().unwrap().0.len(), 3);
                    view().into_element()
                },
            );
            assert_eq!(use_context::<Clips>().unwrap().0.len(), 2);
            view().into_element()
        },
    );
    assert_eq!(use_context::<Clips>().unwrap().0.len(), 1);

    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        octarium_ui_kit::native::clip_scope(
            outer,
            || 0.,
            || {
                panic!("test clip construction failure");
            },
        )
    }));
    assert!(failed.is_err());
    assert_eq!(Owner::current(), owner);
    assert_eq!(use_context::<Clips>().unwrap().0.len(), 1);
    OWNER_CHECKED.with(|checked| checked.set(true));
    view()
}

#[test]
fn clip_context_preserves_owner_and_restores_after_nested_scopes_and_unwind() {
    OWNER_CHECKED.with(|checked| checked.set(false));
    let _app = Harness::new(&Root::new::<OwnerScopes>(|| ()), 600., 400.);
    assert!(OWNER_CHECKED.with(|checked| checked.get()));
}

#[test]
fn gpui_endpoint_has_no_hitbox_area_but_retains_slot_props_and_nested_clips() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut app = Harness::new(&Root::new::<Regional>(|| ()), 600., 400.);
    clock.advance_to(clock.now() + Duration::from_millis(20));
    app.settle();
    let (&id, _) = app
        .components
        .iter()
        .find(|(_, name)| name.as_str() == "coverage-probe")
        .unwrap();
    let frame = app.frames[&id];
    assert_eq!([frame.size.width.0, frame.size.height.0], [0., 0.]);
    let slot = app.frames[&app.parents[&id]];
    assert_eq!([slot.size.width.0, slot.size.height.0], [200., 100.]);
    let props = &app.component_props[&id];
    assert_eq!(props["sentinel"], 7);
    let layout = &props["gpuiLayout"];
    assert_eq!(layout["bounds"], serde_json::json!([20., 20., 200., 100.]));
    assert_eq!(
        layout["clips"],
        serde_json::json!([[-20., -20., 300., 180., 12.], [-10., -10., 260., 140., 0.]])
    );
    assert_eq!(layout["holes"], serde_json::json!([]));
}

#[test]
fn resizing_the_slot_updates_coverage_without_remounting_the_native_endpoint() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut app = Harness::new(&Root::new::<Regional>(|| ()), 600., 400.);
    clock.advance_to(clock.now() + Duration::from_millis(40));
    app.settle();
    let (&id, _) = app
        .components
        .iter()
        .find(|(_, name)| *name == "coverage-probe")
        .unwrap();

    for (window_width, slot_width, outer_width) in [(180., 140., 180.), (600., 200., 300.)] {
        app.core
            .set_viewport(nsh_core::Size::new(px(window_width), px(400.)));
        app.settle();
        clock.advance_to(clock.now() + Duration::from_millis(40));
        app.settle();
        assert_eq!(app.components[&id], "coverage-probe");
        let size = app.frames[&id].size;
        assert_eq!([size.width.0, size.height.0], [0., 0.]);
        let layout = &app.component_props[&id]["gpuiLayout"];
        assert_eq!(
            layout["bounds"],
            serde_json::json!([20., 20., slot_width, 100.])
        );
        assert_eq!(
            layout["clips"][0],
            serde_json::json!([-20., -20., outer_width, 180., 12.])
        );
    }
}

#[component]
fn MenuCoverage() -> impl IntoElement {
    install(Default::default());
    octarium_ui_kit::occlusion::Occlusion::install();
    let open = signal(false);
    let popup = octarium_ui_kit::occlusion::Popup::new();
    view()
        .w_full()
        .h_full()
        .child(
            nsh_base::button()
                .accessibility_label("close")
                .on_press(move || {
                    open.set(false);
                }),
        )
        .child(octarium_ui_kit::native::present(
            native("coverage-probe"),
            view().w(px(400.)).h(px(200.)),
            |n| n,
        ))
        .child(
            popup
                .menu()
                .trigger(
                    nsh_base::button()
                        .accessibility_label("open")
                        .child(text("Open")),
                )
                .on_open_change(move |event: &nsh_base::MenuEvent| {
                    if let nsh_base::MenuEvent::OpenChange(value, _) = event {
                        popup.open_change(*value);
                        open.set(*value);
                    }
                })
                .open(move || open.get())
                .popup_class("transition-opacity duration-200")
                .popup_ending_class("opacity-0")
                .child(nsh_base::menu_item().child(text("Action"))),
        )
}

#[test]
fn actual_menu_publishes_bounded_coverage_through_exit_then_releases_it() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut app = Harness::new(&Root::new::<MenuCoverage>(|| ()), 600., 400.);
    let (&id, _) = app
        .components
        .iter()
        .find(|(_, name)| name.as_str() == "coverage-probe")
        .unwrap();
    assert_eq!(
        app.component_props[&id]["gpuiLayout"]["holes"],
        serde_json::json!([])
    );
    app.press("open");
    clock.advance_to(clock.now() + Duration::from_millis(20));
    app.settle();
    assert_eq!(
        app.component_props[&id]["gpuiLayout"]["inputBlocked"],
        false
    );
    let holes = app.component_props[&id]["gpuiLayout"]["holes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(holes.len(), 1);
    assert!(holes[0][2].as_f64().unwrap() > 0.);
    assert!(holes[0][3].as_f64().unwrap() > 0.);
    assert!(
        holes[0][2].as_f64().unwrap() < 400.,
        "a menu is not a whole-window cover"
    );
    app.press("close");
    assert_eq!(
        app.component_props[&id]["gpuiLayout"]["holes"],
        serde_json::json!(holes)
    );
    clock.advance_to(clock.now() + Duration::from_millis(250));
    app.settle();
    assert_eq!(
        app.component_props[&id]["gpuiLayout"]["holes"],
        serde_json::json!([])
    );
}

#[component]
fn DeferredClips() -> impl IntoElement {
    install(Default::default());
    let rows = signal(Vec::<u32>::new());
    let viewport = element_ref();
    view()
        .w_full()
        .h_full()
        .child(
            nsh_base::button()
                .accessibility_label("add retained row")
                .on_press(move || rows.set(vec![1])),
        )
        .child(
            view()
                .element_ref(&viewport)
                .relative()
                .w(px(300.))
                .h(px(180.))
                .child(octarium_ui_kit::native::clip_scope(
                    viewport,
                    || 12.,
                    move || {
                        let clips = capture_clips();
                        each(
                            move || rows.get(),
                            |id| *id,
                            move |_, _| {
                                let owner = Owner::current();
                                let _clips = clips.as_ref().map(CapturedClips::enter);
                                let node = octarium_ui_kit::native::present(
                                    native("deferred-probe"),
                                    view().w(px(200.)).h(px(100.)),
                                    |n| n,
                                );
                                assert_eq!(
                                    Owner::current(),
                                    owner,
                                    "clip capture cannot replace the retained row owner"
                                );
                                node
                            },
                        )
                        .into_element()
                    },
                )),
        )
}

#[test]
fn delayed_retained_rows_capture_ancestor_clips_without_a_wrapper_owner() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut app = Harness::new(&Root::new::<DeferredClips>(|| ()), 600., 400.);
    assert!(!app.components.values().any(|name| name == "deferred-probe"));
    app.press("add retained row");
    clock.advance_to(clock.now() + Duration::from_millis(20));
    app.settle();
    let (&id, _) = app
        .components
        .iter()
        .find(|(_, name)| name.as_str() == "deferred-probe")
        .unwrap();
    assert_eq!(
        app.component_props[&id]["gpuiLayout"]["clips"],
        serde_json::json!([[0., 0., 300., 180., 12.]])
    );
    let original = id;
    app.press("add retained row");
    app.settle();
    assert_eq!(
        app.components
            .iter()
            .find(|(_, name)| name.as_str() == "deferred-probe")
            .map(|(id, _)| *id),
        Some(original)
    );
}

#[test]
fn default_host_keeps_original_native_geometry_without_gpui_props() {
    let app = Harness::new(&Root::new::<DefaultHost>(|| ()), 600., 400.);
    let (&id, _) = app
        .components
        .iter()
        .find(|(_, name)| name.as_str() == "coverage-probe")
        .unwrap();
    let frame = app.frames[&id];
    assert_eq!([frame.size.width.0, frame.size.height.0], [200., 100.]);
    assert_eq!(app.component_props[&id]["sentinel"], 7);
    assert!(!app.component_props[&id].contains_key("gpuiLayout"));
}

#[test]
fn repeated_placement_is_noop_but_scale_and_size_changes_apply() {
    use nsh_platform_gpui::gpui::{Bounds, point, px, size};

    use crate::nsh::framework::gpui::native::placement::Placement;

    let logical = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(200.)));
    let mut p = Placement::default();
    assert!(p.bounds_changed(logical.to_device_pixels(1.)));
    assert!(p.size_changed([300., 200.]));
    for _ in 0..1000 {
        assert!(!p.bounds_changed(logical.to_device_pixels(1.)));
        assert!(!p.size_changed([300., 200.]));
    }
    assert!(p.bounds_changed(logical.to_device_pixels(2.)));
    assert!(
        p.size_changed([300., 200.]),
        "parent update requires child-frame correction"
    );
    assert!(!p.size_changed([300., 200.]));
    assert!(p.size_changed([301., 200.]));
}

#[test]
fn fractional_scale_transition_reapplies_child_frame_even_while_hidden() {
    use nsh_platform_gpui::gpui::{Bounds, point, px, size};

    use crate::nsh::framework::gpui::native::placement::Placement;

    let logical = Bounds::new(point(px(0.), px(0.)), size(px(300.3), px(200.3)));
    let requested = [300.3, 200.3];
    let mut p = Placement::default();
    // Mirrors Host ordering: parent bounds first, then child frame, then
    // visibility. Parent autoresizing can mutate the child in between.
    for scale in [1., 2., 1.] {
        assert!(p.bounds_changed(logical.to_device_pixels(scale)));
        assert!(p.size_changed(requested));
        assert!(!p.bounds_changed(logical.to_device_pixels(scale)));
        assert!(!p.size_changed(requested));
    }
    assert!(p.visibility_changed(true));
    assert!(p.visibility_changed(false));
    assert!(p.bounds_changed(logical.to_device_pixels(2.)));
    assert!(p.size_changed(requested));
    assert!(p.visibility_changed(true));
    assert!(!p.bounds_changed(logical.to_device_pixels(2.)));
    assert!(!p.size_changed(requested));
}

#[test]
fn lifecycle_ledger_distinguishes_wrapper_drop_from_deferred_removal() {
    use crate::nsh::framework::gpui::native::lifecycle::{Event, Ledger};
    let ledger = Ledger::default();
    for event in [
        Event::HostCreated,
        Event::SurfaceCreated,
        Event::HostDropped,
        Event::SurfaceDropped,
        Event::RemovalScheduled,
    ] {
        ledger.record(event);
    }
    assert_eq!(ledger.snapshot(), [1, 1, 1, 1, 1, 0, 0, 0]);
    ledger.record(Event::Removed);
    assert_eq!(ledger.snapshot(), [1, 1, 1, 1, 1, 1, 0, 0]);
    ledger.record(Event::RemoveFailed);
    ledger.record(Event::WindowUnavailable);
    assert_eq!(ledger.snapshot(), [1, 1, 1, 1, 1, 1, 1, 1]);
}

#[test]
fn visibility_transitions_do_not_destroy_placement() {
    use crate::nsh::framework::gpui::native::placement::Placement;

    let mut p = Placement::default();
    assert!(!p.visibility_changed(false)); // New surfaces start hidden.
    assert!(p.visibility_changed(true));
    assert!(!p.visibility_changed(true));
    assert!(p.visibility_changed(false));
    assert!(!p.visibility_changed(false));
    assert!(p.visibility_changed(true));
}
