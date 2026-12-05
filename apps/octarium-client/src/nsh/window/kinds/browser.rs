//! Browser tab metadata used by window policy and Dock presentation.
use std::any::Any;

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::BrowserTabId;
use octarium_i18n::message::MessageId;
use octarium_ui_surface::window::tab::{Tab, TabKind};
use octarium_ui_theme::style::{self, dimension};

use super::TabCopy;
use crate::nsh::window::{ViewState, pane::item::PaneItem};

pub(super) fn close_local(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    if let Some(id) = item.as_browser() {
        state.browser_urls.update(|urls| {
            urls.remove(&(workspace.clone(), id.clone()));
        });
    }
}

pub(in crate::nsh) const KIND: BrowserKind = BrowserKind;
pub(in crate::nsh) struct BrowserKind;
struct BrowserTab(TabCopy);

fn tr(copy: TabCopy, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}

impl TabKind for BrowserKind {
    fn id(&self) -> &'static str {
        "browser"
    }
    fn tab<'a>(
        &self,
        identity: &'a dyn Any,
        host: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Tab + 'a>> {
        identity.downcast_ref::<BrowserTabId>()?;
        Some(Box::new(BrowserTab(*host?.downcast::<TabCopy>().ok()?)))
    }
    fn requires_backend(&self) -> bool {
        false
    }
    fn merge_key(&self, identity: &dyn Any) -> Option<String> {
        Some(identity.downcast_ref::<BrowserTabId>()?.as_str().to_owned())
    }
}

impl Tab for BrowserTab {
    fn title(&self) -> String {
        tr(self.0, MessageId::BrowserTab)
    }
    fn close_title(&self) -> String {
        self.title()
    }
    fn accessibility(&self) -> String {
        self.title()
    }
    fn dirty(&self) -> bool {
        false
    }
    fn decoration(&self) -> AnyElement {
        style::icon("globe")
            .size(px(dimension::FILE_TREE_ICON))
            .flex_none()
            .into_element()
    }
}
