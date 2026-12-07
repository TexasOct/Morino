//! Workspace window mount plugins bridging Runtime feature handles into `ViewState`.

use octarium_ui_files::plugin::FilesPluginHost;
use octarium_ui_git::plugin::GitWindowHost;
use octarium_ui_workspace::window::WorkspaceWindowMount;

use super::*;

impl FilesPluginHost<Model> for ViewState {
    type Owner = crate::RemoteWorkspace;

    fn files_state(&self) -> &FilesWindow {
        self.files_window()
    }

    fn files_connection_present(&self) -> bool {
        self.connection.is_some()
    }

    fn files_handle(&self) -> Option<&FilesHandle> {
        self.connection.as_ref()?.feature::<FilesHandle>()
    }

    fn published_model(&self) -> Signal<Model> {
        self.model
    }

    fn request(model: &Model) -> u64 {
        model.request
    }

    fn selected_workspace(model: &Model) -> Option<&octarium_api::WorkspaceKey> {
        model.selected.as_ref()
    }

    fn files_view(model: &Model) -> &octarium_ui_files::browser::FilesView {
        &model.files
    }

    fn active_file(model: &Model) -> Option<&octarium_domain::workspace::WorkspaceFileId> {
        model.active_file.as_ref()
    }

    fn files_composing(model: &Model) -> bool {
        model.files_composing
    }

    fn set_active_file(
        model: &mut Model,
        active_file: Option<octarium_domain::workspace::WorkspaceFileId>,
    ) {
        model.active_file = active_file;
    }

    fn set_files_composing(model: &mut Model, composing: bool) {
        model.files_composing = composing;
    }

    fn apply_files_snapshot(
        model: &mut Model,
        publication: octarium_ui_files::plugin::FilesPublication,
    ) {
        model.files = publication.view;
        if model.error.is_none() {
            model.error = publication.editor_error;
        }
    }

    fn apply_files_frame(
        model: &mut Model,
        publication: octarium_ui_files::plugin::FilesPublication,
    ) {
        model.sessions_dirty.clear();
        model.sessions_reset = false;
        model.files = publication.view;
        if let Some(error) = publication.editor_error {
            model.error = Some(error);
        }
    }

    fn apply_files_window_state(
        model: &mut Model,
        active_file: Option<octarium_domain::workspace::WorkspaceFileId>,
        composing: bool,
    ) {
        model.sessions_dirty.clear();
        model.sessions_reset = false;
        model.active_file = active_file;
        model.files_composing = composing;
    }

    fn poll_file_name(&self) {
        ViewState::poll_file_name(self);
    }

    fn poll_file_navigation(&self) {
        ViewState::poll_file_navigation(self);
    }
}

impl GitWindowHost<Model> for ViewState {
    fn git_connection_present(&self) -> bool {
        self.connection.is_some()
    }

    fn git_handle(&self) -> Option<&octarium_ui_git::plugin::GitHandle> {
        self.connection
            .as_ref()?
            .feature::<octarium_ui_git::plugin::GitHandle>()
    }

    fn published_model(&self) -> Signal<Model> {
        self.model
    }

    fn request(model: &Model) -> u64 {
        model.request
    }

    fn apply_git_snapshot(model: &mut Model, publication: octarium_ui_git::plugin::GitPublication) {
        model.git = publication.view;
        model.workspace_git = publication.summaries;
    }

    fn apply_git_frame(
        model: &mut Model,
        publication: octarium_ui_git::plugin::GitPublication,
        accept_view: bool,
    ) {
        model.sessions_dirty.clear();
        model.sessions_reset = false;
        if accept_view {
            model.git = publication.view;
        }
        model.workspace_git = publication.summaries;
    }
}

impl octarium_ui_git::view::git::GitDockHost for ViewState {
    fn git_model(&self) -> Prop<octarium_ui_git::reader::GitView> {
        let model = self.model;
        Prop::bind(move || model.with(|m| m.git.clone()))
    }

    fn git_composing(&self) -> Memo<bool> {
        let model = self.model;
        computed(move || model.with(|m| m.files_composing))
    }

    fn git_submit(&self) -> octarium_ui_git::view::git::Submit {
        self.connection
            .as_ref()
            .and_then(|connection| connection.feature::<octarium_ui_git::runtime::GitHandle>())
            .map(|git| git.submit_callback())
            .unwrap_or_else(octarium_ui_git::view::git::unavailable_submit)
    }

    fn git_active(&self) -> Memo<bool> {
        self.is_active()
    }

    fn git_maximized(&self, leaf: LeafId) -> bool {
        self.maximized_leaf.get() == Some(leaf)
    }

    fn git_toggle_maximized(&self, leaf: LeafId) {
        if !self.navigation_blocked() {
            self.activate();
            self.maximized_leaf.update(|current| {
                *current = if *current == Some(leaf) {
                    None
                } else {
                    Some(leaf)
                };
            });
        }
    }

    fn git_worktree_workspace(
        &self,
        source: &octarium_api::WorkspaceKey,
        path: &std::path::Path,
    ) -> Option<octarium_api::WorkspaceKey> {
        self.model.with(|model| {
            let mut rows = model.workspaces.iter().filter(|row| {
                row.key.backend == source.backend && row.project_id.as_path() == path
            });
            let row = rows.next()?;
            (row.key != *source && rows.next().is_none()).then(|| row.key.clone())
        })
    }

    fn git_open_workspace(&self, key: octarium_api::WorkspaceKey) {
        self.select_workspace(key);
    }

    fn git_open_tab(&self, item: crate::nsh::window::pane::item::PaneItem) {
        self.open_tab(item);
    }

    fn git_selected_tab(&self) -> Memo<Option<crate::nsh::window::pane::item::PaneItem>> {
        crate::nsh::window::pane::projection::Pane::new(self).selected()
    }

    fn git_leaf_id(&self) -> LeafId {
        ViewState::leaf_id(self)
    }

    fn git_connected(&self) -> bool {
        self.connection.is_some()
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
        self.terminal_window().focus.cancel();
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
        f: impl FnOnce(octarium_ui_files::create::window::Observation<'_>) -> R,
    ) -> R {
        self.model.with(|model| {
            f(octarium_ui_files::create::window::Observation {
                connected: model.connected,
                composing: model.files_composing,
                request: model.request,
                workspace: model.selected.as_ref(),
                service: model.service.as_ref(),
                files: &model.files,
            })
        })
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
                && m.files.scope.as_ref() == Some(scope)
        })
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
        self.model.with_untracked(|model| {
            octarium_ui_files::view::files::form::MutationObservation {
                connected: model.connected,
                request: model.request,
                workspace: model.selected.clone(),
                scope: model.files.scope.clone(),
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
        self.files_window().cancel_preparation(self);
    }

    pub(crate) fn files_open_callback(&self) -> octarium_ui_files::view::files::Open {
        self.files_window().open_callback(self)
    }

    pub(crate) fn open_file_link(
        &self,
        workspace: &octarium_api::WorkspaceKey,
        target: &octarium_ui_text::markdown::FileTarget,
        feedback: Option<LinkFeedback>,
    ) -> bool {
        self.files_window()
            .open_file_link(self, workspace, target, feedback)
    }

    pub(crate) fn select_file(&self, file: octarium_domain::workspace::WorkspaceFileId) {
        self.files_window().select_file(self, file);
    }

    pub(in crate::nsh::window) fn restore_selected_file(
        &self,
        navigation: octarium_ui_files::editor::FileNavigation,
        file: octarium_domain::workspace::WorkspaceFileId,
    ) {
        self.files_window()
            .restore_selected_file(self, navigation, file);
    }

    pub(in crate::nsh::window) fn poll_file_navigation(&self) {
        self.files_window().poll_navigation(self);
    }

    pub(crate) fn file_name_visible(&self) -> bool {
        self.files_window().create_name_visible()
    }

    #[cfg(test)]
    pub(crate) fn prepare_file_name(
        &self,
        capture: octarium_ui_files::runtime::FileCreateCapture,
        key: octarium_ui_files::TreeProjectionKey,
        trigger: ElementRef,
    ) -> Result<(), octarium_api::BackendError> {
        self.files_window()
            .prepare_file_name(self, capture, key, trigger)
    }

    pub(crate) fn files_create_callback(&self) -> octarium_ui_files::view::files::Create {
        self.files_window().create_callback(self)
    }

    pub(in crate::nsh::window) fn poll_file_name(&self) {
        self.files_window().poll_create_name(self);
    }

    pub(crate) fn file_mutation_visible(&self) -> bool {
        self.files_window().mutation_visible()
    }

    pub(crate) fn files_mutate_callbacks(
        &self,
    ) -> octarium_ui_files::view::files::ResourceMutators {
        self.files_window().mutate_callbacks(self)
    }

    pub(crate) fn begin_tab_file_rename(
        &self,
        scope: octarium_ui_files::browser::FilesScope,
        file: octarium_domain::workspace::WorkspaceFileId,
        trigger: ElementRef,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<(), octarium_i18n::message::UiText> {
        self.files_window()
            .begin_tab_rename(self, scope, file, trigger, guard)
    }
}

pub(super) fn install_workspace_window_plugins() -> WorkspaceWindowMount<ViewState, Model> {
    let mut mount = WorkspaceWindowMount::default();
    for plugin in
        super::client_plugins(None).expect("window plugin registration without runtime cannot fail")
    {
        plugin.install_window(&mut mount);
    }
    mount
}
