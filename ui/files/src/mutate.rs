//! Captured file-tree mutation target and the refreshes it calls for on success.
use octarium_domain::workspace::WorkspaceFileId;

use crate::{
    FilesTreePath, TreeProjectionKey,
    browser::{FilesAction, FilesIntent, FilesScope},
    editor::{DocumentView, EditorAction, EditorIntent},
};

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

    pub fn refresh_parent(&self) -> FilesIntent {
        FilesIntent {
            scope: self.scope.clone(),
            key: self.parent.clone(),
            action: FilesAction::Refresh,
        }
    }

    pub fn check_open_documents(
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
