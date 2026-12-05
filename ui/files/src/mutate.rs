//! Captured file-tree mutation target and the refreshes it calls for on success.
use octarium_client_ipc::files::FileAccess;
use octarium_domain::{files::FileOperationError, workspace::WorkspaceFileId};

use crate::{
    FilesTreePath, TreeProjectionKey,
    browser::{FilesAction, FilesIntent, FilesScope},
    editor::{DocumentView, Editor, EditorAction, EditorIntent},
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
        let write_error = |error: octarium_client_ipc::files::AccessError| {
            error.into_file_error(FileOperationError::WriteFailed)
        };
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

impl MutationTarget {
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
