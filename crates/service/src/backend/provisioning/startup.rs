//! Fresh Pathless admission and retained-owner startup for one reserved original.
//! This is a local consuming continuation, never a query-then-Open sequence.

use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError, TrySendError},
    },
    time::Instant,
};

use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_api::{
    BackendError, ErrorCode,
    commands::{InitialModel, ModelChoice, SessionInitialState, ThinkingChoice},
    identity::{RuntimeLease, ServiceId, SessionKey},
    workspace::provisioning::WorkspaceReservationRecord,
};
use octarium_store::workspaces::WorkspaceDispatchWinner;

use super::{ACK_DEADLINE, Destination, Intake, ReservedPromptAcceptance, unknown};
use crate::backend::{LocalBackend, LocalBackendWorker, lifecycle};
use crate::domain::SessionId;
use crate::sessions::resource::RetainedOwner;

pub(in crate::backend) struct Starting {
    intake: Intake,
    owner: RetainedOwner,
    attachment: Receiver<Result<RuntimeLease, BackendError>>,
    lease: Option<RuntimeLease>,
}

impl Starting {
    #[cfg(test)]
    pub(super) fn expire_for_test(&mut self) {
        self.intake.deadline = Instant::now();
    }
}

impl LocalBackend {
    /// Consume a new durable winner and admit its fresh Pathless owner on the
    /// service worker. An already retained destination is refused, not joined.
    /// The same original owns opening, startup, settled settings and native ACK.
    /// This local seam does not provide durable acceptance or a wire executor.
    pub fn start_reserved_prompt(
        &self,
        expected_service: &ServiceId,
        winner: WorkspaceDispatchWinner,
    ) -> Result<ReservedPromptAcceptance, BackendError> {
        self.inner
            .identity
            .service
            .validate_service(expected_service)?;
        if winner.reservation().destination.workspace != self.inner.workspace {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "reserved destination is not this workspace service",
            ));
        }
        let admission = self
            .inner
            .admission
            .try_lock()
            .map_err(lifecycle::lock_error)?;
        admission.require_active()?;
        let sender = &self.inner.reserved_ingress;
        let seat = sender.reserve_seat()?;
        let (completion, observer) = mpsc::channel();
        sender
            .queue
            .try_send(Intake {
                destination: Destination::Fresh,
                winner,
                completion,
                deadline: Instant::now() + crate::sessions::service::START_TIMEOUT + ACK_DEADLINE,
                seat,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => {
                    BackendError::new(ErrorCode::Backpressure, "reserved intake is full")
                }
                TrySendError::Disconnected(_) => {
                    BackendError::new(ErrorCode::Closed, "reserved intake is closed")
                }
            })?;
        Ok(ReservedPromptAcceptance(observer))
    }
}

fn validate_record(record: &WorkspaceReservationRecord) -> Result<(), BackendError> {
    record.validate()?;
    if record.effective_agent != "pi"
        || record.effective_settings.model.is_none()
        || record.effective_settings.thinking.is_none()
    {
        return Err(BackendError::new(
            ErrorCode::Unsupported,
            "reserved startup requires explicit Pi settings",
        ));
    }
    record.original.intent.payload.first_prompt_images()?;
    Ok(())
}

fn selection_matches(
    selection: &octarium_agent_protocol::RecordedSelection,
    record: &WorkspaceReservationRecord,
) -> bool {
    selection.model.as_ref().is_some_and(|model| {
        record
            .effective_settings
            .model
            .as_ref()
            .is_some_and(|expected| model.provider == expected.provider && model.id == expected.id)
    }) && selection.thinking.as_ref().is_some_and(|thinking| {
        !matches!(thinking, octarium_agent_protocol::ThinkingLevel::Unknown(_))
            && record.effective_settings.thinking.as_deref() == Some(thinking.as_str())
    })
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn reserved_start_pending(&self, id: &SessionId) -> bool {
        self.state
            .sessions
            .reserved_starts
            .iter()
            .any(|starting| starting.intake.winner.reservation().destination.session == *id)
    }

    /// Check immediately before the shared runtime-intent path captures argv.
    /// An unrelated settings mutation cannot become this original's startup.
    pub(in crate::backend) fn validate_reserved_start_selection(
        &self,
        key: &SessionKey,
    ) -> Result<(), BackendError> {
        let Some(starting) = self
            .state
            .sessions
            .reserved_starts
            .iter()
            .find(|starting| starting.intake.winner.reservation().destination == *key)
        else {
            return Err(BackendError::new(
                ErrorCode::Cancelled,
                "reserved startup custody ended",
            ));
        };
        if Instant::now() >= starting.intake.deadline
            || !selection_matches(
                &self.startup_selection(&key.session),
                starting.intake.winner.reservation(),
            )
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "reserved startup settings changed or expired",
            ));
        }
        Ok(())
    }

    pub(super) fn admit_reserved_startup(&mut self, intake: Intake) {
        let result = (|| {
            let inner = Arc::clone(&self.inner);
            let admission = inner.admission.try_lock().map_err(lifecycle::lock_error)?;
            admission.require_active()?;
            if self.state.services.runtime.retirement_started() {
                return Err(lifecycle::closed());
            }
            if Instant::now() >= intake.deadline {
                return Err(BackendError::new(
                    ErrorCode::DeadlineExceeded,
                    "reserved startup expired before opening",
                ));
            }
            let record = intake.winner.reservation();
            validate_record(record)?;
            let key = &record.destination;
            self.validate_session(key)?;
            // Both this absence check and opening execute on the sole worker.
            // Never borrow an existing SavedFile/Discovered/canonical owner.
            if self.is_open(&key.session)
                || self.state.services.runtime.is_open(&key.session)
                || self.reserved_start_pending(&key.session)
                || self
                    .state
                    .sessions
                    .runtime_intents
                    .contains_key(&key.session)
            {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "reserved destination already has an owner or native identity",
                ));
            }
            let model = record
                .effective_settings
                .model
                .as_ref()
                .expect("validated model");
            self.open_reserved_session(
                key.clone(),
                SessionInitialState {
                    agent: Some(record.effective_agent.clone()),
                    model: Some(InitialModel {
                        identity: ModelChoice::new(&model.provider, &model.id),
                        name: model.id.clone(),
                        reasoning: false,
                    }),
                    thinking: record
                        .effective_settings
                        .thinking
                        .clone()
                        .map(ThinkingChoice),
                    ..Default::default()
                },
                record.membership_epoch,
            )?;
            let owner = self.state.sessions.sessions[&key.session].retained_owner();
            Ok((key.clone(), owner))
        })();
        match result {
            Ok((key, owner)) => {
                let (completion, attachment) = mpsc::channel();
                let deadline = intake.deadline;
                self.state.sessions.reserved_starts.push(Starting {
                    intake,
                    owner,
                    attachment,
                    lease: None,
                });
                self.admit_reserved_runtime_intent(key, deadline, completion);
            }
            Err(error) => {
                let _ = intake.completion.send(Err(error));
            }
        }
    }

    pub(super) fn advance_reserved_startups(&mut self) {
        let originals = std::mem::take(&mut self.state.sessions.reserved_starts);
        for mut original in originals {
            let key = original.intake.winner.reservation().destination.clone();
            let result = (|| {
                if Instant::now() >= original.intake.deadline {
                    return Err(BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        "reserved startup deadline exceeded",
                    ));
                }
                self.validate_session(&key)?;
                let resource = self.state.sessions.get(&key.session).ok_or_else(|| {
                    BackendError::new(ErrorCode::NotOpen, "reserved startup owner is absent")
                })?;
                if !original.owner.same_owner(&resource.retained_owner())
                    || self.prompt_prepared(&key)
                {
                    return Err(BackendError::new(
                        ErrorCode::StaleRevision,
                        "reserved startup owner changed or is prepared",
                    ));
                }
                if let Some(failure) = &resource.settings.failure {
                    return Err(BackendError::new(
                        ErrorCode::Rejected,
                        failure.detail.clone(),
                    ));
                }
                if original.lease.is_none() {
                    match original.attachment.try_recv() {
                        Ok(Ok(lease)) => original.lease = Some(lease),
                        Ok(Err(error)) => return Err(error),
                        Err(TryRecvError::Empty) => return Ok(false),
                        Err(TryRecvError::Disconnected) => {
                            return Err(unknown("reserved startup observer ended"));
                        }
                    }
                }
                let lease = original.lease.as_ref().expect("attachment received");
                self.validate_lease(lease)?;
                if resource.runtime_generation() != Some(lease.generation) {
                    return Err(BackendError::new(
                        ErrorCode::StaleGeneration,
                        "reserved startup attachment changed",
                    ));
                }
                if !self.prompt_reads_ready(&key)?
                    || resource.settings.operation.is_some()
                    || !resource.settings.runtime_confirmed
                    || !resource.settings.synchronized
                {
                    return Ok(false);
                }
                if !selection_matches(
                    &resource.settings.startup_selection(),
                    original.intake.winner.reservation(),
                ) {
                    return Err(BackendError::new(
                        ErrorCode::StaleRevision,
                        "reserved confirmed settings differ from original",
                    ));
                }
                Ok(true)
            })();
            match result {
                Ok(false) => self.state.sessions.reserved_starts.push(original),
                Ok(true) => {
                    let Some(opening) = self.state.sessions.opening.snapshot(&key.session) else {
                        self.reject_reserved_start(
                            original,
                            unknown("reserved opening disappeared"),
                        );
                        continue;
                    };
                    original.intake.destination = Destination::Attached {
                        lease: original.lease.expect("settled attachment"),
                        incarnation: opening.incarnation,
                    };
                    self.admit_reserved_dispatch(original.intake, Some(original.owner));
                }
                Err(error) => self.reject_reserved_start(original, error),
            }
        }
    }

    /// Only the actual captured owner may surrender its startup/runtime. A close
    /// preparation keeps its existing commit/cancel custody; never bypass it.
    pub(in crate::backend) fn cancel_reserved_start_owner(
        &mut self,
        key: &SessionKey,
        owner: &RetainedOwner,
        error: &BackendError,
    ) -> Result<(), BackendError> {
        self.cancel_reserved_runtime_intent(key, owner, error);
        if !self
            .state
            .sessions
            .get(&key.session)
            .is_some_and(|resource| owner.same_owner(&resource.retained_owner()))
        {
            return Ok(());
        }
        self.state.services.runtime.retire_prompt(&key.session);
        if self.prompt_prepared(key) {
            return Ok(());
        }
        let generation = self.state.services.runtime.generation(&key.session);
        self.state
            .services
            .runtime
            .close_session(&key.session, generation);
        self.remove_session(&key.session)
    }

    fn reject_reserved_start(&mut self, original: Starting, mut error: BackendError) {
        let key = &original.intake.winner.reservation().destination;
        if let Err(cleanup) = self.cancel_reserved_start_owner(key, &original.owner, &error) {
            error.detail = format!(
                "{}; reserved owner cleanup: {}",
                error.detail, cleanup.detail
            );
        }
        let _ = original.intake.completion.send(Err(error));
    }

    pub(super) fn retire_reserved_startups(&mut self) {
        let originals = std::mem::take(&mut self.state.sessions.reserved_starts);
        for original in originals {
            self.reject_reserved_start(original, lifecycle::closed());
        }
    }
}
