//! Bind the typed create calls to the actual multiplexed control lane.
use octarium_api::ServiceId;

use super::RemoteFiles;
#[cfg(test)]
use crate::ClientControl;
use crate::ipc::remote::RemoteError;

pub use octarium_client_ipc::file_create::{
    CapturedFileDirectory, FileCreateOriginal, FileCreateOutcome, PreparedFileCreate,
};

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
            .map_err(RemoteError::from)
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

#[cfg(test)]
mod tests;
