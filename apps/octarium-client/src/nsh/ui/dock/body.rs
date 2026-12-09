//! Native Dock bodies, looked up on the window the card draws.
//!
//! The table itself is assembled from the feature list the window was built
//! from, so a kind that mounts a native body declares it once, next to its
//! plugin and its tab kind.

use octarium_ui_plugin_wire::KindId;

use crate::nsh::window::ViewState;

pub(crate) type Body = octarium_ui_window::dock::body::DockBody<ViewState>;

/// The body factory registered for `kind`, when the feature list has one.
pub(crate) fn mount_for(state: &ViewState, kind: &KindId) -> Option<Body> {
    state.bodies.mount_for(kind)
}

#[cfg(test)]
mod tests {
    use octarium_ui_window::pane::PaneItem;

    use super::*;
    use crate::nsh::window::tabs::TabCopy;

    #[test]
    fn dock_mounts_only_kinds_with_local_factories() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let state = ViewState::fixture_unavailable();
        assert!(
            mount_for(
                &state,
                &octarium_ui_plugin_wire::KindId::from_static("browser")
            )
            .is_some()
        );
        assert!(mount_for(&state, &octarium_ui_plugin_wire::KindId::from_static("git")).is_some());
        assert!(
            mount_for(
                &state,
                &octarium_ui_plugin_wire::KindId::from_static("unknown")
            )
            .is_none()
        );
    }

    #[test]
    fn registered_bodies_are_the_ones_the_kinds_publish() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let state = ViewState::fixture_unavailable();
        let _: fn(
            ViewState,
            PaneItem,
            TabCopy,
            nsh_core::prelude::Memo<bool>,
        ) -> nsh_core::prelude::AnyElement =
            mount_for(&state, &octarium_ui_browser::tab::KIND_ID).expect("browser body");
    }
}

/// Browser bodies receive the window's browser facts, not the window.
pub(crate) fn browser_body(
    state: ViewState,
    item: octarium_ui_window::pane::PaneItem,
    copy: octarium_ui_window::dock::tabs::DockCopy,
    interactive: nsh_core::prelude::Memo<bool>,
) -> nsh_core::prelude::AnyElement {
    octarium_ui_browser::view::browser::mount(state.browser_api(), item, copy, interactive)
}

/// Git bodies receive the window's Git facts and its event bus, not the window.
pub(crate) fn git_body(
    state: ViewState,
    item: octarium_ui_window::pane::PaneItem,
    copy: octarium_ui_window::dock::tabs::DockCopy,
    interactive: nsh_core::prelude::Memo<bool>,
) -> nsh_core::prelude::AnyElement {
    octarium_ui_git::view::git::mount_dock(state.git_window(), item, copy, interactive)
}
