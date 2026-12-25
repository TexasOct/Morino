//! Original AppKit arrows -> production local-monitor route -> real Grid/body -> PTY.
//! Private unordered windows only; not physical GPUIView/IME acceptance.
use std::{
    ops::{Deref, DerefMut},
    time::{Duration, Instant},
};

use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained};
use objc2_app_kit::{
    NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRange, NSRect, NSSize, NSString};

use super::keyboard;
use crate::terminal_fixture::TerminalFixture;

struct Fixture {
    terminal: TerminalFixture,
    window: Retained<NSWindow>,
}

impl Deref for Fixture {
    type Target = TerminalFixture;

    fn deref(&self) -> &Self::Target {
        &self.terminal
    }
}

impl DerefMut for Fixture {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.terminal
    }
}

impl Fixture {
    fn new(mtm: MainThreadMarker) -> Self {
        let terminal = TerminalFixture::new(640., 400.);
        let grid = &terminal.grid;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0., 0.), NSSize::new(640., 400.)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setContentView(Some(grid));
        grid.setFrameSize(NSSize::new(640., 400.));
        let mut f = Self { terminal, window };
        f.until(|f| f.ready());
        assert!(f.window.makeFirstResponder(Some(&f.grid)));
        assert!(!f.window.isVisible());
        assert!(!f.window.isKeyWindow());
        f
    }

    fn until(&mut self, mut done: impl FnMut(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump();
            if done(self) {
                return;
            }
            assert!(Instant::now() < end, "terminal routing fixture timeout");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn event(&self, code: u16, flags: NSEventModifierFlags, repeat: bool) -> Retained<NSEvent> {
        let text = NSString::from_str(match code {
            115 => "\u{f729}",
            116 => "\u{f72c}",
            117 => "\u{f728}",
            119 => "\u{f72b}",
            121 => "\u{f72d}",
            123 => "\u{f702}",
            124 => "\u{f703}",
            125 => "\u{f701}",
            126 => "\u{f700}",
            _ => unreachable!(),
        });
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(NSEventType::KeyDown, NSPoint::new(0., 0.), NSEventModifierFlags::NumericPad | NSEventModifierFlags::Function | flags, 0., self.window.windowNumber(), None, &text, &text, repeat, code).unwrap()
    }
    fn arrow(&mut self, code: u16, flags: NSEventModifierFlags, repeat: bool, expected: &[u8]) {
        let count = self.lane.writes.lock().unwrap().len();
        let history = self.history.len();
        assert!(keyboard::keyboard_route(
            &self.grid,
            &self.event(code, flags, repeat)
        ));
        self.until(|f| f.lane.writes.lock().unwrap().len() > count);
        assert_eq!(self.lane.writes.lock().unwrap().len(), count + 1);
        assert_eq!(self.lane.writes.lock().unwrap()[count], expected);
        assert_eq!(
            self.history[history..]
                .iter()
                .filter(|e| e["command"].get("Key").is_some())
                .count(),
            1
        );
    }
    fn mode(&mut self, application: bool) {
        let (bytes, title): (&[u8], &str) = if application {
            (b"\x1b[?1h\x1b]2;route-app\x07", "route-app")
        } else {
            (b"\x1b[?1l\x1b]2;route-normal\x07", "route-normal")
        };
        self.lane.output.lock().unwrap().extend_from_slice(bytes);
        self.until(|f| {
            f.controller.latest().is_some_and(|v| {
                v.title == title
                    && f.frame.as_ref().is_some_and(|n| {
                        n["sequence"].as_u64().is_some_and(|seq| seq >= v.sequence)
                    })
            })
        });
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let mut f = Fixture::new(mtm);
    let generation = f.controller.generation();
    for application in [false, true, false] {
        f.mode(application);
        for (code, suffix) in [(123, b'D'), (124, b'C'), (125, b'B'), (126, b'A')] {
            f.arrow(
                code,
                NSEventModifierFlags::empty(),
                false,
                &[0x1b, if application { b'O' } else { b'[' }, suffix],
            );
        }
    }
    f.arrow(123, NSEventModifierFlags::empty(), true, b"\x1b[D");
    f.arrow(117, NSEventModifierFlags::empty(), false, b"\x1b[3~");
    f.arrow(115, NSEventModifierFlags::empty(), false, b"\x1b[H");
    f.arrow(119, NSEventModifierFlags::empty(), false, b"\x1b[F");
    f.arrow(124, NSEventModifierFlags::Shift, false, b"\x1b[1;2C");
    f.arrow(125, NSEventModifierFlags::Option, false, b"\x1b[1;3B");
    f.arrow(126, NSEventModifierFlags::Control, false, b"\x1b[1;5A");
    let count = f.lane.writes.lock().unwrap().len();
    let history = f.history.len();
    assert!(keyboard::keyboard_route(
        &f.grid,
        &f.event(123, NSEventModifierFlags::Command, false)
    ));
    f.pump();
    assert_eq!(
        f.history[history..]
            .iter()
            .filter(|e| e["command"].get("Key").is_some())
            .count(),
        0,
        "Command arrows must not be terminal keys"
    );
    let left = f.event(123, NSEventModifierFlags::empty(), false);
    let foreign = Fixture::new(mtm);
    assert!(!keyboard::keyboard_route(&foreign.grid, &left));
    let peer = NSView::initWithFrame(NSView::alloc(mtm), f.grid.frame());
    f.grid.addSubview(&peer);
    assert!(!keyboard::keyboard_route(&peer, &left));
    f.grid.setHidden(true);
    assert!(!keyboard::keyboard_route(&f.grid, &left));
    f.grid.setHidden(false);
    assert!(f.window.makeFirstResponder(Some(&f.window)));
    assert!(!keyboard::keyboard_route(&f.grid, &left));
    assert!(f.window.makeFirstResponder(Some(&f.grid)));
    // Actual NSTextInputClient marked text must stay on interpretKeyEvents,
    // never become an additional raw terminal Key command.
    let marked = NSString::from_str("合成");
    unsafe {
        let _: () = msg_send![&*f.grid, setMarkedText: &*marked, selectedRange: NSRange::new(0, 0), replacementRange: NSRange::new(usize::MAX, 0)];
    }
    f.pump();
    let history = f.history.len();
    assert!(keyboard::keyboard_route(&f.grid, &left));
    f.pump();
    assert!(
        !f.history[history..]
            .iter()
            .any(|e| e["command"].get("Key").is_some())
    );
    unsafe {
        let _: () = msg_send![&*f.grid, unmarkText];
    }
    f.pump();
    assert_eq!(f.lane.writes.lock().unwrap().len(), count);
    f.grid.removeFromSuperview();
    assert!(!keyboard::keyboard_route(&f.grid, &left));
    let mut mount = None;
    let mut sequence = 0;
    for event in &f.history {
        if event.get("command").is_none() {
            continue;
        }
        assert_eq!(event["generation"], generation);
        assert_eq!(*mount.get_or_insert(event["mount"].clone()), event["mount"]);
        let next = event["sequence"].as_u64().unwrap();
        assert!(next > sequence);
        sequence = next;
    }
    assert!(!f.window.isVisible());
    assert!(!f.window.isKeyWindow());
    println!(
        "Offscreen terminal production route: all four arrows, cursor modes, modifiers/repeat, marked input and custody guards passed"
    );
}
