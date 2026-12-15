//! Capability and lifecycle validation predicates for command admission.

use std::sync::TryLockError;

use octarium_agent_protocol::SessionIntent;
use octarium_api::{BackendError, ErrorCode, identity::RuntimeLease};

use super::{CaptureAttemptError, InspectionAttemptError, RuntimeAdapter, RuntimeService};
use crate::{domain::SessionId, runtime::RuntimeCommandError};

impl<A: RuntimeAdapter + 'static> RuntimeService<A> {
    /// Revalidates a caller-supplied lease against the owned generation. A stale
    /// service epoch, workspace or generation cannot satisfy a release receipt.
    pub fn validate_lease(&self, lease: &RuntimeLease) -> Result<(), octarium_api::BackendError> {
        let current = self.lease(&lease.session.session).ok_or_else(|| {
            octarium_api::BackendError::new(
                octarium_api::ErrorCode::NotRunning,
                "no generation is attached for this session",
            )
        })?;
        lease.validate_current(&current)
    }

    /// Check static implementation support before startup, custody changes or
    /// transport. Direct hosts without a profile retain adapter-owned refusal;
    /// absence is not advertised as support to clients.
    pub fn validate_intent(
        &self,
        id: &SessionId,
        intent: &SessionIntent,
    ) -> Result<(), RuntimeCommandError> {
        intent.validate_command_target(self.session_profile(id).map_or_else(
            octarium_agent_protocol::AgentCapabilities::none,
            |profile| profile.capabilities(),
        ))?;
        match intent.required_capability() {
            Some(capability) => self.validate_capability(id, capability),
            None => Ok(()),
        }
    }

    pub(super) fn validate_capability(
        &self,
        id: &SessionId,
        capability: octarium_agent_protocol::Capability,
    ) -> Result<(), RuntimeCommandError> {
        if let Some(profile) = self.session_profile(id)
            && !profile.capabilities().supports(capability)
        {
            return Err(RuntimeCommandError::Unsupported { capability });
        }
        Ok(())
    }

    pub fn queue_control_pending(&self, id: &SessionId) -> bool {
        self.queue_physical
            .iter()
            .any(|p| &p.lease.session.session == id && !p.pending.is_empty())
            || self
                .sessions
                .get(id)
                .is_some_and(|owned| owned.host.queue_control_deadline.is_some())
    }

    /// Eligibility uses service-owned close, release and idle-release intent.
    pub fn extension_lifecycle_open(&self, id: &SessionId) -> bool {
        self.sessions.get(id).is_some_and(|owned| {
            owned.close_open
                && owned.host.quarantined.is_none()
                && owned.host.idle_release_generation.is_none()
                && !self.release_in_flight(id)
        })
    }

    /// Validate without dispatching. Only mutex contention is retryable; adapter
    /// refusals, including Busy, remain definite operation outcomes.
    pub fn try_validate_subagent_action(
        &self,
        id: &SessionId,
        action: &octarium_agent_protocol::SubagentAction,
    ) -> Result<(), InspectionAttemptError> {
        let mut runtime = self.runtime.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => InspectionAttemptError::MutexWouldBlock,
            TryLockError::Poisoned(_) => InspectionAttemptError::Refused(BackendError::new(
                ErrorCode::WorkerFailed,
                "inspection runtime lock poisoned",
            )),
        })?;
        runtime
            .subagents()
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Unsupported,
                    "active subagent transport unavailable",
                )
            })?
            .validate(id, action)
            .map_err(|error| {
                BackendError::new(
                    if matches!(error, RuntimeCommandError::Unsupported { .. }) {
                        ErrorCode::Unsupported
                    } else {
                        ErrorCode::InvalidInput
                    },
                    error.to_string(),
                )
                .into()
            })
    }

    pub(crate) fn validate_queue_lifecycle(
        &self,
        lease: &RuntimeLease,
    ) -> Result<(), BackendError> {
        self.try_validate_queue_lifecycle(lease)
            .map_err(|error| match error {
                CaptureAttemptError::MutexWouldBlock => {
                    BackendError::new(ErrorCode::Busy, "runtime ownership is contended")
                }
                CaptureAttemptError::Draining { .. } => BackendError::new(
                    ErrorCode::Stopping,
                    "runtime exit is draining terminal events",
                ),
                CaptureAttemptError::Refused(error) => error,
            })
    }

    pub fn try_validate_queue_lifecycle(
        &self,
        lease: &RuntimeLease,
    ) -> Result<(), CaptureAttemptError> {
        self.validate_lease(lease)?;
        let id = &lease.session.session;
        let owned = &self.sessions[id];
        if !owned.close_open || owned.host.quarantined.is_some() || self.release_in_flight(id) {
            return Err(BackendError::new(ErrorCode::Stopping, "runtime lifecycle changed").into());
        }
        self.try_release_capture(id)?;
        Ok(())
    }

    /// Only an explicitly non-queuing agent may skip clear and queue custody.
    /// An absent profile keeps the legacy adapter-owned admission policy.
    pub fn stop_requires_queue_clear(&self, id: &SessionId) -> bool {
        use octarium_agent_protocol::Capability;
        self.session_profile(id).is_none_or(|profile| {
            [
                Capability::QueueControl,
                Capability::QueueSteering,
                Capability::QueueFollowUp,
            ]
            .into_iter()
            .any(|capability| profile.capabilities().supports(capability))
        })
    }
}
