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
    feature::WindowFeatureHandles,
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

/// Everything one feature contributes to a window.
#[derive(Default)]
pub(crate) struct Feature {
    plugin: Option<Registration>,
    kinds: Vec<Box<dyn TabKind>>,
    bodies: Vec<(KindId, Body)>,
    window: Option<Box<dyn FnOnce(&WindowScope, &mut WindowFeatureHandles)>>,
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

    fn window(
        mut self,
        install: impl FnOnce(&WindowScope, &mut WindowFeatureHandles) + 'static,
    ) -> Self {
        self.window = Some(Box::new(install));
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
    ))
    .window(|scope, windows| {
        windows.insert(SessionsWindow::new(scope.sessions.as_ref()));
    });

    let terminal = Feature::plugin(registration(octarium_ui_terminal::plugin::plugin::<
        crate::RemoteWorkspace,
    >(env)))
    .kind(octarium_ui_terminal::kind::TerminalKind::new())
    .window(|_, windows| windows.insert(TerminalWindow::default()));

    let files = Feature::plugin(registration(octarium_ui_files::plugin::plugin::<
        crate::RemoteWorkspace,
        _,
    >(
        env,
        crate::preferences::ClientDraftPersistenceHost,
    )))
    .kind(octarium_ui_files::kind::FileKind::new())
    .window(|scope, windows| windows.insert(FilesWindow::new(scope.owner)));

    let browser = Feature::default()
        .kind(octarium_ui_browser::kind::BrowserKind::new())
        .body(
            octarium_ui_browser::tab::KIND_ID,
            octarium_ui_browser::view::browser::mount::<ViewState> as Body,
        )
        .window(|_, windows| windows.insert(BrowserWindow::default()));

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

/// The window side of the same list: feature handles, kind registry and the
/// bodies the pane card mounts.
pub(crate) fn assemble(features: Vec<Feature>, scope: &WindowScope) -> Assembly {
    let mut windows = WindowFeatureHandles::default();
    let mut registry = TabRegistry::new();
    let mut bodies = Vec::new();
    for feature in features {
        if let Some(install) = feature.window {
            install(scope, &mut windows);
        }
        for kind in feature.kinds {
            registry.register(kind);
        }
        bodies.extend(feature.bodies);
    }
    Assembly {
        windows,
        registry,
        bodies: DockBodies::new(bodies),
    }
}

/// The parts of a feature list a window keeps.
pub(crate) struct Assembly {
    pub(crate) windows: WindowFeatureHandles,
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
        let assembly = assemble(features, &scope);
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
