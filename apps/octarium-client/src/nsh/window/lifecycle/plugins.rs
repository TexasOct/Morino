//! Workspace window mount plugins bridging Runtime feature handles into `ViewState`.

use octarium_ui_workspace::window::{WorkspaceWindowMount, WorkspaceWindowPlugin};

use super::*;

fn active_file(
    model: &Model,
    connection: &Connection,
) -> Option<octarium_domain::workspace::WorkspaceFileId> {
    let workspace = model.selected.as_ref()?;
    let scope = model.files.scope.as_ref()?;
    if &scope.workspace != workspace || scope.request != model.request {
        return None;
    }
    connection
        .feature::<FilesHandle>()?
        .editor(workspace)?
        .active_file(scope)
}

struct FilesPlugin;

impl WorkspaceWindowPlugin<ViewState, Model> for FilesPlugin {
    fn id(&self) -> &'static str {
        "files"
    }

    fn on_snapshot(&self, state: &ViewState, next: &mut Model) {
        let Some(poller) = state.connection.as_ref() else {
            return;
        };
        next.active_file = active_file(next, poller);
        if let Some(files) = poller.feature::<FilesHandle>() {
            let _ = files.try_take();
            let pub_files = files.snapshot();
            if pub_files.scope.request == 0 || pub_files.scope.request == next.request {
                next.files = pub_files.value.view;
                if next.error.is_none() {
                    next.error = pub_files.value.editor_error;
                }
            }
        }
    }

    fn before_model_published(&self, state: &ViewState, next: &mut Model) {
        // Only the file editor can change Files Tree's composition state.
        next.files_composing = state.files_window().composing.get_untracked();
    }

    fn on_frame(&self, state: &ViewState, accepted_snapshot: bool) {
        let Some(poller) = state.connection.as_ref() else {
            return;
        };
        let model = state.model;
        if !accepted_snapshot
            && let Some(files) = poller.feature::<FilesHandle>()
            && let Some(scoped) = files.try_take()
        {
            let current_request = model.with_untracked(|m| m.request);
            if scoped.scope.request == 0 || scoped.scope.request == current_request {
                model.update(|m| {
                    m.sessions_dirty.clear();
                    m.sessions_reset = false;
                    m.files = scoped.value.view;
                    if let Some(error) = scoped.value.editor_error {
                        m.error = Some(error);
                    }
                });
            }
        }
        state.poll_file_name();
        state.poll_file_navigation();
        let active_file = model.with_untracked(|model| active_file(model, poller));
        let files_composing = state.files_window().composing.get_untracked();
        if model.with_untracked(|model| {
            model.active_file != active_file || model.files_composing != files_composing
        }) {
            model.update(|model| {
                model.sessions_dirty.clear();
                model.sessions_reset = false;
                model.active_file = active_file;
                model.files_composing = files_composing;
            });
        }
    }
}

struct GitPlugin;

impl WorkspaceWindowPlugin<ViewState, Model> for GitPlugin {
    fn id(&self) -> &'static str {
        "git"
    }

    fn on_snapshot(&self, state: &ViewState, next: &mut Model) {
        let Some(poller) = state.connection.as_ref() else {
            return;
        };
        if let Some(git) = poller.feature::<octarium_ui_git::runtime::GitHandle>() {
            let _ = git.try_take();
            let pub_git = git.snapshot();
            next.git = pub_git.view;
            next.workspace_git = pub_git.summaries;
        }
    }

    fn on_frame(&self, state: &ViewState, accepted_snapshot: bool) {
        let Some(poller) = state.connection.as_ref() else {
            return;
        };
        if !accepted_snapshot
            && let Some(git) = poller.feature::<octarium_ui_git::runtime::GitHandle>()
            && let Some(scoped) = git.try_take()
        {
            let model = state.model;
            let current_request = model.with_untracked(|m| m.request);
            model.update(|m| {
                m.sessions_dirty.clear();
                m.sessions_reset = false;
                if scoped.scope.request == 0 || scoped.scope.request == current_request {
                    m.git = scoped.value.view;
                }
                m.workspace_git = scoped.value.summaries;
            });
        }
    }
}

struct SessionsPlugin;

impl WorkspaceWindowPlugin<ViewState, Model> for SessionsPlugin {
    fn id(&self) -> &'static str {
        "sessions"
    }

    fn on_pre_frame(&self, state: &ViewState) {
        state.reconcile_session_hosts();
    }

    fn on_before_snapshot(&self, state: &ViewState) {
        state.submit_session_hosts();
    }

    fn on_snapshot(&self, state: &ViewState, next: &mut Model) {
        let Some(poller) = state.connection.as_ref() else {
            return;
        };
        if let Some(sessions) = poller.feature::<SessionsHandle>() {
            let pub_sessions = sessions.take_for_snapshot();
            if pub_sessions.scope.request == 0 || pub_sessions.scope.request == next.request {
                next.apply_sessions(pub_sessions.value, true);
            }
        }
    }

    fn after_model_published(&self, state: &ViewState) {
        // Borrow the accepted publication for follow-up instead of cloning the
        // whole model. Signal reads retain this snapshot across nested writes.
        state.model.with_untracked(|next| {
            state.reconcile_session_hosts();
            state.observe_session_hosts(next.watermarks);
            let open = state.topology.with_untracked(Tiling::leaves);
            for (index, leaf) in state.leaves.get_untracked().iter().enumerate() {
                if leaf
                    .agent_awaiting
                    .get()
                    .is_some_and(|submission| next.watermarks.agent >= submission)
                {
                    leaf.agent_awaiting.set(None);
                }
                if !state.navigation_blocked() {
                    reconcile_selection(next, leaf.selected, leaf.selection_revision);
                }
                if open.contains(&LeafId(index)) {
                    state.for_leaf(index).follow_created_session(next);
                }
            }
        });
    }

    fn on_frame(&self, state: &ViewState, accepted_snapshot: bool) {
        let Some(poller) = state.connection.as_ref() else {
            return;
        };
        let model = state.model;
        if !accepted_snapshot
            && let Some(sessions) = poller.feature::<SessionsHandle>()
            && let Some(scoped) = sessions.try_take()
        {
            let current_request = model.with_untracked(|m| m.request);
            if scoped.scope.request == 0 || scoped.scope.request == current_request {
                model.update(|m| m.apply_sessions(scoped.value, false));
                state.after_model_published();
            }
        }
        // Model rejection must not skip independently retained original outcomes.
        // Neither this channel nor EditAck below is a workspace publication.
        let created = poller
            .feature::<SessionsHandle>()
            .map(|sessions| sessions.mailbox().take_created())
            .unwrap_or_default();
        state.dispatch_created_sessions(created);
        state.poll_workspace_creation();
        state.poll_first_send();
        state.drain_session_acknowledgements();
        // Recheck deferred capacity/composition/close transitions even when
        // this frame carries no new worker publication.
        state.reconcile_session_hosts();
    }

    fn on_cleanup(&self, state: &ViewState) {
        state.cleanup_session_hosts();
    }
}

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

    pub(crate) fn file_name_is_current(&self, token: &Rc<()>) -> bool {
        self.files_window().create_name_is_current(token)
    }

    pub(crate) fn submit_inline_file_name(&self) {
        self.files_window().submit_create_name(self);
    }

    pub(crate) fn dismiss_file_name(&self) {
        self.files_window().dismiss_create_name(self);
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

    pub(crate) fn file_mutation_is_current(&self, token: &Rc<()>) -> bool {
        self.files_window().mutation_is_current(token)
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

    pub(crate) fn dismiss_file_mutation(&self) {
        self.files_window().dismiss_mutation();
    }

    pub(crate) fn confirm_file_rename(&self, original: &Rc<()>) {
        self.files_window().confirm_rename(self, original);
    }

    pub(crate) fn confirm_file_delete(&self, original: &Rc<()>) {
        self.files_window().confirm_delete(self, original);
    }
}

pub(super) fn install_workspace_window_plugins() -> WorkspaceWindowMount<ViewState, Model> {
    let mut mount = WorkspaceWindowMount::default();
    mount.register(Box::new(FilesPlugin));
    mount.register(Box::new(GitPlugin));
    mount.register(Box::new(SessionsPlugin));
    mount
}
