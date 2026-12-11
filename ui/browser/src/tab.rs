//! Browser tab identity and Dock presentation.

use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_domain::workspace::BrowserTabId;
use octarium_i18n::message::MessageId;
use octarium_ui_plugin_wire::KindId;
use octarium_ui_theme::style::{self, dimension};
use octarium_ui_window::plugin::{self, TabItem, TabKey};

/// The interface copy a browser tab renders in.
pub type TabCopy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

pub const KIND_ID: KindId = KindId::from_static("browser");

fn tr(copy: TabCopy, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}

fn globe() -> AnyElement {
    style::icon("globe")
        .size(px(dimension::FILE_TREE_ICON))
        .flex_none()
        .into_element()
}

/// One Browser tab's appearance: the localized title and the globe.
pub fn tab_parts(copy: TabCopy) -> plugin::TabParts {
    plugin::TabParts::new(tr(copy, MessageId::BrowserTab), globe())
}

/// A browser tab's own payload: the logical id the URL table is keyed by.
#[derive(Clone, Debug)]
pub struct BrowserTab {
    id: BrowserTabId,
}

impl BrowserTab {
    /// The window tab for one browser id.
    ///
    /// Restore uses this too, so it never has to round-trip through the saved
    /// layout just to rebuild a tab.
    pub fn item(id: BrowserTabId) -> TabItem {
        TabItem::new(TabKey::new(KIND_ID, id.as_str()), Self { id })
    }

    pub fn id(&self) -> &BrowserTabId {
        &self.id
    }
}

/// The browser payload of `item`, when it is a browser tab.
pub fn browser_tab(item: &TabItem) -> Option<&BrowserTab> {
    if item.key.kind != KIND_ID {
        return None;
    }
    item.payload::<BrowserTab>()
}

/// The logical id of a browser `item`.
pub fn tab_id(item: &TabItem) -> Option<BrowserTabId> {
    browser_tab(item).map(|tab| tab.id.clone())
}
