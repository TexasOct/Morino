//! Request and poll a workspace lease on one already authenticated lane.
use std::{
    future::Future,
    time::{Duration, Instant},
};

use octarium_api::ServiceId;
use octarium_wire::{
    catalog::{OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_POLL, WireWorkspacePoll},
    error::WireBackendError,
    ids::WireWorkspaceKey,
};

const POLL_INTERVAL: Duration = Duration::from_millis(10);
const TIMEOUT: Duration = Duration::from_secs(60);

pub enum AcquireError<E> {
    Lane(E),
    Codec(serde_json::Error),
    Daemon(WireBackendError),
    Timeout { workspace: String, seconds: u64 },
}

/// `exchange` must address the same physical lane for every request. Retry only
/// an explicit Busy response, never an uncertain result or transport failure.
pub async fn acquire<E, F, Nap>(
    workspace: &WireWorkspaceKey,
    mut exchange: impl FnMut(&'static str, serde_json::Value) -> F,
    is_busy: impl Fn(&E) -> bool,
    mut sleep: impl FnMut(Duration) -> Nap,
    may_have_interest: &mut bool,
) -> Result<ServiceId, AcquireError<E>>
where
    F: Future<Output = Result<serde_json::Value, E>>,
    Nap: Future<Output = ()>,
{
    *may_have_interest = true;
    let started = Instant::now();
    let timeout = || AcquireError::Timeout {
        workspace: workspace.workspace.clone(),
        seconds: TIMEOUT.as_secs(),
    };
    let mut operation = OPERATION_WORKSPACE_ACQUIRE;
    let mut arguments = serde_json::json!({ "workspace": workspace });
    loop {
        match exchange(operation, arguments.clone()).await {
            Ok(value) => match serde_json::from_value(value).map_err(AcquireError::Codec)? {
                WireWorkspacePoll::Ready { service, .. } => {
                    return service.to_api().map_err(AcquireError::Daemon);
                }
                WireWorkspacePoll::Failed { ticket, error } => {
                    *may_have_interest =
                        ticket != 0 && error.code == octarium_wire::error::WireErrorCode::Busy;
                    return Err(AcquireError::Daemon(error));
                }
                WireWorkspacePoll::Pending { ticket } => {
                    if started.elapsed() >= TIMEOUT {
                        return Err(timeout());
                    }
                    sleep(POLL_INTERVAL).await;
                    operation = OPERATION_WORKSPACE_POLL;
                    arguments = serde_json::json!({ "ticket": ticket });
                }
            },
            Err(error) if is_busy(&error) => {
                if started.elapsed() >= TIMEOUT {
                    return Err(timeout());
                }
                sleep(POLL_INTERVAL).await;
            }
            Err(error) => return Err(AcquireError::Lane(error)),
        }
    }
}
