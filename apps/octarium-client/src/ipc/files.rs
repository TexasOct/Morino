//! Typed file operations on an already acquired daemon lane. All calls block
//! and therefore belong on a background executor, never the presentation loop.
//!
//! The Files feature's seams are adapted here, so Wire encoding never leaves
//! IPC: `tree` (directory listing and watch as a `WorkspaceService`) and
//! `source` (editor source I/O as `SourceFiles`).
use std::sync::Arc;

use octarium_api::WorkspaceKey;
use octarium_client_ipc::{file_create::FileCreateTarget, files::FileAccess};

use super::remote::RemoteClient;

mod create_port;
pub use create_port::{
    CapturedFileDirectory, FileCreateOriginal, FileCreateOutcome, PreparedFileCreate,
};

mod source;
#[cfg(all(test, unix))]
mod tree;

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct RemoteFiles {
    client: Arc<RemoteClient>,
    workspace: WorkspaceKey,
    create_target: FileCreateTarget,
    directory_patches: bool,
}
impl RemoteFiles {
    fn editor_source(&self) -> octarium_ui_files::editor::source::CapturedSource {
        octarium_ui_files::editor::source::CapturedSource::new(
            self.client.requests.clone(),
            self.workspace.clone(),
        )
    }

    pub(crate) async fn load_image_async(
        &self,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> Result<octarium_store::files::FileImage, octarium_store::files::FileOperationError> {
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
