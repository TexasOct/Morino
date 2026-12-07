//! Dock body factories selected by the tab kind.

use nsh_core::prelude::*;

use crate::nsh::window::{ViewState, pane::item::PaneItem, tabs::TabCopy};

type Body = fn(ViewState, PaneItem, TabCopy, Memo<bool>) -> AnyElement;

pub(super) fn mount_for(kind: &str) -> Option<Body> {
    let mounts = [
        (
            octarium_ui_browser::tab::KIND_ID,
            octarium_ui_browser::view::browser::mount::<ViewState> as Body,
        ),
        (
            octarium_ui_git::view::git::tab::KIND_ID,
            octarium_ui_git::view::git::mount_dock::<ViewState> as Body,
        ),
    ];
    mounts
        .into_iter()
        .find_map(|(id, mount)| (id == kind).then_some(mount))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_mounts_only_kinds_with_local_factories() {
        assert!(mount_for("browser").is_some());
        assert!(mount_for("git").is_some());
        assert!(mount_for("unknown").is_none());
    }
}
