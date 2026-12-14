//! Git tab presentation derived from the feature-owned pane state.
//!
//! The layout stores only the workspace resource; the view selection, commit
//! target and title live in [`crate::pane::GitPaneState`] so they survive
//! workspace switches and panel remounts.

use crate::{
    pane::{GitPaneState, GitPaneView},
    reader::GitScope,
};

/// One Git tab's appearance, from its identity and the live scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitTabLabel {
    pub title: String,
    pub dirty: bool,
}

pub fn tab_parts(pane: &GitPaneState, live: Option<&GitScope>) -> GitTabLabel {
    GitTabLabel {
        title: label(pane, live),
        dirty: false,
    }
}

fn label(pane: &GitPaneState, live: Option<&GitScope>) -> String {
    if pane.view == GitPaneView::Detail
        && let Some(target) = &pane.selected
        && live.is_some_and(|scope| scope.workspace == target.workspace)
    {
        return format!("Git · {}", super::head::short_oid(&target.commit.oid));
    }
    "Git".to_owned()
}
