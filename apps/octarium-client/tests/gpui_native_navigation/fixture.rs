use std::{cell::RefCell, rc::Rc};

use objc2::{
    ClassType, MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, runtime::AnyObject,
};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType, NSScrollView,
    NSTextView, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRange, NSRect, NSSize, NSString};
use octarium_client::nsh::native::{NativeView, composer};
use octarium_domain::session::DraftMode;
use octarium_ui_sessions::composer::{
    binding::{Proposal, Source},
    protocol::{EditorEvent, EditorRequest, EventKind, Selection},
};
use serde_json::Value;

use super::keyboard;

type Events = Rc<RefCell<Vec<(String, Value)>>>;

struct Fixture {
    host: Box<dyn NativeView>,
    view: Retained<NSTextView>,
    events: Events,
    window: Retained<NSWindow>,
}

fn window(mtm: MainThreadMarker) -> Retained<NSWindow> {
    // Never ordered front/key or entered into an application event loop. Real
    // user events cannot be delivered to these private, unordered windows.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 240.0)),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window
}

impl Fixture {
    fn new(mtm: MainThreadMarker) -> Self {
        let events = Events::default();
        let sink = events.clone();
        let mut host = composer::native_host(move |name, value| {
            sink.borrow_mut().push((name.into(), value));
        });
        let root = host.view();
        let scroll = root.downcast_ref::<NSScrollView>().unwrap();
        // SAFETY: the production native composer owns an NSTextView document.
        let view: Retained<NSTextView> = unsafe { msg_send![scroll, documentView] };
        let window = window(mtm);
        window.setContentView(Some(&root));
        root.setFrameSize(NSSize::new(400.0, 240.0));
        view.setFrameSize(NSSize::new(400.0, 240.0));
        let proposal = Proposal {
            request: EditorRequest {
                request_id: 7,
                text: "draft pasted".into(),
                selection: Some(Selection { anchor: 6, head: 6 }),
                editable: true,
                ..Default::default()
            },
            source: Source {
                key: None,
                slot: DraftMode::Prompt,
                binding: 11,
                restoration: 1,
            },
            authority_request: 13,
            observed_context: None,
            predecessor: None,
        };
        host.set_prop("proposal", Some(&serde_json::to_value(proposal).unwrap()));
        assert!(window.makeFirstResponder(Some(&view)));
        assert!(!window.isVisible());
        assert!(!window.isKeyWindow());
        Self {
            host,
            view,
            events,
            window,
        }
    }

    fn event(&self, code: u16, modifiers: NSEventModifierFlags, repeat: bool) -> Retained<NSEvent> {
        let key = NSString::from_str(match code {
            123 => "\u{f702}",
            124 => "\u{f703}",
            125 => "\u{f701}",
            126 => "\u{f700}",
            9 => "v",
            _ => panic!("unsupported test key"),
        });
        // SAFETY: documented AppKit constructor; event belongs only to this
        // offscreen window. No sendEvent/postEvent or system-key injection.
        unsafe {
            msg_send![NSEvent::class(),
                keyEventWithType: NSEventType::KeyDown,
                location: NSPoint::new(0.0, 0.0),
                modifierFlags: NSEventModifierFlags::NumericPad | NSEventModifierFlags::Function | modifiers,
                timestamp: 0.0f64,
                windowNumber: self.window.windowNumber(),
                context: Option::<&AnyObject>::None,
                characters: &*key,
                charactersIgnoringModifiers: &*key,
                isARepeat: repeat,
                keyCode: code
            ]
        }
    }

    fn arrow(
        &self,
        code: u16,
        modifiers: NSEventModifierFlags,
        repeat: bool,
        location: usize,
        length: usize,
    ) {
        let text = self.view.string().to_string();
        let previous_events = self.events.borrow().len();
        let event = self.event(code, modifiers, repeat);
        assert!(
            keyboard::keyboard_route(&self.host.view(), &event),
            "native editor owns arrow"
        );
        assert_eq!(
            self.view.string().to_string(),
            text,
            "navigation must not insert control characters"
        );
        assert_eq!(self.view.selectedRange(), NSRange::new(location, length));
        let events = self.events.borrow();
        let published: EditorEvent = events
            .iter()
            .skip(previous_events)
            .rev()
            .find_map(|(name, value)| {
                (name == "editor").then(|| serde_json::from_value(value.clone()).unwrap())
            })
            .expect("native selection event");
        assert!(matches!(published.kind, EventKind::Changed));
        assert_eq!(published.request_id, Some(7));
        assert_eq!(published.current.text, text);
        assert_eq!(
            published.current.selection,
            Selection {
                anchor: location,
                head: location + length
            }
        );
        assert!(!self.window.isVisible());
        assert!(!self.window.isKeyWindow());
    }

    fn text(&self, text: &str, caret: usize) {
        self.view.setString(&NSString::from_str(text));
        self.view.didChangeText();
        self.view.setSelectedRange(NSRange::new(caret, 0));
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("main-thread AppKit regression");
    let app = NSApplication::sharedApplication(mtm);
    let was_active = app.isActive();
    let f = Fixture::new(mtm);
    // Exercise monitor ownership/cleanup without pumping the application loop
    // or allowing external events into this synchronous fixture.
    drop(keyboard::ProbeKeyboard::new(f.host.view(), |_, _| {}));
    let none = NSEventModifierFlags::empty();
    for (code, modifiers, repeat, location, length) in [
        (123, none, false, 5, 0),
        (123, none, true, 4, 0),
        (124, none, false, 5, 0),
        (123, NSEventModifierFlags::Shift, false, 4, 1),
        (124, NSEventModifierFlags::Shift, false, 5, 0),
        (123, NSEventModifierFlags::Option, false, 0, 0),
        (124, NSEventModifierFlags::Option, false, 5, 0),
        (123, NSEventModifierFlags::Command, false, 0, 0),
        (124, NSEventModifierFlags::Command, false, 12, 0),
        (126, none, false, 0, 0),
        (125, none, false, 12, 0),
    ] {
        f.arrow(code, modifiers, repeat, location, length);
    }
    f.text("中a😀e\u{301}👩‍💻", 11);
    for location in [6, 4, 2, 1, 0] {
        f.arrow(123, none, false, location, 0);
    }
    for location in [1, 2, 4, 6, 11] {
        f.arrow(124, none, false, location, 0);
    }
    f.view.setSelectedRange(NSRange::new(1, 5));
    f.arrow(123, none, false, 1, 0);
    f.view.setSelectedRange(NSRange::new(1, 5));
    f.arrow(124, none, false, 6, 0);
    f.text("first\nsecond\nthird", 9);
    f.arrow(123, NSEventModifierFlags::Command, false, 6, 0);
    f.arrow(124, NSEventModifierFlags::Command, false, 12, 0);
    f.arrow(124, none, false, 13, 0);
    f.arrow(123, none, false, 12, 0);

    // Prove unrelated input and hosts do not consume or edit this composer.
    let left = f.event(123, none, false);
    let before = f.view.selectedRange();
    assert!(!keyboard::keyboard_route(
        &f.host.view(),
        &f.event(9, NSEventModifierFlags::Command, false)
    ));
    let foreign = Fixture::new(mtm);
    assert!(
        !keyboard::keyboard_route(&foreign.host.view(), &left),
        "different window"
    );
    let peer = NSView::initWithFrame(NSView::alloc(mtm), f.host.view().frame());
    f.host.view().addSubview(&peer);
    assert!(
        !keyboard::keyboard_route(&peer, &left),
        "same window, different subtree"
    );
    f.host.view().setHidden(true);
    assert!(
        !keyboard::keyboard_route(&f.host.view(), &left),
        "hidden host"
    );
    f.host.view().setHidden(false);
    assert!(f.window.makeFirstResponder(Some(&f.window)));
    assert!(
        !keyboard::keyboard_route(&f.host.view(), &left),
        "non-text responder"
    );
    assert!(f.window.makeFirstResponder(Some(&f.view)));
    f.host.view().removeFromSuperview();
    assert!(
        !keyboard::keyboard_route(&f.host.view(), &left),
        "detached host"
    );
    assert_eq!(f.view.selectedRange(), before);
    assert_eq!(f.view.string().to_string(), "first\nsecond\nthird");
    assert_eq!(app.isActive(), was_active, "test never activates the app");
    println!("Offscreen native composer navigation and routing guards passed");
}
