//! Runtime adapter for the workspace file browser, editors and Git reader.
//! File creation and original receipt recovery share this feature owner.
pub(crate) mod create;
pub(super) mod git;
pub(crate) mod wake;

use super::*;

#[derive(PartialEq, Eq)]
pub(super) struct ReadKey {
    service: ServiceId,
    pub(super) workspace: WorkspaceKey,
    pub(super) root: std::path::PathBuf,
}

impl ReadKey {
    pub(super) fn from_observation(observation: &Observation) -> Self {
        Self {
            service: observation.service.clone(),
            workspace: observation.workspace.key().clone(),
            root: observation.workspace.workspace_root().to_path_buf(),
        }
    }
}

/// In-memory display data for recently visited workspaces. Current operations
/// always use the newly admitted tree or overview.
pub(super) struct ReadCache<T>(std::collections::VecDeque<(ReadKey, Arc<T>)>);

impl<T> Default for ReadCache<T> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<T> ReadCache<T> {
    pub(super) fn restore(&self, key: &ReadKey) -> Option<Arc<T>> {
        self.0
            .iter()
            .find(|(saved, _)| saved == key)
            .map(|(_, value)| value.clone())
    }

    pub(super) fn replace(&mut self, key: ReadKey, value: Option<Arc<T>>) {
        const MAX_WORKSPACES: usize = 16;
        self.0.retain(|(saved, _)| saved != &key);
        if let Some(value) = value {
            self.0.push_back((key, value));
            if self.0.len() > MAX_WORKSPACES {
                self.0.pop_front();
            }
        }
    }
}

impl Connection {
    pub(crate) fn editor(&self, workspace: &WorkspaceKey) -> Option<Editor> {
        self.editors.try_lock().ok()?.get(workspace).cloned()
    }

    pub(crate) fn workspace_files(&self, workspace: &WorkspaceKey) -> Option<crate::RemoteFiles> {
        self.workspace_lane(workspace).map(|lane| lane.files())
    }

    pub(crate) fn workspace_lane(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<std::sync::Arc<crate::ipc::backend::RemoteWorkspace>> {
        self.workspace_lanes.try_live(workspace)
    }

    pub(crate) async fn load_workspace_image(
        &self,
        workspace: &WorkspaceKey,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> Result<octarium_store::files::FileImage, octarium_store::files::FileOperationError> {
        let Some(files) = self.workspace_files(workspace) else {
            return Err(octarium_store::files::FileOperationError::Denied);
        };
        let file = file.clone();
        crate::async_runtime::spawn(async move { files.load_image_async(&file).await })
            .await
            .map_err(|error| {
                octarium_store::files::FileOperationError::ReadFailed(error.to_string())
            })?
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
        use octarium_ui_files::mutate::TreeMutation;

        let workspace = self
            .workspace_lane(&target.scope.workspace)
            .filter(|lane| lane.backend().identity() == *service)
            .ok_or(FileOperationError::Denied)?;
        let editor = self.editor(&target.scope.workspace);
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != target.scope.request
        {
            return Err(FileOperationError::Denied);
        }
        let panes = self.panes.clone();
        let request = self.request.clone();
        let stop = self.stop.clone();
        let notify = self.worker_notify.clone();
        Ok(crate::async_runtime::spawn(async move {
            let files = workspace.files();
            let result = match mutation {
                TreeMutation::Rename(name) => files
                    .rename_entry_async(&target.file, &name)
                    .await
                    .map(|_| ()),
                TreeMutation::Delete => files.delete_entry_async(&target.file).await,
            };
            let settled = target.complete(result, editor.as_ref(), |refresh| {
                if !stop.load(Ordering::Acquire)
                    && request.load(Ordering::Acquire) == refresh.scope.request
                    && panes.try_send(PaneIntent::Files(refresh)).is_ok()
                {
                    notify.notify_one();
                }
            });
            drop(workspace);
            settled
        }))
    }

    /// A busy registry is unavailable, not an empty authoritative observation.
    pub(crate) fn retained_editors(&self) -> Option<Vec<Editor>> {
        Some(self.editors.try_lock().ok()?.values().cloned().collect())
    }

    pub(crate) fn git_intent(&self, intent: GitIntent) -> Result<(), String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != intent.scope.request
        {
            return Err("Git connection changed".into());
        }
        self.panes
            .try_send(PaneIntent::Git(Box::new(intent)))
            .map_err(|_| "Git command mailbox busy or unavailable".into())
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
        if let Some(observation) = &mut self.observation {
            observation.git_overview = Default::default();
        }
        self.git.withdraw();
        self.model.git = Default::default();
        if let Some(workspace) = &self.model.selected
            && let Some(editor) = self
                .editors
                .lock()
                .ok()
                .and_then(|editors| editors.get(workspace).cloned())
        {
            editor.detach();
        }
        if let Some(observation) = &self.observation
            && self
                .model
                .files
                .scope
                .as_ref()
                .is_some_and(|scope| &scope.workspace == observation.workspace.key())
            && self.model.files.loading.as_ref() != Some(&octarium_ui_files::FilesTreePath::Root)
            && self.model.files.error.is_none()
            && let Some(tree) = self.model.files.tree.take()
        {
            self.files_tree_cache
                .replace(ReadKey::from_observation(observation), Some(Arc::new(tree)));
        }
        self.files = None;
        self.files_admission_error = None;
        self.model.files = Default::default();
    }

    pub(super) fn submit_git_intent(&mut self, intent: GitIntent) {
        if self.request.load(Ordering::Acquire) == intent.scope.request
            && self.git_is_wanted(intent.scope.request)
        {
            // A write can change what the navigator and the pane header promise
            // about this workspace: a branch after the first commit, a new
            // linked worktree, a new remote. The cached probe key would keep
            // the old answer until the workspace list itself changed.
            let writes = matches!(
                intent.action,
                GitAction::Init(_) | GitAction::Mutate(_) | GitAction::FirstCommit { .. }
            );
            self.git.submit(intent);
            self.model.git = self.git.view.clone();
            if writes {
                self.invalidate_workspace_git();
                self.maybe_probe_workspace_git();
            }
        }
    }

    pub(super) fn submit_files_intent(&mut self, intent: FilesIntent) {
        if self.model.files.scope.as_ref() != Some(&intent.scope)
            || self.request.load(Ordering::Acquire) != intent.scope.request
        {
            return;
        }
        // Only a new interaction in this exact scope clears its refusal.
        let scope = intent.scope.clone();
        self.files_admission_error = None;
        self.model.files.error = None;
        let result = (|| {
            let files = self
                .files
                .as_ref()
                .ok_or_else(|| "Files observation unavailable".to_owned())?;
            if let octarium_ui_files::browser::FilesAction::SetPreferences(change) = intent.action {
                // Presentation changes have no filesystem authority. Still
                // require the exact currently captured directory root.
                if intent.key
                    != octarium_ui_files::TreeProjectionKey::Node(
                        octarium_ui_files::FilesTreePath::Root,
                    )
                    || self
                        .model
                        .files
                        .tree
                        .as_ref()
                        .is_none_or(|root| root.key != intent.key)
                {
                    return Err("File-tree preferences require the current root".into());
                }
                let local = self
                    .local_preferences
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
                    .ok_or("File-tree preferences are unavailable")?;
                let mut preferences = local
                    .file_tree()
                    .ok_or("File-tree preferences are not hydrated")?;
                change.apply(&mut preferences);
                // Refused persistence admission must not change the tree.
                // Once admitted, publish the same absolute value through
                // the actor's coalescing slot (never its bounded IO queue).
                // This is still not a durability receipt.
                local.save_file_tree(preferences)?;
                files.set_preferences(&scope, preferences)
            } else {
                files.submit(intent)
            }
        })();
        if let Err(error) = result {
            self.model.files.error = Some(error.clone());
            self.files_admission_error = Some((scope, error));
        }
    }
}
