//! Registered Dock body factories.
//!
//! Only the kinds that grow a native host appear here; the lookup itself lives
//! in `octarium_ui_window::dock::body`.
use octarium_ui_window::dock::body::DockBodies;

use crate::nsh::window::ViewState;

type Body = octarium_ui_window::dock::body::DockBody<ViewState>;

static BODIES_TABLE: [(octarium_ui_plugin_wire::KindId, Body); 2] = [
    (
        octarium_ui_browser::tab::KIND_ID,
        octarium_ui_browser::view::browser::mount::<ViewState> as Body,
    ),
    (
        octarium_ui_git::view::git::tab::KIND_ID,
        octarium_ui_git::view::git::mount_dock::<ViewState> as Body,
    ),
];

const BODIES: DockBodies<ViewState> = DockBodies::new(&BODIES_TABLE);

pub(crate) fn mount_for(kind: &octarium_ui_plugin_wire::KindId) -> Option<Body> {
    BODIES.mount_for(kind)
}

#[cfg(test)]
mod tests {
    use octarium_ui_window::pane::PaneItem;

    use super::*;
    use crate::nsh::window::tabs::TabCopy;

    #[test]
    fn dock_mounts_only_kinds_with_local_factories() {
        assert!(mount_for(&octarium_ui_plugin_wire::KindId::from_static("browser")).is_some());
        assert!(mount_for(&octarium_ui_plugin_wire::KindId::from_static("git")).is_some());
        assert!(mount_for(&octarium_ui_plugin_wire::KindId::from_static("unknown")).is_none());
    }

    #[test]
    fn registered_bodies_are_the_ones_the_kinds_publish() {
        let _: fn(
            ViewState,
            PaneItem,
            TabCopy,
            nsh_core::prelude::Memo<bool>,
        ) -> nsh_core::prelude::AnyElement =
            mount_for(&octarium_ui_browser::tab::KIND_ID).expect("browser body");
    }
}
