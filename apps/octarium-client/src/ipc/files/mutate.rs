//! Async workspace-relative entry rename and delete over `files.access`.
use super::{RemoteFiles, source::access_error};
use octarium_domain::workspace::WorkspaceFileId;
use octarium_store::files::FileOperationError;

impl RemoteFiles {
    pub(crate) async fn rename_entry_async(
        &self,
        file: &WorkspaceFileId,
        new_name: &str,
    ) -> Result<WorkspaceFileId, FileOperationError> {
        let path = self
            .access()
            .rename(file.as_path(), new_name)
            .await
            .map_err(|error| access_error(error, FileOperationError::WriteFailed))?;
        if path.is_absolute() {
            return Err(FileOperationError::Denied);
        }
        WorkspaceFileId::new(path).map_err(|_| FileOperationError::Denied)
    }

    pub(crate) async fn delete_entry_async(
        &self,
        file: &WorkspaceFileId,
    ) -> Result<(), FileOperationError> {
        self.access()
            .delete(file.as_path())
            .await
            .map_err(|error| access_error(error, FileOperationError::WriteFailed))
    }
}
