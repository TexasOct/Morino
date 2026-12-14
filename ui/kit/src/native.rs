//! Optional presentation seam for a backend-owned native attachment. The default
//! host uses the original native element unchanged; no input/runtime state lives
//! here and backend APIs must stay in the application adapter.
use std::rc::Rc;

use nsh_core::prelude::*;

#[derive(Clone)]
pub struct Presentation(pub Rc<dyn Fn(NativeView, View) -> AnyElement>);

/// Optional backend viewport tracking. Shared owners describe their existing
/// clipping containers; only the installed backend measures them.
pub type ClipPresenter =
    dyn Fn(ElementRef, Rc<dyn Fn() -> f32>, Rc<dyn Fn() -> AnyElement>) -> AnyElement;
#[derive(Clone)]
pub struct ClipScope(pub Rc<ClipPresenter>);

/// The surface-owned focus boundary visible to native components mounted
/// beneath it. It lives in the NSH context graph, so lazy regions (`when`,
/// `each`, `dynamic`) keep their panel's boundary even when they mount long
/// after the panel body was built.
#[derive(Clone)]
pub struct FocusListener(pub Rc<dyn Fn()>);

/// Provides the focus listener to native bodies built in the current owner.
pub fn provide_focus_listener(listener: Rc<dyn Fn()>) {
    crate::scope::provide_in_scope(FocusListener(listener));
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
    let native = match crate::scope::from_scope::<FocusListener>() {
        Some(FocusListener(listener)) => native.on_native_event(move |event: &NativeEvent| {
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
