//! Exercise the real NSH engine, Menu and Dialog over the production GPUI Host.
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use nsh_core::{element::input, prelude::*};
use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSResponder, NSTextView, NSView,
    NSWindow,
};
use objc2_foundation::{NSNotFound, NSPoint, NSRange, NSRect, NSSize, NSString};
use octarium_client::nsh::native::NativeView;

use super::native::FocusGate;

static ACTIONS: AtomicUsize = AtomicUsize::new(0);
static CONFIRMS: AtomicUsize = AtomicUsize::new(0);
static SEARCH_FOCUSES: AtomicUsize = AtomicUsize::new(0);
static SEARCH_TEXT: Mutex<String> = Mutex::new(String::new());
static NAME_TEXT: Mutex<String> = Mutex::new(String::new());
static NAME_SAVES: AtomicUsize = AtomicUsize::new(0);
static FOCUS_SECOND: AtomicUsize = AtomicUsize::new(0);
static DISMISSES: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static INPUTS: RefCell<Vec<Retained<NSView>>> = const { RefCell::new(Vec::new()) };
    static EDITOR: RefCell<Option<Retained<NSTextView>>> = const { RefCell::new(None) };
    static SECOND_EDITOR: RefCell<Option<Retained<NSTextView>>> = const { RefCell::new(None) };
}
static POSITIONS: OnceLock<Mutex<BTreeMap<&'static str, [f32; 4]>>> = OnceLock::new();
fn positions() -> &'static Mutex<BTreeMap<&'static str, [f32; 4]>> {
    POSITIONS.get_or_init(Mutex::default)
}
fn measured(name: &'static str, element: ElementRef) {
    spawn(async move {
        loop {
            if let Some(m) = element.measure().await {
                positions().lock().unwrap().insert(
                    name,
                    [
                        m.page.x.0,
                        m.page.y.0,
                        m.frame.size.width.0,
                        m.frame.size.height.0,
                    ],
                );
            }
            timer(std::time::Duration::from_millis(16)).await;
        }
    });
}
fn center(name: &str) -> [f32; 2] {
    let b = positions().lock().unwrap()[name];
    [b[0] + b[2] / 2., b[1] + b[3] / 2.]
}
fn native_ready() -> bool {
    INPUTS.with_borrow(|inputs| {
        inputs.first().is_some_and(|input| {
            unsafe { input.superview() }.is_some_and(|parent| {
                !parent.isHidden()
                    && parent.bounds().size == NSSize::new(400., 200.)
                    && input.frame().size == parent.bounds().size
            })
        })
    })
}

fn assert_drawable_counts() {
    INPUTS.with_borrow(|inputs| {
        // SAFETY: the probe holds the mounted NSView on the AppKit thread.
        let attachment = unsafe { inputs[0].superview() }.expect("native attachment");
        // SAFETY: the attachment remains mounted in the GPUI view.
        let base = unsafe { attachment.superview() }
            .and_then(|view| view.layer())
            .and_then(|layer| layer.downcast::<objc2_quartz_core::CAMetalLayer>().ok())
            .expect("GPUI base Metal layer");
        let overlay = super::native::overlay::layer(&attachment).expect("GPUI overlay Metal layer");
        let enabled = std::env::var_os("OCTARIUM_GPUI_OVERLAY_DOUBLE_BUFFER").as_deref()
            == Some(std::ffi::OsStr::new("1"));
        assert_eq!(base.maximumDrawableCount(), 3);
        assert_eq!(overlay.maximumDrawableCount(), if enabled { 2 } else { 3 });
    });
}

/// The native attachment is above the editor, so a real hit lands on the
/// editor or one of its own subviews, never on an unrelated view.
fn assert_native_hit(local: [f32; 2], covered: bool) {
    let slot = positions().lock().unwrap()["slot"];
    INPUTS.with_borrow(|inputs| {
        let input = inputs.first().expect("native input mounted");
        let win = input.window().unwrap();
        assert_eq!(
            super::terminal_probe::hits_grid(
                &win,
                input,
                f64::from(slot[0] + local[0]),
                f64::from(slot[1] + local[1])
            ),
            !covered,
            "native hit at {local:?}"
        );
    });
}
fn assert_covered_point(name: &str) {
    let point = center(name);
    let slot = positions().lock().unwrap()["slot"];
    let local = [point[0] - slot[0], point[1] - slot[1]];
    assert!(
        local[0] > 0. && local[0] < slot[2] && local[1] > 0. && local[1] < slot[3],
        "{name} click must overlap the native slot, got {local:?} in {slot:?}"
    );
    assert_native_hit(local, true);
}
struct Input(Retained<NSView>, Retained<NSTextView>);
impl NativeView for Input {
    fn view(&self) -> Retained<NSView> {
        self.0.clone()
    }
    fn set_prop(&mut self, _: &str, _: Option<&serde_json::Value>) {}
    fn command(&mut self, name: &str, _: &serde_json::Value) {
        if name == "restoreFocus"
            && let Some(window) = self.1.window()
        {
            window.makeFirstResponder(Some(&self.1));
        }
    }
}
struct Fixture;

impl nsh_core::element::Component for Fixture {
    type Props = FocusGate;
    type Event = NoEvent;

    fn view(focus_gate: Self::Props, _: Scope<Self::Event>) -> impl IntoElement {
        fixture(focus_gate)
    }
}

fn fixture(focus_gate: FocusGate) -> impl IntoElement {
    octarium_ui_theme::occlusion::Occlusion::install();
    super::presentation::install(focus_gate);
    let owner = Owner::current();
    let viewport = element_ref();
    measured("slot", viewport);
    let slot = octarium_ui_theme::native::present(
        native("probe"),
        view().relative().w(px(400.)).h(px(200.)),
        |native| native.w(px(400.)).h(px(200.)),
    );
    assert_eq!(
        Owner::current(),
        owner,
        "presentation must preserve the retained owner"
    );
    let open = signal(false);
    let dialog = signal(false);
    let trigger = element_ref();
    measured("trigger", trigger);
    let search = element_ref();
    measured("search", search);
    let item = element_ref();
    measured("item", item);
    let rename = element_ref();
    measured("rename", rename);
    let naming = signal(false);
    let second_input = element_ref();
    spawn(async move {
        let mut seen = 0;
        loop {
            let next = FOCUS_SECOND.load(Ordering::SeqCst);
            if next != seen {
                seen = next;
                second_input.command("restoreFocus", serde_json::Value::Null);
            }
            timer(std::time::Duration::from_millis(16)).await;
        }
    });
    let popup = octarium_ui_theme::occlusion::Popup::new();
    view()
        .w_full()
        .h_full()
        .relative()
        .child(
            popup
                .menu()
                .open(move || Some(open.get()))
                .on_open_change(move |event: &nsh_base::MenuEvent| {
                    if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                        popup.open_change(*next);
                        open.set(*next);
                    }
                })
                .trigger(
                    nsh_base::button()
                        .element_ref(&trigger)
                        .w(px(100.))
                        .h(px(36.))
                        .child(text("Open")),
                )
                .child(
                    input()
                        .element_ref(&search)
                        .w(px(180.))
                        .h(px(30.))
                        .on_focus(move || {
                            SEARCH_FOCUSES.fetch_add(1, Ordering::SeqCst);
                        })
                        .on_change(move |value: &str| {
                            *SEARCH_TEXT.lock().unwrap() = value.to_owned();
                        })
                        .label(|| "search".to_owned()),
                )
                .child(
                    nsh_base::menu_item()
                        .element_ref(&item)
                        .w(px(180.))
                        .h(px(40.))
                        .on_select(move || {
                            ACTIONS.fetch_add(1, Ordering::SeqCst);
                            dialog.set(true);
                        })
                        .child(text("Show Dialog")),
                )
                .child(
                    nsh_base::menu_item()
                        .element_ref(&rename)
                        .w(px(180.))
                        .h(px(40.))
                        .on_select(move || {
                            naming.set(true);
                        })
                        .child(text("Rename")),
                ),
        )
        .child(
            view()
                .element_ref(&viewport)
                .relative()
                .rounded(px(12.))
                .overflow_hidden()
                .w(px(400.))
                .h(px(200.))
                .child(slot),
        )
        .child(octarium_ui_theme::native::present(
            native("second-probe").element_ref(&second_input),
            view()
                .absolute()
                .left(px(440.))
                .top(px(130.))
                .w(px(48.))
                .h(px(80.)),
            |native| native.w(px(48.)).h(px(80.)),
        ))
        // A toast over the native slot: its region publishes the hole that lets
        // the press reach GPUI, and its own gesture claims the drag. It sits
        // below the menu popup so the menu probes keep their own clicks.
        .child(
            view()
                .element_ref(&octarium_ui_theme::occlusion::region(|| true))
                .absolute()
                .left(px(20.))
                .top(px(140.))
                .child(
                    nsh_base::toast()
                        .swipe_direction(|| Some(nsh_base::SwipeDirection::Right))
                        .on_dismiss_request(move || {
                            DISMISSES.fetch_add(1, Ordering::SeqCst);
                        })
                        .w(px(280.))
                        .h(px(90.))
                        .child(text("Swipe me")),
                ),
        )
        .child(when(
            move || dialog.get(),
            move || {
                octarium_ui_theme::occlusion::modal();
                let confirm = octarium_ui_theme::occlusion::region(|| true);
                measured("confirm", confirm);
                nsh_base::dialog()
                    .label("Test Dialog")
                    .close_on_swipe(false)
                    .child(
                        view()
                            .w_full()
                            .h_full()
                            .items_center()
                            .justify_center()
                            .child(
                                nsh_base::button()
                                    .element_ref(&confirm)
                                    .w(px(160.))
                                    .h(px(50.))
                                    .on_press(move || {
                                        CONFIRMS.fetch_add(1, Ordering::SeqCst);
                                        dialog.set(false);
                                    })
                                    .child(text("Confirm")),
                            ),
                    )
            },
        ))
        .child(when(
            move || naming.get(),
            move || {
                use octarium_ui_surface::frame::{NamingForm, naming_dialog};
                let value = signal("Old 🐈".to_owned());
                let enabled = computed(|| true);
                let disabled = computed(|| false);
                naming_dialog(
                    NamingForm {
                        value,
                        composing: signal(false),
                        title: Rc::new(|| "Rename".to_owned()),
                        confirm_label: Rc::new(|| "Save".to_owned()),
                        dismiss_label: Rc::new(|| "Cancel".to_owned()),
                        check_label: Rc::new(String::new),
                        status: Rc::new(|| {
                            (String::new(), octarium_ui_theme::style::ColorRole::Text)
                        }),
                        editable: enabled,
                        confirmable: enabled,
                        cancellable: enabled,
                        check_visible: disabled,
                        check_enabled: disabled,
                        current: Rc::new(move || naming.get_untracked()),
                        changed: Rc::new(move |name| {
                            *NAME_TEXT.lock().unwrap() = name.clone();
                            value.set(name);
                        }),
                        confirm: Rc::new(move || {
                            NAME_SAVES.fetch_add(1, Ordering::SeqCst);
                            naming.set(false);
                            trigger.focus();
                        }),
                        dismiss: Rc::new(move || naming.set(false)),
                        check: Rc::new(|| {}),
                    },
                    || "New name".to_owned(),
                )
            },
        ))
}
fn editor() -> Retained<NSTextView> {
    EDITOR.with_borrow(|editor| editor.clone().expect("editor mounted"))
}
fn composer_text() -> String {
    editor().string().to_string()
}
fn editor_has_keyboard() -> bool {
    {
        let editor = Retained::into_super(Retained::into_super(editor()));
        editor
            .window()
            .and_then(|w| w.firstResponder())
            .is_some_and(|r| {
                std::ptr::eq(
                    &*r as *const NSResponder as *const (),
                    &*editor as *const NSView as *const (),
                )
            })
    }
}
/// A real AppKit mouse press and release through `NSApplication.sendEvent`,
/// so AppKit's first-responder handling runs exactly as for a user click.
pub(super) fn appkit_click(win: &NSWindow, p: [f32; 2]) {
    let height = win.contentView().unwrap().frame().size.height;
    appkit_click_at_window_point(win, NSPoint::new(f64::from(p[0]), height - f64::from(p[1])));
}

pub(super) fn appkit_click_at_window_point(win: &NSWindow, location: NSPoint) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            location,
            NSEventModifierFlags::empty(),
            0.0,
            win.windowNumber(),
            None,
            0,
            1,
            1.0,
        )
        .unwrap();
        app.sendEvent(&event);
    }
}
pub(super) fn appkit_key(win: &NSWindow, text: &str, code: u16) {
    appkit_key_with(win, text, code, NSEventModifierFlags::empty());
}
/// A modified key press through `NSApplication.sendEvent`, so AppKit decides
/// between the window's key equivalent, the main menu's and `keyDown:`.
pub(super) fn appkit_key_equivalent(
    win: &NSWindow,
    text: &str,
    code: u16,
    flags: NSEventModifierFlags,
) {
    appkit_key_with(win, text, code, flags | NSEventModifierFlags::Command);
}
pub(super) fn appkit_key_with(win: &NSWindow, text: &str, code: u16, flags: NSEventModifierFlags) {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    let s = NSString::from_str(text);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::ZERO,
            flags,
            0.0,
            win.windowNumber(),
            None,
            &s,
            &s,
            false,
            code,
        )
        .unwrap();
        app.sendEvent(&event);
    }
}
/// Marks composition text without committing it, as an input method does while
/// the user is still choosing the character.
pub(super) fn appkit_mark(win: &NSWindow, marked: &str) {
    let Some(responder) = win.firstResponder() else {
        return;
    };
    let marked = NSString::from_str(marked);
    let none = NSRange::new(NSNotFound as usize, 0);
    // SAFETY: the first responder either implements NSTextInputClient or ignores it.
    unsafe {
        let _: () = msg_send![
            &*responder,
            setMarkedText: &*marked,
            selectedRange: NSRange::new(marked.len(), 0),
            replacementRange: none
        ];
    }
}
/// What an input method does: it sends composed text to the window's first
/// responder, never to the surface, so a surface that cannot take composed text
/// drops it no matter which field holds focus.
pub(super) fn appkit_ime(win: &NSWindow, marked: &str, committed: &str) {
    let Some(responder) = win.firstResponder() else {
        return;
    };
    let marked = NSString::from_str(marked);
    let committed = NSString::from_str(committed);
    let none = NSRange::new(NSNotFound as usize, 0);
    // SAFETY: the first responder either implements NSTextInputClient or ignores
    // these messages, exactly as an input method's routing does.
    unsafe {
        let _: () = msg_send![
            &*responder,
            setMarkedText: &*marked,
            selectedRange: NSRange::new(marked.len(), 0),
            replacementRange: none
        ];
        let _: () = msg_send![&*responder, insertText: &*committed, replacementRange: none];
    }
}
/// A real AppKit drag through `NSApplication.sendEvent`: a press, one move per
/// step so the toast's touch claim sees the movement, and the release.
fn appkit_drag(win: &NSWindow, from: [f32; 2], delta: [f32; 2]) {
    let mtm = MainThreadMarker::new().unwrap();
    let height = win.contentView().unwrap().frame().size.height;
    let at = |x: f32, y: f32| NSPoint::new(f64::from(x), height - f64::from(y));
    let app = NSApplication::sharedApplication(mtm);
    let send = |kind: NSEventType, x: f32, y: f32, pressure: f32| {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at(x, y),
            NSEventModifierFlags::empty(),
            0.0,
            win.windowNumber(),
            None,
            0,
            1,
            pressure,
        )
        .unwrap();
        app.sendEvent(&event);
    };
    send(NSEventType::LeftMouseDown, from[0], from[1], 1.0);
    for step in 1..=8 {
        let t = step as f32 / 8.0;
        send(
            NSEventType::LeftMouseDragged,
            from[0] + delta[0] * t,
            from[1] + delta[1] * t,
            1.0,
        );
    }
    send(
        NSEventType::LeftMouseUp,
        from[0] + delta[0],
        from[1] + delta[1],
        0.0,
    );
}
async fn settle(any: &g::AnyWindowHandle, cx: &mut g::AsyncApp, millis: u64) {
    for _ in 0..(millis / 25).max(1) {
        any.update(cx, |_, w, cx| w.draw(cx).clear(cx)).unwrap();
        cx.background_executor()
            .timer(std::time::Duration::from_millis(25))
            .await;
    }
}
use nsh_platform_gpui::gpui as g;
pub fn run() {
    use g::AppContext;
    use nsh_platform_gpui::{AppOptions, AppView, Components};
    gpui_platform::application().run(|cx| {
        cx.set_activation_policy(g::ActivationPolicy::Regular);
        cx.activate(true);
        let focus_gate = super::native::FocusGate::default();
        let components = Components::default();
        for (name, second) in [("probe", false), ("second-probe", true)] {
            let gate = focus_gate.clone();
            components.register(name, Rc::new(move |context| {
                let mtm = MainThreadMarker::new().unwrap();
                let size = if second { NSSize::new(48., 80.) } else { NSSize::new(400., 200.) };
                let frame = NSRect::new(NSPoint::new(0., 0.), size);
                let editor = NSTextView::initWithFrame(NSTextView::alloc(mtm), frame);
                editor.setEditable(true);
                let slot = NSView::initWithFrame(NSView::alloc(mtm), frame);
                slot.addSubview(&editor);
                if second {
                    SECOND_EDITOR.with_borrow_mut(|mounted| *mounted = Some(editor.clone()));
                } else {
                    EDITOR.with_borrow_mut(|mounted| *mounted = Some(editor.clone()));
                    INPUTS.with_borrow_mut(|inputs| inputs.push(slot.clone()));
                }
                Box::new(super::native::Host::new(Box::new(Input(slot, editor))).with_context(context).with_focus_gate(gate.clone()))
            }));
        }
        let opened = cx.open_window(g::WindowOptions { show: true, focus: true, window_bounds: Some(g::WindowBounds::Windowed(g::Bounds::new(g::point(g::px(0.), g::px(0.)), g::size(g::px(500.), g::px(300.))))), ..Default::default() }, |w, cx| cx.new(|cx| {
            let v = AppView::new(AppOptions { components, ..Default::default() }, w, cx);
            v.load(nsh_platform_gpui::App::Rust(nsh_platform_gpui::Root::new::<Fixture>(move || focus_gate.clone()))); v
        }));
        let h = cx.foreground_executor().block_on(opened).unwrap();
        let any: g::AnyWindowHandle = h.into();
        cx.spawn(async move |cx| {
            for _ in 0..80 {
                cx.background_executor().timer(std::time::Duration::from_millis(25)).await;
                any.update(cx, |_, w, cx| w.draw(cx).clear(cx)).unwrap();
                if native_ready() && positions().lock().unwrap().contains_key("trigger") { break; }
            }
            assert!(native_ready(), "production measurement must mount a visible native slot");
            assert_drawable_counts();
            assert_native_hit([200., 100.], false);
            assert_native_hit([0., 0.], true);
            let win = INPUTS.with_borrow(|i| i[0].window().unwrap());
            win.makeKeyAndOrderFront(None);
            settle(&any, cx, 200).await;
            assert!(win.isKeyWindow(), "the probe window must have keyboard focus");
            // The composer editor holds the keyboard, as after typing in it.
            let slot = positions().lock().unwrap()["slot"];
            appkit_click(&win, [slot[0] + 200., slot[1] + 100.]);
            settle(&any, cx, 100).await;
            assert!(editor_has_keyboard(), "a click must focus the embedded composer");
            appkit_click(&win, center("trigger"));
            settle(&any, cx, 200).await;
            assert!(!editor_has_keyboard(), "opening a menu must move the keyboard off the native composer");
            appkit_click(&win, center("search"));
            settle(&any, cx, 200).await;
            assert!(!editor_has_keyboard(), "a click in the menu search must not return the keyboard to the composer");
            assert!(SEARCH_FOCUSES.load(Ordering::SeqCst) >= 1, "the search field must take GPUI focus");
            appkit_key(&win, "x", 7);
            settle(&any, cx, 200).await;
            assert_eq!(composer_text(), "", "typing in the menu search must not reach the composer");
            assert_eq!(*SEARCH_TEXT.lock().unwrap(), "x", "typing must reach the search field");
            // With an input method active the same field must still take text:
            // composed characters arrive through the window's first responder.
            appkit_ime(&win, "ni", "你");
            settle(&any, cx, 200).await;
            assert_eq!(
                *SEARCH_TEXT.lock().unwrap(),
                "x你",
                "composed text must reach the menu search field"
            );
            appkit_key(&win, "\u{1b}", 53);
            settle(&any, cx, 400).await;
            assert!(editor_has_keyboard(), "closing the menu must give the keyboard back to the composer");
            appkit_key(&win, "y", 16);
            settle(&any, cx, 200).await;
            assert_eq!(composer_text(), "y", "typing after the menu closes must reach the composer");
            for cycle in 1..=3 {
                *NAME_TEXT.lock().unwrap() = String::new();
                if !win.isKeyWindow() {
                    any.update(cx, |_, _, cx| cx.activate(true)).unwrap();
                    win.makeKeyAndOrderFront(None);
                    settle(&any, cx, 150).await;
                }
                assert!(win.isKeyWindow(), "rename #{cycle} needs a key test window");
                appkit_click(&win, center("trigger"));
                settle(&any, cx, 200).await;
                appkit_click(&win, center("rename"));
                settle(&any, cx, 350).await;
                assert!(!editor_has_keyboard(), "rename #{cycle} must take native keyboard focus");
                if cycle == 2 {
                    // Release a pending tab focus request after rename's initial
                    // handoff, before the next key or IME event is delivered.
                    FOCUS_SECOND.fetch_add(1, Ordering::SeqCst);
                    settle(&any, cx, 160).await;
                    let second = SECOND_EDITOR.with_borrow(|mounted| mounted.clone().unwrap());
                    let current = win.firstResponder().expect("rename has a responder");
                    let second_responder: &NSResponder = &second;
                    assert!(!std::ptr::eq(&*current, second_responder), "the other tab stole rename's keyboard focus");
                }
                if cycle == 3 {
                    let text_client = win.firstResponder().expect("rename has a text client");
                    // Query the input handler before simulating a native focus loss.
                    let text_rect: NSRect = unsafe {
                        msg_send![&*text_client, firstRectForCharacterRange: NSRange::new(0, 1), actualRange: std::ptr::null_mut::<NSRange>()]
                    };
                    assert!(text_rect.size.height > 0., "rename must expose text bounds");
                    let rect = win.convertRectFromScreen(text_rect);
                    let height = win.contentView().unwrap().frame().size.height;
                    let input_point = [
                        (rect.origin.x + rect.size.width / 2.) as f32,
                        (height - rect.origin.y - rect.size.height / 2.) as f32,
                    ];
                    assert!(win.makeFirstResponder(None));
                    let responder: &NSResponder = &win;
                    // NativeView can immediately reconcile back to the GPUI text
                    // client, instead of leaving the AppKit window as responder.
                    assert!(win.firstResponder().is_some_and(|current| std::ptr::eq(&*current, responder) || std::ptr::eq(&*current, &*text_client)));
                    appkit_click(&win, input_point);
                    settle(&any, cx, 100).await;
                    assert!(win.firstResponder().is_some_and(|current| !std::ptr::eq(&*current, responder)), "clicking rename must restore the GPUI text responder");
                }
                appkit_key(&win, "x", 7);
                settle(&any, cx, 100).await;
                let typed = NAME_TEXT.lock().unwrap().clone();
                if cycle == 3 {
                    assert_eq!(typed.replace('x', ""), "Old 🐈", "click must place the caret rather than leave the old name selected");
                    assert_eq!(typed.matches('x').count(), 1, "click must allow typing at the new caret");
                } else {
                    assert_eq!(typed, "x", "rename #{cycle} must autofocus and select the old name");
                }
                appkit_ime(&win, "ni", "你");
                settle(&any, cx, 100).await;
                assert_eq!(*NAME_TEXT.lock().unwrap(), typed.replace('x', "x你"), "IME commit must reach rename #{cycle}");
                assert_eq!(composer_text(), "y", "rename must not type into the composer");
                appkit_key(&win, "\r", 36);
                settle(&any, cx, 400).await;
                assert_eq!(NAME_SAVES.load(Ordering::SeqCst), cycle, "Return must save and close rename #{cycle}");
            }
            // The very same host and command can take focus once there is no
            // overlay. This also checks that the attempted host was mounted.
            FOCUS_SECOND.fetch_add(1, Ordering::SeqCst);
            settle(&any, cx, 160).await;
            let second = SECOND_EDITOR.with_borrow(|mounted| mounted.clone().unwrap());
            let second_responder: &NSResponder = &second;
            assert!(win.firstResponder().is_some_and(|current| std::ptr::eq(&*current, second_responder)), "the other tab must be able to take keyboard focus after rename closes");
            let slot = positions().lock().unwrap()["slot"];
            appkit_click(&win, [slot[0] + 200., slot[1] + 100.]);
            settle(&any, cx, 100).await;
            assert!(editor_has_keyboard(), "a click must return to the first composer");
            // A toast over the native composer: its region publishes a hole, so
            // a real drag reaches its own gesture and dismisses it.
            let slot = positions().lock().unwrap()["slot"];
            assert_native_hit([160. - slot[0], 185. - slot[1]], true);
            appkit_drag(&win, [160., 185.], [150., 0.]);
            settle(&any, cx, 500).await;
            assert_eq!(
                DISMISSES.load(Ordering::SeqCst),
                1,
                "a right swipe must dismiss the toast above the native composer"
            );
            // The menu action and the modal's confirm still get their clicks
            // through AppKit, over the native composer, after the menu closed.
            appkit_click(&win, center("trigger"));
            settle(&any, cx, 200).await;
            assert_covered_point("item");
            appkit_click(&win, center("item"));
            settle(&any, cx, 200).await;
            assert_eq!(ACTIONS.load(Ordering::SeqCst), 1, "the menu item must receive the click above the native composer");
            // A real default Slide modal must finish its entry before sampling
            // its final position; a fixed 100ms click tests an animation race.
            settle(&any, cx, 600).await;
            INPUTS.with_borrow(|inputs| {
                use objc2::{msg_send, runtime::AnyObject};
                let parent = unsafe { inputs[0].superview() }.unwrap();
                let layer: Retained<AnyObject> = unsafe { msg_send![&*parent, layer] };
                let mask: Option<Retained<AnyObject>> = unsafe { msg_send![&*layer, mask] };
                if let Some(mask) = mask {
                    let pieces: Option<Retained<objc2_foundation::NSArray<AnyObject>>> = unsafe { msg_send![&*mask, sublayers] };
                    assert!(pieces.is_some_and(|p| p.count() > 0), "a modal must block native input without erasing the whole terminal paint");
                }
            });
            assert_native_hit([30., 30.], true);
            appkit_click(&win, center("confirm"));
            settle(&any, cx, 200).await;
            assert_eq!(CONFIRMS.load(Ordering::SeqCst), 1, "the dialog button must receive the click above the native composer");
            // The dialog left: the native composer takes input again, and the
            // same host serves the next menu without remounting.
            settle(&any, cx, 400).await;
            assert_native_hit([200., 100.], false);
            INPUTS.with_borrow(|inputs| assert_eq!(inputs.len(), 1, "overlays must retain the same native host"));
            appkit_click(&win, center("trigger"));
            settle(&any, cx, 200).await;
            appkit_click(&win, center("item"));
            settle(&any, cx, 200).await;
            assert_eq!(ACTIONS.load(Ordering::SeqCst), 2, "closing a dialog must not leave a stale native barrier");

            h.update(cx, |v, w, cx| { v.stop(); w.remove_window(); cx.quit(); }).unwrap();
            println!("Real NSH/GPUI composition: rename handles a late second-tab restore and recovers text input on click");
        }).detach();
    });
}
