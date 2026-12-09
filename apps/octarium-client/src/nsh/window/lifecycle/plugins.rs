//! Workspace window mount plugins bridging Runtime feature handles into `ViewState`.

use octarium_ui_workspace::window::WorkspaceWindowMount;

use super::*;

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

impl octarium_ui_files::window::FilesWindowHost for ViewState {
    fn active_content(&self) -> Self {
        ViewState::active_content(self)
    }

    fn navigation_blocked(&self) -> bool {
        ViewState::navigation_blocked(self)
    }

    fn cancel_other_focus(&self) {
        self.terminal_window.focus.cancel();
    }

    fn leaf_id(&self) -> LeafId {
        ViewState::leaf_id(self)
    }

    fn selection_revision(&self) -> u64 {
        self.selection_revision.get_untracked()
    }

    fn activate_leaf(&self) {
        self.activate();
    }

    fn active_leaf(&self) -> LeafId {
        self.topology.with_untracked(Tiling::active)
    }

    fn topology_contains(&self, leaf: LeafId) -> bool {
        self.topology.with_untracked(|t| t.contains(leaf))
    }

    fn leaf_close_locked(&self, leaf: LeafId) -> bool {
        self.for_leaf(leaf.0).leaf_close_locked()
    }

    fn leaf_selection_revision(&self, leaf: LeafId) -> u64 {
        self.for_leaf(leaf.0).selection_revision.get_untracked()
    }

    fn selected_workspace(&self) -> Option<octarium_api::WorkspaceKey> {
        self.model.with_untracked(|m| m.selected.clone())
    }

    fn model_service(&self) -> Option<octarium_api::ServiceId> {
        self.model.with_untracked(|m| m.service.clone())
    }

    fn is_observing(&self) -> bool {
        self.model
            .with_untracked(|m| matches!(m.status, crate::nsh::window::model::Status::Observing))
    }

    fn current_request(&self) -> u64 {
        self.model.with_untracked(|m| m.request)
    }

    fn workspace_root(&self, workspace: &octarium_api::WorkspaceKey) -> Option<std::path::PathBuf> {
        self.model.with_untracked(|m| {
            m.workspaces
                .iter()
                .find(|row| &row.key == workspace)
                .map(|row| row.root().to_path_buf())
        })
    }

    fn image_requests(
        &self,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Option<std::sync::Arc<octarium_ui_ipc::request::Requests>> {
        let lane = self.connection.as_ref()?.workspace_lane(workspace)?;
        Some(lane.requests().clone())
    }

    fn file_editor(
        &self,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Option<octarium_ui_files::editor::Editor> {
        ViewState::file_editor(self, workspace)
    }

    fn can_place_file(
        &self,
        leaf: LeafId,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> bool {
        self.for_leaf(leaf.0)
            .plan_pane_navigation(crate::nsh::window::pane::item::PaneItem::file(file.clone()))
            .is_some()
    }

    fn existing_file_owner(
        &self,
        workspace: &octarium_api::WorkspaceKey,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> Option<LeafId> {
        self.placements.with_untracked(|p| {
            p.resources.iter().find_map(|(r, owner)| {
                (&r.workspace == workspace
                    && matches!(
                        &r.identity,
                        crate::nsh::window::pane::placement::ResourceIdentity::File {
                            file: existing,
                            ..
                        } if existing == file
                    ))
                .then_some(*owner)
            })
        })
    }

    fn publish_file_placement(
        &self,
        target: LeafId,
        file: &octarium_domain::workspace::WorkspaceFileId,
        restoring: bool,
    ) -> bool {
        let owner = self.for_leaf(target.0);
        let Some(plan) = owner
            .plan_pane_navigation(crate::nsh::window::pane::item::PaneItem::file(file.clone()))
        else {
            return false;
        };
        if restoring {
            self.placements.set(plan);
            owner.primary_surface.set(false);
        } else {
            owner.publish_pane_navigation(plan);
        }
        true
    }

    fn report_file_error(&self, error: String) {
        self.model.update(|m| m.error = Some(error));
    }

    fn create_blocked(&self) -> bool {
        ViewState::navigation_blocked(self)
            || self.close_confirmation_open()
            || self.naming.with(|n| n.is_some())
    }

    fn can_restore_focus(&self) -> bool {
        !ViewState::navigation_blocked(self) && !self.close_confirmation_open()
    }

    fn connection_available(&self) -> bool {
        self.connection.is_some()
    }

    fn with_create_observation<R>(
        &self,
        f: impl FnOnce(octarium_ui_files::create::window::Observation) -> R,
    ) -> R {
        octarium_ui_files::store::with_store(&self.stores, |store| {
            self.model.with(|model| {
                f(octarium_ui_files::create::window::Observation {
                    connected: model.connected,
                    composing: store.composing,
                    request: model.request,
                    workspace: model.selected.clone(),
                    service: model.service.clone(),
                    files: store.view.clone(),
                })
            })
        })
        .expect("the Files window owns a store")
    }

    fn prepare_file_directory(
        &self,
        capture: octarium_ui_files::runtime::FileCreateCapture,
        parent: String,
    ) -> Result<octarium_ui_files::create::coordinator::RootTicket, octarium_api::BackendError>
    {
        use octarium_api::{BackendError, ErrorCode};
        let files = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<FilesHandle>())
            .ok_or_else(|| {
                BackendError::new(ErrorCode::WorkerFailed, "The connection is unavailable")
            })?;
        files.prepare_file_directory(capture, parent)
    }

    fn scope_is_current(&self, scope: &octarium_ui_files::browser::FilesScope) -> bool {
        self.model.with_untracked(|m| {
            m.connected
                && m.request == scope.request
                && m.selected.as_ref() == Some(&scope.workspace)
        }) && octarium_ui_files::store::scope_is_current(&self.stores, scope)
    }

    fn refresh_files(&self, intent: octarium_ui_files::browser::FilesIntent) {
        if let Some(files) = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<FilesHandle>())
        {
            let _ = files.submit(intent);
        }
    }

    fn mutation_observation(&self) -> octarium_ui_files::view::files::form::MutationObservation {
        let scope = octarium_ui_files::store::scope(&self.stores);
        self.model.with_untracked(|model| {
            octarium_ui_files::view::files::form::MutationObservation {
                connected: model.connected,
                request: model.request,
                workspace: model.selected.clone(),
                scope,
            }
        })
    }

    fn start_file_mutation(
        &self,
        target: octarium_ui_files::mutate::MutationTarget,
        operation: octarium_ui_files::mutate::TreeMutation,
    ) -> Result<
        tokio::task::JoinHandle<Result<(), octarium_domain::files::FileOperationError>>,
        octarium_domain::files::FileOperationError,
    > {
        use octarium_domain::files::FileOperationError;
        let connection = self.connection.as_ref().ok_or(FileOperationError::Denied)?;
        let service = self
            .model
            .with_untracked(|model| model.service.clone())
            .ok_or(FileOperationError::Denied)?;
        let files = connection
            .feature::<FilesHandle>()
            .ok_or(FileOperationError::Denied)?;
        let owner = connection
            .workspace_lane(&target.scope.workspace)
            .ok_or(FileOperationError::Denied)?;
        files.start_mutation(owner, target, &service, operation)
    }
}

impl ViewState {
    pub(crate) fn image_source_host(
        &self,
        workspace: &octarium_api::WorkspaceKey,
    ) -> octarium_ui_text::markdown::ImageSourceHost {
        octarium_ui_files::window::image_source_host(self, workspace)
    }

    pub(crate) fn image_source_host_dynamic(
        &self,
        resolve_workspace: impl Fn() -> Option<octarium_api::WorkspaceKey> + 'static,
    ) -> octarium_ui_text::markdown::ImageSourceHost {
        octarium_ui_files::window::image_source_host_dynamic(self, resolve_workspace)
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
        self.files_window.cancel_preparation(self);
    }

    pub(crate) fn files_open_callback(&self) -> octarium_ui_files::view::files::Open {
        self.files_window.open_callback(self)
    }

    pub(crate) fn open_file_link(
        &self,
        workspace: &octarium_api::WorkspaceKey,
        target: &octarium_ui_text::markdown::FileTarget,
        feedback: Option<LinkFeedback>,
    ) -> bool {
        self.files_window
            .open_file_link(self, workspace, target, feedback)
    }

    pub(crate) fn select_file(&self, file: octarium_domain::workspace::WorkspaceFileId) {
        self.files_window.select_file(self, file);
    }

    pub(in crate::nsh::window) fn restore_selected_file(
        &self,
        navigation: octarium_ui_files::editor::FileNavigation,
        file: octarium_domain::workspace::WorkspaceFileId,
    ) {
        self.files_window
            .restore_selected_file(self, navigation, file);
    }

    pub(in crate::nsh::window) fn poll_file_navigation(&self) {
        self.files_window.poll_navigation(self);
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
            .prepare_file_name(self, capture, key, trigger)
    }

    pub(crate) fn files_create_callback(&self) -> octarium_ui_files::view::files::Create {
        self.files_window.create_callback(self)
    }

    pub(in crate::nsh::window) fn poll_file_name(&self) {
        self.files_window.poll_create_name(self);
    }

    pub(crate) fn file_mutation_visible(&self) -> bool {
        self.files_window.mutation_visible()
    }

    pub(crate) fn files_mutate_callbacks(
        &self,
    ) -> octarium_ui_files::view::files::ResourceMutators {
        self.files_window.mutate_callbacks(self)
    }

    pub(crate) fn begin_tab_file_rename(
        &self,
        scope: octarium_ui_files::browser::FilesScope,
        file: octarium_domain::workspace::WorkspaceFileId,
        trigger: ElementRef,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<(), octarium_i18n::message::UiText> {
        self.files_window
            .begin_tab_rename(self, scope, file, trigger, guard)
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
