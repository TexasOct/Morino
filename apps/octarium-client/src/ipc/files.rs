//! Typed file operations on an already acquired daemon lane. All calls block
//! and therefore belong on a background executor, never the presentation loop.
//!
//! The Files feature's seams are adapted here, so Wire encoding never leaves
//! IPC: `tree` (directory listing and watch as a `WorkspaceService`) and
//! `source` (editor source I/O as `SourceFiles`).
use std::sync::Arc;

use octarium_api::WorkspaceKey;
use octarium_client_ipc::file_create::FileCreateTarget;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    files::{
        OPERATION_FILE_ACCESS, WireFileAccess, WireFileFailure, WireFileOperation, WireFileReply,
        WireFileValue,
    },
    ids::WireWorkspaceKey,
};

use super::remote::{RemoteClient, RemoteError};

mod create_port;
pub use create_port::{
    CapturedFileDirectory, FileCreateOriginal, FileCreateOutcome, PreparedFileCreate,
};

mod image;
mod mutate;
mod source;
mod tree;

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct RemoteFiles {
    client: Arc<RemoteClient>,
    workspace: WorkspaceKey,
    create_target: FileCreateTarget<RemoteClient>,
    directory_patches: bool,
}
impl RemoteFiles {
    pub(crate) fn new(
        client: Arc<RemoteClient>,
        workspace: WorkspaceKey,
        bootstrap: &octarium_wire::catalog::WireBootstrap,
    ) -> Self {
        Self {
            create_target: FileCreateTarget::new(client.clone(), workspace.clone(), bootstrap),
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

        let value = self
            .execute(WireFileOperation::Resolve {
                path: octarium_wire::ids::WirePath::from_path(file.as_path())
                    .map_err(|error| error.to_string())?,
            })
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("daemon file identity: {error:?}"))?;
        let WireFileValue::Resolved { path } = value else {
            return Err("unexpected daemon file identity response".into());
        };
        let path = path.to_path_buf();
        if path.is_absolute() {
            WorkspaceFileId::from_absolute_path(path)
        } else {
            WorkspaceFileId::new(path)
        }
        .map_err(|error| error.to_string())
    }

    pub fn execute(
        &self,
        operation: WireFileOperation,
    ) -> Result<Result<WireFileValue, WireFileFailure>, RemoteError> {
        let request = self.access_request(operation);
        let reply: WireFileReply = self
            .client
            .call(OPERATION_FILE_ACCESS, serde_json::to_value(&request)?)?;
        self.validate_reply(reply)
    }

    pub(crate) async fn execute_async(
        &self,
        operation: WireFileOperation,
    ) -> Result<Result<WireFileValue, WireFileFailure>, RemoteError> {
        let request = self.access_request(operation);
        let reply: WireFileReply = self
            .client
            .call_async(OPERATION_FILE_ACCESS, serde_json::to_value(&request)?)
            .await?;
        self.validate_reply(reply)
    }

    fn access_request(&self, operation: WireFileOperation) -> WireFileAccess {
        WireFileAccess {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(&self.workspace),
            operation,
        }
    }

    fn validate_reply(
        &self,
        reply: WireFileReply,
    ) -> Result<Result<WireFileValue, WireFileFailure>, RemoteError> {
        if !octarium_wire::schema_is_supported(reply.schema)
            || reply
                .workspace
                .to_api()
                .map_err(|e| RemoteError::Closed(e.detail))?
                != self.workspace
        {
            return Err(RemoteError::Closed(
                "file response names another workspace or schema".into(),
            ));
        }
        Ok(reply.outcome)
    }
}
