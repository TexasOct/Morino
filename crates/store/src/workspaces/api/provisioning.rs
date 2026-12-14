//! Blocking trusted-backend reservation port; deliberately not Backend/wire API.
use octarium_api::{
    BackendError, ErrorCode,
    workspace::{
        drafts::{WorkspaceDraftAgent, WorkspaceProvisioningId},
        provisioning::{
            WorkspaceDispatchArmed, WorkspaceProvisioningClient, WorkspaceReservationPreflight,
            WorkspaceReservationRecord, WorkspaceReservationRequest,
        },
    },
};
use octarium_sync::PoisonExt;

use super::WorkspaceRegistryAdapter;

/// Only the call whose new marker received a durable write acknowledgment wins.
/// Observation, duplicate admission, token drop and restart never recreate it.
#[derive(Debug)]
#[must_use]
pub enum WorkspaceDispatchAdmission {
    Won(WorkspaceDispatchWinner),
    AlreadyArmed(WorkspaceDispatchArmed),
}

/// Non-Clone, non-serializable dispatch-slot custody. Private fields prevent
/// reconstruction from a persisted record. This is not a runtime lease or a
/// native delivery result; a future executor must consume it and independently
/// fence its retained service/member/runtime before any external effect.
#[must_use]
pub struct WorkspaceDispatchWinner {
    source: WorkspaceRegistryAdapter,
    generation: String,
    reservation: Box<WorkspaceReservationRecord>,
    armed: WorkspaceDispatchArmed,
}
impl WorkspaceDispatchWinner {
    pub fn generation(&self) -> &str {
        &self.generation
    }
    pub fn reservation(&self) -> &WorkspaceReservationRecord {
        &self.reservation
    }
    pub fn armed(&self) -> &WorkspaceDispatchArmed {
        &self.armed
    }

    /// Consume this call-local winner under its ORIGINAL registry authority.
    ///
    /// This is a blocking trusted-worker operation: it rereads the activated
    /// documents and MUST NOT run on a UI or service event pump. The callback
    /// must be bounded and nonblocking, must not re-enter registry/activation
    /// IO, and must independently fence its retained service and runtime lease.
    /// Cooperative registry writers in this process are excluded through the
    /// callback; the existing exclusive cross-process registry-owner premise
    /// still applies.
    ///
    /// Refusal, callback error or panic still consumes the winner; the durable
    /// marker is never cleared and no retry permission is returned. An Ok value
    /// is only the callback's result, not proof of native acceptance/durability.
    pub fn with_current_member<T>(
        self,
        dispatch: impl FnOnce(&WorkspaceReservationRecord) -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        self.with_member(dispatch)
    }

    /// The trusted transport owner receives recording custody only from this
    /// consuming, live-fenced send. It must retain it until an exact positive
    /// native response; neither transport admission nor the serialized facts
    /// authorize recording. No IO may be performed by the bounded callback.
    pub fn with_current_member_recording(
        self,
        lease: octarium_api::identity::RuntimeLease,
        dispatch: impl FnOnce(&WorkspaceReservationRecord) -> Result<String, BackendError>,
    ) -> Result<WorkspaceNativeAckRecorder, BackendError> {
        if lease.session != self.reservation.destination
            || lease.service.backend != lease.session.workspace.backend
            || lease.service.epoch == 0
            || lease.generation == 0
        {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "invalid original dispatch lease",
            ));
        }
        let request_id = self.with_member(dispatch)?;
        if request_id.is_empty()
            || request_id.len() > 4096
            || request_id.chars().any(char::is_control)
        {
            return Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "invalid original transport receipt",
            ));
        }
        Ok(WorkspaceNativeAckRecorder {
            source: self.source,
            generation: self.generation,
            reservation: self.reservation,
            armed: self.armed,
            lease,
            request_id,
        })
    }

    fn with_member<T>(
        &self,
        dispatch: impl FnOnce(&WorkspaceReservationRecord) -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        let guard = self.source.state.lock().map_err(|_| {
            BackendError::new(ErrorCode::WorkerFailed, "registry ownership is poisoned")
        })?;
        let _write_guard = crate::persistence::SPLIT_STORE_WRITE_LOCK
            .write()
            .map_err(|_| {
                BackendError::new(ErrorCode::WriteFailed, "split-state write lock is poisoned")
            })?;
        if guard.generation != self.generation {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "dispatch registry generation changed",
            ));
        }
        let current = self.source.read_current(&self.generation)?;
        if !current
            .provisioning
            .iter()
            .any(|record| record == self.reservation.as_ref())
            || !current.provisioning_dispatch.contains(&self.armed)
        {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "dispatch original or marker no longer matches",
            ));
        }
        current
            .validate_workspace_dispatch_member(&self.reservation)
            .map_err(super::backend_state_error)?;
        dispatch(&self.reservation)
    }
}
impl std::fmt::Debug for WorkspaceDispatchWinner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceDispatchWinner")
            .field("generation", &self.generation)
            .field("armed", &self.armed)
            .finish_non_exhaustive()
    }
}

/// Original-adapter-bound, non-Clone and non-serializable recording custody.
/// Minted only by a newly won, live-fenced transport callback. This is NOT proof
/// of native acceptance: the trusted service must correlate a positive native
/// response before consuming it. Never expose it through a wire/client facade.
#[must_use]
pub struct WorkspaceNativeAckRecorder {
    source: WorkspaceRegistryAdapter,
    generation: String,
    reservation: Box<WorkspaceReservationRecord>,
    armed: WorkspaceDispatchArmed,
    lease: octarium_api::identity::RuntimeLease,
    request_id: String,
}
impl std::fmt::Debug for WorkspaceNativeAckRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceNativeAckRecorder")
            .field("armed", &self.armed)
            .finish_non_exhaustive()
    }
}
impl WorkspaceNativeAckRecorder {
    pub fn lease(&self) -> &octarium_api::identity::RuntimeLease {
        &self.lease
    }
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// Blocking trusted-worker operation AFTER exact positive native acceptance.
    /// An error may mean the durable write committed; it never permits replay.
    /// No current member fence: this immutable history must survive later removal.
    pub fn record(
        self,
        opening_incarnation: u64,
    ) -> Result<octarium_api::workspace::provisioning::WorkspaceNativeAckReceipt, BackendError>
    {
        self.source.mutate(|state| {
            if state.generation != self.generation {
                return Err(crate::persistence::BackendStateError::InvalidGeneration);
            }
            state.record_workspace_native_ack(
                &self.reservation,
                &self.armed,
                &self.lease,
                opening_incarnation,
                &self.request_id,
            )
        })
    }
}

impl WorkspaceRegistryAdapter {
    /// Historical native response, never current execution permission. Missing
    /// after uncertain IO does not authorize another send or another arm.
    pub fn workspace_native_ack(
        &self,
        client: &WorkspaceProvisioningClient,
        operation: &WorkspaceProvisioningId,
    ) -> Result<
        Option<octarium_api::workspace::provisioning::WorkspaceNativeAckReceipt>,
        BackendError,
    > {
        let guard = self.state.lock_or_recover();
        let _write_guard = crate::persistence::SPLIT_STORE_WRITE_LOCK
            .read()
            .map_err(|_| {
                BackendError::new(ErrorCode::WriteFailed, "split-state write lock is poisoned")
            })?;
        Ok(self
            .read_current(&guard.generation)?
            .provisioning_native_acks
            .into_iter()
            .find(|receipt| {
                &receipt.armed.client == client && &receipt.armed.operation == operation
            }))
    }

    /// Requires the existing exclusive registry-owner premise: independent
    /// processes must not write this generation concurrently. The shared mutex
    /// serializes adapters in THIS process only, not cross-process authority.
    ///
    /// Persist the original and exact resources in one adapter transaction.
    /// All returns are reservation facts only: none grant Execute. Exact retry
    /// rereads the original even when policy later becomes unavailable.
    ///
    /// Trusted policy runs without either registry lock, so it may read a
    /// snapshot or re-enter read-only discovery. Those observations are not
    /// authority: the committing transaction revalidates backend/project/
    /// destination/duplicate/conflict/capacity after the callback returns.
    pub fn reserve_workspace_original(
        &self,
        request: WorkspaceReservationRequest,
        preflight: &dyn WorkspaceReservationPreflight,
    ) -> Result<WorkspaceReservationRecord, BackendError> {
        self.reserve_with_checkout(request, preflight, |_| {
            Err(BackendError::new(
                ErrorCode::Unsupported,
                "managed checkout requires a daemon allocator",
            ))
        })
        .map(|(record, _)| record)
    }

    /// Run the daemon allocator outside registry locks after policy validation.
    /// The flag reports whether this call committed a new destination. A losing
    /// allocator owns cleanup of its own unused checkout.
    pub fn reserve_with_checkout(
        &self,
        request: WorkspaceReservationRequest,
        preflight: &dyn WorkspaceReservationPreflight,
        allocate: impl FnOnce(&str) -> Result<std::path::PathBuf, BackendError>,
    ) -> Result<(WorkspaceReservationRecord, bool), BackendError> {
        // Exact retained originals are historical reads, not live-resource
        // authority, and never depend on current host policy.
        if let Some(record) =
            self.workspace_reservation(&request.client, &request.intent.operation)?
        {
            return if record.original == request {
                Ok((record, false))
            } else {
                Err(BackendError::new(
                    ErrorCode::Rejected,
                    "reservation original conflicts with retained record",
                ))
            };
        }
        request.validate()?;
        let WorkspaceDraftAgent::Session { agent } = &request.intent.target.agent else {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "terminal reservation is not implemented",
            ));
        };
        if let Err(error) = preflight.validate_session(
            agent,
            &request.intent.target.settings,
            &request.intent.payload,
        ) {
            // Another identical admission may have committed while this
            // side-effect-free policy ran. Its retained original is still a
            // read, independent of the policy available to this observer.
            return match self.workspace_reservation(&request.client, &request.intent.operation)? {
                Some(record) if record.original == request => Ok((record, false)),
                Some(_) => Err(BackendError::new(
                    ErrorCode::Rejected,
                    "reservation original conflicts with retained record",
                )),
                None => Err(error),
            };
        }
        let checkout = request
            .intent
            .target
            .worktree_base
            .as_deref()
            .map(allocate)
            .transpose()?;
        self.mutate_inner(|state| {
            let before = state.provisioning.len();
            let record = state.reserve_workspace_original(request, checkout)?;
            if before == state.provisioning.len() {
                Ok(super::RegistryMutation::Unchanged((record, false)))
            } else {
                Ok(super::RegistryMutation::Written((record, true)))
            }
        })
    }

    /// Trusted blocking dispatch-slot admission. The exact reserved record and
    /// current membership/epoch/agent are checked in the same durable transaction.
    /// Only a successful NEW write acknowledgment creates a winner. Any write
    /// error is uncertain and supplies no custody: callers must not automatically
    /// retry, even if a later read reports no marker. Dropping a winner does not
    /// clear the marker. No startup, handoff or Send occurs here.
    pub fn arm_workspace_dispatch(
        &self,
        expected: &WorkspaceReservationRecord,
    ) -> Result<WorkspaceDispatchAdmission, BackendError> {
        expected.validate()?;
        let (generation, armed, won) = self.mutate(|state| {
            let generation = state.generation.clone();
            let (armed, won) = state.arm_workspace_dispatch(expected)?;
            Ok((generation, armed, won))
        })?;
        if !won {
            return Ok(WorkspaceDispatchAdmission::AlreadyArmed(armed));
        }
        Ok(WorkspaceDispatchAdmission::Won(WorkspaceDispatchWinner {
            source: self.clone(),
            generation,
            reservation: Box::new(expected.clone()),
            armed,
        }))
    }

    /// Historical read only. Missing is not permission to execute or retry an
    /// uncertain arm; an existing marker means unknown execution, not nondelivery.
    pub fn workspace_dispatch_armed(
        &self,
        client: &WorkspaceProvisioningClient,
        operation: &WorkspaceProvisioningId,
    ) -> Result<Option<WorkspaceDispatchArmed>, BackendError> {
        let guard = self.state.lock_or_recover();
        let _write_guard = crate::persistence::SPLIT_STORE_WRITE_LOCK
            .read()
            .map_err(|_| {
                BackendError::new(ErrorCode::WriteFailed, "split-state write lock is poisoned")
            })?;
        Ok(self
            .read_current(&guard.generation)?
            .provisioning_dispatch
            .into_iter()
            .find(|armed| &armed.client == client && &armed.operation == operation))
    }

    /// Exact original observation. Missing after an uncertain write never
    /// authorizes a different proposal, execution, or automatic reconciliation.
    pub fn workspace_reservation(
        &self,
        client: &WorkspaceProvisioningClient,
        operation: &WorkspaceProvisioningId,
    ) -> Result<Option<WorkspaceReservationRecord>, BackendError> {
        let guard = self.state.lock_or_recover();
        let _write_guard = crate::persistence::SPLIT_STORE_WRITE_LOCK
            .read()
            .map_err(|_| {
                BackendError::new(ErrorCode::WriteFailed, "split-state write lock is poisoned")
            })?;
        Ok(self
            .read_current(&guard.generation)?
            .provisioning
            .into_iter()
            .find(|r| &r.original.client == client && &r.original.intent.operation == operation))
    }
}
