//! The editor's `SourceFiles` over an acquired workspace: Wire path, value and
//! failure encoding for resolve/load/save/stat. Each call takes the
//! workspace's file lane at call time, so a separate acquisition stays owned by
//! the editor's in-flight operation, independent of the connection worker's
//! session observation.
use crate::RemoteWorkspace;
use octarium_api::files::SaveTarget;
use octarium_client_ipc::files::{AccessError, LoadedText};
use octarium_domain::workspace::WorkspaceFileId;
use octarium_store::files::{
    EditableText, FileFingerprint, FileImage, FileOperationError, FileSaveRequest, FileSaveTarget,
};
use octarium_ui_files::editor::source::SourceFiles;

impl SourceFiles for RemoteWorkspace {
    fn resolve(&self, file: WorkspaceFileId) -> Result<WorkspaceFileId, String> {
        let path = self
            .files()
            .access()
            .resolve(file.as_path())
            .map_err(|error| match error {
                AccessError::Unexpected => "Unexpected resolve response".into(),
                error => read_error(error).to_string(),
            })?;
        if path.is_absolute() {
            WorkspaceFileId::from_absolute_path(path)
        } else {
            WorkspaceFileId::new(path)
        }
        .map_err(|e| e.to_string())
    }

    fn load(&self, file: &WorkspaceFileId) -> Result<EditableText, FileOperationError> {
        let LoadedText {
            path: canonical,
            text,
            fingerprint,
            line_ending,
            logical_lines,
        } = self
            .files()
            .access()
            .load(file.as_path())
            .map_err(read_error)?;
        let file_id = if canonical.is_absolute() {
            WorkspaceFileId::from_absolute_path(canonical)
        } else {
            WorkspaceFileId::new(canonical)
        }
        .map_err(|_| FileOperationError::Denied)?;
        Ok(EditableText {
            file_id,
            text,
            fingerprint,
            line_ending,
            logical_lines: usize::try_from(logical_lines).map_err(|_| unexpected())?,
        })
    }

    fn load_image(&self, file: &WorkspaceFileId) -> Result<FileImage, FileOperationError> {
        crate::async_runtime::block_on(self.files().load_image_async(file))
    }

    fn save(&self, request: FileSaveRequest) -> Result<FileFingerprint, FileOperationError> {
        let target = match request.target {
            FileSaveTarget::Existing { expected } => SaveTarget::Existing { expected },
            FileSaveTarget::RecreateConfirmed => SaveTarget::RecreateConfirmed,
        };
        self.files()
            .access()
            .save(
                request.file_id.as_path(),
                request.text.as_ref().clone(),
                request.line_ending,
                &target,
            )
            .map_err(read_error)
    }

    fn stat(&self, file: &WorkspaceFileId) -> Result<FileFingerprint, FileOperationError> {
        self.files()
            .access()
            .stat(file.as_path())
            .map_err(read_error)
    }
}

pub(super) fn unexpected() -> FileOperationError {
    FileOperationError::ReadFailed("Unexpected daemon editor response".into())
}
pub(super) fn read_error(error: AccessError) -> FileOperationError {
    error.into_file_error(FileOperationError::ReadFailed)
}
