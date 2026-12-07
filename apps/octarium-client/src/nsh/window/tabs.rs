//! The client's built-in Dock kinds and the window facts they read.
//!
//! Each kind in [`kind`] owns its window policy; this module only wires them
//! into one registry and exposes the window as the kind host.
mod close;
pub(super) mod drag;
mod kind;
pub(crate) mod pane;
pub(crate) mod persistence;
mod restore;
mod session;

use std::{any::Any, cell::RefCell, rc::Rc};

use nsh_core::prelude::ReadSignal;
use octarium_api::WorkspaceKey;
use octarium_ui_window::window::{kinds::TabRegistry, tab::TabHost};

use super::ViewState;

/// The extension name the built-in kinds read the client window through.
const CLIENT: &str = "client";

/// The app's one shell copy, handed to tab presentation.
pub(crate) type TabCopy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

/// The client's built-in kinds, in registration order.
pub(crate) fn registry() -> TabRegistry {
    let mut registry = TabRegistry::new();
    for kind in kind::builtins() {
        registry.register(kind);
    }
    registry
}

/// The client window a kind reads through [`CLIENT`], when the host is ours.
pub(super) fn client(host: &dyn TabHost) -> Option<&ViewState> {
    host.extension(CLIENT)?.downcast_ref::<ViewState>()
}

/// The client's one answer for a close that has no backend owner.
pub(super) fn unsupported_close() -> String {
    "Unsupported close kind".into()
}

/// The window the built-in kinds act on: window state is the only extension a
/// built-in kind needs while each kind still lives in this app.
impl TabHost for ViewState {
    fn workspace(&self) -> Option<WorkspaceKey> {
        self.model.with_untracked(|model| model.selected.clone())
    }

    fn primary_surface(&self) -> bool {
        self.primary_surface.get_untracked()
    }

    fn extension(&self, kind: &'static str) -> Option<&dyn Any> {
        (kind == CLIENT).then_some(self as &dyn Any)
    }
}
