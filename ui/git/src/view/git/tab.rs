//! Git tab presentation derived from the feature-owned pane state.
//!
//! The layout stores only the workspace resource; the view selection, commit
//! target and title live in [`crate::pane::GitPaneState`] so they survive
//! workspace switches and panel remounts. The tab keeps one stable title and
//! decoration; the selected commit and short id live in the pane chrome and
//! inspector instead of renaming the tab.

use crate::{pane::GitPaneState, reader::GitScope};

/// One Git tab's appearance, from its identity and the live scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitTabLabel {
    pub title: String,
    pub dirty: bool,
}

pub fn tab_parts(_pane: &GitPaneState, _live: Option<&GitScope>) -> GitTabLabel {
    GitTabLabel {
        title: "Git".to_owned(),
        dirty: false,
    }
}
