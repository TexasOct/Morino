//! Editor and image requests bound to an acquired workspace on one control lane.
use std::path::{Path, PathBuf};

use morino_api::{WorkspaceKey, files::SaveTarget};
use morino_domain::files::{FileFingerprint, FileOperationError, LineEnding};
use morino_ui_core::ipc::request::{RequestError, Requests};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    files::{
        OPERATION_FILE_ACCESS, WireFileAccess, WireFileFailure, WireFileOperation, WireFileReply,
        WireFileValue,
    },
    ids::WirePath,
};
use serde_json::Value;

impl AccessError {
    pub fn into_file_error(
        self,
        call_failed: impl FnOnce(String) -> FileOperationError,
    ) -> FileOperationError {
        match self {
            Self::Call(error) => call_failed(error.to_string()),
            Self::File(error) => failure(error),
            Self::Unexpected => {
                FileOperationError::ReadFailed("Unexpected daemon editor response".into())
            }
        }
    }
}

fn failure(error: WireFileFailure) -> FileOperationError {
    match error {
        WireFileFailure::Denied => FileOperationError::Denied,
        WireFileFailure::Missing => FileOperationError::Missing,
        WireFileFailure::NotRegularFile => FileOperationError::NotRegularFile,
        WireFileFailure::UnsupportedEncoding => FileOperationError::UnsupportedEncoding,
        WireFileFailure::Binary => FileOperationError::Binary,
        WireFileFailure::Oversized { size, limit } => FileOperationError::Oversized { size, limit },
        WireFileFailure::TooManyLines { lines, limit } => FileOperationError::TooManyLines {
            lines: lines.min(usize::MAX as u64) as usize,
            limit: limit.min(usize::MAX as u64) as usize,
        },
        WireFileFailure::Conflict { expected, actual } => {
            FileOperationError::conflict(expected.as_ref().into(), actual.as_ref().into())
        }
        WireFileFailure::ChangedDuringOperation => FileOperationError::ChangedDuringOperation,
        WireFileFailure::ReadFailed { detail } => FileOperationError::ReadFailed(detail),
        WireFileFailure::WriteFailed { detail } => FileOperationError::WriteFailed(detail),
    }
}

pub struct FileAccess<'a> {
    requests: &'a Requests,
    workspace: &'a WorkspaceKey,
}

pub struct LoadedText {
    pub path: PathBuf,
    pub text: String,
    pub fingerprint: FileFingerprint,
    pub line_ending: LineEnding,
    pub logical_lines: u64,
}

pub struct OpenedImage {
    pub image: u64,
    pub path: PathBuf,
    pub fingerprint: FileFingerprint,
    pub size: u64,
}

pub struct ImageChunk {
    pub image: u64,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum AccessError {
    Call(RequestError),
    File(WireFileFailure),
    Unexpected,
}

impl From<RequestError> for AccessError {
    fn from(error: RequestError) -> Self {
        Self::Call(error)
    }
}

impl<'a> FileAccess<'a> {
    pub fn new(requests: &'a Requests, workspace: &'a WorkspaceKey) -> Self {
        Self {
            requests,
            workspace,
        }
    }

    pub fn resolve(&self, path: &Path) -> Result<PathBuf, AccessError> {
        match self.call(WireFileOperation::Resolve {
            path: wire_path(path)?,
        })? {
            WireFileValue::Resolved { path } => Ok(path.to_path_buf()),
            _ => Err(AccessError::Unexpected),
        }
    }

    pub fn load(&self, path: &Path) -> Result<LoadedText, AccessError> {
        match self.call(WireFileOperation::Load {
            path: wire_path(path)?,
        })? {
            WireFileValue::Loaded {
                path,
                text,
                fingerprint,
                line_ending,
                logical_lines,
            } => Ok(LoadedText {
                path: path.to_path_buf(),
                text,
                fingerprint: (&fingerprint).into(),
                line_ending: line_ending.into(),
                logical_lines,
            }),
            _ => Err(AccessError::Unexpected),
        }
    }

    pub fn save(
        &self,
        path: &Path,
        text: String,
        line_ending: LineEnding,
        target: &SaveTarget,
    ) -> Result<FileFingerprint, AccessError> {
        fingerprint(self.call(WireFileOperation::Save {
            path: wire_path(path)?,
            text,
            line_ending: line_ending.into(),
            target: target.into(),
        })?)
    }

    pub fn stat(&self, path: &Path) -> Result<FileFingerprint, AccessError> {
        fingerprint(self.call(WireFileOperation::Stat {
            path: wire_path(path)?,
        })?)
    }

    pub async fn rename(&self, path: &Path, new_name: &str) -> Result<PathBuf, AccessError> {
        match self
            .call_async(WireFileOperation::Rename {
                path: wire_path(path)?,
                new_name: new_name.to_owned(),
            })
            .await?
        {
            WireFileValue::Renamed { path } => Ok(path.to_path_buf()),
            _ => Err(AccessError::Unexpected),
        }
    }

    pub async fn delete(&self, path: &Path) -> Result<(), AccessError> {
        match self
            .call_async(WireFileOperation::Delete {
                path: wire_path(path)?,
            })
            .await?
        {
            WireFileValue::Deleted => Ok(()),
            _ => Err(AccessError::Unexpected),
        }
    }

    pub async fn open_image(&self, path: &Path) -> Result<OpenedImage, AccessError> {
        match self
            .call_async(WireFileOperation::ImageOpen {
                path: wire_path(path)?,
            })
            .await?
        {
            WireFileValue::Image {
                image,
                path,
                fingerprint,
                size,
            } => Ok(OpenedImage {
                image,
                path: path.to_path_buf(),
                fingerprint: (&fingerprint).into(),
                size,
            }),
            _ => Err(AccessError::Unexpected),
        }
    }

    pub async fn read_image(&self, image: u64, offset: u64) -> Result<ImageChunk, AccessError> {
        match self
            .call_async(WireFileOperation::ImageRead { image, offset })
            .await?
        {
            WireFileValue::ImageChunk {
                image,
                offset,
                bytes,
            } => Ok(ImageChunk {
                image,
                offset,
                bytes,
            }),
            _ => Err(AccessError::Unexpected),
        }
    }

    pub async fn close_image(&self, image: u64) -> Result<(), AccessError> {
        match self
            .call_async(WireFileOperation::ImageClose { image })
            .await?
        {
            WireFileValue::Closed => Ok(()),
            _ => Err(AccessError::Unexpected),
        }
    }

    fn arguments(&self, operation: WireFileOperation) -> Result<Value, RequestError> {
        let is_mutation = matches!(
            operation,
            WireFileOperation::Save { .. }
                | WireFileOperation::Rename { .. }
                | WireFileOperation::Delete { .. }
        );
        let client_intent_id = (is_mutation && self.requests.supports_client_intent_id())
            .then(morino_ui_core::ipc::request::generate_client_intent_id);
        Ok(serde_json::to_value(WireFileAccess {
            schema: WIRE_SCHEMA_VERSION,
            workspace: self.workspace.into(),
            operation,
            client_intent_id,
        })?)
    }

    fn call(&self, operation: WireFileOperation) -> Result<WireFileValue, AccessError> {
        self.validate(
            self.requests
                .call(OPERATION_FILE_ACCESS, self.arguments(operation)?)?,
        )
    }

    async fn call_async(&self, operation: WireFileOperation) -> Result<WireFileValue, AccessError> {
        let reply = self
            .requests
            .call_async(OPERATION_FILE_ACCESS, self.arguments(operation)?)
            .await?;
        self.validate(reply)
    }

    fn validate(&self, reply: WireFileReply) -> Result<WireFileValue, AccessError> {
        if !morino_wire::schema_is_supported(reply.schema)
            || &reply
                .workspace
                .to_api()
                .map_err(|error| RequestError::Closed(error.detail))?
                != self.workspace
        {
            return Err(RequestError::Closed(
                "file response names another workspace or schema".into(),
            )
            .into());
        }
        reply.outcome.map_err(AccessError::File)
    }
}

fn wire_path(path: &Path) -> Result<WirePath, AccessError> {
    WirePath::from_path(path).map_err(|_| AccessError::File(WireFileFailure::Denied))
}

fn fingerprint(value: WireFileValue) -> Result<FileFingerprint, AccessError> {
    match value {
        WireFileValue::Fingerprint { fingerprint } => Ok((&fingerprint).into()),
        _ => Err(AccessError::Unexpected),
    }
}
