//! Git jobs retain the acquired lane through reservation, execution and cancel.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use octarium_api::{BackendError, ErrorCode, WorkspaceKey};
use octarium_sync::PoisonExt;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    error::WireBackendError,
    git::{
        OPERATION_GIT_BEGIN, OPERATION_GIT_CANCEL, OPERATION_GIT_RUN, WireGitJob, WireGitOperation,
        WireGitResult,
    },
    ids::WireWorkspaceKey,
};

use octarium_ui_core::ipc::request::{RequestError, Requests};

pub(super) enum GitError {
    Request(RequestError),
    Operation(BackendError),
}

impl From<BackendError> for GitError {
    fn from(error: BackendError) -> Self {
        Self::Operation(error)
    }
}

impl From<RequestError> for GitError {
    fn from(error: RequestError) -> Self {
        Self::Request(error)
    }
}

pub(super) fn execute(
    lane: Arc<Requests>,
    workspace: &WorkspaceKey,
    operation: RemoteGitOperation,
    cancel: &GitCancellation,
) -> Result<RemoteGitResult, GitError> {
    if cancel.0.used.swap(true, Ordering::AcqRel) {
        return Err(BackendError::new(
            ErrorCode::InvalidInput,
            "a Git cancellation token belongs to exactly one job",
        )
        .into());
    }
    if cancel.is_cancelled() {
        return Err(cancelled().into());
    }
    let operation = match operation {
        RemoteGitOperation::Observe { skip, log } => WireGitOperation::Observe {
            log: log.map(|log| log.min(u32::MAX as usize) as u32),
            skip: (skip > 0).then(|| skip.min(u32::MAX as usize) as u32),
        },
        RemoteGitOperation::Graph(query) => WireGitOperation::Graph {
            query: (&query)
                .try_into()
                .map_err(|e: WireBackendError| e.to_api())?,
        },
        RemoteGitOperation::Probe => WireGitOperation::Probe,
        RemoteGitOperation::Init(request) => WireGitOperation::Init {
            request: (&request)
                .try_into()
                .map_err(|e: WireBackendError| e.to_api())?,
        },
        RemoteGitOperation::Mutate(v) => WireGitOperation::Mutate {
            mutation: (&v).try_into().map_err(|e: WireBackendError| e.to_api())?,
        },
        RemoteGitOperation::CommitChanges(v) => WireGitOperation::CommitChanges {
            target: (&v).try_into().map_err(|e: WireBackendError| e.to_api())?,
        },
        RemoteGitOperation::CommitDiff(target, file, ignore_whitespace) => {
            WireGitOperation::CommitDiff {
                ignore_whitespace,
                target: (&target)
                    .try_into()
                    .map_err(|e: WireBackendError| e.to_api())?,
                file: (&file)
                    .try_into()
                    .map_err(|e: WireBackendError| e.to_api())?,
            }
        }
        RemoteGitOperation::WorktreeDiff(request) => WireGitOperation::WorktreeDiff {
            request: (&request)
                .try_into()
                .map_err(|e: WireBackendError| e.to_api())?,
        },
    };
    const BUSY_BACKOFF_MS: [u64; 5] = [40, 80, 150, 250, 400];
    let mut attempt = 0usize;
    let result: WireGitResult = loop {
        if cancel.is_cancelled() {
            return Err(cancelled().into());
        }
        let step = (|| -> Result<WireGitResult, RequestError> {
            let reservation: WireGitJob = lane.call(
                OPERATION_GIT_BEGIN,
                serde_json::json!({"schema": WIRE_SCHEMA_VERSION, "workspace": WireWorkspaceKey::from(workspace)}),
            )?;
            if !octarium_wire::schema_is_supported(reservation.schema) {
                return Err(RequestError::Operation(BackendError::new(
                    ErrorCode::Unsupported,
                    "Git reservation schema mismatch",
                )));
            }
            cancel.arm(lane.clone(), reservation.job);
            let _completion = Completion(cancel);
            if matches!(
                &operation,
                WireGitOperation::CommitDiff {
                    ignore_whitespace: true,
                    ..
                }
            ) && !reservation.diff_whitespace
                || matches!(operation, WireGitOperation::WorktreeDiff { .. })
                    && !reservation.worktree_diff
                || matches!(operation, WireGitOperation::Graph { .. }) && !reservation.graph
                || matches!(&operation, WireGitOperation::Graph { query } if query.filter.has_structured_filters())
                    && !reservation.graph_filters
                || matches!(&operation, WireGitOperation::Graph { query } if query.topology)
                    && !reservation.topology
                || matches!(&operation, WireGitOperation::CommitChanges { target } | WireGitOperation::CommitDiff { target, .. } if target.range_base.is_some())
                    && !reservation.topology
            {
                cancel.cancel();
                return Err(RequestError::Operation(BackendError::new(
                    ErrorCode::Unsupported,
                    "Daemon does not support the requested Git inspection option",
                )));
            }
            lane.call(
                OPERATION_GIT_RUN,
                serde_json::json!({"schema": WIRE_SCHEMA_VERSION, "job": reservation.job, "operation": operation}),
            )
        })();
        match step {
            Err(RequestError::Operation(error))
                if error.code == ErrorCode::Busy && attempt < BUSY_BACKOFF_MS.len() =>
            {
                let delay = BUSY_BACKOFF_MS[attempt];
                attempt += 1;
                if cancel.is_cancelled() {
                    return Err(cancelled().into());
                }
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            Ok(result) => break result,
            Err(error) => return Err(error.into()),
        }
    };
    match result {
        WireGitResult::Snapshot {
            mutation,
            observation,
        } => Ok(RemoteGitResult::Snapshot {
            mutation: mutation.map(|r| {
                r.map_err(|e| e.to_api())
                    .and_then(|v| v.try_into().map_err(|e: WireBackendError| e.to_api()))
            }),
            observation: observation
                .map_err(|e| e.to_api())
                .and_then(|v| v.try_into().map_err(|e: WireBackendError| e.to_api())),
        }),
        WireGitResult::Graph { observation } => Ok(RemoteGitResult::Graph(
            observation
                .try_into()
                .map_err(|e: WireBackendError| e.to_api())?,
        )),
        WireGitResult::Probe { probe } => Ok(RemoteGitResult::Probe(
            probe.try_into().map_err(|e: WireBackendError| e.to_api())?,
        )),
        WireGitResult::Initialized { observation } => Ok(RemoteGitResult::Initialized(
            observation
                .try_into()
                .map_err(|e: WireBackendError| e.to_api())?,
        )),
        WireGitResult::CommitChanges { observation } => Ok(RemoteGitResult::CommitChanges(
            observation
                .try_into()
                .map_err(|e: WireBackendError| e.to_api())?,
        )),
        WireGitResult::CommitDiff { observation } => Ok(RemoteGitResult::CommitDiff(
            observation
                .try_into()
                .map_err(|e: WireBackendError| e.to_api())?,
        )),
        WireGitResult::WorktreeDiff { observation } => Ok(RemoteGitResult::WorktreeDiff(
            observation
                .try_into()
                .map_err(|e: WireBackendError| e.to_api())?,
        )),
    }
}

use octarium_api::git::{
    GitOperation as RemoteGitOperation, GitOperationResult as RemoteGitResult,
};
#[derive(Clone, Default)]
pub struct GitCancellation(Arc<CancelState>);
#[derive(Default)]
struct CancelState {
    cancelled: AtomicBool,
    used: AtomicBool,
    dispatched: AtomicBool,
    active: Mutex<Option<(Arc<Requests>, u64)>>,
}
impl GitCancellation {
    /// May be called on the UI thread: no socket I/O and no process waiting.
    pub fn cancel(&self) {
        if self.0.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some((client, id)) = self.0.active.lock_or_recover().clone() {
            self.dispatch_cancel_once(client, id);
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }
    fn arm(&self, client: Arc<Requests>, id: u64) {
        let mut active = self.0.active.lock_or_recover();
        *active = Some((client.clone(), id));
        // Holding the lock serializes publication with `cancel`; only one of
        // these paths dispatches the cancellation for this job.
        if self.is_cancelled() {
            self.dispatch_cancel_once(client, id);
        }
    }
    fn dispatch_cancel_once(&self, client: Arc<Requests>, id: u64) {
        if !self.0.dispatched.swap(true, Ordering::AcqRel) {
            dispatch_cancel(client, id);
        }
    }
}
fn dispatch_cancel(client: Arc<Requests>, id: u64) {
    octarium_ui_core::ipc::async_runtime::spawn_blocking(move || {
        let _ = client.send_without_wait(
            OPERATION_GIT_CANCEL,
            serde_json::json!({"schema": WIRE_SCHEMA_VERSION, "job": id}),
        );
    });
}
struct Completion<'a>(&'a GitCancellation);
impl Drop for Completion<'_> {
    fn drop(&mut self) {
        self.0.0.active.lock_or_recover().take();
    }
}
fn cancelled() -> BackendError {
    BackendError::new(ErrorCode::Cancelled, "Git job cancelled before admission")
}
