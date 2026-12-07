//! Resource identities for pane open/close, independent of the item variant.
use crate::nsh::window::{
    ViewState,
    model::Model,
    pane::{item::PaneItem, placement::ResourceIdentity},
};

/// The exact resource behind `item` in the current registry.
pub(crate) fn identity(
    state: &ViewState,
    model: &Model,
    item: &PaneItem,
) -> Option<ResourceIdentity> {
    if let Some(key) = item.as_session() {
        let row = model.sessions.iter().find(|row| &row.key == key)?;
        return Some(ResourceIdentity::Session {
            authority_request: model.request,
            key: key.clone(),
            service: model.service.clone(),
            incarnation: row.incarnation,
            generation: row.generation,
            revision: row.revision,
        });
    }
    if let Some(file) = item.as_file() {
        let editor = state.file_editor(model.selected.as_ref()?)?;
        let view = editor.view();
        let document = view
            .documents
            .iter()
            .find(|document| &document.file == file)?;
        return Some(ResourceIdentity::File {
            file: file.clone(),
            incarnation: document.incarnation,
        });
    }
    if let Some(request) = item.as_terminal() {
        return Some(ResourceIdentity::Terminal {
            binding_request: request,
        });
    }
    // A kind that renders entirely inside the Dock owns no backend resource:
    // its registered merge key is the whole placement identity.
    Some(ResourceIdentity::Dock {
        kind: item.kind(),
        key: crate::nsh::window::kinds::merge_key(state, item.kind(), item.identity())?,
    })
}

/// Tabs that carry a backend resource move by exact identity.
pub(crate) fn is_resource_tab(item: &PaneItem) -> bool {
    item.as_file().is_some() || item.as_terminal().is_some()
}

/// Whether `item` is the exact tab for `identity`. Session tabs move through
/// their own selection path, never as a native-body resource.
pub(crate) fn item_owns_resource(item: &PaneItem, identity: &ResourceIdentity) -> bool {
    match identity {
        ResourceIdentity::File { file, .. } => item.as_file() == Some(file),
        ResourceIdentity::Terminal { binding_request } => {
            item.as_terminal() == Some(*binding_request)
        }
        ResourceIdentity::Session { .. } => false,
        // A dock-local window moves through its tab, never through the
        // placement map: it is not a backend resource.
        ResourceIdentity::Dock { .. } => false,
    }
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
