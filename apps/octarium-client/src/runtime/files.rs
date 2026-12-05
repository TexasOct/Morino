//! Runtime adapter for the workspace file browser, editors and Git reader.
//! File creation and original receipt recovery share this feature owner.
pub(crate) mod create;
pub(crate) mod wake;

use super::*;

pub(super) fn tree_cache_key(
    observation: &Observation,
) -> octarium_ui_files::browser::workspace::TreeCacheKey {
    octarium_ui_files::browser::workspace::TreeCacheKey {
        service: observation.service.clone(),
        workspace: observation.workspace.key().clone(),
        root: observation.workspace.workspace_root().to_path_buf(),
    }
}

pub(super) fn registered_editor_source(
    workspace: Arc<RemoteWorkspace>,
) -> Arc<dyn octarium_ui_files::editor::source::SourceFiles> {
    Arc::new(
        octarium_ui_files::editor::source::CapturedSource::new(
            workspace.requests().clone(),
            workspace.key().clone(),
        )
        .retain_workspace(workspace),
    )
}

pub(crate) fn register_directory_lane(
    workspace: &RemoteWorkspace,
) -> octarium_ui_files::directory_stream::DirectoryLane {
    octarium_ui_files::directory_stream::DirectoryLane::new(
        workspace.requests().clone(),
        workspace.key().clone(),
        workspace.supports_directory_patches(),
    )
}

impl Connection {
    pub(crate) fn editor(&self, workspace: &WorkspaceKey) -> Option<Editor> {
        self.editors.try_lock().ok()?.get(workspace).cloned()
    }

    pub(crate) fn workspace_lane(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<std::sync::Arc<crate::ipc::backend::RemoteWorkspace>> {
        self.workspace_lanes.try_live(workspace)
    }

    pub(crate) fn start_file_mutation(
        &self,
        target: octarium_ui_files::mutate::MutationTarget,
        service: &ServiceId,
        mutation: octarium_ui_files::mutate::TreeMutation,
    ) -> Result<
        tokio::task::JoinHandle<Result<(), octarium_domain::files::FileOperationError>>,
        octarium_domain::files::FileOperationError,
    > {
        use octarium_domain::files::FileOperationError;

        let workspace = self
            .workspace_lane(&target.scope.workspace)
            .ok_or(FileOperationError::Denied)?;
        let editor = self.editor(&target.scope.workspace);
        let panes = self.panes.clone();
        let request = self.request.clone();
        let stop = self.stop.clone();
        let notify = self.worker_notify.clone();
        target.register(
            mutation,
            service,
            octarium_ui_files::mutate::MutationLease {
                workspace: workspace.key().clone(),
                service: workspace.backend().identity(),
                requests: workspace.requests().clone(),
                owner: workspace,
            },
            editor,
            move |expected| {
                !stop.load(Ordering::Acquire) && request.load(Ordering::Acquire) == expected
            },
            move |refresh| {
                if panes.try_send(PaneIntent::Files(refresh)).is_ok() {
                    notify.notify_one();
                }
            },
        )
    }

    /// A busy registry is unavailable, not an empty authoritative observation.
    pub(crate) fn retained_editors(&self) -> Option<Vec<Editor>> {
        Some(self.editors.try_lock().ok()?.values().cloned().collect())
    }

    #[cfg(test)]
    pub(crate) fn files_lease(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<std::sync::Weak<RemoteWorkspace>> {
        self.workspace_lanes
            .try_live(workspace)
            .map(|lease| Arc::downgrade(&lease))
    }

    #[cfg(test)]
    pub(crate) fn take_files_refresh_attempts(&self) -> Vec<FilesIntent> {
        self.file_creates
            .refresh_attempts
            .lock()
            .unwrap()
            .replace(Vec::new())
            .unwrap_or_default()
    }

    pub(crate) fn files(&self, intent: FilesIntent) -> Result<(), String> {
        #[cfg(test)]
        if matches!(
            intent.action,
            octarium_ui_files::browser::FilesAction::Refresh
        ) && let Some(attempts) = self.file_creates.refresh_attempts.lock().unwrap().as_mut()
        {
            attempts.push(intent.clone());
        }
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != intent.scope.request
        {
            return Err("Files observation changed".into());
        }
        self.panes
            .try_send(PaneIntent::Files(intent))
            .map_err(|e| format!("Files command not admitted: {e}"))?;
        self.wake_worker();
        Ok(())
    }
}

impl Worker {
    pub(super) fn withdraw_files(&mut self) {
        self.file_creates.admissions.withdraw();
        // Park the exact owner; navigation is not resource close or disposal.
        if let Ok(mut slot) = self.terminal.lock()
            && let Some(binding) = slot.take()
        {
            binding.controller.set_display_active(false);
        }
        self.withdraw_git();
        if let Some(workspace) = &self.model.selected
            && let Some(editor) = self
                .editors
                .lock()
                .ok()
                .and_then(|editors| editors.get(workspace).cloned())
        {
            editor.detach();
        }
        if let Some(observation) = &self.observation {
            self.files_tree_cache
                .withdraw(tree_cache_key(observation), &mut self.model.files);
        }
        self.files = None;
        self.files_admission_error = None;
        self.model.files = Default::default();
    }

    pub(super) fn submit_files_intent(&mut self, intent: FilesIntent) {
        (self.files_registration.on_action)(octarium_ui_files::browser::workspace::TreeAction {
            browser: self.files.as_ref(),
            view: &mut self.model.files,
            admission_error: &mut self.files_admission_error,
            intent,
            request: self.request.load(Ordering::Acquire),
            update_preferences: &mut |edit| {
                let local = self
                    .local_preferences
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
                    .ok_or("File-tree preferences are unavailable")?;
                let mut preferences = local
                    .file_tree()
                    .ok_or("File-tree preferences are not hydrated")?;
                edit(&mut preferences);
                local.save_file_tree(preferences)?;
                Ok(preferences)
            },
        });
    }
}
