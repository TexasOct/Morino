use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::{I18n, message::MessageId};
use octarium_ui_window::{Page, PageDescriptor, PageId};

use super::{
    Create, FilesModel, InlineCreate, InlineRename, Open, ResourceMutators, Submit, files_panel,
};

pub const FILES_DRAWER: PageDescriptor = PageDescriptor {
    id: PageId("octarium.files/explorer"),
    title: MessageId::FilePanelHeading,
    icon: "file-text",
};

pub struct FilesDrawerPage<M: 'static> {
    pub model: Prop<M>,
    pub submit: Submit,
    pub open: Open,
    pub create: Create,
    pub inline: InlineCreate,
    pub inline_rename: Option<InlineRename>,
    pub mutate: Option<ResourceMutators>,
    pub visible: Memo<bool>,
    pub copy: ReadSignal<Rc<RefCell<I18n>>>,
}

impl<M: FilesModel + 'static> Page for FilesDrawerPage<M> {
    const DESCRIPTOR: PageDescriptor = FILES_DRAWER;

    fn mount(self) -> AnyElement {
        provide_context(self.inline);
        if let Some(inline_rename) = self.inline_rename {
            provide_context(inline_rename);
        }
        if let Some(mutate) = self.mutate {
            provide_context(mutate);
        }
        files_panel(
            self.model,
            self.submit,
            self.open,
            self.create,
            self.visible,
            self.copy,
        )
        .into_element()
    }
}
