//! Bind Git jobs to the acquired daemon connection and adapt the UI service ports.
use std::sync::Arc;

use octarium_api::{BackendError, WorkspaceKey};
use octarium_client_ipc::{
    git::{self, GitError},
    request::Requests,
};
use octarium_ui_git::port::{GitService, PreparedGit};

use super::{RemoteClient, backend::remote_failed};

pub use git::{GitCancellation, RemoteGitOperation, RemoteGitResult};

#[derive(Clone)]
pub struct RemoteGit {
    requests: Arc<Requests>,
    workspace: WorkspaceKey,
}

impl RemoteGit {
    pub(crate) fn new(client: Arc<RemoteClient>, workspace: WorkspaceKey) -> Self {
        Self {
            requests: client.requests.clone(),
            workspace,
        }
    }

    pub(crate) fn service(self) -> GitService {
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
        operation: RemoteGitOperation,
        cancel: &GitCancellation,
    ) -> Result<RemoteGitResult, BackendError> {
        git::execute(self.requests.clone(), &self.workspace, operation, cancel).map_err(|error| {
            match error {
                GitError::Request(error) => remote_failed(error.into()),
                GitError::Operation(error) => error,
            }
        })
    }
}
