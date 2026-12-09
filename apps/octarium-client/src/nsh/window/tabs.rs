//! The client's built-in Dock kinds and the window facts they read.
//!
//! Each kind in [`kind`] owns its window policy; this module only wires them
//! into one registry and exposes the window as the kind host.
mod hosts;
pub(crate) mod pane;
pub(crate) mod persistence;

use std::{any::Any, cell::RefCell, rc::Rc};

use nsh_core::prelude::ReadSignal;
use octarium_ui_plugin_wire::KindId;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_workspace::window::WorkspaceWindowMount;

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

/// The client's built-in kinds, in registration order.
///
/// Each line only names the feature kind and its host trait; the kind itself
/// lives in the crate that owns the resource.
pub(crate) fn registry() -> TabRegistry {
    let mut registry = TabRegistry::new();
    // Sessions still resolves its typed host at call time: the trait is
    // object-safe but the window does not know it, so the closure is the seam.
    registry.register(Box::new(
        octarium_ui_sessions::window::kind::SessionKind::new(|host: &dyn TabHost| {
            let state = client(host)?;
            Some(std::rc::Rc::new(state.clone())
                as std::rc::Rc<
                    dyn octarium_ui_sessions::window::tab::SessionTabHost,
                >)
        }),
    ));
    registry.register(Box::new(octarium_ui_terminal::kind::TerminalKind::new()));
    registry.register(Box::new(octarium_ui_files::kind::FileKind::new()));
    registry.register(Box::new(octarium_ui_browser::kind::BrowserKind::new()));
    registry.register(Box::new(octarium_ui_git::view::git::tab::GitKind::new()));
    registry
}

/// Refuse a start where a plugin publishes a kind no `TabKind` answers.
///
/// Without this a missing registration renders every tab of that kind as
/// unsupported, long after the plugin declared it.
pub(crate) fn assert_declared(registry: &TabRegistry, mount: &WorkspaceWindowMount) {
    for kind in mount.declared_kinds() {
        assert!(
            registry.get(kind).is_some(),
            "plugin declares kind '{kind}' but no TabKind is registered for it"
        );
    }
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
    fn extension(&self, key: &str) -> Option<&dyn Any> {
        (key == CLIENT).then_some(self as &dyn Any)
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

    fn state(&self, kind: &KindId) -> Option<Box<dyn Any>> {
        if kind == &octarium_ui_browser::tab::KIND_ID {
            return Some(Box::new(ViewState::browser_window(self).clone()));
        }
        if kind == &octarium_ui_git::view::git::tab::KIND_ID {
            return octarium_ui_git::store::scope(&self.stores)
                .map(|scope| Box::new(scope) as Box<dyn Any>);
        }
        None
    }
}

impl TabPresentationHost for ViewState {
    fn presentation(
        &self,
        kind: &KindId,
        item: &octarium_ui_window::pane::PaneItem,
        status: Option<nsh_core::prelude::Memo<octarium_ui_theme::style::StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Any>> {
        if kind == &octarium_ui_browser::tab::KIND_ID {
            return Some(Box::new(copy?));
        }
        if kind == &octarium_ui_sessions::window::tab::KIND_ID {
            let key = item.as_session()?;
            let saved = self.sessions_window().saved_session_tab_labels.get();
            let cached = saved
                .as_ref()
                .filter(|(workspace, _)| workspace == &key.workspace)
                .and_then(|(_, labels)| labels.get(&key.session.0));
            let facts = octarium_ui_sessions::store::tab_facts(&self.stores, key, cached)
                .expect("the Sessions window owns a store");
            let state = octarium_ui_sessions::store::with_store(&self.stores, |store| {
                store.row(key).map(|row| row.state.clone())
            })
            .flatten();
            return Some(Box::new(octarium_ui_sessions::window::tab::TabHost {
                facts,
                state,
                status,
                copy,
            }));
        }
        if kind == &octarium_ui_files::view::files::KIND_ID {
            let file = item.as_file()?;
            let workspace = self.model.with(|model| model.selected.clone())?;
            let active = octarium_ui_files::store::active_file(&self.stores).as_ref() == Some(file);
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
        if kind == &octarium_ui_terminal::view::KIND_ID {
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

/// What the add menu creates for a kind.
///
/// Every kind whose menu offers a creation entry must appear here; a kind that
/// puts an entry in the menu without a branch would render a row that does
/// nothing, which is what this function exists to prevent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Creation {
    Session,
    Terminal,
    Browser,
}

fn creation(kind: &KindId) -> Option<Creation> {
    if kind == &octarium_ui_sessions::window::tab::KIND_ID {
        Some(Creation::Session)
    } else if kind == &octarium_ui_terminal::view::KIND_ID {
        Some(Creation::Terminal)
    } else if kind == &octarium_ui_browser::tab::KIND_ID {
        Some(Creation::Browser)
    } else {
        None
    }
}

impl TabMenuHost for ViewState {
    fn menu_blocked(&self, kind: &KindId) -> bool {
        // Nothing can be created before a workspace is observed.
        kind == &octarium_ui_browser::tab::KIND_ID
            && self.model.with_untracked(|model| model.selected.is_none())
    }

    fn create(&self, kind: &KindId) {
        match creation(kind) {
            Some(Creation::Session) => self.create_session(),
            Some(Creation::Terminal) => Pane::new(self).open_terminal(),
            Some(Creation::Browser) => Pane::new(self).open_browser(),
            None => {}
        }
    }

    fn create_agent(&self, kind: &KindId, agent: octarium_domain::workspace::TerminalAgentKind) {
        if kind == &octarium_ui_terminal::view::KIND_ID {
            Pane::new(self).open_agent(agent);
        }
    }
}

#[cfg(test)]
mod creation_tests {
    use super::*;
    use octarium_ui_window::window::tab::TabHost;

    /// Kinds the built-in registry publishes that offer to create a tab.
    const CREATING: [&str; 3] = ["session", "terminal", "browser"];

    #[test]
    fn every_kind_that_offers_a_creation_entry_can_create_it() {
        let registry = registry();
        for kind in registry.iter() {
            let id = kind.id();
            if !CREATING.iter().any(|name| id.as_str() == *name) {
                continue;
            }
            assert!(
                creation(&id).is_some(),
                "kind '{id}' declares a creation entry the window cannot create"
            );
        }
        for name in CREATING {
            let kind = KindId::from_static(name);
            assert!(registry.get(&kind).is_some(), "kind '{name}' is registered");
            assert!(
                creation(&kind).is_some(),
                "kind '{name}' routes to a creation"
            );
        }
    }
}
