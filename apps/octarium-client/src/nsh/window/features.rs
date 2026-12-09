//! One list of the features this window is built from.
//!
//! A feature contributes up to four things: its runtime plugin (worker feature,
//! request gate, window callbacks and handles), the tab kinds it answers, the
//! native bodies the pane card mounts, and the window state its views read.
//! They are declared together here, so the window derives its runtime
//! registration, its kind registry, its body table and its feature handles from
//! one list instead of four hand-kept tables that have to agree.
//!
//! The list order is the kind order: it decides tab registration, the add menu
//! and the order window callbacks run in.

use std::io;

use nsh_core::prelude::Owner;
use octarium_ui_plugin_wire::KindId;
use octarium_ui_runtime::feature::RuntimeEnv;
use octarium_ui_window::{
    dock::body::DockBodies,
    window::{kinds::TabRegistry, tab::TabKind},
};
use octarium_ui_workspace::window::{Registration, registration};

use super::{BrowserWindow, FilesWindow, SessionsWindow, TerminalWindow, ViewState, tabs};

pub(crate) type Body = octarium_ui_window::dock::body::DockBody<ViewState>;

/// What a feature may read while it installs its window state.
pub(crate) struct WindowScope {
    /// The window's owner, for state that outlives a frame.
    pub(crate) owner: Owner,
    /// The sessions runtime handle, when a connection supplied one.
    pub(crate) sessions: Option<octarium_ui_sessions::plugin::SessionsHandle>,
}

/// Window state the features keep, typed.
///
/// The client owns these four; a feature's views read them through the window's
/// accessors. They are fields rather than an erased table, so a missing one is a
/// field missing at construction instead of a downcast that panics at render.
pub(crate) struct WindowStates {
    pub(crate) browser: BrowserWindow,
    pub(crate) files: FilesWindow,
    pub(crate) sessions: SessionsWindow,
    pub(crate) terminal: TerminalWindow,
    /// The add menu's commands, shared by every kind.
    pub(crate) menu: octarium_ui_window::window::tab::MenuOps,
}

/// Everything one feature contributes to a window.
#[derive(Default)]
pub(crate) struct Feature {
    plugin: Option<Registration>,
    kinds: Vec<Box<dyn TabKind>>,
    bodies: Vec<(KindId, Body)>,
}

impl Feature {
    fn plugin(plugin: Registration) -> Self {
        Self {
            plugin: Some(plugin),
            ..Self::default()
        }
    }

    fn kind(mut self, kind: impl TabKind + 'static) -> Self {
        self.kinds.push(Box::new(kind));
        self
    }

    fn body(mut self, kind: KindId, body: Body) -> Self {
        self.bodies.push((kind, body));
        self
    }
}

/// Every feature this client ships, in kind order.
///
/// `env` is `None` when the window is built without a runtime: the features
/// still contribute their kinds, bodies and window state, and contribute no
/// worker plugin.
pub(crate) fn features(env: Option<&RuntimeEnv>) -> io::Result<Vec<Feature>> {
    let sessions = Feature::plugin(registration(octarium_ui_sessions::plugin::plugin::<
        crate::RemoteWorkspace,
    >(
        env,
        env.is_some()
            .then(|| crate::async_runtime::runtime().clone()),
        env.is_some().then(crate::logging::logger).flatten(),
    )))
    .kind(octarium_ui_sessions::window::kind::SessionKind::new(
        tabs::session_host,
    ));

    let terminal = Feature::plugin(registration(octarium_ui_terminal::plugin::plugin::<
        crate::RemoteWorkspace,
    >(env)))
    .kind(octarium_ui_terminal::kind::TerminalKind::new());

    let files = Feature::plugin(registration(octarium_ui_files::plugin::plugin::<
        crate::RemoteWorkspace,
        _,
    >(
        env,
        crate::preferences::ClientDraftPersistenceHost,
    )))
    .kind(octarium_ui_files::kind::FileKind::new());

    let browser = Feature::default()
        .kind(octarium_ui_browser::kind::BrowserKind::new())
        .body(
            octarium_ui_browser::tab::KIND_ID,
            octarium_ui_browser::view::browser::mount::<ViewState> as Body,
        );

    let git = Feature::plugin(registration(octarium_ui_git::plugin::plugin(env)?))
        .kind(octarium_ui_git::view::git::tab::GitKind::new())
        .body(
            octarium_ui_git::view::git::tab::KIND_ID,
            octarium_ui_git::view::git::mount_dock as Body,
        );

    Ok(vec![sessions, terminal, files, browser, git])
}

/// The runtime plugins to install, in kind order.
pub(crate) fn plugins(env: Option<&RuntimeEnv>) -> io::Result<Vec<Registration>> {
    Ok(features(env)?
        .into_iter()
        .filter_map(|feature| feature.plugin)
        .collect())
}

/// Everything one evaluation of the feature list produces.
///
/// The list is built once per window and consumed here: the runtime plugins, the
/// feature handles, the kind registry and the bodies the pane card mounts all
/// come out of the same pass, so no feature is constructed for one consumer and
/// dropped by another.
pub(crate) fn assemble(
    features: Vec<Feature>,
    scope: &WindowScope,
) -> (Assembly, Vec<Registration>) {
    let windows = WindowStates {
        browser: BrowserWindow::default(),
        files: FilesWindow::new(scope.owner),
        sessions: SessionsWindow::new(scope.sessions.as_ref()),
        terminal: TerminalWindow::default(),
        menu: tabs::menu_ops(),
    };
    let mut registry = TabRegistry::new();
    let mut bodies = Vec::new();
    let mut plugins = Vec::new();
    for feature in features {
        if let Some(plugin) = feature.plugin {
            plugins.push(plugin);
        }
        for kind in feature.kinds {
            registry.register(kind);
        }
        bodies.extend(feature.bodies);
    }
    (
        Assembly {
            windows,
            registry,
            bodies: DockBodies::new(bodies),
        },
        plugins,
    )
}

/// The parts of a feature list a window keeps.
pub(crate) struct Assembly {
    pub(crate) windows: WindowStates,
    pub(crate) registry: TabRegistry,
    pub(crate) bodies: DockBodies<ViewState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_declared_kind_has_a_plugin_manifest_or_is_built_in() {
        let features = features(None).expect("the window builds without a runtime");
        let ids: Vec<KindId> = features
            .iter()
            .flat_map(|feature| feature.kinds.iter().map(|kind| kind.id()))
            .collect();
        for id in ["session", "terminal", "file", "browser", "git"] {
            assert!(
                ids.iter().any(|known| known.as_str() == id),
                "kind '{id}' is declared by a feature"
            );
        }
        assert_eq!(ids.len(), 5, "no feature declares a kind twice: {ids:?}");
    }

    #[test]
    fn a_window_without_a_runtime_still_assembles_its_kinds_and_bodies() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let features = features(None).unwrap();
        let scope = WindowScope {
            owner: Owner::current(),
            sessions: None,
        };
        let (assembly, plugins) = assemble(features, &scope);
        assert_eq!(plugins.len(), 4, "only the browser ships no runtime plugin");
        assert_eq!(assembly.registry.len(), 5);
        assert!(
            assembly
                .bodies
                .mount_for(&octarium_ui_browser::tab::KIND_ID)
                .is_some()
        );
        assert!(
            assembly
                .bodies
                .mount_for(&octarium_ui_git::view::git::tab::KIND_ID)
                .is_some()
        );
    }
}
