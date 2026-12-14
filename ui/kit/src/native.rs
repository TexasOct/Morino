//! Optional presentation seam for a backend-owned native attachment. The default
//! host uses the original native element unchanged; no input/runtime state lives
//! here and backend APIs must stay in the application adapter.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;

#[derive(Clone)]
pub struct Presentation(pub Rc<dyn Fn(NativeView, View) -> AnyElement>);

/// Optional backend viewport tracking. Shared owners describe their existing
/// clipping containers; only the installed backend measures them.
pub type ClipPresenter =
    dyn Fn(ElementRef, Rc<dyn Fn() -> f32>, Rc<dyn Fn() -> AnyElement>) -> AnyElement;
#[derive(Clone)]
pub struct ClipScope(pub Rc<ClipPresenter>);

thread_local! {
    /// Focus listeners for the native bodies currently being mounted. A
    /// surface owns the pane boundary; the kit only carries the callback from
    /// that boundary to the shared `present` seam.
    static FOCUS_LISTENERS: RefCell<Vec<Rc<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

/// Runs `build` with a surface-owned focus listener visible to every native
/// presentation built inside it. A native component that reports `focused`
/// therefore activates its pane without the owning feature writing a hook.
pub fn with_focus_listener<R>(listener: Rc<dyn Fn()>, build: impl FnOnce() -> R) -> R {
    struct Pop;

    impl Drop for Pop {
        fn drop(&mut self) {
            FOCUS_LISTENERS.with(|stack| {
                stack.borrow_mut().pop();
            });
        }
    }

    FOCUS_LISTENERS.with(|stack| stack.borrow_mut().push(listener));
    let _pop = Pop;
    build()
}

fn current_focus_listener() -> Option<Rc<dyn Fn()>> {
    FOCUS_LISTENERS.with(|stack| stack.borrow().last().cloned())
}

pub fn clip_scope(
    element: ElementRef,
    radius: impl Fn() -> f32 + 'static,
    child: impl Fn() -> AnyElement + 'static,
) -> AnyElement {
    match use_context::<ClipScope>() {
        Some(scope) => (scope.0)(element, Rc::new(radius), Rc::new(child)),
        None => child(),
    }
}

pub fn present(
    native: NativeView,
    slot: View,
    default: impl FnOnce(NativeView) -> NativeView,
) -> AnyElement {
    let native = match current_focus_listener() {
        Some(listener) => native.on_native_event(move |event: &NativeEvent| {
            if event.name.as_ref() == "focused" {
                listener();
            }
        }),
        None => native,
    };
    match use_context::<Presentation>() {
        Some(presentation) => (presentation.0)(native, slot),
        None => default(native).into_element(),
    }
}
