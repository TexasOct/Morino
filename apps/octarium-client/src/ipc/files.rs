//! Typed file operations on an already acquired daemon lane. All calls block
//! and therefore belong on a background executor, never the presentation loop.
//!
//! Binds captured workspace requests to the Files feature.
use std::sync::Arc;

use octarium_api::WorkspaceKey;
use octarium_client_ipc::{file_create::FileCreateTarget, files::FileAccess};
use octarium_domain::workspace::WorkspaceFileId;
use octarium_store::files::{
    EditableText, FileFingerprint, FileImage, FileOperationError, FileSaveRequest,
};
use octarium_ui_files::editor::source::{CapturedSource, SourceFiles};

#[cfg(test)]
use super::remote::RemoteError;
use super::{backend::RemoteWorkspace, remote::RemoteClient};
#[cfg(test)]
use crate::ClientControl;
#[cfg(test)]
use octarium_client_ipc::file_create::{FileCreateOriginal, FileCreateOutcome};

#[cfg(test)]
#[path = "files/tests/create_tests.rs"]
mod create_tests;
#[cfg(test)]
#[cfg(unix)]
#[path = "files/tests/tree_tests.rs"]
mod tree_tests;

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct RemoteFiles {
    client: Arc<RemoteClient>,
    workspace: WorkspaceKey,
    create_target: FileCreateTarget,
    directory_patches: bool,
}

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

#[cfg(test)]
impl ClientControl {
    pub(crate) fn inspect_file_create(&self, original: &FileCreateOriginal) -> FileCreateOutcome {
        match self.control_client() {
            Ok(lane) => original.inspect_on(&lane.requests),
            Err(RemoteError::Operation(error)) if error.code == octarium_api::ErrorCode::Busy => {
                FileCreateOutcome::Busy(error.detail)
            }
            Err(error) => FileCreateOutcome::Unknown(error.to_string()),
        }
    }
}

impl RemoteFiles {
    fn editor_source(&self) -> CapturedSource {
        CapturedSource::new(self.client.requests.clone(), self.workspace.clone())
    }

    pub(crate) async fn load_image_async(
        &self,
        file: &WorkspaceFileId,
    ) -> Result<FileImage, FileOperationError> {
        self.editor_source().load_image_async(file).await
    }

    pub(crate) fn directory_lane(self) -> octarium_ui_files::directory_stream::DirectoryLane {
        octarium_ui_files::directory_stream::DirectoryLane::new(
            self.client.requests.clone(),
            self.workspace,
            self.directory_patches,
        )
    }

    pub(crate) fn create_target(&self) -> FileCreateTarget {
        self.create_target.clone()
    }

    pub(crate) fn new(
        client: Arc<RemoteClient>,
        workspace: WorkspaceKey,
        bootstrap: &octarium_wire::catalog::WireBootstrap,
    ) -> Self {
        Self {
            create_target: FileCreateTarget::new(
                client.requests.clone(),
                workspace.clone(),
                bootstrap,
            ),
            client,
            workspace,
            directory_patches: [
                octarium_wire::files::FEATURE_FILES_TREE_STREAM,
                octarium_wire::files::FEATURE_FILES_TREE_DELTA,
            ]
            .iter()
            .all(|required| {
                bootstrap
                    .capabilities
                    .features
                    .iter()
                    .any(|f| f == *required)
            }),
        }
    }
    pub(crate) fn supports_directory_create(&self) -> bool {
        self.create_target.supports_directory_create()
    }

    pub fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }
    /// Resolve a persisted file identity using this exact acquired workspace.
    pub fn resolve_file(
        &self,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> Result<octarium_domain::workspace::WorkspaceFileId, String> {
        use octarium_domain::workspace::WorkspaceFileId;

        let path = self
            .access()
            .resolve(file.as_path())
            .map_err(|error| match error {
                octarium_client_ipc::files::AccessError::File(error) => {
                    format!("daemon file identity: {error:?}")
                }
                octarium_client_ipc::files::AccessError::Unexpected => {
                    "unexpected daemon file identity response".into()
                }
                octarium_client_ipc::files::AccessError::Call(error) => {
                    super::remote::RemoteError::from(error).to_string()
                }
            })?;
        if path.is_absolute() {
            WorkspaceFileId::from_absolute_path(path)
        } else {
            WorkspaceFileId::new(path)
        }
        .map_err(|error| error.to_string())
    }

    pub(crate) fn access(&self) -> FileAccess<'_> {
        FileAccess::new(&self.client.requests, &self.workspace)
    }
}
