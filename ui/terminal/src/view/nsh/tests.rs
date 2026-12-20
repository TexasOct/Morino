use std::time::Duration;

use super::*;

#[test]
fn natural_metrics_distinguish_compact_and_roomy_fonts() {
    assert_eq!(line_height(13.8, 13.0, 1.0, 2.0), 14.0);
    assert_eq!(line_height(17.1, 13.0, 1.0, 2.0), 17.5);
    assert_eq!(line_height(20.0, 18.0, 1.25, 2.0), 25.0);
    assert_eq!(line_height(f32::NAN, 8.0, 1.0, 1.0), 8.0);
    let mut font = TerminalFont::default();
    assert_eq!(
        font.effective_size(),
        f64::from(octarium_ui_kit::design::typography::CODE.size)
    );
    font.size = Some(20.0);
    assert_eq!(font.effective_size(), 20.0);
    font.size = Some(100.0);
    assert_eq!(font.effective_size(), 32.0);
}

#[test]
fn font_pitch_change_relayouts_the_retained_nsh_terminal() {
    use nsh_core::{
        ApproxTextEngine, Core,
        element::{JsEvent, Root},
    };

    thread_local! {
        static RESIZES: std::cell::RefCell<Vec<(u32, u32)>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    #[component]
    fn Fixture() -> impl IntoElement {
        let pitch = signal(Metrics {
            cell_width: 8.0,
            line_height: 16.0,
        });
        let measured = computed(move || pitch.get());
        let inset = relayout_inset(measured);
        view()
            .w_full()
            .h_full()
            .label("resize fixture")
            .on_press(move || pitch.update(|pitch| pitch.line_height = 20.0))
            .child(
                Terminal::element(TerminalProps {
                    scrollback: Prop::new(20),
                    font_family: Prop::new(Some("monospace".into())),
                    font_size: Prop::new(px(13.0)),
                    line_height: Prop::bind(move || px(pitch.get().line_height)),
                    accessibility_label: Prop::new(None),
                    cursor_class: Prop::new(None),
                    cursor_style: Prop::new(Default::default()),
                    cursor_blink: Prop::new(false),
                    read_only: Prop::new(false),
                    palette: Prop::new(None),
                    send_composing: Prop::new(false),
                })
                .on_event(|event: &TerminalEvent| {
                    if let TerminalEvent::Resize(cols, rows) = *event {
                        RESIZES.with(|resizes| resizes.borrow_mut().push((cols, rows)));
                    }
                })
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .pt(move || px(inset.get()))
                .mt(move || px(-inset.get())),
            )
    }
    fn flush(core: &mut Core<ApproxTextEngine>) {
        for _ in 0..5 {
            core.run_component_tasks();
            core.commit();
            let mut events = Vec::new();
            core.take_events(&mut events);
            for event in events {
                match event {
                    JsEvent::Event(id, kind, payload) => {
                        core.component_event(id, kind, &payload);
                    }
                    JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        core.component_layout(host, id, &listener, frame);
                    }
                    _ => {}
                }
            }
        }
    }
    let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(320.0), px(160.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Fixture>(|| ()));
    let root = core
        .commit()
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            nsh_core::MountItem::ViewProps { id, props }
                if props.accessibility.label.as_deref() == Some("resize fixture") =>
            {
                Some(id)
            }
            _ => None,
        })
        .expect("fixture root");
    flush(&mut core);
    assert_eq!(
        RESIZES.with(|r| r.borrow().last().map(|size| size.1)),
        Some(10)
    );
    assert!(core.component_event(
        root,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    flush(&mut core);
    std::thread::sleep(Duration::from_millis(100));
    flush(&mut core);
    assert_eq!(
        RESIZES.with(|r| r.borrow().last().map(|size| size.1)),
        Some(8)
    );
}

#[test]
fn fractional_wheel_steps_carry_until_one_line() {
    assert_eq!(wheel_steps(0.4, 0.0), (0, 0.4));
    assert_eq!(wheel_steps(0.7, 0.4).0, 1);
    assert_eq!(wheel_steps(-2.9, 0.0).0, -2);
    assert_eq!(wheel_steps(1_000.0, 0.0).0, 20);
}

#[test]
fn a_pointer_maps_to_a_clamped_screen_cell() {
    let metrics = Metrics {
        cell_width: 10.0,
        line_height: 20.0,
    };
    let at = |x: f32, y: f32| cell_at_position(point(px(x), px(y)), metrics, 0.0, 80, 24);
    assert_eq!(at(0.0, 0.0), (0, 0));
    assert_eq!(at(25.0, 45.0), (2, 2));
    // Past the edges the report stays inside the screen.
    assert_eq!(at(10_000.0, 10_000.0), (79, 23));
    assert_eq!(at(-5.0, -5.0), (0, 0));
    // Non-zero top offset shifts pointer mapping to the bottom-aligned grid.
    assert_eq!(
        cell_at_position(point(px(25.0), px(10.0)), metrics, 10.0, 80, 24),
        (2, 0)
    );
    assert_eq!(
        cell_at_position(point(px(25.0), px(50.0)), metrics, 10.0, 80, 24),
        (2, 2)
    );
    // A degenerate metrics report still yields a valid cell.
    let zero = Metrics {
        cell_width: 0.0,
        line_height: 0.0,
    };
    assert_eq!(
        cell_at_position(point(px(3.0), px(4.0)), zero, 0.0, 80, 24),
        (0, 0)
    );
}

#[test]
fn a_fresh_grid_replays_only_after_its_geometry_matches_the_controller() {
    let node = 7;
    // The new component has not reported any layout yet.
    assert_eq!(
        replay_geometry(node, None, None, Some((24, 80, 8, 18))),
        None
    );
    // A resize event from the previous node cannot unlock the new one.
    assert_eq!(
        replay_geometry(node, Some(6), Some((100, 30)), Some((30, 100, 8, 18))),
        None
    );
    // A collapsed viewport keeps the emulator at its default 80x24.
    assert_eq!(
        replay_geometry(node, Some(node), Some((1, 1)), Some((30, 100, 8, 18))),
        None
    );
    // The new grid settled, but the controller still holds the old size.
    assert_eq!(
        replay_geometry(node, Some(node), Some((100, 30)), Some((24, 80, 8, 18))),
        None
    );
    assert_eq!(
        replay_geometry(node, Some(node), Some((100, 30)), Some((30, 100, 8, 18))),
        Some((100, 30))
    );
    // Without a published controller size the fresh grid must wait too.
    assert_eq!(
        replay_geometry(node, Some(node), Some((100, 30)), None),
        None
    );
}

#[test]
fn bottom_fade_meets_default_last_row_without_overlap() {
    use std::collections::HashMap;

    use nsh_core::{ApproxTextEngine, Core, MountItem, element::Root};
    use octarium_ui_kit::{design::dimension, style::reading_edge_fades_with_bottom};

    use super::super::presentation::GRID_INSET;

    for (pane_height, line_height, expected_top, expected_last_row_end, expected_fade) in [
        (170.0_f32, 16.0_f32, 10.0_f32, 154.0_f32, 16.0_f32),
        (180.0, 18.0, 0.0, 162.0, 18.0),
        (240.0, 24.0, 0.0, 216.0, 18.0),
    ] {
        let metrics = Metrics {
            cell_width: 8.0,
            line_height,
        };
        let pane_size = nsh_core::Size::new(px(300.0), px(pane_height));
        let (_, viewport_rows) = metrics.cells(pane_size);
        let live_rows = pty_rows(viewport_rows);
        let top_offset = top_offset_height(pane_height, viewport_rows, line_height);
        let last_row_end = top_offset + live_rows as f32 * line_height;
        let fade = bottom_fade_height(Some(pane_size), metrics);

        assert_eq!(top_offset, expected_top);
        assert_eq!(last_row_end, expected_last_row_end);
        assert_eq!(fade, expected_fade);
        assert!(
            last_row_end <= pane_height - fade,
            "default last row must not sit under bottom fade: last_row_end={last_row_end} fade_top={}",
            pane_height - fade
        );
    }

    assert_eq!(
        bottom_fade_height(
            Some(nsh_core::Size::new(px(300.0), px(32.0))),
            Metrics {
                cell_width: 8.0,
                line_height: 16.0,
            },
        ),
        0.0
    );

    #[component]
    fn TerminalFadeHarness() -> impl IntoElement {
        let pane_height = 170.0_f32;
        let line_height = 16.0_f32;
        let pane_size = nsh_core::Size::new(px(300.0), px(pane_height));
        let metrics = Metrics {
            cell_width: 8.0,
            line_height,
        };
        view()
            .flex_col()
            .w(px(300.0))
            .h(px(pane_height))
            .px(px(GRID_INSET))
            .child(
                view()
                    .test_id("full-height-viewport")
                    .relative()
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0))
                    .children(reading_edge_fades_with_bottom(move || {
                        bottom_fade_height(Some(pane_size), metrics)
                    })),
            )
    }

    let size = nsh_core::Size::new(px(300.0), px(170.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<TerminalFadeHarness>(|| ()));

    let mut ids: HashMap<String, NodeId> = HashMap::new();
    let mut frames: HashMap<NodeId, nsh_core::Bounds<Points>> = HashMap::new();
    for _ in 0..4 {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(test_id) = props.test_id {
                            ids.insert(test_id.to_string(), id);
                        }
                    }
                    MountItem::Frame { id, frame } => {
                        frames.insert(id, frame);
                    }
                    _ => {}
                }
            }
        }
    }

    let viewport = frames[&ids["full-height-viewport"]];
    let top = frames[&ids["reading-fade-top"]];
    let bottom = frames[&ids["reading-fade-bottom"]];

    assert_eq!(viewport.origin.y.0, 0.0);
    assert_eq!(viewport.size.height.0, 170.0);
    assert_eq!(top.origin.y.0, 0.0);
    assert_eq!(top.size.height.0, dimension::READING_FADE_TOP);
    assert_eq!(bottom.origin.y.0, 154.0);
    assert_eq!(bottom.size.height.0, 16.0);
    assert_eq!(bottom.origin.y.0 + bottom.size.height.0, 170.0);
}
