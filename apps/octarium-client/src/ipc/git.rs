//! Bind Git jobs to the acquired daemon connection and adapt the UI service ports.
use std::sync::Arc;

use octarium_api::{BackendError, WorkspaceKey};
use octarium_client_ipc::{
    git::{self, GitError, GitLane},
    request::Requests,
};

use super::{RemoteClient, backend::remote_failed};

pub use git::{GitCancellation, RemoteGitOperation, RemoteGitResult};

mod service;

impl GitLane for RemoteClient {
    fn requests(&self) -> &Requests {
        &self.requests
    }
}

#[derive(Clone)]
pub struct RemoteGit {
    client: Arc<RemoteClient>,
    workspace: WorkspaceKey,
}

impl RemoteGit {
    pub(crate) fn new(client: Arc<RemoteClient>, workspace: WorkspaceKey) -> Self {
        Self { client, workspace }
    }

    pub fn execute(
        &self,
        operation: RemoteGitOperation,
        cancel: &GitCancellation,
    ) -> Result<RemoteGitResult, BackendError> {
        git::execute(self.client.clone(), &self.workspace, operation, cancel).map_err(|error| {
            match error {
                GitError::Request(error) => remote_failed(error.into()),
                GitError::Operation(error) => error,
            }
        })
    }
}
