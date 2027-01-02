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
        f64::from(morino_ui_kit::design::typography::TERMINAL.size)
    );
    font.size = Some(20.0);
    assert_eq!(font.effective_size(), 20.0);
    font.size = Some(100.0);
    assert_eq!(font.effective_size(), 32.0);
}

#[test]
fn font_pitch_change_relayouts_the_morino_terminal_grid() {
    let mut emulator = AlacrittyEmulator::new(TerminalSize::new(40, 10), 20);
    let initial = Metrics {
        cell_width: 8.0,
        line_height: 16.0,
    };
    let pane = nsh_core::Size::new(px(320.0), px(160.0));
    assert_eq!(initial.cells(pane), (40, 10));
    let updated = Metrics {
        cell_width: 8.0,
        line_height: 20.0,
    };
    let (cols, rows) = updated.cells(pane);
    assert_eq!((cols, rows), (40, 8));
    emulator.resize(TerminalSize::new(cols as u16, rows as u16));
    assert_eq!(emulator.screen_size(), Some(TerminalSize::new(40, 8)));
}

#[test]
fn geometric_rows_mount_full_height_canvas_and_plain_rows_emit_none() {
    use nsh_core::{ApproxTextEngine, Core, MountItem, element::Root};

    let mut plain_emu = AlacrittyEmulator::new(TerminalSize::new(40, 4), 20);
    plain_emu.feed(b"hello world");
    let plain_row = plain_emu.rendered_row(0);

    let mut prompt_emu = AlacrittyEmulator::new(TerminalSize::new(40, 4), 20);
    prompt_emu.feed(
        "\x1b[38;2;163;174;210m░▒▓\x1b[48;2;163;174;210;38;2;9;12;12m \u{E711} \x1b[38;2;163;174;210;48;2;118;159;240m\u{E0B4}\x1b[0m".as_bytes(),
    );
    let prompt_row = prompt_emu.rendered_row(0);

    assert!(!row::row_needs_canvas(&plain_row, None, None));
    assert!(row::row_needs_canvas(&plain_row, None, Some(true)));
    assert!(row::row_needs_canvas(&prompt_row, None, None));

    #[component]
    fn RowHarness() -> impl IntoElement {
        let pal = row::ResolvedPalette::new(false, [None; 269]);
        let mut emu = AlacrittyEmulator::new(TerminalSize::new(40, 4), 20);
        emu.feed(
            "\x1b[38;2;163;174;210m░▒▓\x1b[48;2;163;174;210;38;2;9;12;12m x \x1b[38;2;163;174;210;48;2;118;159;240m\u{E0B4}\x1b[0m".as_bytes(),
        );
        let r = emu.rendered_row(0);
        view()
            .w(px(320.0))
            .h(px(21.0))
            .justify_center()
            .children(row::render_row(
                &r,
                "14px monospace",
                8.4,
                21.0,
                14.0,
                2.0,
                &pal,
                None,
                None,
            ))
    }

    let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(320.0), px(21.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<RowHarness>(|| ()));
    let mut frames = Vec::new();
    let mut canvas_nodes = Vec::new();
    for _ in 0..3 {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Canvas { id, .. } => canvas_nodes.push(id),
                    MountItem::Frame { id, frame } => frames.push((id, frame)),
                    _ => {}
                }
            }
        }
    }
    let canvas_frame = canvas_nodes.iter().find_map(|cid| {
        frames
            .iter()
            .rev()
            .find(|(id, _)| id == cid)
            .map(|(_, frame)| *frame)
    });
    assert!(
        canvas_frame.is_some_and(|f| f.origin.y.0 == 0.0
            && f.size.height.0 == 21.0
            && f.size.width.0 == 320.0),
        "expected full-height canvas layer: canvas_nodes={canvas_nodes:?}, frames={frames:?}"
    );
}

#[test]
fn background_runs_coalesce_and_starship_powerline_bleeds_into_matching_neighbor() {
    let pal = row::ResolvedPalette::from_theme(Theme::new(false), false, [None; 269]);
    let mut emu = AlacrittyEmulator::new(TerminalSize::new(40, 4), 20);
    emu.feed(
        "\x1b[48;2;163;174;210;38;2;9;12;12m ab \x1b[38;2;163;174;210;48;2;118;159;240m\u{E0B4}\x1b[38;2;227;229;229m hi \x1b[0m".as_bytes(),
    );
    let rendered = emu.rendered_row(0);
    let runs = row::background_runs(&rendered.cells, &pal);
    assert_eq!(runs, vec![(0, 4, [163, 174, 210]), (4, 9, [118, 159, 240])]);

    let cap_idx = rendered
        .cells
        .iter()
        .position(|c| c.c == '\u{E0B4}')
        .expect("powerline cap");
    let bleed = row::seam_bleed(&rendered.cells, cap_idx, [163, 174, 210], &pal);
    assert!(
        bleed.left,
        "cap should bleed left into matching gray segment"
    );
    assert!(!bleed.right, "cap should not bleed right into blue segment");
}

#[test]
fn block_cursor_contrast_inverts_against_light_and_dark_fills() {
    assert_eq!(row::cursor_contrast_fg([255, 255, 255]), [0, 0, 0]);
    assert_eq!(row::cursor_contrast_fg([20, 24, 32]), [255, 255, 255]);
    assert_eq!(row::snap_x(1, 8.4, 2.0), 8.5);
    assert_eq!(row::snap_x(0, 8.4, 2.0), 0.0);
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
fn inset_viewport_uses_every_complete_row_at_each_font_pitch() {
    for (height, line_height, rows, remainder) in [
        (170.0, 16.0, 10, 10.0),
        (180.0, 18.0, 10, 0.0),
        (240.0, 24.0, 10, 0.0),
        (32.0, 16.0, 2, 0.0),
    ] {
        let metrics = Metrics {
            cell_width: 8.0,
            line_height,
        };
        let size = nsh_core::Size::new(px(300.0), px(height));
        assert_eq!(metrics.cells(size).1, rows);
        assert_eq!(top_offset_height(height, rows, line_height), remainder);
    }
}

#[test]
fn grid_container_insets_desktop_and_compact_mobile_edges_equally() {
    use std::collections::HashMap;

    use nsh_core::{ApproxTextEngine, Core, MountItem, element::Root};

    use super::super::presentation::GRID_INSET;

    #[component]
    fn DesktopGridHarness() -> impl IntoElement {
        grid_container()
            .w(px(640.0))
            .h(px(170.0))
            .child(view().test_id("terminal-viewport").flex_1().w_full())
    }

    #[component]
    fn MobileGridHarness() -> impl IntoElement {
        grid_container()
            .w(px(300.0))
            .h(px(170.0))
            .child(view().test_id("terminal-viewport").flex_1().w_full())
    }

    for (width, expected_inset, mobile) in [
        (640.0, GRID_INSET, false),
        (300.0, morino_ui_kit::style::space::XS, true),
    ] {
        let size = nsh_core::Size::new(px(width), px(170.0));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_components(nsh_base::registry());
        if mobile {
            core.mount_root(&Root::new::<MobileGridHarness>(|| ()));
        } else {
            core.mount_root(&Root::new::<DesktopGridHarness>(|| ()));
        }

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

        let viewport = frames[&ids["terminal-viewport"]];
        assert_eq!(viewport.origin.x.0, expected_inset);
        assert_eq!(viewport.origin.y.0, expected_inset);
        assert_eq!(viewport.size.width.0, width - 2.0 * expected_inset);
        assert_eq!(viewport.size.height.0, 170.0 - 2.0 * expected_inset);
        assert!(!ids.contains_key("reading-fade-top"));
        assert!(!ids.contains_key("reading-fade-bottom"));
    }
}

#[test]
fn apply_touch_modifiers_transforms_ctrl_and_alt_sequences() {
    assert_eq!(apply_touch_modifiers("c", false, false), "c");
    assert_eq!(apply_touch_modifiers("c", true, false), "\x03");
    assert_eq!(apply_touch_modifiers("C", true, false), "\x03");
    assert_eq!(apply_touch_modifiers("d", true, false), "\x04");
    assert_eq!(apply_touch_modifiers(" ", true, false), "\x00");
    assert_eq!(apply_touch_modifiers("[", true, false), "\x1b");
    assert_eq!(apply_touch_modifiers("/", true, false), "\x1f");
    assert_eq!(apply_touch_modifiers("?", true, false), "\x7f");
    assert_eq!(apply_touch_modifiers("f", false, true), "\x1bf");
    assert_eq!(apply_touch_modifiers("c", true, true), "\x1b\x03");
    assert_eq!(apply_touch_modifiers("ab", true, false), "ab");
    assert_eq!(apply_touch_modifiers("ab", false, true), "\x1bab");
    assert_eq!(apply_touch_modifiers("中", true, false), "中");
    assert_eq!(grid_inset_for_width(390.0), morino_ui_kit::style::space::XS);
    assert_eq!(grid_inset_for_width(1024.0), GRID_INSET);
}

#[test]
fn nsh_terminal_palette_provides_high_contrast_light_and_dark_ansi() {
    let light = nsh_terminal_palette(false);
    let dark = nsh_terminal_palette(true);
    assert!(light.foreground.is_some());
    assert!(dark.foreground.is_some());
    assert_eq!(light.background, None);
    assert_eq!(dark.background, None);
    let light_ansi = light.ansi.expect("light ANSI palette");
    let dark_ansi = dark.ansi.expect("dark ANSI palette");
    assert!(
        light_ansi.0[7].l < 0.45 && light_ansi.0[15].l < 0.30,
        "light-mode ANSI white/bright-white must remain readable on light canvas: {:?}, {:?}",
        light_ansi.0[7],
        light_ansi.0[15]
    );
    assert!(
        dark_ansi.0[7].l > 0.70 && dark_ansi.0[15].l > 0.90,
        "dark-mode ANSI white/bright-white must remain bright on dark canvas: {:?}, {:?}",
        dark_ansi.0[7],
        dark_ansi.0[15]
    );
    assert_ne!(light.foreground, dark.foreground);
}

#[test]
fn estimate_terminal_size_handles_valid_and_degenerate_bounds() {
    use nsh_core::{ApproxTextEngine, Core, element::Root};

    thread_local! {
        static RESULT: std::cell::RefCell<Option<(
            crate::runtime::TerminalSize,
            crate::runtime::TerminalSize,
            crate::runtime::TerminalSize,
            crate::runtime::TerminalSize,
        )>> = const { std::cell::RefCell::new(None) };
    }

    #[component]
    fn Fixture() -> impl IntoElement {
        let font = TerminalFont {
            family: Some("monospace".into()),
            size: Some(13.0),
            ..TerminalFont::default()
        };
        RESULT.with(|slot| {
            *slot.borrow_mut() = Some((
                estimate_terminal_size([0.0, 0.0, 0.0, 0.0], &font),
                estimate_terminal_size([0.0, 0.0, f32::NAN, 500.0], &font),
                estimate_terminal_size([0.0, 0.0, 10.0, 10.0], &font),
                estimate_terminal_size([0.0, 0.0, 1200.0, 800.0], &font),
            ));
        });
        view()
    }

    let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(1200.0), px(800.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Fixture>(|| ()));
    core.run_component_tasks();
    core.commit();

    let (zero, nan, tiny, large) = RESULT
        .with(|slot| slot.borrow_mut().take())
        .expect("result");
    let default = crate::runtime::TerminalSize::default();
    assert_eq!(zero, default);
    assert_eq!(nan, default);
    assert_eq!(tiny, default);
    assert!(large.columns > 80 && large.rows > 24);
}

#[test]
fn submit_resize_rejects_until_custody_is_ready_and_retries_without_losing_sequence() {
    use std::sync::Arc;

    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::workspace::{WorkspaceId, WorkspaceTerminalId};

    use crate::{
        controller::{TerminalController, TerminalScope},
        pty::{Pty, PtyOpen, PtyRead, PtyStatus},
        runtime::TerminalSize,
    };

    struct SimplePty;
    impl Pty for SimplePty {
        fn id(&self) -> u64 {
            1
        }
        fn mapped_cursor(&self) -> u64 {
            0
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            Ok(PtyRead {
                bytes: Vec::new(),
                next: 0,
                status: PtyStatus::Running,
                gap: false,
                replay_prelude: Vec::new(),
                program_status: None,
                agent: None,
                focus_owned: true,
                size: None,
            })
        }
        fn write(&self, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn resize(&self, _: TerminalSize) -> Result<(), String> {
            Ok(())
        }
        fn close(&self) -> Result<(), String> {
            Ok(())
        }
    }
    struct SimpleOpener;
    impl PtyOpen for SimpleOpener {
        fn open_terminal(
            &self,
            _: TerminalSize,
            _: &WorkspaceTerminalId,
        ) -> Result<Box<dyn Pty>, String> {
            Ok(Box::new(SimplePty))
        }
        fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
            Ok(Box::new(SimplePty))
        }
    }

    let controller = TerminalController::start().unwrap();
    let scope = TerminalScope::new(
        WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        std::env::temp_dir(),
        WorkspaceTerminalId::new(),
    );
    controller.launch(1, scope, Arc::new(SimpleOpener)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !controller
        .latest()
        .is_some_and(|v| v.state == crate::controller::TerminalState::Running)
    {
        assert!(Instant::now() < deadline, "mock PTY did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    let generation = controller.generation();
    let held_lease = controller.try_claim_pointer(generation, u64::MAX).unwrap();

    let worker = Worker::start(controller.clone()).unwrap();
    let _cleanup = worker.stop_guard();
    let mut frame = None;
    while frame.is_none() {
        assert!(Instant::now() < deadline, "worker did not publish frame");
        if let Some(update) = worker.poll()
            && let Some(notice) = update.frame
        {
            frame = mailbox::resolve(notice);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let frame = frame.unwrap();
    let make_resize = || Event {
        mount: frame.mount,
        sequence: 1,
        generation: frame.generation,
        stroke_revision: 0,
        command: Command::Resize {
            rows: 40,
            columns: 120,
            width: 8,
            height: 18,
        },
    };
    assert!(
        !worker.submit_resize(make_resize()),
        "resize must be rejected while another mount owns pointer custody"
    );
    drop(held_lease);

    let mut admitted = false;
    while !admitted {
        assert!(Instant::now() < deadline, "resize retry did not succeed");
        admitted = worker.submit_resize(make_resize());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(admitted, "same sequence must remain usable after rejection");
}

#[test]
fn fresh_replay_and_live_burst_constants_cover_initial_frames() {
    let stream = Stream::default();
    stream.reset(b"hello");
    stream.append(&vec![b'x'; 48 * 1024]);
    let marker = stream.marker();
    assert_eq!(marker.epoch, 1);
    assert!(!marker.snapshot);
    assert!(marker.len <= DIRECT_REPLAY_MAX_BYTES);

    // Coalesce reads across > 32 KiB chunks in one live budget.
    let mut offset = 0;
    let mut total = 0;
    let mut pending = Vec::new();
    loop {
        let read = stream.read(marker.epoch, offset, false);
        pending.extend_from_slice(&read.bytes);
        total += read.bytes.len();
        offset = read.offset;
        if read.bytes.is_empty() || total >= LIVE_CATCH_UP_BYTES {
            break;
        }
    }
    assert_eq!(pending.len(), marker.len);
    assert!(total > 32 * 1024);
}

#[test]
fn recycled_list_cells_follow_position_index_when_scrolling() {
    use std::collections::HashMap;

    use nsh_core::{ApproxTextEngine, Core, MountItem, ViewKind, element::Root};

    fn drain_text(
        core: &mut Core<ApproxTextEngine>,
        texts: &mut HashMap<NodeId, String>,
        list_id: &mut Option<NodeId>,
    ) {
        for _ in 0..6 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::Create {
                            id,
                            kind: ViewKind::Scroll,
                        } if list_id.is_none() => {
                            *list_id = Some(id);
                        }
                        MountItem::Text { id, text, .. } => {
                            texts.insert(id, text.text.clone());
                        }
                        MountItem::Remove { id } => {
                            texts.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    #[component]
    fn ListRecycleHarness() -> impl IntoElement {
        let mut emu = AlacrittyEmulator::new(TerminalSize::new(40, 6), 200);
        let mut transcript = String::new();
        for i in 0..120 {
            transcript.push_str(&format!("row-{i:03}"));
            if i + 1 < 120 {
                transcript.push_str("\r\n");
            }
        }
        emu.feed(transcript.as_bytes());
        let emu = Rc::new(RefCell::new(emu));
        let shell = Arc::default();
        let rev = signal(0u64);
        let cursor_on = signal(true);
        let sink_focused = signal(false);
        let composition = signal(None::<String>);
        let cursor_state = computed(move || None);
        let caret_row_col = computed(move || None);
        let measured = computed(move || Metrics {
            cell_width: 8.0,
            line_height: 21.0,
        });
        let font = computed(TerminalFont::default);
        let font_css = computed(move || css(&font.get()));
        let palette = computed(move || Rc::new(row::ResolvedPalette::new(false, [None; 269])));
        let ctx = ListRowContext {
            emu: emu.clone(),
            shell,
            rev,
            cursor_on,
            sink_focused,
            composition,
            focus: None,
            cursor_state,
            caret_row_col,
            measured,
            font,
            font_css,
            palette,
        };
        let count = move || {
            rev.get();
            emu.borrow().line_count()
        };
        list(count, move |at: Position| build_list_row(ctx.clone(), at))
            .alignment(ListAlignment::Bottom)
            .estimated_item_size(px(21.0))
            .w(px(320.0))
            .h(px(126.0))
    }

    let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(320.0), px(126.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ListRecycleHarness>(|| ()));

    let mut texts = HashMap::new();
    let mut list_id = None;
    drain_text(&mut core, &mut texts, &mut list_id);
    let list_id = list_id.expect("virtualized list scroll view");
    assert!(
        texts.values().any(|t| t == "row-119"),
        "expected bottom row-119 on initial mount, got: {texts:?}"
    );

    // Scroll to the top so recycled bottom cells are rebound to low indices.
    core.set_scroll_offset(list_id, point(px(0.0), px(0.0)), u32::MAX);
    drain_text(&mut core, &mut texts, &mut Some(list_id));
    assert!(
        texts.values().any(|t| t == "row-000"),
        "expected top row-000 after scrolling up, got: {texts:?}"
    );
    assert!(
        !texts.values().any(|t| t == "row-119"),
        "recycled cell kept stale row-119 at top of scrollback: {texts:?}"
    );

    // Scroll back to the bottom (120 * 21 - 126 = 2394).
    core.set_scroll_offset(list_id, point(px(0.0), px(2394.0)), u32::MAX);
    drain_text(&mut core, &mut texts, &mut Some(list_id));
    assert!(
        texts.values().any(|t| t == "row-119"),
        "expected bottom row-119 after scrolling back down, got: {texts:?}"
    );
}

#[test]
fn oversized_icons_spill_or_scale_without_negative_letter_spacing() {
    use super::super::emulator::{RenderedCell, RenderedRow, RenderedStyle, UnderlineStyle};

    let pal = row::ResolvedPalette::from_theme(Theme::new(true), true, [None; 269]);
    let cell_width = 8.4_f32;
    let base_size = 14.0_f32;
    let cell = |col: u16, width: u8, c: char, style: RenderedStyle| RenderedCell {
        col,
        width,
        c,
        zerowidth: None,
        style,
    };
    // Proportional font-size model for unknown oversized icons.
    let measure = |g: &str, sz: f32, _b: bool, _i: bool| -> f32 {
        let scale = sz / base_size;
        match g {
            "①" | "②" | "★" | "⚙" => 14.0 * scale,
            "🚀" => 19.0 * scale,
            "中" => 16.8 * scale,
            " " => 8.4 * scale,
            _ if g.is_ascii() => 8.4 * scale,
            _ => 18.0 * scale,
        }
    };

    // 1. Unknown icon followed by space spills cleanly without negative letter_spacing.
    let spilled = RenderedRow {
        columns: 20,
        cells: vec![
            cell(0, 1, 'a', RenderedStyle::default()),
            cell(1, 1, '①', RenderedStyle::default()),
            cell(2, 1, ' ', RenderedStyle::default()),
            cell(3, 1, '(', RenderedStyle::default()),
        ],
    };
    let segs = row::build_segments(&spilled, cell_width, base_size, &pal, None, measure);
    assert!(segs.iter().all(|s| s.spacing >= 0.0));
    let icon_seg = segs
        .iter()
        .find(|s| s.runs.first().is_some_and(|r| r.text == "①"))
        .expect("standalone icon segment");
    assert_eq!(icon_seg.x, cell_width);
    assert_eq!(icon_seg.spacing, 0.0);
    assert_eq!(icon_seg.runs.len(), 2);
    assert_eq!(icon_seg.runs[1].text, " ");
    assert!(icon_seg.runs[1].style.font_size_hundredths.is_some());
    assert_eq!(icon_seg.runs[0].style.font_size_hundredths, None);
    let copied: String = segs
        .iter()
        .flat_map(|s| s.runs.iter().map(|r| r.text.as_str()))
        .collect();
    assert_eq!(copied, "a① (");

    // 2. Icon wider than 2 cells followed by space scales down to fit the 2-cell spill slot.
    let huge = RenderedRow {
        columns: 20,
        cells: vec![
            cell(0, 1, '🚀', RenderedStyle::default()),
            cell(1, 1, ' ', RenderedStyle::default()),
            cell(2, 1, 'x', RenderedStyle::default()),
        ],
    };
    let segs = row::build_segments(&huge, cell_width, base_size, &pal, None, measure);
    assert!(segs.iter().all(|s| s.spacing >= 0.0));
    let rocket = &segs[0];
    assert_eq!(rocket.runs.len(), 2);
    let sz = rocket.runs[0].style.font_size_hundredths.expect("scaled") as f32 / 100.0;
    assert!(sz < base_size);
    assert!(measure("🚀", sz, false, false) <= 2.0 * cell_width);

    // 3. Packed icons, last column, underline, cursor, and mismatched bg NEVER spill.
    let ul = RenderedStyle {
        underline: UnderlineStyle::Single,
        ..RenderedStyle::default()
    };
    let bg = RenderedStyle {
        bg: Some(nsh_base::TerminalColor::Rgb(40, 50, 60)),
        ..RenderedStyle::default()
    };
    let cases = [
        // Packed adjacent oversized icons followed by text.
        RenderedRow {
            columns: 20,
            cells: vec![
                cell(0, 1, '①', RenderedStyle::default()),
                cell(1, 1, '②', RenderedStyle::default()),
                cell(2, 1, 'x', RenderedStyle::default()),
            ],
        },
        // Last column in viewport.
        RenderedRow {
            columns: 2,
            cells: vec![
                cell(0, 1, 'x', RenderedStyle::default()),
                cell(1, 1, '①', RenderedStyle::default()),
            ],
        },
        // Underlined icon followed by space.
        RenderedRow {
            columns: 10,
            cells: vec![
                cell(0, 1, '★', ul),
                cell(1, 1, ' ', RenderedStyle::default()),
            ],
        },
        // Icon followed by space with different background.
        RenderedRow {
            columns: 10,
            cells: vec![
                cell(0, 1, '⚙', bg),
                cell(1, 1, ' ', RenderedStyle::default()),
            ],
        },
    ];
    for case in &cases {
        let segs = row::build_segments(case, cell_width, base_size, &pal, None, measure);
        assert!(segs.iter().all(|s| s.spacing >= 0.0));
        for seg in &segs {
            for run in &seg.runs {
                if matches!(run.text.as_str(), "①" | "②" | "★" | "⚙") {
                    assert_eq!(seg.runs.len(), 1, "must not consume neighbor");
                    let sz = run.style.font_size_hundredths.expect("scaled") as f32 / 100.0;
                    assert!(
                        measure(&run.text, sz, false, false) <= cell_width * 1.01,
                        "{} exceeded 1 cell at {sz}pt",
                        run.text
                    );
                }
            }
        }
    }

    // Under block cursor: must not spill.
    let under_cursor = RenderedRow {
        columns: 10,
        cells: vec![
            cell(0, 1, '①', RenderedStyle::default()),
            cell(1, 1, ' ', RenderedStyle::default()),
        ],
    };
    let cursor = Some(row::CursorPaint {
        cursor: super::super::emulator::RenderedCursor {
            col: 0,
            row: 0,
            shape: alacritty_terminal::vte::ansi::CursorShape::Block,
            wide: false,
        },
        focused: true,
        visible: true,
    });
    let segs = row::build_segments(&under_cursor, cell_width, base_size, &pal, cursor, measure);
    assert_eq!(segs[0].runs.len(), 1);
    assert!(segs[0].runs[0].style.font_size_hundredths.is_some());

    // 4. Oversized 2-cell glyph scales strictly inside 2 cells; exact CJK stays unscaled.
    let wide = RenderedRow {
        columns: 10,
        cells: vec![
            cell(0, 2, '中', RenderedStyle::default()),
            cell(2, 2, '🚀', RenderedStyle::default()),
        ],
    };
    let segs = row::build_segments(&wide, cell_width, base_size, &pal, None, measure);
    assert!(segs.iter().all(|s| s.spacing >= 0.0));
    assert_eq!(segs[0].runs[0].style.font_size_hundredths, None);
    let sz = segs[1].runs[0].style.font_size_hundredths.expect("scaled") as f32 / 100.0;
    assert!(measure("🚀", sz, false, false) <= 2.0 * cell_width * 1.01);

    // 5. Implicit empty trailing column inside viewport also allows spill without inventing a space.
    let trailing_empty = RenderedRow {
        columns: 20,
        cells: vec![cell(0, 1, '①', RenderedStyle::default())],
    };
    let segs = row::build_segments(&trailing_empty, cell_width, base_size, &pal, None, measure);
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].runs.len(), 1);
    assert_eq!(segs[0].runs[0].text, "①");
    assert_eq!(segs[0].runs[0].style.font_size_hundredths, None);
    assert_eq!(segs[0].spacing, 0.0);
}

#[test]
fn estimate_terminal_size_for_body_uses_grid_inset_and_reserves_touch_keys() {
    use nsh_core::{ApproxTextEngine, Core, element::Root};

    thread_local! {
        static RESULT: std::cell::RefCell<Option<(
            crate::runtime::TerminalSize,
            crate::runtime::TerminalSize,
        )>> = const { std::cell::RefCell::new(None) };
    }

    #[component]
    fn BodySizeFixture() -> impl IntoElement {
        let font = TerminalFont {
            family: Some("monospace".into()),
            size: Some(14.0),
            ..TerminalFont::default()
        };
        let pane = nsh_core::Size::new(px(640.0), px(400.0));
        RESULT.with(|slot| {
            *slot.borrow_mut() = Some((
                estimate_terminal_size_for_body(pane, false, &font),
                estimate_terminal_size_for_body(pane, true, &font),
            ));
        });
        view()
    }

    let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(640.0), px(400.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<BodySizeFixture>(|| ()));
    core.run_component_tasks();
    core.commit();

    let (without_bar, with_bar) = RESULT
        .with(|slot| slot.borrow_mut().take())
        .expect("result");
    assert_eq!(without_bar.columns, with_bar.columns);
    assert!(with_bar.rows < without_bar.rows);
}
