//! Named operation dispatch.
//!
//! The daemon answers the operations it serves and refuses the rest by name, so
//! a client learns what is missing instead of waiting for a frame that never
//! arrives. Operation payloads stay schema-owned: this module only routes.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use morino_api::{BackendError, ErrorCode, RequestHandle, RequestPoll};
use morino_protocol::{ErrorBody, OPERATION_BACKEND_INFO, OperationRequest, Outcome};
use morino_wire::{
    MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
    catalog::{
        OPERATION_BOOTSTRAP, OPERATION_REGISTRY_COMMAND, OPERATION_REGISTRY_PROJECT_BRANCHES,
        OPERATION_REGISTRY_REGISTER_PROJECT, OPERATION_REGISTRY_REGISTER_WORKSPACE,
        OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_POLL, OPERATION_WORKSPACE_RELEASE,
        OPERATION_WORKSPACE_RESOLVE, OPERATION_WORKSPACE_RETIRE,
    },
    error::{WireBackendError, WireErrorCode},
    files::{OPERATION_FILE_ACCESS, create::OPERATION_FILE_CREATE},
    git::{OPERATION_GIT_BEGIN, OPERATION_GIT_CANCEL, OPERATION_GIT_RUN, OPERATION_GIT_SUMMARIES},
    host_agents::{
        OPERATION_HOST_AGENT_PRESET_REMOVE, OPERATION_HOST_AGENT_PRESET_UPSERT,
        OPERATION_HOST_AGENTS_GET, OPERATION_HOST_NAMING_UPDATE,
        OPERATION_HOST_SESSION_AGENT_PROBE, OPERATION_HOST_SESSION_AGENT_REMOVE,
        OPERATION_HOST_SESSION_AGENT_UPSERT, OPERATION_HOST_TERMINAL_AGENT_PROBE,
        OPERATION_HOST_TERMINAL_AGENT_REMOVE, OPERATION_HOST_TERMINAL_AGENT_REORDER,
        OPERATION_HOST_TERMINAL_AGENT_UPSERT,
    },
    host_paths::{
        OPERATION_HOST_BROWSE_DIRECTORIES, OPERATION_HOST_CLONE_REPOSITORY,
        OPERATION_HOST_CREATE_DIRECTORY,
    },
    lifecycle::{
        OPERATION_CLIENT_PRESENCE, OPERATION_PERMISSION_ACQUIRE, OPERATION_PERMISSION_RELEASE,
        OPERATION_PROJECT_SELECT_AGENT, OPERATION_PROJECT_SETTINGS, OPERATION_RECOVERY_ACQUIRE,
        OPERATION_RECOVERY_RELEASE, OPERATION_REGISTRY_SNAPSHOT, OPERATION_REQUEST_CANCEL,
        OPERATION_REQUEST_INTENT_OUTCOME, OPERATION_REQUEST_OUTCOME, WireClientPresenceReply,
        WireClientPresenceRequest,
    },
    local_tls::{OPERATION_LOCAL_TLS_ENROLL, OPERATION_LOCAL_TLS_SETTINGS},
    notifications::OPERATION_NOTIFICATIONS_COMMAND,
    pairing::{
        OPERATION_DEVICE_ROUTES_GET, OPERATION_PAIRING_BEGIN, OPERATION_PAIRING_CANCEL,
        OPERATION_PAIRING_DECIDE, OPERATION_PAIRING_REVOKE, OPERATION_PAIRING_STATUS,
        OPERATION_TRANSPORT_DIRECT_SET, OPERATION_TRANSPORT_REMOVE, OPERATION_TRANSPORT_UPDATE,
        OPERATION_TRANSPORT_UPSERT, OPERATION_TRANSPORTS_GET,
    },
    pty::{
        OPERATION_PTY_CLOSE, OPERATION_PTY_FOCUS, OPERATION_PTY_LIST, OPERATION_PTY_LOOKUP,
        OPERATION_PTY_MAPPING, OPERATION_PTY_OPEN, OPERATION_PTY_READ, OPERATION_PTY_RESIZE,
        OPERATION_PTY_RESUME, OPERATION_PTY_STAGE_IMAGE, OPERATION_PTY_WRITE,
    },
    registry::{
        OPERATION_PROJECT_VALIDATE, OPERATION_REGISTRY_AUTHORITY, OPERATION_REGISTRY_REMOVE,
        OPERATION_REMOVE_PROJECT, OPERATION_SET_HOST_NAME, OPERATION_SET_PROJECT_ARCHIVED,
        OPERATION_SET_WORKSPACE_ARCHIVED, OPERATION_WORKSPACE_ARCHIVES,
    },
    surface::OPERATION_SURFACE_MUTATE,
    workspace::{
        browser_links::OPERATION,
        provisioning::{
            OPERATION_WORKSPACE_EXECUTION, OPERATION_WORKSPACE_IMAGE_EXECUTION,
            OPERATION_WORKSPACE_PROVISIONING,
        },
    },
};

use super::outcome::{completed, failed};
use crate::backend::{git, pty, state::DaemonState};

mod grants;
mod notifications;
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
        OPERATION => registry::browser_links(state, origin, request),
        OPERATION_WORKSPACE_PROVISIONING => crate::backend::provisioning::answer(state, request),
        OPERATION_WORKSPACE_EXECUTION | OPERATION_WORKSPACE_IMAGE_EXECUTION => {
            crate::backend::provisioning::answer_execution(state, request)
        }
        OPERATION_FILE_CREATE => crate::backend::files::answer_create(state, origin, request),
        OPERATION_FILE_ACCESS => crate::backend::files::answer(state, origin, request),
        OPERATION_SURFACE_MUTATE => state.surface.answer_mutate(request),
        OPERATION_NOTIFICATIONS_COMMAND => notifications::command(state, origin, request),
        OPERATION_GIT_BEGIN
        | OPERATION_GIT_RUN
        | OPERATION_GIT_CANCEL
        | OPERATION_GIT_SUMMARIES => git::answer(state, origin, request),
        OPERATION_PTY_OPEN
        | OPERATION_PTY_RESUME
        | OPERATION_PTY_MAPPING
        | OPERATION_PTY_LOOKUP
        | OPERATION_PTY_READ
        | OPERATION_PTY_WRITE
        | OPERATION_PTY_RESIZE
        | OPERATION_PTY_FOCUS
        | OPERATION_PTY_CLOSE
        | OPERATION_PTY_LIST
        | OPERATION_PTY_STAGE_IMAGE => pty::answer(state, origin, request),
        OPERATION_REGISTRY_REGISTER_PROJECT => registry::register_project(state, request),
        OPERATION_REGISTRY_REGISTER_WORKSPACE => registry::register_workspace(state, request),
        OPERATION_REGISTRY_PROJECT_BRANCHES => registry::project_branches(state, request),
        OPERATION_REGISTRY_SNAPSHOT => registry::registry_snapshot(state, request),
        OPERATION_REGISTRY_AUTHORITY => registry::registry_authority(state, request),
        OPERATION_WORKSPACE_ARCHIVES => registry::workspace_archives(state, request),
        OPERATION_REMOVE_PROJECT => registry::remove_project(state, origin, request),
        OPERATION_SET_WORKSPACE_ARCHIVED => {
            registry::set_workspace_archived(state, origin, request)
        }
        OPERATION_SET_PROJECT_ARCHIVED => registry::set_project_archived(state, request),
        OPERATION_SET_HOST_NAME => registry::set_host_name(state, request),
        OPERATION_LOCAL_TLS_SETTINGS => crate::local_tls::settings(state, request),
        OPERATION_LOCAL_TLS_ENROLL => crate::local_tls::enroll(state, request),
        OPERATION_PAIRING_BEGIN => crate::remote_tls::begin(state, origin, request),
        OPERATION_PAIRING_STATUS => crate::remote_tls::status(state, request),
        OPERATION_PAIRING_DECIDE => crate::remote_tls::decide(state, origin, request),
        OPERATION_PAIRING_CANCEL => crate::remote_tls::cancel(state, origin, request),
        OPERATION_PAIRING_REVOKE => crate::remote_tls::revoke(state, request),
        OPERATION_TRANSPORTS_GET => crate::remote_tls::transports_get(state, request),
        OPERATION_TRANSPORT_DIRECT_SET => crate::remote_tls::transport_direct_set(state, request),
        OPERATION_TRANSPORT_UPSERT => crate::remote_tls::transport_upsert(state, request),
        OPERATION_TRANSPORT_UPDATE => crate::remote_tls::transport_update(state, request),
        OPERATION_TRANSPORT_REMOVE => crate::remote_tls::transport_remove(state, request),
        OPERATION_DEVICE_ROUTES_GET => crate::remote_tls::device_routes_get(state, origin, request),
        morino_wire::host_update::OPERATION_HOST_UPDATE_STATUS => {
            crate::updater::status(state, request)
        }
        morino_wire::host_update::OPERATION_HOST_UPDATE_CHECK => {
            crate::updater::check(state, request)
        }
        morino_wire::host_update::OPERATION_HOST_UPDATE_APPLY => {
            crate::updater::apply(state, request)
        }
        morino_wire::host_update::OPERATION_HOST_UPDATE_SET_CHANNEL => {
            crate::updater::set_channel(state, request)
        }
        OPERATION_HOST_AGENTS_GET => crate::backend::agents_config::agents_get(state, request),
        OPERATION_HOST_SESSION_AGENT_UPSERT => {
            crate::backend::agents_config::session_agent_upsert(state, request)
        }
        OPERATION_HOST_SESSION_AGENT_REMOVE => {
            crate::backend::agents_config::session_agent_remove(state, request)
        }
        OPERATION_HOST_SESSION_AGENT_PROBE => {
            crate::backend::agents_config::session_agent_probe(state, request)
        }
        OPERATION_HOST_AGENT_PRESET_UPSERT => {
            crate::backend::agents_config::agent_preset_upsert(state, request)
        }
        OPERATION_HOST_AGENT_PRESET_REMOVE => {
            crate::backend::agents_config::agent_preset_remove(state, request)
        }
        OPERATION_HOST_TERMINAL_AGENT_UPSERT => {
            crate::backend::agents_config::terminal_agent_upsert(state, request)
        }
        OPERATION_HOST_TERMINAL_AGENT_REMOVE => {
            crate::backend::agents_config::terminal_agent_remove(state, request)
        }
        OPERATION_HOST_TERMINAL_AGENT_REORDER => {
            crate::backend::agents_config::terminal_agent_reorder(state, request)
        }
        OPERATION_HOST_TERMINAL_AGENT_PROBE => {
            crate::backend::agents_config::terminal_agent_probe(state, request)
        }
        OPERATION_HOST_NAMING_UPDATE => {
            crate::backend::agents_config::naming_update(state, request)
        }
        OPERATION_HOST_BROWSE_DIRECTORIES => {
            crate::backend::host_paths::browse_directories(state, request)
        }
        OPERATION_HOST_CREATE_DIRECTORY => {
            crate::backend::host_paths::create_directory(state, request)
        }
        OPERATION_HOST_CLONE_REPOSITORY => {
            crate::backend::host_paths::clone_repository(state, request)
        }
        OPERATION_REGISTRY_REMOVE => registry::remove_registry(state, request),
        OPERATION_REGISTRY_COMMAND => registry::registry_command(state, request),
        OPERATION_PROJECT_VALIDATE => registry::validate_project(request),
        OPERATION_PROJECT_SETTINGS => registry::project_settings(state, request),
        OPERATION_PROJECT_SELECT_AGENT => registry::select_project_agent(state, request),
        OPERATION_REQUEST_OUTCOME => retained::request_outcome(state, origin, request),
        OPERATION_REQUEST_INTENT_OUTCOME => {
            retained::request_intent_outcome(state, origin, request)
        }
        OPERATION_REQUEST_CANCEL => retained::request_cancel(state, origin, request),
        OPERATION_CLIENT_PRESENCE => {
            let payload: WireClientPresenceRequest =
                match serde_json::from_value(request.arguments.clone()) {
                    Ok(payload) => payload,
                    Err(error) => {
                        return failed(WireBackendError::invalid(format!(
                            "client.presence request: {error}"
                        )));
                    }
                };
            if let Err(error) = payload.check_schema() {
                return failed(error);
            }
            let window = state.set_origin_presence(origin, payload.presence);
            completed(&WireClientPresenceReply {
                presence: payload.presence,
                coalesce_window_ms: u64::try_from(window.as_millis()).unwrap_or(u64::MAX),
            })
        }
        OPERATION_PERMISSION_ACQUIRE => grants::permission_acquire(state, origin, request),
        OPERATION_PERMISSION_RELEASE => grants::permission_release(state, origin, request),
        OPERATION_RECOVERY_ACQUIRE => grants::recovery_acquire(state, origin, request),
        OPERATION_RECOVERY_RELEASE => grants::recovery_release(state, origin, request),
        OPERATION_WORKSPACE_RESOLVE => workspace::resolve(state, request),
        OPERATION_WORKSPACE_ACQUIRE => workspace::acquire(state, origin, request),
        OPERATION_WORKSPACE_POLL => workspace::poll(state, origin, request),
        OPERATION_WORKSPACE_RETIRE | OPERATION_WORKSPACE_RELEASE => {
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
