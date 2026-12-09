//! The client's built-in Dock kinds and the window facts they read.
//!
//! Each kind in [`kind`] owns its window policy; this module only wires them
//! into one registry and exposes the window as the kind host.
mod hosts;
pub(crate) mod pane;
pub(crate) mod persistence;

use std::{any::Any, cell::RefCell, rc::Rc};

use nsh_core::prelude::ReadSignal;
use octarium_api::WorkspaceKey;
use octarium_ui_plugin_wire::KindId;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_window::window::close::CloseKind;
use octarium_ui_workspace::window::WorkspaceWindowMount;

use super::pane::{item::PaneItem, projection::Pane};
use octarium_ui_window::window::{
    kinds::TabRegistry,
    tab::{
        CloseOps, DragOps, MenuOps, PersistenceOps, PresentationOps, ResourceOps, SelectionOps,
        TabHost, TabOps,
    },
};

use super::ViewState;

/// The extension name the built-in kinds read the client window through.
const CLIENT: &str = "client";

/// The app's one shell copy, handed to tab presentation.
pub(crate) type TabCopy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

/// The sessions kind's typed host, resolved from the window it is called with.
///
/// The trait is object-safe but the window does not name it, so the closure is
/// the seam between the registry and this crate.
pub(super) fn session_host(
    host: &dyn TabHost,
) -> Option<std::rc::Rc<dyn octarium_ui_sessions::window::tab::SessionTabHost>> {
    let state = client(host)?;
    Some(std::rc::Rc::new(state.clone())
        as std::rc::Rc<
            dyn octarium_ui_sessions::window::tab::SessionTabHost,
        >)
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

    fn state(&self, kind: &KindId) -> Option<Box<dyn Any>> {
        if kind == &octarium_ui_browser::tab::KIND_ID {
            return Some(Box::new(self.browser_window.clone()));
        }
        if kind == &octarium_ui_git::view::git::tab::KIND_ID {
            return octarium_ui_git::store::scope(&self.stores)
                .map(|scope| Box::new(scope) as Box<dyn Any>);
        }
        None
    }
}

impl ViewState {
    pub(crate) fn presentation(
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
            let saved = self.sessions_window.saved_session_tab_labels.get();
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
                .terminal_window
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

/// The presentation table: each kind's facts, built by the window.
pub(crate) fn presentation_ops() -> PresentationOps {
    PresentationOps {
        presentation: std::rc::Rc::new(
            |host: &dyn TabHost,
             kind: &KindId,
             item: &PaneItem,
             status: Option<nsh_core::prelude::Memo<octarium_ui_theme::style::StatusLight>>,
             copy: Option<DockCopy>| {
                let state = client(host)?;
                state.presentation(kind, item, status, copy)
            },
        ),
    }
}

/// The drag table: each kind's drag actions, built by the window.
pub(crate) fn drag_ops() -> DragOps {
    DragOps {
        prepare: std::rc::Rc::new(
            |host: &dyn TabHost,
             kind: &KindId,
             capture: &dyn Any,
             target: octarium_ui_window::dock::tiling::LeafId,
             edge: Option<octarium_ui_window::dock::tiling::Edge>,
             index: Option<usize>| {
                client(host).map_or(
                    octarium_ui_window::window::tab::Preparation::Refused,
                    |state| state.drag_prepare(kind, capture, target, edge, index),
                )
            },
        ),
        poll: std::rc::Rc::new(
            |host: &dyn TabHost, kind: &KindId, pending: &dyn Any, capture: &dyn Any| {
                client(host).map_or_else(
                    || {
                        octarium_ui_window::window::tab::PollResult::Failed(
                            "File activation state mismatch".into(),
                        )
                    },
                    |state| state.drag_poll(kind, pending, capture),
                )
            },
        ),
        identity: std::rc::Rc::new(
            |host: &dyn TabHost, kind: &KindId, item: &PaneItem, workspace: &WorkspaceKey| {
                client(host).and_then(|state| state.drag_identity(kind, item, workspace))
            },
        ),
        authority: std::rc::Rc::new(
            |host: &dyn TabHost, kind: &KindId, item: &PaneItem, workspace: &WorkspaceKey| {
                client(host).and_then(|state| state.drag_authority(kind, item, workspace))
            },
        ),
        authority_is_current: std::rc::Rc::new(
            |host: &dyn TabHost, kind: &KindId, capture: &dyn Any| {
                client(host).map_or(true, |state| state.drag_authority_is_current(kind, capture))
            },
        ),
    }
}

/// The close table: each kind's close policy, built by the window.
pub(crate) fn close_ops() -> CloseOps {
    CloseOps {
        requirement: std::rc::Rc::new(|host: &dyn TabHost, kind: &KindId, item: &PaneItem| {
            client(host).map_or(CloseKind::Direct, |state| {
                state.close_requirement(kind, item)
            })
        }),
        summary: std::rc::Rc::new(
            |host: &dyn TabHost, kind: &KindId, pane: Option<&[PaneItem]>| {
                client(host).and_then(|state| state.close_summary(kind, pane))
            },
        ),
        admit: std::rc::Rc::new(
            |host: &dyn TabHost,
             kind: &KindId,
             id: u64,
             workspace: &WorkspaceKey,
             identity: &octarium_ui_window::placement::ResourceIdentity| {
                let state = client(host).ok_or_else(|| "no window for this kind".to_owned())?;
                state.close_admit(kind, id, workspace, identity)
            },
        ),
        confirms: std::rc::Rc::new(
            |host: &dyn TabHost,
             kind: &KindId,
             identity: &octarium_ui_window::placement::ResourceIdentity| {
                client(host).is_some_and(|state| state.close_confirms(kind, identity))
            },
        ),
        unopened: std::rc::Rc::new(|host: &dyn TabHost, kind: &KindId, item: &PaneItem| {
            client(host).is_some_and(|state| state.close_unopened(kind, item))
        }),
        settle: std::rc::Rc::new(
            |host: &dyn TabHost,
             kind: &KindId,
             resource: &octarium_ui_window::placement::ResourcePlacementId,
             phase: octarium_ui_window::window::tab::SettlePhase| {
                if let Some(state) = client(host) {
                    state.close_settle(kind, resource, phase);
                }
            },
        ),
    }
}

/// The selection table: each kind's selection actions, built by the window.
pub(crate) fn selection_ops() -> SelectionOps {
    SelectionOps {
        select: std::rc::Rc::new(|host: &dyn TabHost, kind: &KindId, item: &PaneItem| {
            if let Some(state) = client(host) {
                state.select(kind, item);
            }
        }),
        restore_host: std::rc::Rc::new(
            |host: &dyn TabHost, kind: &KindId, item: &PaneItem, workspace: &WorkspaceKey| {
                if let Some(state) = client(host) {
                    state.restore_host(kind, item, workspace);
                }
            },
        ),
        after_drop: std::rc::Rc::new(|host: &dyn TabHost, kind: &KindId, item: &PaneItem| {
            if let Some(state) = client(host) {
                state.after_drop(kind, item);
            }
        }),
        blocks_navigation: std::rc::Rc::new(|host: &dyn TabHost, kind: &KindId| {
            client(host).is_some_and(|state| state.blocks_navigation(kind))
        }),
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

/// The window commands a kind may call, built once with the window.
pub(crate) fn ops(
    stores: std::rc::Rc<octarium_ui_window::slot::StoreSlots>,
    bus: std::rc::Rc<octarium_ui_window::window::EventBus>,
) -> TabOps {
    TabOps {
        stores,
        bus,
        menu: menu_ops(),
        resource: ResourceOps {
            resource: std::rc::Rc::new(|host: &dyn TabHost, kind: &KindId, item: &PaneItem| {
                let state = client(host)?;
                state.resource(kind, item)
            }),
        },
        presentation: presentation_ops(),
        close: close_ops(),
        drag: drag_ops(),
        selection: selection_ops(),
        persistence: PersistenceOps {
            save: std::rc::Rc::new(|host: &dyn TabHost, kind: &KindId, item: &PaneItem| {
                client(host)?.persistence_save(kind, item)
            }),
            restore: std::rc::Rc::new(
                |host: &dyn TabHost,
                 kind: &KindId,
                 workspace: &WorkspaceKey,
                 payload: octarium_domain::workspace::WorkspacePanelPayload| {
                    let state = client(host).ok_or_else(|| "no window for this kind".to_owned())?;
                    state.persistence_restore(kind, workspace, payload)
                },
            ),
        },
    }
}

/// The add menu's commands: what can be created now, and what creating means.
///
/// The window supplies this table; kinds name their entries and activation
/// returns here.
pub(crate) fn menu_ops() -> MenuOps {
    MenuOps {
        blocked: std::rc::Rc::new(|host: &dyn TabHost, kind: &KindId| {
            let Some(state) = client(host) else {
                return true;
            };
            kind == &octarium_ui_browser::tab::KIND_ID
                && state.model.with_untracked(|model| model.selected.is_none())
        }),
        create: std::rc::Rc::new(|host: &dyn TabHost, kind: &KindId| {
            let Some(state) = client(host) else {
                return;
            };
            match creation(kind) {
                Some(Creation::Session) => state.create_session(),
                Some(Creation::Terminal) => Pane::new(state).open_terminal(),
                Some(Creation::Browser) => Pane::new(state).open_browser(),
                None => {}
            }
        }),
        create_agent: std::rc::Rc::new(
            |host: &dyn TabHost,
             kind: &KindId,
             agent: octarium_domain::workspace::TerminalAgentKind| {
                let Some(state) = client(host) else {
                    return;
                };
                if kind == &octarium_ui_terminal::view::KIND_ID {
                    Pane::new(state).open_agent(agent);
                }
            },
        ),
    }
}

#[cfg(test)]
mod creation_tests {
    use super::*;

    /// Kinds the built-in registry publishes that offer to create a tab.
    const CREATING: [&str; 3] = ["session", "terminal", "browser"];

    #[test]
    fn every_kind_that_offers_a_creation_entry_can_create_it() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let (assembly, _) = crate::nsh::window::features::assemble(
            crate::nsh::window::features::features(None).expect("no runtime needed"),
            &crate::nsh::window::features::WindowScope {
                owner: nsh_core::prelude::Owner::current(),
                sessions: None,
            },
        );
        let registry = assembly.registry;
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
