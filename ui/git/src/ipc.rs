//! Git operations on a captured workspace request handle.
mod exchange;
pub mod overview;
use std::sync::Arc;

pub use exchange::GitCancellation;
use exchange::GitError;
use octarium_api::{
    BackendError, WorkspaceKey,
    git::{GitOperation, GitOperationResult},
};
use octarium_ui_core::ipc::request::{RequestError, Requests};

use crate::port::{GitService, PreparedGit};

#[derive(Clone)]
pub struct RemoteGit {
    requests: Arc<Requests>,
    workspace: WorkspaceKey,
    map_request_error: fn(RequestError) -> BackendError,
}

impl RemoteGit {
    pub fn new(
        requests: Arc<Requests>,
        workspace: WorkspaceKey,
        map_request_error: fn(RequestError) -> BackendError,
    ) -> Self {
        Self {
            requests,
            workspace,
            map_request_error,
        }
    }

    pub fn service(self) -> GitService {
        GitService::new(move |operation| {
            let git = self.clone();
            let cancel = GitCancellation::default();
            let cancel_handle = cancel.clone();
            PreparedGit::new(Arc::new(move || cancel_handle.cancel()), move || {
                git.execute(operation, &cancel)
            })
        })
    }

    pub fn execute(
        &self,
        operation: GitOperation,
        cancel: &GitCancellation,
    ) -> Result<GitOperationResult, BackendError> {
        exchange::execute(self.requests.clone(), &self.workspace, operation, cancel).map_err(
            |error| match error {
                GitError::Request(error) => (self.map_request_error)(error),
                GitError::Operation(error) => error,
            },
        )
    }
}
