//! Workspace window mount plugins bridging Runtime feature handles into `ViewState`.

use octarium_ui_workspace::window::WorkspaceWindowMount;

use super::*;

mod files_api;

impl ViewState {
    /// What a Git body reads, and the bus it asks through.
    pub(crate) fn git_window(&self) -> octarium_ui_git::window::GitWindow {
        let stores = self.stores.clone();
        let composing_stores = self.stores.clone();
        octarium_ui_git::window::GitWindow {
            model: Prop::bind(move || octarium_ui_git::store::view(&stores)),
            composing: computed(move || octarium_ui_files::store::composing(&composing_stores)),
            submit: self.git_submit(),
            active: self.is_active(),
            maximized: {
                let state = self.clone();
                let leaf = self.leaf_id();
                computed(move || state.maximized_leaf.get() == Some(leaf))
            },
            selected: crate::nsh::window::pane::projection::Pane::new(self).selected(),
            leaf: self.leaf_id(),
            connected: self.connection.is_some(),
            bus: self.bus.clone(),
        }
    }

    fn git_submit(&self) -> octarium_ui_git::view::git::Submit {
        self.connection
            .as_ref()
            .and_then(|connection| connection.feature::<octarium_ui_git::runtime::GitHandle>())
            .map(|git| git.submit_callback())
            .unwrap_or_else(octarium_ui_git::view::git::unavailable_submit)
    }

    /// The three commands a Git body asks for, answered by this window.
    pub(crate) fn register_feature_events(&self) {
        self.register_git_events();
        self.register_session_placement_events();
    }

    fn register_git_events(&self) {
        let toggle = self.clone();
        self.bus
            .register::<octarium_ui_git::window::ToggleMaximized, ()>(std::rc::Rc::new(
                move |_: &octarium_ui_git::window::ToggleMaximized| {
                    if toggle.navigation_blocked() {
                        return;
                    }
                    toggle.activate();
                    let leaf = toggle.leaf_id();
                    toggle.maximized_leaf.update(|current| {
                        *current = if *current == Some(leaf) {
                            None
                        } else {
                            Some(leaf)
                        };
                    });
                },
            ));
        let open_worktree = self.clone();
        self.bus
            .register::<octarium_ui_git::window::OpenWorktree, ()>(std::rc::Rc::new(
                move |event: &octarium_ui_git::window::OpenWorktree| {
                    let path = event.0.as_path();
                    let existing = open_worktree.model.with_untracked(|model| {
                        let backend = model
                            .selected
                            .as_ref()
                            .map(|key| key.backend.clone())
                            .or_else(|| {
                                model.workspaces.first().map(|row| row.key.backend.clone())
                            })?;
                        let mut rows = model.workspaces.iter().filter(|row| {
                            row.key.backend == backend && row.project_id.as_path() == path
                        });
                        let row = rows.next()?;
                        rows.next().is_none().then(|| row.key.clone())
                    });
                    match existing {
                        Some(key) => open_worktree.select_workspace(key),
                        None => open_worktree.register_project_at(event.0.clone()),
                    }
                },
            ));
        let open_tab = self.clone();
        self.bus
            .register::<octarium_ui_git::window::OpenTab, ()>(std::rc::Rc::new(
                move |event: &octarium_ui_git::window::OpenTab| {
                    open_tab.open_tab(event.0.clone());
                },
            ));
    }
}

mod browser;
mod sessions;

impl ViewState {
    pub(crate) fn image_source_host(
        &self,
        workspace: &octarium_api::WorkspaceKey,
    ) -> octarium_ui_text::markdown::ImageSourceHost {
        octarium_ui_files::window::image_source_host(&self.files_window_api(), workspace)
    }

    pub(crate) fn image_source_host_dynamic(
        &self,
        resolve_workspace: impl Fn() -> Option<octarium_api::WorkspaceKey> + 'static,
    ) -> octarium_ui_text::markdown::ImageSourceHost {
        octarium_ui_files::window::image_source_host_dynamic(
            &self.files_window_api(),
            resolve_workspace,
        )
    }

    pub(crate) fn file_editor(
        &self,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Option<octarium_ui_files::editor::Editor> {
        #[cfg(test)]
        if let Some(editor) = self.fixture_editors.borrow().get(workspace) {
            return Some(editor.clone());
        }
        self.connection
            .as_ref()?
            .feature::<FilesHandle>()?
            .editor(workspace)
    }

    pub(crate) fn install_file_tree_preferences(
        &self,
        local: octarium_ui_settings::preferences::LocalStateHandle,
    ) {
        if let Some(files) = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<FilesHandle>())
        {
            files.install_preferences(std::sync::Arc::new(
                crate::preferences::LocalFileTreePreferences(local),
            ));
        }
    }

    pub(crate) fn cancel_file_preparation(&self) {
        self.files_window
            .cancel_preparation(&self.files_window_api());
    }

    pub(crate) fn files_open_callback(&self) -> octarium_ui_files::view::files::Open {
        self.files_window.open_callback(&self.files_window_api())
    }

    pub(crate) fn open_file_link(
        &self,
        workspace: &octarium_api::WorkspaceKey,
        target: &octarium_ui_text::markdown::FileTarget,
        feedback: Option<LinkFeedback>,
    ) -> bool {
        self.files_window
            .open_file_link(&self.files_window_api(), workspace, target, feedback)
    }

    pub(crate) fn select_file(&self, file: octarium_domain::workspace::WorkspaceFileId) {
        self.files_window
            .select_file(&self.files_window_api(), file);
    }

    pub(in crate::nsh::window) fn restore_selected_file(
        &self,
        navigation: octarium_ui_files::editor::FileNavigation,
        file: octarium_domain::workspace::WorkspaceFileId,
    ) {
        self.files_window
            .restore_selected_file(&self.files_window_api(), navigation, file);
    }

    pub(in crate::nsh::window) fn poll_file_navigation(&self) {
        self.files_window.poll_navigation(&self.files_window_api());
    }

    pub(crate) fn file_name_visible(&self) -> bool {
        self.files_window.create_name_visible()
    }

    #[cfg(test)]
    pub(crate) fn prepare_file_name(
        &self,
        capture: octarium_ui_files::runtime::FileCreateCapture,
        key: octarium_ui_files::TreeProjectionKey,
        trigger: ElementRef,
    ) -> Result<(), octarium_api::BackendError> {
        self.files_window
            .prepare_file_name(&self.files_window_api(), capture, key, trigger)
    }

    pub(crate) fn files_create_callback(&self) -> octarium_ui_files::view::files::Create {
        self.files_window.create_callback(&self.files_window_api())
    }

    pub(in crate::nsh::window) fn poll_file_name(&self) {
        self.files_window.poll_create_name(&self.files_window_api());
    }

    pub(crate) fn file_mutation_visible(&self) -> bool {
        self.files_window.mutation_visible()
    }

    pub(crate) fn files_mutate_callbacks(
        &self,
    ) -> octarium_ui_files::view::files::ResourceMutators {
        self.files_window.mutate_callbacks(&self.files_window_api())
    }

    pub(crate) fn begin_tab_file_rename(
        &self,
        scope: octarium_ui_files::browser::FilesScope,
        file: octarium_domain::workspace::WorkspaceFileId,
        trigger: ElementRef,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<(), octarium_i18n::message::UiText> {
        self.files_window
            .begin_tab_rename(&self.files_window_api(), scope, file, trigger, guard)
    }
}

/// Mount the window callbacks of the plugin list the window assembled.
pub(super) fn mount(
    plugins: Vec<octarium_ui_workspace::window::Registration>,
) -> WorkspaceWindowMount {
    let mut mount = WorkspaceWindowMount::default();
    for plugin in plugins {
        plugin.install_window(&mut mount);
    }
    mount
}
