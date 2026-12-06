//! Runtime adapter for the workspace file browser and editors.
//! File creation and original receipt recovery share this feature owner.
pub(crate) mod create;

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
) -> octarium_ui_files::browser::DirectoryLane {
    octarium_ui_files::browser::DirectoryLane::new(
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
                if panes.try_send(tree_command(refresh)).is_ok() {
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
        self.files_refresh_attempts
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
        ) && let Some(attempts) = self.files_refresh_attempts.lock().unwrap().as_mut()
        {
            attempts.push(intent.clone());
        }
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != intent.scope.request
        {
            return Err("Files observation changed".into());
        }
        self.panes
            .try_send(tree_command(intent))
            .map_err(|e| format!("Files command not admitted: {e}"))?;
        self.wake_worker();
        Ok(())
    }
}

pub(super) fn tree_command(intent: FilesIntent) -> PaneIntent {
    PaneIntent::new(intent, |intent, worker| worker.submit_files_intent(intent))
}

impl Worker {
    pub(super) fn project_files(&mut self) -> bool {
        use octarium_ui_files::browser::workspace::{Foreground, Projection};

        let local = self
            .local_preferences
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let wake = self.tasks.waker().clone();
        self.files.project(
            &mut self.model.files,
            Projection {
                foreground: self.observation.as_ref().map(|observation| Foreground {
                    workspace: observation.workspace.key(),
                    root: observation.workspace.workspace_root(),
                    directory: || super::files::register_directory_lane(&observation.workspace),
                    supports_directory_create: observation
                        .workspace
                        .register_file_creation()
                        .supports_directory_create(),
                }),
                request: &self.request,
                preferences: local.as_ref().and_then(|local| local.file_tree()),
                preferences_error: local.as_ref().and_then(|local| local.error()),
                store: self.presentation.get().cloned(),
                wake: move || wake.wake_by_ref(),
            },
        )
    }

    pub(super) fn submit_files_intent(&mut self, intent: FilesIntent) {
        self.files.dispatch(
            &mut self.model.files,
            intent,
            self.request.load(Ordering::Acquire),
            |edit| {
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
        );
    }
}
