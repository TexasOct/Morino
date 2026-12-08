//! API-conformant adapter over the contained workspace file service.
//!
//! The service itself (`WorkspaceService`) owns containment, canonical file
//! identity and the staged-write/atomic-replace protocol. This adapter performs
//! the requested work and projects the results into transport-independent API
//! values, tracking a file generation so a stale stat/save result cannot be
//! mistaken for the current disk baseline.

use std::{collections::HashMap, sync::Mutex};

use octarium_api::{
    error::{BackendError, ErrorCode},
    files::{DirectoryEntry, EditableText as ApiEditableText, Preview, SaveTarget},
    identity::{FileKey, WorkspaceKey},
};
use octarium_domain::files::FileFingerprint as ApiFingerprint;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_sync::PoisonExt;

use super::service::{FileOperationError, PreviewState, WorkspaceError, WorkspaceService};

#[cfg(test)]
mod tests;

/// One workspace's file API surface. `WorkspaceService` is the live identity
/// and containment owner; this type adds the API generation bookkeeping.
pub struct FileServiceAdapter {
    service: WorkspaceService,
    workspace: WorkspaceKey,
    generations: Mutex<HashMap<WorkspaceFileId, u64>>,
}

impl FileServiceAdapter {
    pub fn new(service: WorkspaceService, workspace: WorkspaceKey) -> Self {
        Self {
            service,
            workspace,
            generations: Mutex::new(HashMap::new()),
        }
    }

    pub fn service(&self) -> &WorkspaceService {
        &self.service
    }

    pub fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }

    fn key(&self, file: &WorkspaceFileId) -> FileKey {
        FileKey {
            workspace: self.workspace.clone(),
            file: file.clone(),
        }
    }

    fn validate(&self, key: &WorkspaceKey) -> Result<(), BackendError> {
        if key.backend != self.workspace.backend || key.workspace != self.workspace.workspace {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "file service belongs to another workspace scope",
            ));
        }
        Ok(())
    }

    fn generation_of(&self, file: &WorkspaceFileId) -> u64 {
        self.generations
            .lock_or_recover()
            .get(file)
            .copied()
            .unwrap_or(0)
    }

    fn bump_generation(&self, file: &WorkspaceFileId) -> u64 {
        let mut generations = self.generations.lock_or_recover();
        let next = generations.get(file).copied().unwrap_or(0) + 1;
        generations.insert(file.clone(), next);
        next
    }

    /// Live containment/canonical identity resolution before any open. A
    /// lexical `WorkspaceFileId` alone never authorizes one.
    pub fn resolve(
        &self,
        key: &WorkspaceKey,
        path: &WorkspaceFileId,
    ) -> Result<FileKey, BackendError> {
        self.validate(key)?;
        let resolved = self
            .service
            .file_id(path.as_path())
            .map_err(|error| map_workspace_error(&self.workspace, error))?;
        Ok(self.key(&resolved))
    }

    pub fn list_directory(
        &self,
        key: &WorkspaceKey,
        path: Option<&WorkspaceFileId>,
    ) -> Result<Vec<DirectoryEntry>, BackendError> {
        self.validate(key)?;
        let relative = path
            .map(|id| id.as_path().to_path_buf())
            .unwrap_or_default();
        let nodes = self
            .service
            .list_dir(&relative)
            .map_err(|error| map_workspace_error(&self.workspace, error))?;
        Ok(nodes
            .into_iter()
            .map(|node| DirectoryEntry {
                name: node.name,
                file: FileKey {
                    workspace: self.workspace.clone(),
                    file: WorkspaceFileId::new(&node.relative_path).unwrap_or_else(|_| {
                        // A raw name the identity layer refuses cannot be opened,
                        // so surface it under an inert identity rather than an
                        // escaping path.
                        WorkspaceFileId::new("").expect("empty identity")
                    }),
                },
                is_directory: node.is_directory,
                is_symlink: node.is_symlink,
                size: node.size,
                modified: node.modified,
            })
            .collect())
    }

    pub fn preview(&self, key: &FileKey) -> Result<Preview, BackendError> {
        self.validate(&key.workspace)?;
        let state = self.service.preview(key.file.as_path());
        Ok(match state {
            PreviewState::Text {
                content,
                size,
                modified,
                ..
            } => Preview::Text {
                content,
                size,
                modified,
            },
            PreviewState::Binary { size, .. } => Preview::Binary { size },
            PreviewState::Oversized { size, limit, .. } => Preview::Oversized { size, limit },
            PreviewState::NoSelection
            | PreviewState::Loading { .. }
            | PreviewState::Missing { .. }
            | PreviewState::Denied { .. }
            | PreviewState::Unreadable { .. } => {
                let mut error = BackendError::new(ErrorCode::ReadFailed, "file is not previewable");
                error.resource = Some(Box::new(octarium_api::identity::ResourceKey::File(
                    key.clone(),
                )));
                return Err(error);
            }
        })
    }

    pub fn load(&self, key: &FileKey, generation: u64) -> Result<ApiEditableText, BackendError> {
        self.validate(&key.workspace)?;
        let loaded = self
            .service
            .load_editable_text(&self.workspace.workspace, &key.file)
            .map_err(|error| map_file_error(&key.workspace, error))?;
        if generation != self.generation_of(&key.file) {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "file generation changed before load completed",
            ));
        }
        Ok(ApiEditableText {
            file: self.key(&loaded.file_id),
            text: loaded.text,
            fingerprint: loaded.fingerprint,
            line_ending: loaded.line_ending,
            logical_lines: loaded.logical_lines,
        })
    }

    pub fn stat(&self, key: &FileKey, generation: u64) -> Result<ApiFingerprint, BackendError> {
        self.validate(&key.workspace)?;
        if generation != self.generation_of(&key.file) {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "file generation changed before stat completed",
            ));
        }
        self.service
            .stat_file(&self.workspace.workspace, &key.file)
            .map_err(|error| map_file_error(&key.workspace, error))
    }

    /// Save through the existing staged-write/atomic-replace path. A successful
    /// save advances the file generation so a later stale stat/save fails.
    pub fn save(
        &self,
        key: &FileKey,
        generation: u64,
        text: &str,
        target: &SaveTarget,
    ) -> Result<ApiFingerprint, BackendError> {
        self.validate(&key.workspace)?;
        if generation != self.generation_of(&key.file) {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "file generation changed before save began",
            ));
        }
        let result = match target {
            SaveTarget::Existing { expected } => self.service.save_existing_file(
                &self.workspace.workspace,
                &key.file,
                expected,
                text,
            ),
            SaveTarget::RecreateConfirmed => self.service.recreate_missing_file_confirmed(
                &self.workspace.workspace,
                &key.file,
                text,
            ),
        };
        match result {
            Ok(fingerprint) => {
                self.bump_generation(&key.file);
                Ok(fingerprint)
            }
            Err(error) => Err(map_file_error(&key.workspace, error)),
        }
    }
}

fn map_workspace_error(workspace: &WorkspaceKey, error: WorkspaceError) -> BackendError {
    let (code, detail) = match error {
        WorkspaceError::Denied => (ErrorCode::Denied, "workspace path was denied".to_owned()),
        WorkspaceError::Missing => (ErrorCode::NotFound, "workspace path is missing".to_owned()),
        WorkspaceError::Unreadable(reason) => (ErrorCode::ReadFailed, reason),
    };
    let mut error = BackendError::new(code, detail);
    error.resource = Some(Box::new(octarium_api::identity::ResourceKey::Workspace(
        workspace.clone(),
    )));
    error
}

pub fn map_file_error(workspace: &WorkspaceKey, error: FileOperationError) -> BackendError {
    use octarium_api::error::{FileConflict, LimitExceeded, LimitUnit};
    let mut mapped = match error {
        FileOperationError::Denied => BackendError::new(ErrorCode::Denied, "workspace file denied"),
        FileOperationError::Missing => {
            BackendError::new(ErrorCode::NotFound, "workspace file is missing")
        }
        FileOperationError::NotRegularFile => {
            BackendError::new(ErrorCode::NotRegularFile, "path is not a regular file")
        }
        FileOperationError::UnsupportedEncoding => {
            BackendError::new(ErrorCode::UnsupportedEncoding, "file is not valid UTF-8")
        }
        FileOperationError::Binary => BackendError::new(ErrorCode::Binary, "file is binary"),
        FileOperationError::Oversized { size, limit } => {
            let mut error = BackendError::new(ErrorCode::Oversized, "file exceeds the size limit");
            error.limit = Some(Box::new(LimitExceeded {
                actual: size,
                limit,
                unit: LimitUnit::Bytes,
            }));
            error
        }
        FileOperationError::TooManyLines { lines, limit } => {
            let mut error =
                BackendError::new(ErrorCode::TooManyLines, "file exceeds the line limit");
            error.limit = Some(Box::new(LimitExceeded {
                actual: lines as u64,
                limit: limit as u64,
                unit: LimitUnit::LogicalLines,
            }));
            error
        }
        FileOperationError::Conflict(conflict) => {
            let mut error = BackendError::new(
                ErrorCode::Conflict,
                "file changed on disk since it was read",
            );
            error.conflict = Some(Box::new(FileConflict {
                expected: conflict.expected,
                actual: conflict.actual,
            }));
            error
        }
        FileOperationError::ChangedDuringOperation => BackendError::new(
            ErrorCode::ChangedDuringOperation,
            "file path changed during the operation",
        ),
        FileOperationError::ReadFailed(reason) => BackendError::new(ErrorCode::ReadFailed, reason),
        FileOperationError::WriteFailed(reason) => {
            BackendError::new(ErrorCode::WriteFailed, reason)
        }
    };
    mapped.resource = Some(Box::new(octarium_api::identity::ResourceKey::Workspace(
        workspace.clone(),
    )));
    mapped
}
