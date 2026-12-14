//! Add the CEF Cocoa event contract to the application class owned by the host.
use std::{cell::Cell, mem::transmute};

use objc2::{
    MainThreadMarker, class, ffi,
    runtime::{AnyClass, AnyObject, AnyProtocol, Bool, Imp, NSObjectProtocol, Sel},
    sel,
};
use objc2_app_kit::NSEvent;

thread_local! {
    static ORIGINAL_SEND: Cell<Option<SendEvent>> = const { Cell::new(None) };
    static HANDLING_SEND: Cell<bool> = const { Cell::new(false) };
}

type SendEvent = unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSEvent);

pub(super) fn install(_mtm: MainThreadMarker, gpui: bool) -> Result<(), &'static str> {
    let class = if gpui {
        AnyClass::get(c"GPUIApplication").ok_or("GPUI application class is unavailable")?
    } else {
        class!(NSApplication)
    };
    let send_selector = sel!(sendEvent:);
    let original = class
        .instance_method(send_selector)
        .ok_or("AppKit sendEvent: is missing")?;
    let class = std::ptr::from_ref(class).cast_mut();
    // SAFETY: These are main-thread NSApplication instance methods. The two
    // selectors use BOOL and void(BOOL) respectively. sendEvent: keeps its
    // existing AppKit ABI and forwards to the original implementation.
    unsafe {
        let get = transmute::<extern "C-unwind" fn(&AnyObject, Sel) -> Bool, Imp>(handling);
        let set = transmute::<extern "C-unwind" fn(&AnyObject, Sel, Bool), Imp>(set_handling);
        if !ffi::class_addMethod(class, sel!(isHandlingSendEvent), get, c"B@:".as_ptr()).as_bool()
            || !ffi::class_addMethod(class, sel!(setHandlingSendEvent:), set, c"v@:B".as_ptr())
                .as_bool()
        {
            return Err("CEF event selectors already exist on the host");
        }
        ORIGINAL_SEND.set(Some(transmute::<Imp, SendEvent>(original.implementation())));
        let send = transmute::<SendEvent, Imp>(send_event);
        ffi::class_replaceMethod(
            class,
            send_selector,
            send,
            ffi::method_getTypeEncoding(original),
        );
    }
    Ok(())
}

pub(super) fn conform() -> bool {
    // CEF's public CefAppProtocol is a header-only marker for embedders. The
    // loaded Chromium framework exports the protocol checked by its event code.
    let Some(protocol) = AnyProtocol::get(c"CrAppControlProtocol") else {
        return false;
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = objc2_app_kit::NSApp(mtm);
    // SAFETY: the application class has the two methods installed above.
    unsafe {
        ffi::class_addProtocol(std::ptr::from_ref(app.class()).cast_mut(), protocol);
    }
    app.conformsToProtocol(protocol)
}

extern "C-unwind" fn handling(_: &AnyObject, _: Sel) -> Bool {
    Bool::new(HANDLING_SEND.get())
}

extern "C-unwind" fn set_handling(_: &AnyObject, _: Sel, value: Bool) {
    HANDLING_SEND.set(value.as_bool());
}

unsafe extern "C-unwind" fn send_event(app: &AnyObject, selector: Sel, event: &NSEvent) {
    let prior = HANDLING_SEND.replace(true);
    if let Some(original) = ORIGINAL_SEND.get() {
        // SAFETY: This is the saved implementation of the same selector.
        unsafe { original(app, selector, event) };
    }
    HANDLING_SEND.set(prior);
}
