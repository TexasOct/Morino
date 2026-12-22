//! Request and poll a workspace lease on one already authenticated lane.
use std::{
    future::Future,
    time::{Duration, Instant},
};

use octarium_api::ServiceId;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{
        OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_POLL, OPERATION_WORKSPACE_RELEASE,
        OPERATION_WORKSPACE_RESOLVE, OPERATION_WORKSPACE_RETIRE, WireRetired,
        WireWorkspaceDefinition, WireWorkspacePoll,
    },
    error::{WireBackendError, WireErrorCode},
    ids::WireWorkspaceKey,
};

use octarium_ui_core::ipc::request::{RequestError, Requests};

pub fn resolve(
    requests: &Requests,
    root: &std::path::Path,
) -> Result<WireWorkspaceDefinition, RequestError> {
    requests.call(
        OPERATION_WORKSPACE_RESOLVE,
        serde_json::json!({"schema": WIRE_SCHEMA_VERSION, "root": root.to_string_lossy()}),
    )
}

fn release_arguments(workspace: &WireWorkspaceKey) -> serde_json::Value {
    serde_json::json!({"schema": WIRE_SCHEMA_VERSION, "workspace": workspace})
}

pub fn release(requests: &Requests, workspace: &WireWorkspaceKey) -> Result<(), RequestError> {
    requests.call::<WireRetired>(OPERATION_WORKSPACE_RELEASE, release_arguments(workspace))?;
    Ok(())
}

pub async fn release_async(
    requests: &Requests,
    workspace: &WireWorkspaceKey,
) -> Result<(), RequestError> {
    requests
        .call_async::<WireRetired>(OPERATION_WORKSPACE_RELEASE, release_arguments(workspace))
        .await?;
    Ok(())
}

pub fn retire(requests: &Requests, workspace: &WireWorkspaceKey) -> Result<(), RequestError> {
    requests.call::<WireRetired>(OPERATION_WORKSPACE_RETIRE, release_arguments(workspace))?;
    Ok(())
}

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
    let started = Instant::now();
    let timeout = || AcquireError::Timeout {
        workspace: workspace.workspace.clone(),
        seconds: TIMEOUT.as_secs(),
    };
    let mut operation = OPERATION_WORKSPACE_ACQUIRE;
    let mut arguments =
        serde_json::json!({ "schema": WIRE_SCHEMA_VERSION, "workspace": workspace });
    loop {
        if operation == OPERATION_WORKSPACE_ACQUIRE {
            *may_have_interest = true;
        }
        match exchange(operation, arguments.clone()).await {
            Ok(value) => match serde_json::from_value(value).map_err(AcquireError::Codec)? {
                WireWorkspacePoll::Ready { service, .. } => {
                    return service.to_api().map_err(AcquireError::Daemon);
                }
                WireWorkspacePoll::Failed { ticket, error } => {
                    *may_have_interest = ticket != 0 && error.code == WireErrorCode::Busy;
                    // A ticketless Busy from Acquire refused admission before
                    // creating an interest. Back off without holding custody.
                    if operation == OPERATION_WORKSPACE_ACQUIRE
                        && ticket == 0
                        && error.code == WireErrorCode::Busy
                    {
                        if started.elapsed() >= TIMEOUT {
                            return Err(timeout());
                        }
                        sleep(POLL_INTERVAL).await;
                        continue;
                    }
                    return Err(AcquireError::Daemon(error));
                }
                WireWorkspacePoll::Pending { ticket } => {
                    if started.elapsed() >= TIMEOUT {
                        return Err(timeout());
                    }
                    sleep(POLL_INTERVAL).await;
                    operation = OPERATION_WORKSPACE_POLL;
                    arguments =
                        serde_json::json!({ "schema": WIRE_SCHEMA_VERSION, "ticket": ticket });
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

#[cfg(test)]
mod tests {
    use std::future::ready;

    use super::*;

    #[test]
    fn ticketless_busy_retries_acquire_then_polls_the_original_ticket() {
        let workspace = WireWorkspaceKey {
            backend: "local".into(),
            workspace: "fixture".into(),
        };
        let mut replies = [
            WireWorkspacePoll::Failed {
                ticket: 0,
                error: WireBackendError::new(WireErrorCode::Busy, "registry contended"),
            },
            WireWorkspacePoll::Pending { ticket: 7 },
            WireWorkspacePoll::Failed {
                ticket: 7,
                error: WireBackendError::new(
                    WireErrorCode::Denied,
                    "denied on the original ticket",
                ),
            },
        ]
        .into_iter();
        let mut calls = Vec::new();
        let mut may_have_interest = false;
        let result = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(acquire(
                &workspace,
                |operation, args| {
                    calls.push((operation, args));
                    ready(Ok::<_, ()>(
                        serde_json::to_value(replies.next().unwrap()).unwrap(),
                    ))
                },
                |_| false,
                |_| ready(()),
                &mut may_have_interest,
            ));
        let acquire_args =
            serde_json::json!({ "schema": WIRE_SCHEMA_VERSION, "workspace": workspace });
        assert_eq!(
            calls,
            [
                (OPERATION_WORKSPACE_ACQUIRE, acquire_args.clone()),
                (OPERATION_WORKSPACE_ACQUIRE, acquire_args),
                (
                    OPERATION_WORKSPACE_POLL,
                    serde_json::json!({ "schema": WIRE_SCHEMA_VERSION, "ticket": 7 })
                ),
            ]
        );
        assert!(
            matches!(result, Err(AcquireError::Daemon(error)) if error.code == WireErrorCode::Denied)
        );
        assert!(!may_have_interest);
    }
}
