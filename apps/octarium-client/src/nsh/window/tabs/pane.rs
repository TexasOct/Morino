//! Resource identities for pane open/close, independent of the item variant.
use octarium_ui_window::plugin::{ResourceId, TabItem};

use crate::nsh::window::ViewState;

/// The exact resource behind `item` in the current registry.
///
/// No feature-reported resource means no backend identity: a tab key is a
/// placement address, not a resource, and must not admit a close.
pub(crate) fn identity(state: &ViewState, item: &TabItem) -> Option<ResourceId> {
    crate::nsh::window::kinds::resource(state, item)
}

/// Tabs that carry a backend resource move by exact identity.
pub(crate) fn is_resource_tab(state: &ViewState, item: &TabItem) -> bool {
    crate::nsh::window::kinds::carries_resource(state, &item.key.kind)
}

/// Whether `item` is the exact tab for `resource`. Session tabs move through
/// their own selection path, never as a native-body resource.
pub(crate) fn item_owns_resource(state: &ViewState, item: &TabItem, resource: &ResourceId) -> bool {
    crate::nsh::window::kinds::owns_resource(state, item, resource)
}
