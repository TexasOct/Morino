//! The registered Dock page for a Git window. The Dock mounts it through the
//! surface registry; the page owns only its own body and reads its window
//! identity from the props the dock card provides.
use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_window::{Page, PageDescriptor, PageId};

use super::{
    GitCopy, Submit,
    tiled::{GitTile, TileControls},
};
use crate::reader::GitView;

pub const GIT_DOCK: PageDescriptor = PageDescriptor {
    id: PageId("octarium.git/window"),
    title: MessageId::ShellInspectorGit,
    icon: "git-branch",
};

/// Everything a Git window needs from the leaf that hosts it.
#[derive(Clone)]
pub struct GitDockProps {
    pub model: Prop<GitView>,
    pub composing: Memo<bool>,
    pub tile: Memo<Option<GitTile>>,
    pub submit: Submit,
    pub active: Memo<bool>,
    pub maximized: Memo<bool>,
    pub controls: TileControls,
    pub copy: GitCopy,
}

pub struct GitDockPage {
    pub props: GitDockProps,
}

impl GitDockPage {
    /// Build the page under the dock card's provided props.
    pub fn from_context() -> Self {
        Self {
            props: use_context::<GitDockProps>().expect("the dock card provides Git window props"),
        }
    }
}

impl Page for GitDockPage {
    const DESCRIPTOR: PageDescriptor = GIT_DOCK;

    fn mount(self) -> AnyElement {
        self.props.mount()
    }
}

impl GitDockProps {
    pub fn mount(self) -> AnyElement {
        super::tiled::pane(self).into_element()
    }
}
