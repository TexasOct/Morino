//! A menu opened over a native editor hands the keyboard back to the surface.
//! Kept apart from keyboard.rs, whose routing native-only harnesses compile alone.
use std::{
    cell::RefCell,
    ffi::c_void,
    sync::atomic::{AtomicU64, Ordering},
};

use objc2::{MainThreadMarker, msg_send, rc::Retained, sel};
use objc2_app_kit::{NSEvent, NSResponder, NSView, NSWindow};

unsafe extern "C" {
    /// libdispatch's main queue (`dispatch_get_main_queue()` is this address).
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

thread_local! {
    /// Views of the mounted native hosts: a menu that opens over one of them
    /// must find the host that holds the window's keyboard.
    static MOUNTED: RefCell<Vec<Retained<NSView>>> = const { RefCell::new(Vec::new()) };
    static RELEASED: RefCell<Option<Handoff>> = const { RefCell::new(None) };
    /// Native editor whose AppKit `firstResponder` dropped unexpectedly onto
    /// `NSWindow` (e.g., when composition subview reordering detaches a superview),
    /// kept until focus explicitly moves to GPUI or unmounts.
    static NATIVE_RESPONDER: RefCell<Option<Retained<NSView>>> = const { RefCell::new(None) };
    /// Native editor resigned on a pointer press outside native hosts before
    /// knowing whether that click opens an overlay (promoting into `RELEASED`)
    /// or stays in non-overlay UI (inline inputs, selectable text).
    static CLICK_DETACHED: RefCell<Option<Handoff>> = const { RefCell::new(None) };
}

struct Handoff {
    editor: Retained<NSView>,
    surface: Retained<NSView>,
}

pub(super) fn mounted(view: Retained<NSView>) {
    MOUNTED.with_borrow_mut(|mounted| mounted.push(view));
}

pub(super) fn unmounted(view: &NSView) {
    MOUNTED.with_borrow_mut(|mounted| mounted.retain(|held| !std::ptr::eq(&**held, view)));
    RELEASED.with_borrow_mut(|slot| {
        if slot
            .as_ref()
            .is_some_and(|handoff| handoff.editor.isDescendantOf(view))
        {
            *slot = None;
        }
    });
    CLICK_DETACHED.with_borrow_mut(|slot| {
        if slot
            .as_ref()
            .is_some_and(|handoff| handoff.editor.isDescendantOf(view))
        {
            *slot = None;
        }
    });
    NATIVE_RESPONDER.with_borrow_mut(|slot| {
        if slot
            .as_ref()
            .is_some_and(|editor| editor.isDescendantOf(view))
        {
            *slot = None;
        }
    });
}

/// A menu's field must receive keys while a native editor it floats over holds
/// the window's first responder. AppKit refuses a click handoff to the surface
/// root while an editor is first responder, so this resigns the editor first
/// (then the surface accepts), and gives first responder to the surface view
/// that takes composed text: an input method inserts through the window's
/// first responder, so it must be GPUI's view rather than a plain attachment.
pub(super) fn release_to_surface() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    if let Some(handoff) = CLICK_DETACHED.with_borrow_mut(Option::take)
        && let Some(window) = handoff.surface.window()
        && window.isKeyWindow()
        && holds_keyboard(&window, &handoff.surface)
    {
        RELEASED.with_borrow_mut(|released| *released = Some(handoff));
        return;
    }
    let hosts = MOUNTED.with_borrow(Clone::clone);
    for host in hosts {
        let Some(window) = host.window() else {
            continue;
        };
        if !window.isKeyWindow() {
            continue;
        }
        if window_owns_responder(&window) {
            let rescued = NATIVE_RESPONDER
                .with_borrow_mut(Option::take)
                .filter(|editor| {
                    !editor.isHiddenOrHasHiddenAncestor()
                        && editor.isDescendantOf(&host)
                        && editor.window().as_deref() == Some(&*window)
                });
            if let (Some(editor), Some(surface)) = (rescued, composed_text_view(&host)) {
                window.makeFirstResponder(Some(&surface));
                if holds_keyboard(&window, &surface) {
                    RELEASED.with_borrow_mut(|released| {
                        *released = Some(Handoff { editor, surface });
                    });
                }
            } else {
                reclaim_surface(&host, &window);
            }
            return;
        }
        if host.isHiddenOrHasHiddenAncestor() {
            continue;
        }
        let Some(editor) = window
            .firstResponder()
            .and_then(|first| first.downcast::<NSView>().ok())
        else {
            continue;
        };
        if !editor.isDescendantOf(&host) {
            continue;
        }
        let Some(surface) = composed_text_view(&host) else {
            return;
        };
        NATIVE_RESPONDER.with_borrow_mut(Option::take);
        // A successful makeFirstResponder can leave NSWindow itself as the
        // responder. Don't record a transfer to a plain attachment or window.
        if window.makeFirstResponder(None) {
            window.makeFirstResponder(Some(&surface));
            if holds_keyboard(&window, &surface) {
                RELEASED.with_borrow_mut(|released| {
                    *released = Some(Handoff { editor, surface });
                });
            } else {
                window.makeFirstResponder(Some(&editor));
            }
        }
        return;
    }
}

/// Permanently moves `firstResponder` from a native editor onto GPUI's text
/// client (for inline non-overlay fields focused via `auto_focus` or `Tab`),
/// clearing any pending overlay restore target.
pub(super) fn yield_to_surface() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    RELEASED.with_borrow_mut(Option::take);
    CLICK_DETACHED.with_borrow_mut(Option::take);
    NATIVE_RESPONDER.with_borrow_mut(Option::take);
    let hosts = MOUNTED.with_borrow(Clone::clone);
    for host in hosts {
        let Some(window) = host.window() else {
            continue;
        };
        if !window.isKeyWindow() {
            continue;
        }
        if window_owns_responder(&window) {
            reclaim_surface(&host, &window);
            return;
        }
        let Some(editor) = window
            .firstResponder()
            .and_then(|first| first.downcast::<NSView>().ok())
        else {
            continue;
        };
        if !editor.isDescendantOf(&host) {
            continue;
        }
        let Some(surface) = composed_text_view(&editor).or_else(|| composed_text_view(&host))
        else {
            return;
        };
        if window.makeFirstResponder(None) {
            window.makeFirstResponder(Some(&surface));
            if !holds_keyboard(&window, &surface) {
                window.makeFirstResponder(Some(&editor));
            }
        }
        return;
    }
}

/// NSH can focus an input while AppKit is still sending text to NSWindow.
/// Treat only that fallback as unowned; never steal another view's responder.
fn window_owns_responder(window: &NSWindow) -> bool {
    let responder: &NSResponder = window;
    window
        .firstResponder()
        .as_deref()
        .is_none_or(|current| std::ptr::eq(current, responder))
}

fn reclaim_surface(host: &NSView, window: &NSWindow) {
    if let Some(surface) = composed_text_view(host) {
        window.makeFirstResponder(Some(&surface));
    }
}

/// Handles `LeftMouseDown` on GPUI windows hosting native editors:
/// 1. When an overlay blocks the native host, recovers `NSWindow` fallback focus.
/// 2. When the click lands outside all mounted native hosts while one holds
///    `firstResponder`, resigns it synchronously onto GPUI's composed-text view
///    so inline NSH inputs and text selection receive Delete, Copy, and IME.
/// 3. When an unblocked click lands inside a native host, clears stale
///    restore/click handoffs so AppKit gives focus back to that native view.
pub(super) fn on_left_mouse_down(host: &NSView, event: &NSEvent, focus_blocked: bool) {
    if focus_blocked {
        recover_after_click(host, event);
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(window) = host.window() else {
        return;
    };
    if !window.isKeyWindow() || event.window(mtm).as_deref() != Some(&*window) {
        return;
    }
    let Some(content) = window.contentView() else {
        return;
    };
    // SAFETY: main-thread AppKit view coordinate conversion and hitTest:.
    let point = match unsafe { content.superview() } {
        Some(parent) => parent.convertPoint_fromView(event.locationInWindow(), None),
        None => event.locationInWindow(),
    };
    let Some(hit) = content.hitTest(point) else {
        return;
    };
    let hits_mounted =
        MOUNTED.with_borrow(|mounted| mounted.iter().any(|mounted| hit.isDescendantOf(mounted)));
    if hits_mounted {
        // The platform hands a press on a native view straight to AppKit, so
        // the surface never learns it is a press outside its own text and
        // areas: a selection it still holds keeps copy and select-all from the
        // native editor. NSH clears selections only for presses it routes
        // itself, and exposes no way to clear them from the host, so a press
        // into a native host leaves the surface's selection in place.
        RELEASED.with_borrow_mut(Option::take);
        CLICK_DETACHED.with_borrow_mut(Option::take);
        if let Some(editor) = window
            .firstResponder()
            .and_then(|first| first.downcast::<NSView>().ok())
            .filter(|view| {
                MOUNTED.with_borrow(|mounted| mounted.iter().any(|m| view.isDescendantOf(m)))
            })
        {
            NATIVE_RESPONDER.with_borrow_mut(|slot| *slot = Some(editor));
        }
        return;
    }
    NATIVE_RESPONDER.with_borrow_mut(Option::take);
    if window_owns_responder(&window) {
        reclaim_surface(host, &window);
        return;
    }
    let Some(editor) = window
        .firstResponder()
        .and_then(|first| first.downcast::<NSView>().ok())
    else {
        return;
    };
    let responder_is_native =
        MOUNTED.with_borrow(|mounted| mounted.iter().any(|mounted| editor.isDescendantOf(mounted)));
    if !responder_is_native {
        return;
    }
    let Some(surface) = composed_text_view(&editor).or_else(|| composed_text_view(host)) else {
        return;
    };
    RELEASED.with_borrow_mut(Option::take);
    if window.makeFirstResponder(None) {
        window.makeFirstResponder(Some(&surface));
        if holds_keyboard(&window, &surface) {
            CLICK_DETACHED.with_borrow_mut(|slot| {
                *slot = Some(Handoff { editor, surface });
            });
        } else {
            window.makeFirstResponder(Some(&editor));
        }
    }
}

/// Repair native delivery before AppKit dispatches the original overlay click.
/// This is also needed when focus fell back after the overlay's initial take.
pub(super) fn recover_after_click(host: &NSView, event: &NSEvent) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(window) = host.window() else {
        return;
    };
    if window.isKeyWindow()
        && event.window(mtm).as_deref() == Some(&*window)
        && window_owns_responder(&window)
    {
        reclaim_surface(host, &window);
    }
}

/// Find the GPUI text client before changing the AppKit first responder.
fn composed_text_view(host: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: NSView's superview accessor on the main thread.
    let mut ancestor = unsafe { host.superview() };
    while let Some(view) = ancestor {
        // SAFETY: querying selectors of a live main-thread view.
        let composes: bool = unsafe {
            let mark: bool = msg_send![&*view, respondsToSelector: sel!(setMarkedText:selectedRange:replacementRange:)];
            let insert: bool =
                msg_send![&*view, respondsToSelector: sel!(insertText:replacementRange:)];
            mark && insert
        };
        if composes {
            return Some(view);
        }
        // SAFETY: as above.
        ancestor = unsafe { view.superview() };
    }
    None
}

fn holds_keyboard(window: &NSWindow, view: &NSView) -> bool {
    let responder: &NSResponder = view;
    window
        .firstResponder()
        .as_deref()
        .is_some_and(|current| std::ptr::eq(current, responder))
}

/// Return focus only while the same surface still holds it in the original window.
fn give_back_to_editor() {
    let Some(Handoff { editor, surface }) = RELEASED.with_borrow_mut(Option::take) else {
        return;
    };
    let Some(window) = editor.window() else {
        return;
    };
    // Updating an inactive window's saved responder does not activate it.
    if !editor.isHiddenOrHasHiddenAncestor() && holds_keyboard(&window, &surface) {
        window.makeFirstResponder(Some(&editor));
    }
}

/// Tracks the live native `firstResponder` or recovers it if AppKit dropped
/// `firstResponder` onto `NSWindow` (for example after composition subview
/// reordering) while focus was not blocked and had not yielded to GPUI.
pub(super) fn sync_native_responder(host: &NSView, focus_blocked: bool) {
    if focus_blocked || host.isHiddenOrHasHiddenAncestor() {
        return;
    }
    let Some(window) = host.window() else {
        return;
    };
    if !window.isKeyWindow() {
        return;
    }
    if let Some(view) = window
        .firstResponder()
        .and_then(|first| first.downcast::<NSView>().ok())
    {
        if view.isDescendantOf(host) {
            NATIVE_RESPONDER.with_borrow_mut(|slot| *slot = Some(view));
        } else {
            NATIVE_RESPONDER.with_borrow_mut(|slot| {
                if slot
                    .as_ref()
                    .is_some_and(|saved| saved.isDescendantOf(host))
                {
                    *slot = None;
                }
            });
        }
        return;
    }
    if window_owns_responder(&window) {
        let saved = NATIVE_RESPONDER.with_borrow(|slot| {
            slot.as_ref()
                .filter(|saved| {
                    saved.isDescendantOf(host)
                        && !saved.isHiddenOrHasHiddenAncestor()
                        && saved.window().as_deref() == Some(&*window)
                })
                .cloned()
        });
        if let Some(editor) = saved {
            window.makeFirstResponder(Some(&editor));
        }
    }
}

pub(super) fn give_back_on_main() {
    on_main(give_back_to_editor);
}

pub(super) fn release_on_main() {
    on_main(release_to_surface);
}

pub(super) fn yield_on_main() {
    on_main(yield_to_surface);
}

// Overlay lifecycle notifications arrive on the NSH engine thread; AppKit's
// responder changes run on the main thread. A close can enqueue a restore just
// before another overlay opens, while GPUI still looks like the same responder.
static REQUESTS: AtomicU64 = AtomicU64::new(0);

struct Request {
    sequence: u64,
    work: fn(),
}

impl Request {
    fn new(requests: &AtomicU64, work: fn()) -> Self {
        Self {
            sequence: requests.fetch_add(1, Ordering::AcqRel).wrapping_add(1),
            work,
        }
    }

    fn run(self, requests: &AtomicU64) {
        if self.sequence == requests.load(Ordering::Acquire) {
            (self.work)();
        }
    }
}

pub(super) fn on_main(work: fn()) {
    let request = Box::into_raw(Box::new(Request::new(&REQUESTS, work)));
    // SAFETY: the main queue runs this callback once and owns the boxed context
    // until then. The request carries no AppKit objects across threads.
    unsafe {
        dispatch_async_f(
            std::ptr::addr_of!(_dispatch_main_q).cast(),
            request.cast(),
            run,
        );
    }
}

extern "C" fn run(context: *mut c_void) {
    // SAFETY: this consumes the unique allocation passed by on_main.
    let request = unsafe { Box::from_raw(context.cast::<Request>()) };
    request.run(&REQUESTS);
}

#[cfg(test)]
mod tests {
    #[test]
    fn reopened_overlay_invalidates_a_queued_focus_restore() {
        use super::*;

        let requests = AtomicU64::new(0);
        static TAKES: AtomicU64 = AtomicU64::new(0);
        let prior_close = Request::new(&requests, || panic!("stale close restored native focus"));
        let reopen = Request::new(&requests, || {
            TAKES.fetch_add(1, Ordering::Relaxed);
        });
        prior_close.run(&requests);
        reopen.run(&requests);
        assert_eq!(TAKES.load(Ordering::Relaxed), 1);
    }
}
