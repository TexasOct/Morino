//! The client's built-in Dock kinds and the window facts they read.
//!
//! Each kind in [`kind`] owns its window policy; this module only wires them
//! into one registry and exposes the window as the kind host.
mod hosts;
pub(crate) mod pane;
pub(crate) mod persistence;

use std::{any::Any, cell::RefCell, rc::Rc};

use nsh_core::prelude::ReadSignal;
use octarium_ui_window::dock::tabs::DockCopy;

use super::pane::projection::Pane;
use octarium_ui_window::window::{
    kinds::TabRegistry,
    tab::{TabHost, TabMenuHost, TabPresentationHost},
};

use super::ViewState;

/// The extension name the built-in kinds read the client window through.
const CLIENT: &str = "client";

/// The app's one shell copy, handed to tab presentation.
pub(crate) type TabCopy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

/// Resolve a call-time window into one feature's typed kind host.
macro_rules! kind_host {
    ($host:path) => {
        |host: &dyn TabHost| -> Option<std::rc::Rc<dyn $host>> {
            let state = client(host)?;
            Some(std::rc::Rc::new(state.clone()) as std::rc::Rc<dyn $host>)
        }
    };
}

/// The client's built-in kinds, in registration order.
///
/// Each line only names the feature kind and its host trait; the kind itself
/// lives in the crate that owns the resource.
pub(crate) fn registry() -> TabRegistry {
    let mut registry = TabRegistry::new();
    registry.register(Box::new(
        octarium_ui_sessions::window::kind::SessionKind::new(kind_host!(
            octarium_ui_sessions::window::kind::SessionKindHost
        )),
    ));
    registry.register(Box::new(octarium_ui_terminal::kind::TerminalKind::new(
        kind_host!(octarium_ui_terminal::kind::TerminalKindHost),
    )));
    registry.register(Box::new(octarium_ui_files::kind::FileKind::new(
        kind_host!(octarium_ui_files::kind::FileKindHost),
    )));
    registry.register(Box::new(octarium_ui_browser::kind::BrowserKind::new()));
    registry.register(Box::new(octarium_ui_git::view::git::tab::GitKind::new(
        kind_host!(octarium_ui_git::view::git::tab::GitKindHost),
    )));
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

/// The window the built-in kinds act on. A kind reads the window only through
/// the typed host its feature crate defines.
impl TabHost for ViewState {
    fn extension(&self, kind: &'static str) -> Option<&dyn Any> {
        (kind == CLIENT).then_some(self as &dyn Any)
    }

    fn presentation_host(&self) -> Option<&dyn TabPresentationHost> {
        Some(self)
    }

    fn menu_host(&self) -> Option<&dyn TabMenuHost> {
        Some(self)
    }

    fn state(&self, kind: &'static str) -> Option<&dyn Any> {
        (kind == octarium_ui_browser::tab::KIND_ID)
            .then(|| ViewState::browser_window(self) as &dyn Any)
    }
}

impl TabPresentationHost for ViewState {
    fn presentation(&self, kind: &'static str, copy: Option<DockCopy>) -> Option<Box<dyn Any>> {
        match kind {
            octarium_ui_browser::tab::KIND_ID => Some(Box::new(copy?)),
            _ => None,
        }
    }
}

impl TabMenuHost for ViewState {
    fn menu_blocked(&self, kind: &'static str) -> bool {
        kind == octarium_ui_browser::tab::KIND_ID
            && self.model.with_untracked(|model| model.selected.is_none())
    }

    fn create(&self, kind: &'static str) {
        if kind == octarium_ui_browser::tab::KIND_ID {
            Pane::new(self).open_browser();
        }
    }
}
