//! Bind the typed create calls to the actual multiplexed control lane.
use octarium_api::{ErrorCode, ServiceId};
use octarium_client_ipc::file_create::{self, FileCreateError, FileCreateLane};
use octarium_protocol::{RequestId, ServerIdentity};

use super::{RemoteClient, RemoteFiles};
use crate::{ClientControl, ipc::remote::RemoteError};

pub use file_create::{FileCreateOriginal, FileCreateOutcome};
pub type CapturedFileDirectory = file_create::CapturedFileDirectory<RemoteClient>;
pub type PreparedFileCreate = file_create::PreparedFileCreate<RemoteClient>;

impl From<FileCreateError> for RemoteError {
    fn from(error: FileCreateError) -> Self {
        match error {
            FileCreateError::Operation(error) => Self::Operation(error),
            FileCreateError::Decode(error) => Self::Decode(error),
            FileCreateError::Unsupported(detail) => Self::Unsupported(detail),
            FileCreateError::Closed(detail) => Self::Closed(detail),
        }
    }
}

impl FileCreateLane for RemoteClient {
    type Error = RemoteError;

    fn server(&self) -> &ServerIdentity {
        self.server()
    }

    fn reserve_request(&self) -> Result<RequestId, RemoteError> {
        self.reserve_request()
    }

    fn exchange(
        &self,
        sequence: Option<u64>,
        operation: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, RemoteError> {
        match sequence {
            Some(sequence) => self.call_at(sequence, operation, arguments),
            None => self.call(operation, arguments),
        }
    }

    fn busy_detail(error: &RemoteError) -> Option<&str> {
        match error {
            RemoteError::Operation(error) if error.code == ErrorCode::Busy => Some(&error.detail),
            _ => None,
        }
    }
}

impl RemoteFiles {
    #[cfg(test)]
    fn supports_file_create(&self) -> bool {
        self.create_target.supports_file_create()
    }

    pub fn capture_file_directory(
        &self,
        expected: &ServiceId,
        parent_relative: String,
    ) -> Result<CapturedFileDirectory, RemoteError> {
        self.create_target
            .capture_file_directory(expected, parent_relative)
    }
}

impl ClientControl {
    #[cfg(test)]
    pub(crate) fn inspect_file_create(&self, original: &FileCreateOriginal) -> FileCreateOutcome {
        match self.control_client() {
            Ok(lane) => original.inspect_on(lane.as_ref()),
            Err(error) => match RemoteClient::busy_detail(&error) {
                Some(detail) => FileCreateOutcome::Busy(detail.to_owned()),
                None => FileCreateOutcome::Unknown(error.to_string()),
            },
        }
    }
}

#[cfg(test)]
mod tests;
