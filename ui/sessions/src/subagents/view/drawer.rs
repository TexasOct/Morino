use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_window::{Page, PageDescriptor, PageId};

use super::{Inspect, Source, SubagentsCopy, subagents_panel_localized};

pub const SUBAGENTS_DRAWER: PageDescriptor = PageDescriptor {
    id: PageId("octarium.subagents/browser"),
    title: MessageId::SubagentsTitle,
    icon: "bot",
};

pub struct SubagentsDrawerPage {
    pub source: Memo<Option<Source>>,
    pub visible: Memo<bool>,
    pub composing: Memo<bool>,
    pub inspect: Inspect,
    pub copy: SubagentsCopy,
}

impl Page for SubagentsDrawerPage {
    const DESCRIPTOR: PageDescriptor = SUBAGENTS_DRAWER;

    fn mount(self) -> AnyElement {
        subagents_panel_localized(
            self.source,
            self.visible,
            self.composing,
            self.inspect,
            self.copy,
        )
        .into_element()
    }
}
