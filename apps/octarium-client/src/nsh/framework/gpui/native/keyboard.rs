//! Keep native navigation out of GPUIView's competing input context.
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSView};

/// Owned by exactly one mounted native subtree, removed before detaching it.
pub(super) struct Keyboard(Retained<AnyObject>);

impl Keyboard {
    #[allow(dead_code)]
    pub(super) fn new(
        view: Retained<NSView>,
        on_click: impl Fn(&NSView, &NSEvent) + 'static,
    ) -> Self {
        Self::with_key_handler(view, on_click, |_| {})
    }

    #[allow(dead_code)]
    pub(super) fn with_key_handler(
        view: Retained<NSView>,
        on_click: impl Fn(&NSView, &NSEvent) + 'static,
        on_key: impl Fn(&NSView) + 'static,
    ) -> Self {
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit's local monitor supplies a live event on the main thread.
            let event_ref = unsafe { event.as_ref() };
            if event_ref.r#type() == NSEventType::LeftMouseDown {
                on_click(&view, event_ref);
                // Keep stock hit testing, caret placement and selection intact.
                return event.as_ptr();
            }
            on_key(&view);
            if route(&view, event_ref) {
                std::ptr::null_mut()
            } else {
                event.as_ptr()
            }
        });
        // SAFETY: the callback returns its borrowed event or null. AppKit copies
        // the block; our monitor token removes it before releasing the native host.
        Self(
            unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::KeyDown | NSEventMask::LeftMouseDown,
                    &handler,
                )
            }
            .expect("native navigation keyboard monitor"),
        )
    }
}

const fn is_native_navigation_key(code: u16) -> bool {
    // Function-key zone that AppKit offers to `performKeyEquivalent:` before
    // `keyDown:`: Home (115), PageUp (116), Forward Delete (117), End (119),
    // PageDown (121), and Arrows (123..=126).
    matches!(code, 115..=117 | 119 | 121 | 123..=126)
}

pub(super) fn route(host: &NSView, event: &NSEvent) -> bool {
    // Only navigation / function-delete keys and Composer completion Tab are
    // eligible; printable input and menu equivalents retain normal dispatch.
    let navigation = is_native_navigation_key(event.keyCode());
    if (!navigation && event.keyCode() != 48) || host.isHiddenOrHasHiddenAncestor() {
        return false;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(window) = host.window() else {
        return false;
    };
    if event.window(mtm).as_deref() != Some(&*window) {
        return false;
    }
    let Some(responder) = window.firstResponder() else {
        return false;
    };
    // Both TextKit editors and the terminal's NSTextInputClient Grid own
    // navigation. Scope by the mounted native subtree, not NSTextView class:
    // otherwise GPUIView consumes terminal arrows before Grid.keyDown runs.
    let Some(view) = responder.downcast_ref::<NSView>() else {
        return false;
    };
    if !view.isDescendantOf(host) {
        return false;
    }
    if !navigation {
        // GPUI normally uses Tab for focus traversal. Only consume it when the
        // focused Composer owns a current slash completion.
        return octarium_client::nsh::native::composer::accept_completion_tab(&responder, event);
    }
    // NSApplication normally offers function keys to performKeyEquivalent:
    // first. GPUIView can consume them via its own NSTextInputContext, even
    // while this foreign native view is first responder (Left became U+001C).
    // Calling the owning responder directly bypasses only that arbitration.
    responder.keyDown(event);
    true
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        // SAFETY: this is the token returned by addLocalMonitor above.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

#[allow(unused)]
#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained};
    use objc2_app_kit::{
        NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType, NSView, NSWindow,
        NSWindowStyleMask,
    };
    use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

    use super::*;

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = Cell<u16>]
        #[name = "OctariumKeyboardRouteProbe"]
        struct ProbeView;
        unsafe impl NSObjectProtocol for ProbeView {}
        impl ProbeView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool {
                true
            }
            #[unsafe(method(keyDown:))]
            fn key_down(&self, event: &NSEvent) {
                self.ivars().set(event.keyCode());
            }
        }
    );

    #[test]
    fn route_protects_forward_delete_navigation_and_skips_printable_keys() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(200.0, 100.0)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let view = ProbeView::alloc(mtm).set_ivars(Cell::new(0));
        let view: Retained<ProbeView> = unsafe {
            msg_send![super(view), initWithFrame: NSRect::new(NSPoint::ZERO, NSSize::new(200.0, 100.0))]
        };
        window.setContentView(Some(&view));
        assert!(window.makeFirstResponder(Some(&view)));
        let host: &NSView = &view;
        let key_event = |code: u16, ch: &str| {
            let s = NSString::from_str(ch);
            NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                NSEventType::KeyDown,
                NSPoint::ZERO,
                NSEventModifierFlags::Function,
                0.0,
                window.windowNumber(),
                None,
                &s,
                &s,
                false,
                code,
            )
            .unwrap()
        };
        for (code, ch) in [
            (115, "\u{f729}"),
            (116, "\u{f72c}"),
            (117, "\u{f728}"),
            (119, "\u{f72b}"),
            (121, "\u{f72d}"),
            (123, "\u{f702}"),
        ] {
            view.ivars().set(0);
            assert!(route(host, &key_event(code, ch)), "code {code} must route");
            assert_eq!(view.ivars().get(), code);
        }
        assert!(!route(host, &key_event(51, "\x7f")));
        assert!(!route(host, &key_event(0, "a")));
    }
}
