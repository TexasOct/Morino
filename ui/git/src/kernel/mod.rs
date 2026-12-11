//! The Git feature on the window-plugin kernel.
//!
//! State is owned here under the window's reactive owner, the client supplies
//! its services through [`GitServices`], and the window only sees the generic
//! capabilities in [`GitTabs`] and [`GitFrame`].

mod frame;
mod host;
mod state;
mod tabs;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use octarium_ui_plugin::compose::{Plugin, WindowInstall};
use octarium_ui_plugin_wire::{KindId, PluginManifest};
use octarium_ui_window::plugin::WindowPlugin;

pub use frame::GitFrame;
pub use host::GitServices;
pub use state::GitState;
pub use tabs::{GitTabs, item, opener};

use crate::plugin::GitHandle;

/// The tab kind Git contributes, unchanged from the legacy feature.
pub const KIND: KindId = KindId::from_static("git");

/// Ask the Git plugin for its window state.
///
/// The plugin owns the state; the window and other features read it through
/// the bus instead of keeping their own copy.
#[derive(Clone, Copy, Debug)]
pub struct GitStateRequest;

/// The persisted payload revision Git writes and reads.
const TAB_SCHEMA: u32 = 1;

/// One Git plugin descriptor: tabs, the Dock page and the frame observer.
///
/// `handle` is `None` when the client has no Git connection; the plugin then
/// builds an offline window that still presents and restores tabs.
pub fn plugin(services: GitServices, handle: Option<GitHandle>) -> Plugin {
    Plugin::new(manifest()).window(Box::new(move |install: &WindowInstall<'_>| {
        let state = Rc::new(GitState::new(install.owner));
        let answer = state.clone();
        install
            .bus
            .request::<GitStateRequest, GitState>(Rc::new(move |_| (*answer).clone()));
        Ok(WindowPlugin::new()
            .tab(GitTabs::new(state.clone(), services.clone()))
            .page(tabs::page(state.clone(), services.clone()))
            .frame(GitFrame::new(state, handle.clone())))
    }))
}

fn manifest() -> PluginManifest {
    PluginManifest::builtin("octarium.git", [KIND])
}
