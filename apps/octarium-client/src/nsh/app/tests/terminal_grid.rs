//! The in-tree terminal grid renders the frame's cells as text.
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_core::{element::Root, prelude::*};
use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::workspace::{WorkspaceId, WorkspaceTerminalId};
use octarium_ui_terminal::{
    controller::{TerminalController, TerminalScope},
    pty::{Pty, PtyOpen, PtyRead, PtyStatus},
    runtime::TerminalSize,
    view::{TerminalLeaf, terminal_body},
};

use octarium_ui_window::menu::tests::MenuHarness;

#[derive(Default)]
struct Lane {
    output: Mutex<Vec<u8>>,
    writes: Mutex<Vec<Vec<u8>>>,
    resizes: Mutex<Vec<TerminalSize>>,
}

struct MemoryPty(Arc<Lane>);

impl Pty for MemoryPty {
    fn id(&self) -> u64 {
        7
    }
    fn mapped_cursor(&self) -> u64 {
        0
    }
    fn read(&self, cursor: u64) -> Result<PtyRead, String> {
        let bytes: Vec<u8> = self.0.output.lock().unwrap().drain(..).collect();
        Ok(PtyRead {
            next: cursor + bytes.len() as u64,
            bytes,
            gap: false,
            replay_prelude: vec![],
            status: PtyStatus::Running,
            program_status: None,
            agent: None,
        })
    }
    fn write(&self, bytes: &[u8]) -> Result<(), String> {
        self.0.writes.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn resize(&self, size: TerminalSize) -> Result<(), String> {
        self.0.resizes.lock().unwrap().push(size);
        Ok(())
    }
    fn close(&self) -> Result<(), String> {
        Ok(())
    }
}

struct Opener(Arc<Lane>);

impl PtyOpen for Opener {
    fn open_terminal(
        &self,
        _: TerminalSize,
        _: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String> {
        Ok(Box::new(MemoryPty(self.0.clone())))
    }
    fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
        Err("never".into())
    }
}

struct Fixture {
    controller: TerminalController,
    scope: TerminalScope,
    opener: Arc<Opener>,
    touch_keys: bool,
}

thread_local! {
    static FIXTURE: RefCell<Option<Fixture>> = const { RefCell::new(None) };
    static SINK: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

#[component]
fn GridFixture() -> impl IntoElement {
    let fixture = FIXTURE.with(|fixture| fixture.borrow_mut().take()).unwrap();
    let touch_keys = fixture.touch_keys;
    let leaf = TerminalLeaf::new(fixture.controller, fixture.scope, fixture.opener)
        .with_focus(octarium_ui_terminal::view::TerminalFocus {
            register: Rc::new(|focus| SINK.with(|sink| *sink.borrow_mut() = Some(focus))),
            focused: Rc::new(|| {}),
            is_focused: Rc::new(|| true),
            content_focused: Rc::new(|| true),
        })
        .with_touch_keys(computed(move || touch_keys));
    let locale = RefCell::new(octarium_i18n::I18n::new(Default::default()));
    let copy: octarium_ui_terminal::view::TerminalPageCopy = Rc::new(move |message| {
        octarium_ui_terminal::view::localize_terminal_page_text(&mut locale.borrow_mut(), message)
    });
    terminal_body(leaf, None, copy)
}

#[test]
fn compact_terminal_touch_keys_write_to_the_same_pty() {
    let lane = Arc::new(Lane::default());
    let controller = TerminalController::start().unwrap();
    let scope = TerminalScope::new(
        WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        std::env::temp_dir(),
        WorkspaceTerminalId::new(),
    );
    let opener = Arc::new(Opener(lane.clone()));
    controller.launch(1, scope.clone(), opener.clone()).unwrap();
    FIXTURE.with(|fixture| {
        *fixture.borrow_mut() = Some(Fixture {
            controller: controller.clone(),
            scope,
            opener,
            touch_keys: true,
        });
    });
    let mut app = MenuHarness::new(&Root::new::<GridFixture>(|| ()), 320.0, 400.0);
    let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::new(Some(
        "fixture paste".into(),
    )));
    app.core.set_clipboard(Some(clipboard));
    for _ in 0..160 {
        std::thread::sleep(Duration::from_millis(10));
        app.settle();
        if app.labels.contains_key("Escape") && !lane.resizes.lock().unwrap().is_empty() {
            break;
        }
    }
    let keys = [
        "Escape",
        "Tab",
        "Hold Control for terminal shortcuts",
        "Up arrow",
        "Paste into terminal",
    ];
    for key in keys {
        let id = app.labels[key];
        let bounds = app.core.measure(id).unwrap().frame;
        assert!(
            bounds.size.width.0 >= 36.0 && bounds.size.height.0 >= 36.0,
            "{key}: {bounds:?}"
        );
        app.press(key);
    }
    let expected: &[&[u8]] = &[b"\x1b", b"\t", b"\x1b[1;5A", b"fixture paste"];
    for _ in 0..160 {
        std::thread::sleep(Duration::from_millis(10));
        app.settle();
        if lane.writes.lock().unwrap().len() >= expected.len() {
            break;
        }
    }
    let writes = lane.writes.lock().unwrap().clone();
    controller.dispose();
    assert_eq!(writes, expected);
}

#[component]
fn GridWithOtherFocus() -> impl IntoElement {
    view()
        .size_full()
        .child(GridFixture::element(()))
        .child(view().absolute().focusable(true).test_id("other-focus"))
}

#[test]
fn terminal_keeps_static_rows_when_focus_returns_after_transient_layout() {
    let lane = Arc::new(Lane::default());
    let controller = TerminalController::start().unwrap();
    let scope = TerminalScope::new(
        WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        std::env::temp_dir(),
        WorkspaceTerminalId::new(),
    );
    let opener = Arc::new(Opener(lane.clone()));
    controller.launch(1, scope.clone(), opener.clone()).unwrap();
    FIXTURE.with(|fixture| {
        *fixture.borrow_mut() = Some(Fixture {
            controller: controller.clone(),
            scope,
            opener,
            touch_keys: false,
        });
    });
    let mut app = MenuHarness::new(&Root::new::<GridWithOtherFocus>(|| ()), 640.0, 326.0);
    let settle = |app: &mut MenuHarness| {
        for _ in 0..24 {
            std::thread::sleep(Duration::from_millis(12));
            app.settle();
        }
    };
    settle(&mut app);
    let sink = *app.inputs.keys().next().expect("mounted input sink");
    let sibling = app.test_ids["other-focus"];
    app.focus(sink);
    lane.output
        .lock()
        .unwrap()
        .extend_from_slice(b"\x1b[?1049h\x1b[5;1Hstatic label");
    let has_text = |app: &MenuHarness, text: &str| {
        app.texts.iter().any(|(id, row)| {
            row == text
                && app.core.measure(*id).is_some_and(|measured| {
                    measured.page.y.0 >= 8.0
                        && measured.page.y.0 + measured.frame.size.height.0 <= 318.0
                })
        })
    };
    settle(&mut app);
    assert!(has_text(&app, "static label"), "initial terminal paint");
    let resize_count = lane.resizes.lock().unwrap().len();
    app.focus(sibling);
    settle(&mut app);
    assert_eq!(app.focused, Some(sibling));
    app.focus(sink);
    settle(&mut app);
    assert_eq!(app.focused, Some(sink));
    assert!(
        has_text(&app, "static label"),
        "focus alone must preserve static rows"
    );
    app.focus(sibling);
    // Simulate a terminal host temporarily getting a sub-row layout while
    // focus is elsewhere. The restored viewport has the same size as before.
    app.core
        .set_viewport(nsh_core::Size::new(px(640.0), px(17.0)));
    settle(&mut app);
    app.core
        .set_viewport(nsh_core::Size::new(px(640.0), px(326.0)));
    app.focus(sink);
    settle(&mut app);
    assert!(
        has_text(&app, "static label"),
        "static row disappeared on return"
    );
    lane.output
        .lock()
        .unwrap()
        .extend_from_slice(b"\x1b[2;1Hupdated field");
    settle(&mut app);
    assert!(has_text(&app, "updated field"));
    assert!(has_text(&app, "static label"));
    assert_eq!(
        lane.resizes.lock().unwrap().len(),
        resize_count,
        "transient layout must not resize the PTY"
    );
    controller.dispose();
}

#[test]
fn terminal_retains_static_rows_across_replay_window_rollover() {
    use std::time::Instant;

    let lane = Arc::new(Lane::default());
    let controller = TerminalController::start().unwrap();
    let scope = TerminalScope::new(
        WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        std::env::temp_dir(),
        WorkspaceTerminalId::new(),
    );
    let opener = Arc::new(Opener(lane.clone()));
    controller.launch(1, scope.clone(), opener.clone()).unwrap();
    FIXTURE.with(|fixture| {
        *fixture.borrow_mut() = Some(Fixture {
            controller: controller.clone(),
            scope,
            opener,
            touch_keys: false,
        });
    });
    let mut app = MenuHarness::new(&Root::new::<GridFixture>(|| ()), 640.0, 326.0);
    let mut wait_for_row = |text: &str| {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            app.settle();
            if app.texts.values().any(|row| row == text) {
                break;
            }
            assert!(Instant::now() < deadline, "terminal row missing: {text}");
            std::thread::sleep(Duration::from_millis(16));
        }
    };

    let body = b"\x1b[?1049h\x1b[3;1HTranscript row";
    let ready = b"\x1b[10;1HWaiting";
    let mut output = body.to_vec();
    // NUL does not change the VT screen. Fill the replay window before
    // sending an incremental repaint that only addresses the footer.
    output.resize(8 * 1024 * 1024 - ready.len(), 0);
    output.extend_from_slice(ready);
    *lane.output.lock().unwrap() = output;
    wait_for_row("Waiting");
    wait_for_row("Transcript row");
    lane.output
        .lock()
        .unwrap()
        .extend_from_slice(b"\x1b[10;1HWorking\x1b[K");
    wait_for_row("Working");
    assert!(
        app.texts.values().any(|row| row == "Transcript row"),
        "the incremental footer repaint must preserve the transcript"
    );
    controller.dispose();
}

#[test]
fn in_tree_grid_renders_the_pty_text() {
    // Default is the in-tree grid; keep the native escape out of this test.
    // SAFETY: no other thread reads the environment in this test process.
    unsafe {
        std::env::remove_var("OCTARIUM_TERMINAL_GRID");
        std::env::set_var("OCTARIUM_TERMINAL_DEBUG", "1");
    }
    let lane = Arc::new(Lane::default());
    let controller = TerminalController::start().unwrap();
    let scope = TerminalScope::new(
        WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        std::env::temp_dir(),
        WorkspaceTerminalId::new(),
    );
    let opener = Arc::new(Opener(lane.clone()));
    controller.launch(1, scope.clone(), opener.clone()).unwrap();
    FIXTURE.with(|fixture| {
        *fixture.borrow_mut() = Some(Fixture {
            controller: controller.clone(),
            scope,
            opener,
            touch_keys: false,
        })
    });
    // Leave part of a row at the bottom. Wait for the mounted grid's real
    // size before drawing the label so it starts on screen, not in history.
    let mut app = MenuHarness::new(&Root::new::<GridFixture>(|| ()), 640.0, 326.0);
    for _ in 0..100 {
        if lane
            .resizes
            .lock()
            .unwrap()
            .iter()
            .any(|size| size.columns > 80)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        app.settle();
    }
    assert!(
        lane.resizes
            .lock()
            .unwrap()
            .iter()
            .any(|size| size.columns > 80),
        "mounted grid did not settle to the test viewport"
    );
    lane.output
        .lock()
        .unwrap()
        .extend_from_slice(b"hello-grid\r\n");
    let mut rendered = false;
    for _ in 0..160 {
        std::thread::sleep(Duration::from_millis(20));
        app.settle();
        if app.texts.values().any(|text| text.contains("hello-grid")) {
            rendered = true;
            break;
        }
    }
    if rendered {
        let text = *app
            .texts
            .iter()
            .find(|(_, text)| text.as_str() == "hello-grid")
            .expect("mounted terminal row")
            .0;
        let grid_row = app.core.measure(app.parents[&text]).unwrap();
        assert_eq!(grid_row.page.x.0, 8.0, "first row starts at the left inset");
        assert_eq!(grid_row.page.y.0, 8.0, "first row starts at the top inset");
        let first = *lane.resizes.lock().unwrap().last().unwrap();
        // A smaller viewport reflows the program, not just the frame.
        app.core
            .set_viewport(nsh_core::geometry::Size::new(px(640.0), px(160.0)));
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(20));
            app.settle();
            if lane
                .resizes
                .lock()
                .unwrap()
                .last()
                .is_some_and(|size| size.rows < first.rows)
            {
                break;
            }
        }
        let resizes = lane.resizes.lock().unwrap().clone();
        let last = *resizes.last().unwrap();
        assert!(
            last.rows < first.rows && last.columns == first.columns,
            "resize did not follow a smaller viewport: {resizes:?}"
        );
        // Real focus: the window hands the sink focus, and Enter is a key the
        // terminal encodes itself rather than text.
        let sink = SINK
            .with(|sink| sink.borrow().clone())
            .expect("registered focus");
        let node = *app.inputs.keys().next().expect("mounted input sink");
        sink();
        app.focus(node);
        app.settle();
        // Text arrives as committed input text (what an IME also commits).
        let handled = app.core.component_event(
            node,
            nsh_core::EventKind::ChangeText,
            &nsh_core::EventPayload::Text {
                text: "a".into(),
                count: 1,
            },
        );
        assert!(handled, "the terminal input takes committed text");
        app.settle();
        // Named keys arrive through the platform key map, not text editing.
        app.key("backspace");
        app.key("enter");
        app.settle();
        // A new frame must not drop the sink's focus or its bindings.
        lane.output
            .lock()
            .unwrap()
            .extend_from_slice(b"frame-2\r\n");
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(15));
            app.settle();
            if app.texts.values().any(|text| text.contains("frame-2")) {
                break;
            }
        }
        app.key("delete");
        app.key("enter");
        // NSH dispatch settles before the PTY worker writes. Observe both
        // plain Enter writes before taking the Shift+Enter baseline.
        let mut before = 0;
        for _ in 0..60 {
            app.settle();
            let writes = lane.writes.lock().unwrap();
            if writes
                .iter()
                .filter(|bytes| bytes.as_slice() == b"\r")
                .count()
                == 2
            {
                before = writes.len();
                break;
            }
            drop(writes);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_ne!(before, 0, "both plain Enter writes must reach the PTY");
        // Agent input boxes use Shift+Enter for a newline; the terminal must
        // encode it once, not twice (an unmodified Enter binding must not also
        // fire).
        app.key("shift+enter");
        // ChangeText carries the input's whole text. The hidden input still
        // holds the earlier "a" here (this harness injects text without the
        // native editing that would clear it), so the next text is "a!".
        let handled = app.core.component_event(
            node,
            nsh_core::EventKind::ChangeText,
            &nsh_core::EventPayload::Text {
                text: "a!".into(),
                count: 2,
            },
        );
        assert!(handled, "the terminal input takes committed text");
        app.settle();
        for _ in 0..60 {
            if lane
                .writes
                .lock()
                .unwrap()
                .last()
                .is_some_and(|bytes| bytes == b"!")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            app.settle();
        }
        assert_eq!(
            &lane.writes.lock().unwrap()[before..],
            [b"\r", b"!"],
            "Shift+Enter must send one carriage return before the next input"
        );
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(10));
            app.settle();
            let written = lane.writes.lock().unwrap();
            let typed = written.iter().any(|bytes| bytes == b"a");
            let erased = written.iter().any(|bytes| bytes == b"\x7f");
            let deleted = written.iter().any(|bytes| bytes == b"\x1b[3~");
            let enters = written
                .iter()
                .filter(|bytes| bytes.as_slice() == b"\r")
                .count();
            drop(written);
            if typed && erased && deleted && enters >= 2 {
                let before_clear = lane.writes.lock().unwrap().clone();
                assert!(app.texts.values().any(|text| text.contains("frame-2")));
                app.key("cmd+k");
                for _ in 0..80 {
                    std::thread::sleep(Duration::from_millis(10));
                    app.settle();
                    if !app
                        .texts
                        .values()
                        .any(|text| text.contains("hello-grid") || text.contains("frame-2"))
                    {
                        break;
                    }
                }
                assert!(
                    !app.texts
                        .values()
                        .any(|text| { text.contains("hello-grid") || text.contains("frame-2") }),
                    "Cmd+K must clear the NSH viewport"
                );
                assert_eq!(*lane.writes.lock().unwrap(), before_clear);
                controller.dispose();
                return;
            }
        }
        let writes = lane.writes.lock().unwrap().clone();
        controller.dispose();
        panic!("keys did not reach the PTY (text, backspace, enter): {writes:?}");
    }
    let texts: Vec<&String> = app.texts.values().collect();
    controller.dispose();
    panic!("in-tree grid did not render the PTY text: {texts:?}");
}

#[component]
fn LiveDragGridFixture() -> impl IntoElement {
    octarium_ui_theme::viewport::Viewport::new(|value| value, || true).install();
    GridFixture::element(())
}

#[test]
fn settled_nsh_resize_reaches_pty_even_with_fractional_height_and_live_drag() {
    let lane = Arc::new(Lane::default());
    let controller = TerminalController::start().unwrap();
    let scope = TerminalScope::new(
        WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        std::env::temp_dir(),
        WorkspaceTerminalId::new(),
    );
    let opener = Arc::new(Opener(lane.clone()));
    controller.launch(1, scope.clone(), opener.clone()).unwrap();
    FIXTURE.with(|fixture| {
        *fixture.borrow_mut() = Some(Fixture {
            controller: controller.clone(),
            scope,
            opener,
            touch_keys: false,
        });
    });
    let mut app = MenuHarness::new(&Root::new::<LiveDragGridFixture>(|| ()), 640.0, 326.0);
    for _ in 0..100 {
        if lane
            .resizes
            .lock()
            .unwrap()
            .iter()
            .any(|size| size.columns > 80)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        app.settle();
    }
    let initial = *lane
        .resizes
        .lock()
        .unwrap()
        .last()
        .expect("initial settled resize");
    assert!(initial.columns > 80);

    // Resize to a fractional height while live_resize() remains true: once
    // NSH settles (80ms) and resizes its emulator, the PTY must follow at once.
    app.core
        .set_viewport(nsh_core::geometry::Size::new(px(640.0), px(200.3)));
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(10));
        app.settle();
        if lane
            .resizes
            .lock()
            .unwrap()
            .last()
            .is_some_and(|size| size.rows < initial.rows)
        {
            break;
        }
    }
    let resizes = lane.resizes.lock().unwrap().clone();
    controller.dispose();
    assert!(
        resizes.last().is_some_and(|size| size.rows < initial.rows),
        "expected settled resize to reach PTY while live_resize=true: {resizes:?}"
    );
}
