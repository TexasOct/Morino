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
    files::{
        DirectoryEntry, EditableText as ApiEditableText, Preview, SaveTarget, WorkspaceFileMatch,
    },
    identity::{FileKey, WorkspaceKey},
};
use octarium_domain::files::{FileFingerprint as ApiFingerprint, FileOperationError};
use octarium_domain::workspace::WorkspaceFileId;
use octarium_sync::PoisonExt;

use super::service::{PreviewState, WorkspaceError, WorkspaceService};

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

    pub fn validate_scope(&self, key: &WorkspaceKey) -> Result<(), BackendError> {
        self.validate(key)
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

    pub fn search_files(
        &self,
        key: &WorkspaceKey,
        query: &str,
        limit: usize,
    ) -> Result<Vec<WorkspaceFileMatch>, BackendError> {
        self.validate(key)?;
        self.service
            .search_files(query, limit)
            .map_err(|error| map_workspace_error(&self.workspace, error))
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

pub fn map_workspace_error(workspace: &WorkspaceKey, error: WorkspaceError) -> BackendError {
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

#[cfg(test)]
mod tests {
    //! Isolated tests for the contained file API adapter.

    use std::fs;

    use octarium_api::{
        BackendId,
        error::ErrorCode,
        files::SaveTarget,
        identity::{FileKey, WorkspaceKey},
    };
    use octarium_domain::{
        files::{LineEnding, MAX_PREVIEW_BYTES},
        workspace::{ProjectId, WorkspaceFileId, WorkspaceId},
    };
    use tempfile::tempdir;

    use super::FileServiceAdapter;
    use crate::files::service::WorkspaceService;

    fn adapter(root: &std::path::Path) -> (FileServiceAdapter, WorkspaceKey) {
        let workspace_id = WorkspaceId::parse("ws-one").unwrap();
        let service = WorkspaceService::for_workspace(root, workspace_id.clone()).unwrap();
        let key = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: workspace_id,
        };
        (FileServiceAdapter::new(service, key.clone()), key)
    }

    #[test]
    fn resolve_then_load_round_trips_with_a_current_generation() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        let (adapter, workspace) = adapter(dir.path());

        let path = WorkspaceFileId::new("src/main.rs").unwrap();
        let key = adapter.resolve(&workspace, &path).unwrap();
        assert_eq!(key.workspace, workspace);
        assert_eq!(key.file, path);

        // A load at generation 0 (unopened) observes the on-disk baseline.
        let loaded = adapter.load(&key, 0).unwrap();
        assert_eq!(loaded.text, "fn main() {}\n");
        assert_eq!(loaded.line_ending, LineEnding::Lf);
        assert_eq!(loaded.logical_lines, 2);
    }

    #[test]
    fn listing_projects_entries_into_scoped_api_keys() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("zdir")).unwrap();
        fs::write(dir.path().join("a.txt"), "a").unwrap();
        let (adapter, workspace) = adapter(dir.path());
        let entries = adapter.list_directory(&workspace, None).unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["zdir", "a.txt"]);
        assert!(entries[0].is_directory);
        assert!(!entries[1].is_directory);
        for entry in &entries {
            assert_eq!(entry.file.workspace, workspace);
        }
    }

    #[test]
    fn preview_classifies_text_binary_oversized_and_rejects_missing() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("text.txt"), "hello").unwrap();
        fs::write(dir.path().join("binary.bin"), [0xff, 0xfe]).unwrap();
        let large = fs::File::create(dir.path().join("large.txt")).unwrap();
        large.set_len(MAX_PREVIEW_BYTES + 1).unwrap();
        let (adapter, workspace) = adapter(dir.path());

        let key = |name: &str| FileKey {
            workspace: workspace.clone(),
            file: WorkspaceFileId::new(name).unwrap(),
        };
        assert!(matches!(
            adapter.preview(&key("text.txt")).unwrap(),
            octarium_api::files::Preview::Text { .. }
        ));
        assert!(matches!(
            adapter.preview(&key("binary.bin")).unwrap(),
            octarium_api::files::Preview::Binary { .. }
        ));
        assert!(matches!(
            adapter.preview(&key("large.txt")).unwrap(),
            octarium_api::files::Preview::Oversized { .. }
        ));
        let missing = adapter.preview(&key("missing.txt")).unwrap_err();
        assert_eq!(missing.code, ErrorCode::ReadFailed);
        assert!(missing.resource.is_some());
    }

    #[test]
    fn save_advances_generation_so_a_stale_generation_is_rejected() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("doc.txt"), "original\r\n").unwrap();
        let (adapter, workspace) = adapter(dir.path());
        let file = WorkspaceFileId::new("doc.txt").unwrap();
        let key = adapter.resolve(&workspace, &file).unwrap();
        let loaded = adapter.load(&key, 0).unwrap();
        assert_eq!(loaded.line_ending, LineEnding::CrLf);

        // The editor encodes logical text to the stored convention before save, so
        // the adapter writes exactly the supplied bytes and advances generation.
        let saved = adapter
            .save(
                &key,
                0,
                "updated\r\n",
                &SaveTarget::Existing {
                    expected: loaded.fingerprint.clone(),
                },
            )
            .unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("doc.txt")).unwrap(),
            "updated\r\n"
        );
        assert_ne!(saved.content_digest, loaded.fingerprint.content_digest);

        // Reusing the pre-save generation is refused before any effect.
        let stale = adapter.save(&key, 0, "again", &SaveTarget::RecreateConfirmed);
        assert_eq!(stale.unwrap_err().code, ErrorCode::StaleRevision);
        assert_eq!(
            adapter.load(&key, 0).unwrap_err().code,
            ErrorCode::StaleRevision
        );
        // The current generation still loads.
        assert_eq!(adapter.load(&key, 1).unwrap().text, "updated\r\n");
    }

    #[test]
    fn conflict_after_replace_is_reported_as_a_typed_conflict() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("doc.txt"), "first").unwrap();
        let (adapter, workspace) = adapter(dir.path());
        let file = WorkspaceFileId::new("doc.txt").unwrap();
        let key = adapter.resolve(&workspace, &file).unwrap();
        let loaded = adapter.load(&key, 0).unwrap();
        fs::write(dir.path().join("doc.txt"), "externally changed").unwrap();

        let error = adapter
            .save(
                &key,
                0,
                "local",
                &SaveTarget::Existing {
                    expected: loaded.fingerprint,
                },
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(error.conflict.is_some());
        assert_eq!(
            fs::read_to_string(dir.path().join("doc.txt")).unwrap(),
            "externally changed"
        );
        // A failed save did not advance the generation.
        assert!(adapter.load(&key, 0).is_ok());
    }

    #[test]
    fn recreate_confirmed_creates_a_missing_file_under_the_same_generation() {
        let dir = tempdir().unwrap();
        let (adapter, workspace) = adapter(dir.path());
        let file = WorkspaceFileId::new("new.txt").unwrap();
        let key = adapter.resolve(&workspace, &file).unwrap();
        // Missing file resolves to a contained identity, load fails as not found.
        assert_eq!(adapter.load(&key, 0).unwrap_err().code, ErrorCode::NotFound);
        let fingerprint = adapter
            .save(&key, 0, "created", &SaveTarget::RecreateConfirmed)
            .unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("new.txt")).unwrap(),
            "created"
        );
        assert_eq!(fingerprint.size, 7);
        assert!(adapter.load(&key, 1).is_ok());
    }

    #[test]
    fn a_foreign_workspace_scope_is_denied_without_touching_the_disk() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("doc.txt"), "body").unwrap();
        let (adapter, _workspace) = adapter(dir.path());
        let foreign = WorkspaceKey {
            backend: BackendId::parse("other").unwrap(),
            workspace: WorkspaceId::parse("ws-two").unwrap(),
        };
        let file = WorkspaceFileId::new("doc.txt").unwrap();
        assert_eq!(
            adapter.resolve(&foreign, &file).unwrap_err().code,
            ErrorCode::WrongBackend
        );
        let key = FileKey {
            workspace: foreign,
            file,
        };
        assert_eq!(
            adapter.load(&key, 0).unwrap_err().code,
            ErrorCode::WrongBackend
        );
    }

    #[test]
    fn symlink_alias_converges_on_one_canonical_file_identity() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let dir = tempdir().unwrap();
            fs::create_dir_all(dir.path().join("actual")).unwrap();
            fs::write(dir.path().join("actual/file.txt"), "text").unwrap();
            symlink(dir.path().join("actual"), dir.path().join("alias")).unwrap();
            let (adapter, workspace) = adapter(dir.path());
            let alias = adapter
                .resolve(&workspace, &WorkspaceFileId::new("alias/file.txt").unwrap())
                .unwrap();
            let actual = adapter
                .resolve(
                    &workspace,
                    &WorkspaceFileId::new("actual/file.txt").unwrap(),
                )
                .unwrap();
            assert_eq!(alias.file, actual.file);
            let _ = ProjectId::from_persisted_path(dir.path());
        }
    }
}
