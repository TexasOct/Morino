//! Feature states passed through the tree instead of a window object.
//!
//! Each plugin owns its state. The composition root collects the installed
//! handles once and provides this bundle as an NSH context; a view reads the
//! slice it needs without holding the concrete window.

use std::rc::Rc;

use nsh_core::prelude::{Signal, use_context};
use octarium_ui_window::window::EventBus;

/// The plugin-owned states the UI tree may read.
#[derive(Clone, Default)]
pub(crate) struct FeatureStates {
    pub git: Option<octarium_ui_git::kernel::GitState>,
    pub sessions: Option<Rc<octarium_ui_sessions::window::SessionsWindowState>>,
    pub files: Option<Rc<octarium_ui_files::plugin::kernel::FilesState>>,
    pub terminal: Option<Rc<octarium_ui_terminal::kernel::TerminalState>>,
}

impl FeatureStates {
    /// Collect the installed plugin states from the window bus.
    ///
    /// A missing state means the plugin is not installed; the tree still
    /// renders, and the accessor that needs it says so.
    pub(crate) fn collect(bus: &EventBus) -> Self {
        Self {
            git: bus.ask::<
                octarium_ui_git::kernel::GitStateRequest,
                octarium_ui_git::kernel::GitState,
            >(&octarium_ui_git::kernel::GitStateRequest),
            sessions: bus.ask::<
                octarium_ui_sessions::plugin::workspace_window::SessionsStateRequest,
                Rc<octarium_ui_sessions::window::SessionsWindowState>,
            >(&octarium_ui_sessions::plugin::workspace_window::SessionsStateRequest),
            files: bus.ask::<
                octarium_ui_files::plugin::kernel::FilesStateRequest,
                Rc<octarium_ui_files::plugin::kernel::FilesState>,
            >(&octarium_ui_files::plugin::kernel::FilesStateRequest),
            terminal: bus.ask::<
                octarium_ui_terminal::kernel::TerminalStateRequest,
                Rc<octarium_ui_terminal::kernel::TerminalState>,
            >(&octarium_ui_terminal::kernel::TerminalStateRequest),
        }
    }

    pub(crate) fn git(&self) -> Option<octarium_ui_git::kernel::GitState> {
        self.git.clone()
    }

    pub(crate) fn sessions(&self) -> Rc<octarium_ui_sessions::window::SessionsWindowState> {
        self.sessions
            .clone()
            .expect("the Sessions plugin is installed by the composition root")
    }

    pub(crate) fn sessions_store(
        &self,
    ) -> Option<Signal<octarium_ui_sessions::store::SessionsStore>> {
        Some(self.sessions.as_ref()?.store)
    }

    pub(crate) fn files(&self) -> Rc<octarium_ui_files::plugin::kernel::FilesState> {
        self.files
            .clone()
            .expect("the Files plugin is installed by the composition root")
    }

    pub(crate) fn terminal(&self) -> Rc<octarium_ui_terminal::kernel::TerminalState> {
        self.terminal
            .clone()
            .expect("the Terminal plugin is installed by the composition root")
    }
}

/// The feature states in scope, when the root provided them.
///
/// A unit test may install them on its thread instead of building a tree.
pub(crate) fn feature_states() -> FeatureStates {
    if let Some(states) = use_context::<FeatureStates>() {
        return states;
    }
    #[cfg(test)]
    if let Some(states) = TEST_STATES.with(|slot| slot.borrow().clone()) {
        return states;
    }
    FeatureStates::default()
}

#[cfg(test)]
thread_local! {
    /// States a unit test installs without a render tree.
    static TEST_STATES: std::cell::RefCell<Option<FeatureStates>> =
        const { std::cell::RefCell::new(None) };
}

/// Install feature states for the current test thread.
#[cfg(test)]
pub(crate) fn set_test_states(states: FeatureStates) {
    TEST_STATES.with(|slot| *slot.borrow_mut() = Some(states));
}

/// Drop the states installed for the current test thread.
#[cfg(test)]
pub(crate) fn clear_test_states() {
    TEST_STATES.with(|slot| *slot.borrow_mut() = None);
}

/// Install the feature states a window unit test reads.
///
/// Runs under the test's reactive owner; every state is released with it.
/// No window plugin is mounted, so tests stay outside the render executor.
#[cfg(test)]
pub(crate) fn install_test_states_for(state: &crate::nsh::window::ViewState) {
    use nsh_core::prelude::Owner;

    let owner = Owner::current();
    let files = Rc::new(octarium_ui_files::plugin::kernel::FilesState::new(
        &owner,
        Rc::new(state.clone()),
        None,
    ));
    let sessions = Rc::new(octarium_ui_sessions::window::SessionsWindowState::new(None));
    let terminal = Rc::new(octarium_ui_terminal::kernel::TerminalState::new(
        &owner,
        Rc::new(|| None),
    ));
    let git = octarium_ui_git::kernel::GitState::detached_for_test();
    set_test_states(FeatureStates {
        git: Some(git),
        sessions: Some(sessions),
        files: Some(files),
        terminal: Some(terminal),
    });
}

/// Mount the client's window plugins into a test window.
///
/// Must run inside a render executor: the Settings page builds elements. It
/// installs the same tab plugins production installs and refreshes the feature
/// states from the bus afterwards.
#[cfg(test)]
pub(crate) fn mount_test_window(state: &crate::nsh::window::ViewState) {
    if state.window.get().is_some() {
        return;
    }
    let owner = nsh_core::prelude::Owner::current();
    let git = state
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<octarium_ui_git::plugin::GitHandle>())
        .cloned();
    let deps = crate::nsh::plugins::ClientDeps {
        window: state.clone(),
        settings: None,
        git,
    };
    let mut host = octarium_ui_plugin::compose::PluginHost::new();
    let list = crate::nsh::plugins::plugins(&deps);
    for plugin in list {
        // Pages build elements and need a render executor; tab logic does
        // not, so headless tests mount only the tab-contributing plugins.
        if plugin.manifest.plugin == "octarium.settings" {
            continue;
        }
        host.install(plugin).expect("test plugin installs once");
    }
    let commands: Rc<dyn octarium_ui_window::plugin::WindowCommands> = Rc::new(state.clone());
    let install = octarium_ui_plugin::compose::WindowInstall {
        owner: &owner,
        bus: &state.bus,
        commands: &commands,
    };
    let window = host.mount(&install).expect("test plugins mount once");
    let _ = state.window.set(window);
    state.install_logical_identity();
    let mut states = FeatureStates::collect(&state.bus);
    if states.terminal.is_none() {
        states.terminal = Some(Rc::new(octarium_ui_terminal::kernel::TerminalState::new(
            &owner,
            Rc::new(|| None),
        )));
    }
    set_test_states(states);
}

/// Replace only the Git state a test reads.
#[cfg(test)]
pub(crate) fn replace_test_git(git: octarium_ui_git::kernel::GitState) {
    let mut states = TEST_STATES
        .with(|slot| slot.borrow().clone())
        .unwrap_or_default();
    states.git = Some(git);
    set_test_states(states);
}
