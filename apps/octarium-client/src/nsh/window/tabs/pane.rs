//! Resource identities for pane open/close, independent of the item variant.
use crate::nsh::window::{
    ViewState,
    pane::{item::PaneItem, placement::ResourceIdentity},
};

/// The exact resource behind `item` in the current registry.
pub(crate) fn identity(state: &ViewState, item: &PaneItem) -> Option<ResourceIdentity> {
    crate::nsh::window::kinds::resource(state, item).or_else(|| {
        // A kind that renders entirely inside the Dock owns no backend
        // resource: its registered merge key is the whole placement identity.
        Some(ResourceIdentity::Dock {
            kind: item.kind(),
            key: crate::nsh::window::kinds::merge_key(state, &item.kind(), item.identity())?,
        })
    })
}

/// Tabs that carry a backend resource move by exact identity.
pub(crate) fn is_resource_tab(state: &ViewState, item: &PaneItem) -> bool {
    crate::nsh::window::kinds::carries_resource(state, &item.kind())
}

/// Whether `item` is the exact tab for `identity`. Session tabs move through
/// their own selection path, never as a native-body resource.
pub(crate) fn item_owns_resource(
    state: &ViewState,
    item: &PaneItem,
    identity: &ResourceIdentity,
) -> bool {
    crate::nsh::window::kinds::owns_resource(state, item, identity)
}

/// Kind-owned logical identity consumed by window placement.
pub(crate) fn logical_key(
    identity: &ResourceIdentity,
) -> Option<octarium_ui_window::window::resource::ResourceKey> {
    item(identity).map(|item| item.resource_key())
}

/// The tab that represents `identity`.
pub(crate) fn item(identity: &ResourceIdentity) -> Option<PaneItem> {
    Some(match identity {
        ResourceIdentity::Session { key, .. } => PaneItem::session(key.clone()),
        ResourceIdentity::File { file, .. } => PaneItem::file(file.clone()),
        ResourceIdentity::Terminal { binding_request } => PaneItem::terminal(*binding_request),
        // A dock-local window is transient; nothing saved owns it.
        ResourceIdentity::Dock { .. } => return None,
    })
}
