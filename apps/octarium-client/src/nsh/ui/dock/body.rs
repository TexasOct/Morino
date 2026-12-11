//! Plugin-owned Dock bodies.
//!
//! A kind that grows a native body answers through `TabKind::body`; the
//! window only runs the closure the plugin installed.

use nsh_core::prelude::{AnyElement, Memo};
use octarium_ui_plugin_wire::{FrameFacts, FramePhase, KindId};
use octarium_ui_window::{
    dock::tabs::DockCopy,
    plugin::{Body as PluginBody, BodyCx},
};

use crate::nsh::window::{ViewState, kinds};
use octarium_ui_window::plugin::TabItem;

/// Whether `kind` can draw a body from the plugin kernel.
pub(crate) fn has_body(state: &ViewState, kind: &KindId) -> bool {
    kinds::plugin_tab(state, kind).is_some_and(|plugin| !matches!(plugin.body(), PluginBody::None))
}

/// Mount one tab's plugin body.
pub(crate) fn mount(
    state: &ViewState,
    item: TabItem,
    copy: DockCopy,
    interactive: Memo<bool>,
) -> Option<AnyElement> {
    let plugin = kinds::plugin_tab(state, &item.kind())?;
    let plugin_item = kinds::plugin_item(state, &item)?;
    match plugin.body() {
        PluginBody::Native(build) => {
            Some(kinds::with_plugin_tab_cx(state, None, Some(copy), |tab| {
                build(&BodyCx {
                    tab: *tab,
                    item: &plugin_item,
                    leaf: Some(state.leaf_id()),
                    copy,
                    interactive: interactive.get(),
                    facts: FrameFacts {
                        host: tab.host,
                        phase: FramePhase::Frame,
                    },
                    projection: None,
                    placements: None,
                    workspace_visible: None,
                    header_visible: None,
                    family: None,
                    primary_surface: false,
                    compact: false,
                })
            }))
        }
        PluginBody::Declarative(_) | PluginBody::None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plugin_kinds_have_a_body() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let state = ViewState::fixture_unavailable();
        crate::nsh::window::states::mount_test_window(&state);
        assert!(has_body(&state, &octarium_ui_browser::tab::KIND_ID));
        assert!(!has_body(
            &state,
            &octarium_ui_plugin_wire::KindId::from_static("unknown")
        ));
    }

    #[test]
    fn a_plugin_body_is_a_closure_not_a_table_entry() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let state = ViewState::fixture_unavailable();
        crate::nsh::window::states::mount_test_window(&state);
        let tab = kinds::plugin_tab(&state, &octarium_ui_browser::tab::KIND_ID)
            .expect("the browser plugin is installed");
        assert!(matches!(tab.body(), PluginBody::Native(_)));
    }
}
