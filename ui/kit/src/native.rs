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
    match use_context::<Presentation>() {
        Some(presentation) => (presentation.0)(native, slot),
        None => default(native).into_element(),
    }
}
