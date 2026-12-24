//! Captured file-tree mutation target and the refreshes it calls for on success.
use std::sync::Arc;

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::{files::FileOperationError, workspace::WorkspaceFileId};
use octarium_ui_core::ipc::request::Requests;
use tokio::task::JoinHandle;

use crate::{
    FilesTreePath, TreeProjectionKey,
    browser::{FilesAction, FilesIntent, FilesScope},
    editor::{DocumentView, Editor, EditorAction, EditorIntent},
    file_access::{AccessError, FileAccess},
};

pub enum TreeMutation {
    Rename(String),
    Delete,
}

impl TreeMutation {
    pub async fn execute(
        self,
        access: FileAccess<'_>,
        file: &WorkspaceFileId,
    ) -> Result<(), FileOperationError> {
        let write_error =
            |error: AccessError| error.into_file_error(FileOperationError::WriteFailed);
        match self {
            Self::Rename(name) => {
                let renamed = access
                    .rename(file.as_path(), &name)
                    .await
                    .map_err(write_error)?;
                if renamed.is_absolute() || WorkspaceFileId::new(renamed).is_err() {
                    return Err(FileOperationError::Denied);
                }
                Ok(())
            }
            Self::Delete => access.delete(file.as_path()).await.map_err(write_error),
        }
    }
}

#[derive(Debug)]
pub enum CaptureError {
    Stale,
    PathEncoding,
}

#[derive(Clone)]
pub struct MutationTarget {
    pub scope: FilesScope,
    pub key: TreeProjectionKey,
    pub file: WorkspaceFileId,
    pub entry_name: String,
    pub is_directory: bool,
    parent: TreeProjectionKey,
}

pub struct MutationLease {
    pub workspace: WorkspaceKey,
    pub service: ServiceId,
    pub requests: Arc<Requests>,
    pub owner: Arc<dyn Send + Sync>,
}

impl MutationTarget {
    /// Register a write against a captured lease and keep that lease until its
    /// receipt and editor follow-up have settled.
    pub fn register(
        self,
        mutation: TreeMutation,
        expected_service: &ServiceId,
        lease: MutationLease,
        editor: Option<Editor>,
        is_current: impl Fn(u64) -> bool + Send + 'static,
        refresh: impl FnOnce(FilesIntent) + Send + 'static,
    ) -> Result<JoinHandle<Result<(), FileOperationError>>, FileOperationError> {
        if self.scope.workspace != lease.workspace
            || &lease.service != expected_service
            || !is_current(self.scope.request)
        {
            return Err(FileOperationError::Denied);
        }
        Ok(octarium_ui_core::ipc::async_runtime::spawn(async move {
            let access = FileAccess::new(&lease.requests, &self.scope.workspace);
            let result = mutation.execute(access, &self.file).await;
            let settled = self.complete(result, editor.as_ref(), |intent| {
                if is_current(intent.scope.request) {
                    refresh(intent);
                }
            });
            drop(lease.owner);
            settled
        }))
    }

    pub fn capture(
        scope: FilesScope,
        key: TreeProjectionKey,
        path: &FilesTreePath,
        is_directory: bool,
    ) -> Result<Self, CaptureError> {
        if *path == FilesTreePath::Root {
            return Err(CaptureError::Stale);
        }
        let relative = path.as_relative_path();
        let file = WorkspaceFileId::new(relative).map_err(|_| CaptureError::Stale)?;
        let entry_name = relative
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .ok_or(CaptureError::PathEncoding)?
            .to_owned();
        let parent = match relative.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => {
                FilesTreePath::entry(parent).map_err(|_| CaptureError::Stale)?
            }
            _ => FilesTreePath::Root,
        };
        Ok(Self {
            scope,
            key,
            file,
            entry_name,
            is_directory,
            parent: TreeProjectionKey::Node(parent),
        })
    }

    /// Publish follow-ups only for a successful original on its captured scope.
    pub fn complete(
        self,
        result: Result<(), FileOperationError>,
        editor: Option<&Editor>,
        refresh: impl FnOnce(FilesIntent),
    ) -> Result<(), FileOperationError> {
        result?;
        refresh(self.refresh_parent());
        if let Some(editor) = editor {
            let view = editor.view();
            for intent in self.check_open_documents(view.documents) {
                let _ = editor.submit(intent);
            }
        }
        Ok(())
    }

    fn refresh_parent(&self) -> FilesIntent {
        FilesIntent {
            scope: self.scope.clone(),
            key: self.parent.clone(),
            action: FilesAction::Refresh,
        }
    }

    fn check_open_documents(
        &self,
        documents: impl IntoIterator<Item = DocumentView>,
    ) -> impl Iterator<Item = EditorIntent> {
        documents.into_iter().filter_map(|document| {
            let affected = document.file == self.file
                || (self.is_directory && document.file.as_path().starts_with(self.file.as_path()));
            affected.then(|| EditorIntent {
                scope: self.scope.clone(),
                file: document.file,
                incarnation: document.incarnation,
                action: EditorAction::CheckDisk,
            })
        })
    }
}
