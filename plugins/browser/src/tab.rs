//! Browser tab identity and Dock presentation.

use std::{cell::RefCell, rc::Rc};

use morino_domain::workspace::BrowserTabId;
use morino_plugin_sdk::i18n::{I18n, message::MessageRef};
use morino_ui_kit::style::{self, dimension};
use morino_ui_surface::plugin::ResourceKey;
use nsh_core::prelude::*;
use serde_json::Value;

/// The interface copy a browser tab renders in.
pub type TabCopy = ReadSignal<Rc<RefCell<I18n>>>;

/// The browser panel kind.
pub const KIND: &str = "browser";

fn tr(copy: TabCopy, id: impl Into<MessageRef>) -> String {
    crate::i18n::register();
    copy.with(|i18n| i18n.borrow_mut().tr_ref(id, &[]))
}

pub fn title(copy: TabCopy) -> String {
    tr(copy, crate::i18n::BrowserMessage::BrowserTab)
}

pub fn globe() -> AnyElement {
    style::icon("browser")
        .size(px(dimension::FILE_TREE_ICON))
        .flex_none()
        .into_element()
}

/// The resource identity of one browser tab.
pub fn resource(id: &BrowserTabId) -> ResourceKey {
    ResourceKey::new(KIND, id.as_str())
}

/// The browser id a resource addresses, if it is one.
pub fn tab_id(resource: &ResourceKey) -> Option<BrowserTabId> {
    if resource.kind != KIND {
        return None;
    }
    serde_json::from_value(Value::String(resource.key.clone())).ok()
}
