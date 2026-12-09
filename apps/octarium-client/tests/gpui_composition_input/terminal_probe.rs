//! Preflight for the NativeView cutover, independent of the old composition bridge.
use std::{cell::Cell, ptr::NonNull, rc::Rc, time::Duration};

use nsh_platform_gpui::gpui::{
    self, AppContext, Focusable, InteractiveElement, IntoElement, ParentElement, Render, Styled,
};
use objc2::{msg_send, rc::Retained};
use objc2_app_kit::{NSView, NSWindow};
use objc2_foundation::{NSNotFound, NSPoint, NSRange, NSSize, NSString};

use crate::terminal_fixture::TerminalFixture;

fn termini_has_output(grid: &NSView) -> bool {
    let views = grid.subviews();
    if views.is_empty() {
        return false;
    }
    let view = views.objectAtIndex(0);
    // SAFETY: the opt-in bridge creates this child with this ObjC selector.
    let text: Option<Retained<NSString>> = unsafe { msg_send![&*view, octariumVisibleText] };
    text.is_some_and(|text| text.to_string().contains("NativeView terminal probe"))
}

struct Pane {
    native: gpui::NativeView,
    popup: bool,
    clicks: Rc<Cell<u32>>,
}

impl Render for Pane {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let clicks = self.clicks.clone();
        gpui::div()
            .size_full()
            .bg(gpui::rgb(0x334155))
            .child(
                gpui::div()
                    .absolute()
                    .left(gpui::px(24.))
                    .top(gpui::px(24.))
                    .w(gpui::px(280.))
                    .h(gpui::px(160.))
                    .rounded(gpui::px(24.))
                    .overflow_hidden()
                    .child(self.native.clone()),
            )
            .children(self.popup.then(|| {
                gpui::div()
                    .absolute()
                    .left(gpui::px(72.))
                    .top(gpui::px(60.))
                    .w(gpui::px(100.))
                    .h(gpui::px(48.))
                    .bg(gpui::rgb(0x92400e))
                    .occlude()
                    .on_mouse_down(gpui::MouseButton::Left, move |_, _, _| {
                        clicks.set(clicks.get() + 1);
                    })
            }))
    }
}

// Probe AppKit's actual view tree outside a GPUI context update, so the
// platform's hit-test callback can read the rendered GPUI hitboxes.
pub(super) fn hits_grid(win: &NSWindow, grid: &NSView, x: f64, y: f64) -> bool {
    let content = win.contentView().expect("GPUI content view");
    let y = if content.isFlipped() {
        y
    } else {
        content.bounds().size.height - y
    };
    let parent = unsafe { content.superview() };
    let point = content.convertPoint_toView(NSPoint::new(x, y), parent.as_deref());
    let mut hit = content.hitTest(point);
    while let Some(view) = hit {
        if std::ptr::eq(&*view, grid) {
            return true;
        }
        hit = unsafe { view.superview() };
    }
    false
}

fn assert_marked_text(win: &NSWindow, grid: &NSView) {
    let responder = win.firstResponder().expect("NativeView first responder");
    assert_eq!(
        Retained::as_ptr(&responder).cast::<NSView>(),
        std::ptr::from_ref(grid),
        "GPUI focus must move AppKit's first responder to the terminal grid"
    );
    let marked = NSString::from_str("ni");
    let committed = NSString::from_str("你");
    let not_found = NSRange::new(NSNotFound as usize, 0);
    unsafe {
        let _: () = msg_send![&*responder, setMarkedText: &*marked, selectedRange: NSRange::new(2, 0), replacementRange: not_found];
        let has_marked: bool = msg_send![&*responder, hasMarkedText];
        assert!(has_marked);
        let _: () = msg_send![&*responder, insertText: &*committed, replacementRange: not_found];
        let has_marked: bool = msg_send![&*responder, hasMarkedText];
        assert!(!has_marked);
    }
}

pub(super) fn run() {
    gpui_platform::application().run(|cx| {
        let mut terminal = TerminalFixture::new(280., 160.);
        terminal.lane.output.lock().unwrap().extend_from_slice(b"NativeView terminal probe");
        let grid = terminal.grid.clone();
        let attached_grid = grid.clone();
        let clicks = Rc::new(Cell::new(0));
        let observed_clicks = clicks.clone();
        let bounds = gpui::Bounds::new(
            gpui::point(gpui::px(40.), gpui::px(40.)),
            gpui::size(gpui::px(360.), gpui::px(240.)),
        );
        let opened = cx.open_window(
                gpui::WindowOptions {
                    show: true,
                    focus: false,
                    window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| {
                    // SAFETY: the terminal factory creates a live, unparented
                    // AppKit grid on this main thread. GPUI owns its placement.
                    let ptr = NonNull::from(&*attached_grid).cast();
                    let native = unsafe { gpui::NativeView::new(ptr, window, cx) }
                        .expect("attach terminal grid as GPUI NativeView");
                    cx.new(|_| Pane {
                        native,
                        popup: true,
                        clicks,
                    })
                },
        );
        let handle = cx
            .foreground_executor()
            .block_on(opened)
            .expect("single-pane GPUI window");
        let any: gpui::AnyWindowHandle = handle.into();
        cx.spawn(async move |cx| {
            let expect_termini = std::env::var_os("OCTARIUM_TEST_EXPECT_TERMINI").is_some();
            for _ in 0..400 {
                terminal.pump();
                if grid.frame().size == NSSize::new(280., 160.)
                    && terminal.ready()
                    && (!expect_termini || termini_has_output(&grid))
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(25)).await;
            }
            assert_eq!(grid.frame().size, NSSize::new(280., 160.));
            assert!(terminal.ready(), "terminal frame and geometry must be live");
            if expect_termini {
                assert!(termini_has_output(&grid), "Termini must render output from the PTY fixture");
            }
            let win = grid.window().expect("grid attached to GPUI window");
            assert!(hits_grid(&win, &grid, 50., 100.), "uncovered grid");
            assert!(!hits_grid(&win, &grid, 25., 25.), "rounded corner");
            assert!(!hits_grid(&win, &grid, 100., 80.), "GPUI popup covers grid");
            any.update(cx, |_, window, cx| {
                let position = gpui::point(gpui::px(100.), gpui::px(80.));
                window.dispatch_event(gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                    button: gpui::MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }), cx);
                window.dispatch_event(gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                    button: gpui::MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }), cx);
            }).unwrap();
            assert_eq!(observed_clicks.get(), 1, "popup receives the covered click");
            let focus = handle.update(cx, |pane, _, cx| {
                pane.popup = false;
                cx.notify();
                pane.native.focus_handle(cx)
            }).unwrap();
            any.update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
                window.focus(&focus, cx);
            }).unwrap();
            assert!(hits_grid(&win, &grid, 100., 80.), "grid recovers after popup dismissal");
            let history = terminal.history.len();
            assert_marked_text(&win, &grid);
            for _ in 0..80 {
                terminal.pump();
                if !terminal.lane.writes.lock().unwrap().is_empty() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(25)).await;
            }
            assert_eq!(&*terminal.lane.writes.lock().unwrap(), &["你".as_bytes()]);
            let events = &terminal.history[history..];
            assert_eq!(events.iter().filter_map(serde_json::Value::as_bool).collect::<Vec<_>>(), [true, false]);
            assert!(!events.iter().any(|event| event["command"].get("Key").is_some()));
            handle.update(cx, |_, window, cx| {
                window.remove_window();
                cx.quit();
            }).unwrap();
            println!("Terminal NativeView: rounded hit test, popup routing, focus and IME marked-text lifecycle passed");
        }).detach();
    });
}
