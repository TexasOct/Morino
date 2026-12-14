//! The editor's source-file I/O seam: semantic requests and typed results,
//! with a typed adapter for a captured daemon lane.
//!
//! Every call may block and runs on the editor's I/O thread, never the actor
//! or UI thread. Draft recovery is not here: the editor consults the existing
//! `FilesClientPersistence` before it asks for source text.
use octarium_domain::{
    files::{EditableText, FileFingerprint, FileImage, FileOperationError, FileSaveRequest},
    workspace::WorkspaceFileId,
};

pub trait SourceFiles: Send + Sync {
    /// The canonical identity this workspace names `file` by. Canonical alias
    /// de-duplication happens before any buffer is created or bound.
    fn resolve(&self, file: WorkspaceFileId) -> Result<WorkspaceFileId, String>;
    /// The current source text and its fingerprint; the returned `file_id` is
    /// the canonical path the workspace read.
    fn load(&self, file: &WorkspaceFileId) -> Result<EditableText, FileOperationError>;
    /// The encoded raster payload and fingerprint for a read-only image file.
    fn load_image(&self, _file: &WorkspaceFileId) -> Result<FileImage, FileOperationError> {
        Err(FileOperationError::Binary)
    }
    /// Write against the request's save target (expected fingerprint or a
    /// confirmed recreate) and return the new fingerprint.
    fn save(&self, request: FileSaveRequest) -> Result<FileFingerprint, FileOperationError>;
    /// The on-disk fingerprint, for conflict and deletion checks.
    fn stat(&self, file: &WorkspaceFileId) -> Result<FileFingerprint, FileOperationError>;
}

use std::sync::Arc;

use octarium_api::{WorkspaceKey, files::SaveTarget};
use octarium_domain::files::FileSaveTarget;
use octarium_ui_core::ipc::request::Requests;

use crate::file_access::{AccessError, FileAccess, LoadedText};

mod image;

/// An editor source using exactly the Requests handle supplied by its workspace.
#[derive(Clone)]
pub struct CapturedSource {
    requests: Arc<Requests>,
    workspace: WorkspaceKey,
    lease: Option<Arc<dyn Send + Sync>>,
}

/// Register persisted identity lookup on the daemon selected by the host.
pub fn register_file_identity(
    backend: octarium_api::BackendId,
    capture: impl Fn(&WorkspaceKey) -> Result<CapturedSource, String> + Send + Sync + 'static,
) -> impl Fn(
    &octarium_domain::workspace::WorkspaceId,
    &WorkspaceFileId,
) -> Result<WorkspaceFileId, String>
+ Send
+ Sync
+ 'static {
    move |workspace, file| {
        let key = WorkspaceKey {
            backend: backend.clone(),
            workspace: workspace.clone(),
        };
        let source = capture(&key)?;
        if source.workspace != key {
            return Err("The file workspace observation is unavailable".into());
        }
        source.resolve_identity(file)
    }
}

impl CapturedSource {
    pub fn new(requests: Arc<Requests>, workspace: WorkspaceKey) -> Self {
        Self {
            requests,
            workspace,
            lease: None,
        }
    }

    /// Keep the acquired workspace alive while the editor can still use it.
    pub fn retain_workspace(mut self, lease: Arc<dyn Send + Sync>) -> Self {
        self.lease = Some(lease);
        self
    }

    pub fn resolve_identity(&self, file: &WorkspaceFileId) -> Result<WorkspaceFileId, String> {
        let path = self
            .access()
            .resolve(file.as_path())
            .map_err(|error| match error {
                AccessError::File(error) => format!("daemon file identity: {error:?}"),
                AccessError::Unexpected => "unexpected daemon file identity response".into(),
                AccessError::Call(error) => error.to_string(),
            })?;
        if path.is_absolute() {
            WorkspaceFileId::from_absolute_path(path)
        } else {
            WorkspaceFileId::new(path)
        }
        .map_err(|error| error.to_string())
    }

    fn access(&self) -> FileAccess<'_> {
        FileAccess::new(&self.requests, &self.workspace)
    }
}

impl SourceFiles for CapturedSource {
    fn resolve(&self, file: WorkspaceFileId) -> Result<WorkspaceFileId, String> {
        let path = self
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
        } = self.access().load(file.as_path()).map_err(read_error)?;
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
        octarium_ui_core::ipc::async_runtime::block_on(self.load_image_async(file))
    }

    fn save(&self, request: FileSaveRequest) -> Result<FileFingerprint, FileOperationError> {
        let target = match request.target {
            FileSaveTarget::Existing { expected } => SaveTarget::Existing { expected },
            FileSaveTarget::RecreateConfirmed => SaveTarget::RecreateConfirmed,
        };
        self.access()
            .save(
                request.file_id.as_path(),
                request.text.as_ref().clone(),
                request.line_ending,
                &target,
            )
            .map_err(read_error)
    }

    fn stat(&self, file: &WorkspaceFileId) -> Result<FileFingerprint, FileOperationError> {
        self.access().stat(file.as_path()).map_err(read_error)
    }
}

fn unexpected() -> FileOperationError {
    FileOperationError::ReadFailed("Unexpected daemon editor response".into())
}

fn read_error(error: AccessError) -> FileOperationError {
    error.into_file_error(FileOperationError::ReadFailed)
}
