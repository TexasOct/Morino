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
    tab::{
        TabCloseHost, TabDragHost, TabHost, TabMenuHost, TabPersistenceHost, TabPresentationHost,
        TabResourceHost, TabSelectionHost,
    },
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
    registry.register(Box::new(octarium_ui_terminal::kind::TerminalKind::new()));
    registry.register(Box::new(octarium_ui_files::kind::FileKind::new()));
    registry.register(Box::new(octarium_ui_browser::kind::BrowserKind::new()));
    registry.register(Box::new(octarium_ui_git::view::git::tab::GitKind::new()));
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

    fn selection_host(&self) -> Option<&dyn TabSelectionHost> {
        Some(self)
    }

    fn persistence_host(&self) -> Option<&dyn TabPersistenceHost> {
        Some(self)
    }

    fn close_host(&self) -> Option<&dyn TabCloseHost> {
        Some(self)
    }

    fn drag_host(&self) -> Option<&dyn TabDragHost> {
        Some(self)
    }

    fn resource_host(&self) -> Option<&dyn TabResourceHost> {
        Some(self)
    }

    fn state(&self, kind: &'static str) -> Option<Box<dyn Any>> {
        if kind == octarium_ui_browser::tab::KIND_ID {
            return Some(Box::new(ViewState::browser_window(self).clone()));
        }
        if kind == octarium_ui_git::view::git::tab::KIND_ID {
            return self
                .model
                .with(|model| model.git.scope.clone())
                .map(|scope| Box::new(scope) as Box<dyn Any>);
        }
        None
    }
}

impl TabPresentationHost for ViewState {
    fn presentation(
        &self,
        kind: &'static str,
        item: &octarium_ui_window::pane::PaneItem,
        status: Option<nsh_core::prelude::Memo<octarium_ui_theme::style::StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Any>> {
        if kind == octarium_ui_browser::tab::KIND_ID {
            return Some(Box::new(copy?));
        }
        if kind == octarium_ui_sessions::window::tab::KIND_ID {
            let key = item.as_session()?;
            let saved = self.sessions_window().saved_session_tab_labels.get();
            let cached = saved
                .as_ref()
                .filter(|(workspace, _)| workspace == &key.workspace)
                .and_then(|(_, labels)| labels.get(&key.session.0));
            let (facts, state) = self.model.with(|model| {
                (
                    model.session_tab_facts(key, cached),
                    model
                        .sessions
                        .iter()
                        .find(|row| &row.key == key)
                        .map(|row| row.state.clone()),
                )
            });
            return Some(Box::new(octarium_ui_sessions::window::tab::TabHost {
                facts,
                state,
                status,
                copy,
            }));
        }
        if kind == octarium_ui_files::view::files::KIND_ID {
            let file = item.as_file()?;
            let workspace = self.model.with(|model| model.selected.clone())?;
            let active = self
                .model
                .with(|model| model.active_file.as_ref() == Some(file));
            let label = if active {
                self.file_editor(&workspace).and_then(|editor| {
                    let view = editor.view();
                    octarium_ui_files::view::editor::file_tab_label(&view)
                })
            } else {
                None
            };
            let connected = self.model.with(|model| model.connected);
            return Some(Box::new(octarium_ui_files::view::files::TabHost {
                label,
                connected,
                copy,
            }));
        }
        if kind == octarium_ui_terminal::view::KIND_ID {
            let request = item.as_terminal()?;
            let projection = self
                .terminal_window()
                .mounts
                .projections()
                .with(|bindings| bindings.get(&request).cloned());
            return Some(Box::new(octarium_ui_terminal::view::TabHost {
                projection,
                agent_kind: None,
                status,
                copy,
            }));
        }
        None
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
