//! The Git Dock body props.
use nsh_core::prelude::*;

use super::{
    GitCopy, Submit,
    tiled::{GitTile, TileControls},
};
use crate::{pane::GitPaneBinding, reader::GitView};

/// Everything a Git window needs from the leaf that hosts it.
#[derive(Clone)]
pub struct GitDockProps {
    pub model: Prop<GitView>,
    pub composing: Memo<bool>,
    pub blocked: Memo<bool>,
    pub tile: Memo<Option<GitTile>>,
    pub pane: GitPaneBinding,
    pub submit: Submit,
    pub active: Memo<bool>,
    pub maximized: Memo<bool>,
    pub controls: TileControls,
    pub copy: GitCopy,
}

impl GitDockProps {
    pub fn mount(self) -> AnyElement {
        super::tiled::pane(self).into_element()
    }
}
