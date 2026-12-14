//! Kernel-owned focus boundaries around mounted panel bodies.
//!
//! A pane becomes active from where focus actually lands, not from a feature
//! dispatching its own focus command. The boundary covers both kinds of
//! content the frame mounts:
//!
//! - NSH-rendered content reports through `ElementRef::on_focus_in` on the
//!   wrapper around the body.
//! - Native retained bodies report through their shared `focused` event; the
//!   kit forwards it to the same boundary while the body mounts.

use std::rc::Rc;

use nsh_core::prelude::*;

use crate::frame::navigation_blocked;
use crate::plugin::{GuardArbitrator, HostCommand, ResourceKey};

/// Wraps one mounted panel body in a focus boundary that activates `resource`.
///
/// `can_activate` lets a retained slot refuse focus while it is parked or
/// hidden; the command itself is idempotent when the pane is already active.
pub(crate) fn boundary(
    resource: ResourceKey,
    sink: Rc<dyn Fn(HostCommand)>,
    guards: GuardArbitrator,
    can_activate: impl Fn() -> bool + 'static,
    mount: impl FnOnce() -> AnyElement,
) -> AnyElement {
    let activate: Rc<dyn Fn()> = Rc::new(move || {
        if !can_activate() || navigation_blocked(&guards) {
            return;
        }
        sink(HostCommand::ContentFocus(resource.clone()));
    });
    let focus = element_ref();
    let entering = activate.clone();
    focus.on_focus_in(move || entering());
    let body = octarium_ui_kit::native::with_focus_listener(activate, mount);
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .element_ref(&focus)
        .child(body)
        .into_element()
}
