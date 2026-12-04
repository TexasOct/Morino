//! Prepare one cancellable Git operation without doing I/O.
use std::sync::Arc;

use octarium_api::{
    BackendError,
    git::{GitMutationReceipt, GitObservation, GitOperation, GitOperationResult, GitSnapshot},
};

pub type GitCancel = Arc<dyn Fn() + Send + Sync>;
pub type GitResult = Result<GitObservation<GitSnapshot>, BackendError>;

/// The original write outcome is independent of its follow-up observation.
pub struct GitCompletion {
    pub mutation: Option<Result<GitMutationReceipt, BackendError>>,
    pub observation: GitResult,
}

pub type GitJobResult = Result<GitOperationResult, BackendError>;

pub struct PreparedGit {
    cancel: GitCancel,
    run: Box<dyn FnOnce() -> GitJobResult + Send>,
}

impl PreparedGit {
    pub fn new(cancel: GitCancel, run: impl FnOnce() -> GitJobResult + Send + 'static) -> Self {
        Self {
            cancel,
            run: Box::new(run),
        }
    }

    /// Memory-only, callable before the job has been dispatched.
    pub fn cancellation(&self) -> GitCancel {
        self.cancel.clone()
    }

    pub fn run(self) -> GitJobResult {
        (self.run)()
    }
}

/// The acquired workspace binds one preparation function. Git owns the job
/// selection and result handling, and the daemon lane executes the prepared job.
#[derive(Clone)]
pub struct GitService(Arc<dyn Fn(GitOperation) -> PreparedGit + Send + Sync>);

impl GitService {
    pub fn new(prepare: impl Fn(GitOperation) -> PreparedGit + Send + Sync + 'static) -> Self {
        Self(Arc::new(prepare))
    }

    pub(crate) fn prepare(&self, operation: GitOperation) -> PreparedGit {
        (self.0)(operation)
    }
}
