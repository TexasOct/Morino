//! Named operation dispatch.
//!
//! The daemon answers the operations it serves and refuses the rest by name, so
//! a client learns what is missing instead of waiting for a frame that never
//! arrives. Operation payloads stay schema-owned: this module only routes.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use octarium_api::{BackendError, ErrorCode, RequestHandle, RequestPoll};
use octarium_protocol::{ErrorBody, OPERATION_BACKEND_INFO, OperationRequest, Outcome};
use octarium_wire::{
    MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
    catalog::{
        OPERATION_BOOTSTRAP, OPERATION_REGISTRY_REGISTER_PROJECT,
        OPERATION_REGISTRY_REGISTER_WORKSPACE, OPERATION_WORKSPACE_ACQUIRE,
        OPERATION_WORKSPACE_POLL, OPERATION_WORKSPACE_RESOLVE, OPERATION_WORKSPACE_RETIRE,
    },
    error::{WireBackendError, WireErrorCode},
    lifecycle::{
        OPERATION_PERMISSION_ACQUIRE, OPERATION_PERMISSION_RELEASE, OPERATION_PROJECT_SELECT_AGENT,
        OPERATION_PROJECT_SETTINGS, OPERATION_REGISTRY_SNAPSHOT, OPERATION_REQUEST_CANCEL,
        OPERATION_REQUEST_OUTCOME,
    },
};

use super::outcome::{completed, failed};
use crate::backend::{git, pty, state::DaemonState};

mod grants;
mod receipts;
mod registry;
mod retained;
pub(crate) mod session;
#[cfg(test)]
mod tests;
mod workspace;

/// Longest a single client operation may run before the daemon reports a
/// deadline. The operation stays retained by the backend; only the observation
/// gives up, so a later duplicate can still replay the outcome.
const OPERATION_TIMEOUT: Duration = Duration::from_secs(120);
/// How often a blocked observation rechecks the backend's request handle.
const POLL_INTERVAL: Duration = Duration::from_millis(2);
/// Admission locks are short-lived. Waiting here absorbs unrelated request
/// churn without turning a definite pre-admission rejection into a failed
/// client operation.
const ADMISSION_BUSY_TIMEOUT: Duration = Duration::from_secs(10);

/// Answer one request against the backend this process owns.
pub(crate) fn answer(state: &DaemonState, origin: u64, request: &OperationRequest) -> Outcome {
    match request.name.as_str() {
        OPERATION_BACKEND_INFO => completed(&state.info()),
        OPERATION_BOOTSTRAP => completed(&state.bootstrap_for_origin(origin)),
        octarium_wire::workspace::browser_links::OPERATION => {
            registry::browser_links(state, origin, request)
        }
        octarium_wire::workspace::provisioning::OPERATION_WORKSPACE_PROVISIONING => {
            crate::backend::provisioning::answer(state, request)
        }
        octarium_wire::workspace::provisioning::OPERATION_WORKSPACE_EXECUTION
        | octarium_wire::workspace::provisioning::OPERATION_WORKSPACE_IMAGE_EXECUTION => {
            crate::backend::provisioning::answer_execution(state, request)
        }
        octarium_wire::files::create::OPERATION_FILE_CREATE => {
            crate::backend::files::answer_create(state, origin, request)
        }
        octarium_wire::files::OPERATION_FILE_ACCESS => {
            crate::backend::files::answer(state, origin, request)
        }
        octarium_wire::git::OPERATION_GIT_BEGIN
        | octarium_wire::git::OPERATION_GIT_RUN
        | octarium_wire::git::OPERATION_GIT_CANCEL
        | octarium_wire::git::OPERATION_GIT_SUMMARIES => git::answer(state, origin, request),
        octarium_wire::pty::OPERATION_PTY_OPEN
        | octarium_wire::pty::OPERATION_PTY_RESUME
        | octarium_wire::pty::OPERATION_PTY_MAPPING
        | octarium_wire::pty::OPERATION_PTY_LOOKUP
        | octarium_wire::pty::OPERATION_PTY_READ
        | octarium_wire::pty::OPERATION_PTY_WRITE
        | octarium_wire::pty::OPERATION_PTY_RESIZE
        | octarium_wire::pty::OPERATION_PTY_CLOSE
        | octarium_wire::pty::OPERATION_PTY_LIST
        | octarium_wire::pty::OPERATION_PTY_STAGE_IMAGE => pty::answer(state, origin, request),
        OPERATION_REGISTRY_REGISTER_PROJECT => registry::register_project(state, request),
        OPERATION_REGISTRY_REGISTER_WORKSPACE => registry::register_workspace(state, request),
        octarium_wire::catalog::OPERATION_REGISTRY_PROJECT_BRANCHES => {
            registry::project_branches(state, request)
        }
        OPERATION_REGISTRY_SNAPSHOT => registry::registry_snapshot(state, request),
        octarium_wire::registry::OPERATION_REGISTRY_AUTHORITY => {
            registry::registry_authority(state, request)
        }
        octarium_wire::registry::OPERATION_WORKSPACE_ARCHIVES => {
            registry::workspace_archives(state, request)
        }
        octarium_wire::registry::OPERATION_REMOVE_PROJECT => {
            registry::remove_project(state, origin, request)
        }
        octarium_wire::registry::OPERATION_SET_WORKSPACE_ARCHIVED => {
            registry::set_workspace_archived(state, origin, request)
        }
        octarium_wire::registry::OPERATION_SET_PROJECT_ARCHIVED => {
            registry::set_project_archived(state, request)
        }
        octarium_wire::registry::OPERATION_SET_HOST_NAME => registry::set_host_name(state, request),
        octarium_wire::local_tls::OPERATION_LOCAL_TLS_SETTINGS => {
            crate::local_tls::settings(state, request)
        }
        octarium_wire::local_tls::OPERATION_LOCAL_TLS_ENROLL => {
            crate::local_tls::enroll(state, request)
        }
        octarium_wire::pairing::OPERATION_PAIRING_BEGIN => {
            crate::remote_tls::begin(state, origin, request)
        }
        octarium_wire::pairing::OPERATION_PAIRING_STATUS => {
            crate::remote_tls::status(state, request)
        }
        octarium_wire::pairing::OPERATION_PAIRING_DECIDE => {
            crate::remote_tls::decide(state, origin, request)
        }
        octarium_wire::pairing::OPERATION_PAIRING_CANCEL => {
            crate::remote_tls::cancel(state, origin, request)
        }
        octarium_wire::pairing::OPERATION_PAIRING_REVOKE => {
            crate::remote_tls::revoke(state, request)
        }
        octarium_wire::host_paths::OPERATION_HOST_BROWSE_DIRECTORIES => {
            crate::backend::host_paths::browse_directories(state, request)
        }
        octarium_wire::host_paths::OPERATION_HOST_CREATE_DIRECTORY => {
            crate::backend::host_paths::create_directory(state, request)
        }
        octarium_wire::host_paths::OPERATION_HOST_CLONE_REPOSITORY => {
            crate::backend::host_paths::clone_repository(state, request)
        }
        octarium_wire::registry::OPERATION_REGISTRY_REMOVE => {
            registry::remove_registry(state, request)
        }
        octarium_wire::registry::OPERATION_CLIENT_IMPORT => registry::client_import(state, request),
        octarium_wire::catalog::OPERATION_REGISTRY_COMMAND => {
            registry::registry_command(state, request)
        }
        octarium_wire::registry::OPERATION_PROJECT_VALIDATE => registry::validate_project(request),
        OPERATION_PROJECT_SETTINGS => registry::project_settings(state, request),
        OPERATION_PROJECT_SELECT_AGENT => registry::select_project_agent(state, request),
        OPERATION_REQUEST_OUTCOME => retained::request_outcome(state, origin, request),
        OPERATION_REQUEST_CANCEL => retained::request_cancel(state, origin, request),
        OPERATION_PERMISSION_ACQUIRE => grants::permission_acquire(state, origin, request),
        OPERATION_PERMISSION_RELEASE => grants::permission_release(state, origin, request),
        octarium_wire::lifecycle::OPERATION_RECOVERY_ACQUIRE => {
            grants::recovery_acquire(state, origin, request)
        }
        octarium_wire::lifecycle::OPERATION_RECOVERY_RELEASE => {
            grants::recovery_release(state, origin, request)
        }
        OPERATION_WORKSPACE_RESOLVE => workspace::resolve(state, request),
        OPERATION_WORKSPACE_ACQUIRE => workspace::acquire(state, origin, request),
        OPERATION_WORKSPACE_POLL => workspace::poll(state, origin, request),
        OPERATION_WORKSPACE_RETIRE | octarium_wire::catalog::OPERATION_WORKSPACE_RELEASE => {
            workspace::retire(state, origin, request)
        }
        name => Outcome::failed(ErrorBody::new(
            "unsupported_operation",
            format!("this daemon does not serve {name}"),
        )),
    }
}

fn schema_mismatch(schema: u32) -> Outcome {
    failed(WireBackendError::new(
        WireErrorCode::Unsupported,
        format!(
            "wire schema {schema} is not served; this daemon speaks {MIN_WIRE_SCHEMA_VERSION}..={WIRE_SCHEMA_VERSION}"
        ),
    ))
}

struct InflightGuard {
    state: Arc<DaemonState>,
    origin: u64,
    sequence: u64,
}

impl InflightGuard {
    fn new(state: Arc<DaemonState>, origin: u64, sequence: u64) -> Self {
        Self {
            state,
            origin,
            sequence,
        }
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.state.finish_inflight(self.origin, self.sequence);
    }
}

/// Retry only a `Busy` returned before any request handle exists. Such an
/// error is a definite pre-admission rejection: the backend allocated no
/// operation, so a fresh call cannot replay an admitted or unknown mutation.
/// Once a handle exists, all later outcomes belong to that operation.
fn admit_before_handle<T>(
    mut attempt: impl FnMut() -> Result<T, BackendError>,
) -> Result<T, BackendError> {
    let deadline = Instant::now() + ADMISSION_BUSY_TIMEOUT;
    loop {
        match attempt() {
            Err(error) if error.code == ErrorCode::Busy && Instant::now() < deadline => {
                std::thread::sleep(POLL_INTERVAL);
            }
            result => return result,
        }
    }
}

fn observation_deadline() -> WireBackendError {
    WireBackendError::new(
        WireErrorCode::DeadlineExceeded,
        "the backend did not answer this observation before its deadline",
    )
}

async fn await_result_async<T: Clone>(
    handle: &RequestHandle<T>,
    deadline: Instant,
) -> Result<T, WireBackendError> {
    tokio::time::timeout_at(deadline.into(), async {
        match handle.completed().await {
            // A saturated observer list shouldn't turn an accepted operation
            // into a refusal. Fall back to asynchronous polling *only* here.
            Err(error) if error.code == ErrorCode::Backpressure => loop {
                match handle.try_poll() {
                    Ok(RequestPoll::Ready(result)) => break result,
                    Ok(RequestPoll::Pending) => {}
                    Err(error) if error.code == ErrorCode::Busy => {}
                    Err(error) => break Err(error),
                }
                tokio::time::sleep(POLL_INTERVAL).await;
            },
            result => result,
        }
    })
    .await
    .map_err(|_| observation_deadline())?
    .map_err(|error| WireBackendError::from(&error))
}
