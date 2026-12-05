//! Bind editor operations to the currently acquired workspace source lane.
use crate::RemoteWorkspace;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_store::files::{
    EditableText, FileFingerprint, FileImage, FileOperationError, FileSaveRequest,
};
use octarium_ui_files::editor::source::SourceFiles;

impl SourceFiles for RemoteWorkspace {
    fn resolve(&self, file: WorkspaceFileId) -> Result<WorkspaceFileId, String> {
        self.files().editor_source().resolve(file)
    }

    fn load(&self, file: &WorkspaceFileId) -> Result<EditableText, FileOperationError> {
        self.files().editor_source().load(file)
    }

    fn load_image(&self, file: &WorkspaceFileId) -> Result<FileImage, FileOperationError> {
        self.files().editor_source().load_image(file)
    }

    fn save(&self, request: FileSaveRequest) -> Result<FileFingerprint, FileOperationError> {
        self.files().editor_source().save(request)
    }

    fn stat(&self, file: &WorkspaceFileId) -> Result<FileFingerprint, FileOperationError> {
        self.files().editor_source().stat(file)
    }
}
