//! Subagent and extension inspection transport.

use std::{sync::TryLockError, time::Instant};

use morino_agent_protocol::{Capability, ExtensionReply, SessionIntent, SubagentAction};
use morino_api::{BackendError, ErrorCode, identity::RuntimeLease};
use morino_domain::SessionId;

use super::{AgentRuntimeHost, InspectionAttemptError, InspectionTransport, RuntimeService};
use crate::runtime::{AgentCommandError, AgentStatus};

impl<A: AgentRuntimeHost + 'static> RuntimeService<A> {
    /// Status and the original absolute deadline are checked at transport admission.
    pub fn send_inspection_command(
        &mut self,
        lease: &RuntimeLease,
        command: impl Into<InspectionTransport>,
        deadline: Instant,
    ) -> Result<String, BackendError> {
        self.try_send_inspection_command(lease, command, deadline)
            .map_err(|error| match error {
                InspectionAttemptError::MutexWouldBlock => {
                    BackendError::new(ErrorCode::Busy, "inspection runtime lock unavailable")
                }
                InspectionAttemptError::Refused(error) => error,
            })
    }

    pub fn native_compact_idle(&self, id: &SessionId) -> bool {
        self.sessions.get(id).is_some_and(|owned| {
            owned.host.start_token.is_none()
                && owned.host.pending_prompt.is_none()
                && !owned.host.accepted_prompts.iter().any(|p| p.queued)
                && !self.queue_control_pending(id)
                && !owned.host.pending.values().any(|p| {
                    matches!(
                        p.kind.as_str(),
                        "prompt"
                            | "compact"
                            | "set_model"
                            | "set_thinking_level"
                            | "reload"
                            | "new_session"
                            | "switch_session"
                    )
                })
        })
    }

    pub fn try_send_inspection_command(
        &mut self,
        lease: &RuntimeLease,
        command: impl Into<InspectionTransport>,
        deadline: Instant,
    ) -> Result<String, InspectionAttemptError> {
        self.validate_lease(lease)?;
        let id = &lease.session.session;
        if !self.extension_lifecycle_open(id) {
            return Err(
                BackendError::new(ErrorCode::Stopping, "inspection lifecycle changed").into(),
            );
        }
        let owned = &self.sessions[id];
        if owned.host.start_token.is_some() {
            return Err(
                BackendError::new(ErrorCode::Starting, "runtime startup is pending").into(),
            );
        }
        let command = command.into();
        // The active prompt may be waiting for this very answer. Only permission
        // replies bypass the ordinary inspection mutation barrier.
        let permission = matches!(
            &command,
            InspectionTransport::Session(SessionIntent::DecidePermission { .. })
        );
        if self.queue_control_pending(id)
            || (!permission && owned.host.pending_prompt.is_some())
            || owned.host.pending.values().any(|p| {
                matches!(p.kind.as_str(), "reload" | "new_session" | "switch_session")
                    || (!permission && p.kind == "prompt")
            })
        {
            return Err(BackendError::new(ErrorCode::Busy, "mutation owns the session").into());
        }
        if let InspectionTransport::Session(intent) = &command {
            self.validate_intent(id, intent)
                .map_err(|error| BackendError::new(ErrorCode::Unsupported, error.to_string()))?;
        }
        let kind = match &command {
            InspectionTransport::Session(intent) => intent.name(),
            InspectionTransport::DiscoverSubagents => "get_commands",
            InspectionTransport::Subagent(_) => "subagent-command",
        }
        .to_owned();
        let request = {
            let mut runtime = self.runtime.try_lock().map_err(|error| match error {
                TryLockError::WouldBlock => InspectionAttemptError::MutexWouldBlock,
                TryLockError::Poisoned(_) => InspectionAttemptError::Refused(BackendError::new(
                    ErrorCode::WorkerFailed,
                    "inspection runtime lock unavailable",
                )),
            })?;
            match runtime.status(id) {
                AgentStatus::Running { generation } if generation == lease.generation => {}
                AgentStatus::NotRunning => {
                    return Err(BackendError::new(
                        ErrorCode::NotRunning,
                        "inspection runtime disappeared",
                    )
                    .into());
                }
                AgentStatus::Stopping { generation } if generation == lease.generation => {
                    return Err(BackendError::new(
                        ErrorCode::Stopping,
                        "inspection runtime stopping",
                    )
                    .into());
                }
                _ => {
                    return Err(BackendError::new(
                        ErrorCode::StaleGeneration,
                        "inspection runtime replaced",
                    )
                    .into());
                }
            }
            if Instant::now() >= deadline {
                return Err(BackendError::new(
                    ErrorCode::DeadlineExceeded,
                    "inspection discovery expired",
                )
                .into());
            }
            let sent = match command {
                InspectionTransport::Session(intent) => runtime.send(id, intent),
                command => {
                    let port = runtime.subagents().ok_or_else(|| {
                        InspectionAttemptError::Refused(BackendError::new(
                            ErrorCode::Unsupported,
                            "active subagent transport unavailable",
                        ))
                    })?;
                    match command {
                        InspectionTransport::DiscoverSubagents => port.discover(id),
                        InspectionTransport::Subagent(action) => {
                            port.validate(id, &action).map_err(|error| {
                                InspectionAttemptError::Refused(BackendError::new(
                                    if matches!(error, AgentCommandError::Unsupported { .. }) {
                                        ErrorCode::Unsupported
                                    } else {
                                        ErrorCode::InvalidInput
                                    },
                                    error.to_string(),
                                ))
                            })?;
                            match action {
                                SubagentAction::Refresh => port.refresh(id),
                                SubagentAction::Inspect(request) => port.inspect(id, request),
                                SubagentAction::Steer(request) => port.steer(id, request),
                            }
                        }
                        InspectionTransport::Session(_) => unreachable!(),
                    }
                }
            };
            sent.map(|receipt| receipt.0).map_err(|error| {
                let code = match error {
                    AgentCommandError::NotRunning { .. }
                    | AgentCommandError::Disconnected { .. } => ErrorCode::NotRunning,
                    AgentCommandError::Stopping { .. } => ErrorCode::Stopping,
                    AgentCommandError::Backpressure { .. } => ErrorCode::Backpressure,
                    AgentCommandError::Unsupported { .. } => ErrorCode::Unsupported,
                    AgentCommandError::InvalidCommand | AgentCommandError::Rejected { .. } => {
                        ErrorCode::InvalidInput
                    }
                };
                BackendError::new(code, format!("{error:?}"))
            })?
        };
        let host = &mut self.sessions.get_mut(id).expect("validated session").host;
        // The RPC envelope is prompt-shaped, but its receipt must never enter
        // parent prompt mutation, image restoration or queue admission paths.
        host.accepted(
            request.clone(),
            if kind == "prompt" {
                "subagent-command".into()
            } else {
                kind
            },
            false,
        );
        host.pending
            .get_mut(&request)
            .expect("accepted receipt")
            .deadline = deadline;
        Ok(request)
    }

    pub fn forget_inspection_discovery(&mut self, id: &SessionId, receipt: &str) {
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.host.pending.remove(receipt);
        }
    }

    /// Best-effort release of an adapter's live-push inspection subscription.
    /// Does not gate on `pending_prompt`: Claude/ACP/Codex cleanup is purely
    /// local, and Pi enforces its own prompt-lane check.
    pub fn unsubscribe_subagent_inspection(&mut self, lease: &RuntimeLease, request_id: &str) {
        if self.validate_lease(lease).is_err()
            || !self.extension_lifecycle_open(&lease.session.session)
        {
            return;
        }
        let Ok(mut runtime) = self.runtime.try_lock() else {
            return;
        };
        if !matches!(
            runtime.status(&lease.session.session),
            AgentStatus::Running { generation } if generation == lease.generation
        ) {
            return;
        }
        if let Some(port) = runtime.subagents() {
            port.unsubscribe(&lease.session.session, request_id);
        }
    }

    /// Extension replies never enter the ordinary host pending map.
    pub fn deliver_extension_response(
        &mut self,
        lease: &RuntimeLease,
        response: ExtensionReply,
        deadline: Option<Instant>,
    ) -> Result<(), BackendError> {
        self.validate_lease(lease)?;
        let id = &lease.session.session;
        if !self.extension_lifecycle_open(id) {
            return Err(BackendError::new(
                ErrorCode::Stopping,
                "runtime lifecycle changed",
            ));
        }
        let owned = &self.sessions[id];
        if owned.host.start_token.is_some() {
            return Err(BackendError::new(
                ErrorCode::Starting,
                "runtime startup is pending",
            ));
        }
        if self.queue_control_pending(id) || owned.host.pending_prompt.is_some() {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "queue or prompt owns the session",
            ));
        }
        let mut runtime = match self.runtime.try_lock() {
            Ok(runtime) => runtime,
            Err(TryLockError::WouldBlock) => {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "runtime supervisor is contended",
                ));
            }
            Err(TryLockError::Poisoned(_)) => {
                return Err(BackendError::new(
                    ErrorCode::WorkerFailed,
                    "runtime supervisor lock is poisoned",
                ));
            }
        };
        match runtime.status(id) {
            AgentStatus::Running { generation } if generation == lease.generation => {}
            AgentStatus::Running { .. } => {
                return Err(BackendError::new(
                    ErrorCode::StaleGeneration,
                    "actual runtime generation changed",
                ));
            }
            AgentStatus::Stopping { generation } if generation == lease.generation => {
                return Err(BackendError::new(
                    ErrorCode::Stopping,
                    "actual runtime is stopping",
                ));
            }
            AgentStatus::Stopping { .. } => {
                return Err(BackendError::new(
                    ErrorCode::StaleGeneration,
                    "actual stopping generation changed",
                ));
            }
            AgentStatus::NotRunning => {
                return Err(BackendError::new(
                    ErrorCode::NotRunning,
                    "actual runtime disappeared",
                ));
            }
        }
        self.validate_capability(id, Capability::ExtensionUi)
            .map_err(|error| BackendError::new(ErrorCode::Unsupported, error.to_string()))?;
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "extension request expired",
            ));
        }
        let sent = runtime.extension_response_typed(id, response);
        drop(runtime);
        let result = sent.map_err(|error| {
            let code = match error {
                AgentCommandError::NotRunning { .. } | AgentCommandError::Disconnected { .. } => {
                    ErrorCode::NotRunning
                }
                AgentCommandError::Stopping { .. } => ErrorCode::Stopping,
                AgentCommandError::Backpressure { .. } => ErrorCode::Backpressure,
                AgentCommandError::Unsupported { .. } => ErrorCode::Unsupported,
                AgentCommandError::InvalidCommand | AgentCommandError::Rejected { .. } => {
                    ErrorCode::InvalidInput
                }
            };
            BackendError::new(code, format!("{error:?}"))
        });
        if result.is_ok() {
            self.mark_bounded_poll_ready();
        }
        result
    }
}
