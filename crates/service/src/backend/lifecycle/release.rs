//! Original release completions, captured authority and committed progress.
use std::{collections::HashMap, time::Instant};

use octarium_api::{
    BackendError, Command, CommandResult, ErrorCode,
    identity::{PreparationToken, RequestId, RuntimeLease, SessionKey},
    requests::{RequestPhase, RetainedOutcome},
};

use crate::backend::{
    LocalBackendWorker, queue::completion::CommandCompletion, state::WorkspaceReleasePreparation,
};
use crate::domain::SessionId;
use crate::domain::SessionSummary;
use crate::sessions::service::CaptureAttemptError;
use crate::sessions::service::ReleaseCapture;
use crate::sessions::service::ReleaseOwnership;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_domain::session::presentation::ClosePhase;

pub(in crate::backend) enum CloseReleaseDraft {
    Committed(RuntimeLease),
    Prepared {
        capture: Box<SessionCapture>,
        generation: Option<u64>,
    },
}

#[derive(Clone)]
pub(in crate::backend) struct SessionCapture {
    pub(in crate::backend) key: SessionKey,
    epoch: Option<u64>,
    source_revision: u64,
    summary: SessionSummary,
    runtime: ReleaseCapture,
    phase: ClosePhase,
    context: u64,
}

impl SessionCapture {
    pub(in crate::backend) fn opening_epoch(&self) -> Option<u64> {
        self.epoch
    }
}

/// Logical authority only; no fabricated physical runtime status.
#[derive(Clone, PartialEq)]
pub(in crate::backend) struct SessionWitness {
    pub(in crate::backend) key: SessionKey,
    epoch: Option<u64>,
    source_revision: u64,
    summary: SessionSummary,
    ownership: ReleaseOwnership,
    phase: ClosePhase,
    context: u64,
    settings: Option<(crate::sessions::resource::settings::SettingsStage, Instant)>,
    preparations: Vec<u64>,
    prompt: Option<u64>,
    retained_work: bool,
}

impl SessionWitness {
    pub(super) fn reconciles_drained_generation(&self, actual: &Self, expected_gen: u64) -> bool {
        self.key == actual.key
            && self
                .ownership
                .reconciles_drained_generation(&actual.ownership, expected_gen)
            && actual.epoch == self.epoch
            && actual.phase == self.phase
            && actual.preparations == self.preparations
            && actual.prompt == self.prompt
    }
}

struct PendingRelease {
    lease: RuntimeLease,
    close: Option<SessionCapture>,
    observers: Vec<CommandCompletion>,
    result: Option<Result<CommandResult, BackendError>>,
}

#[derive(Default)]
pub(in crate::backend) struct ReleaseState {
    sessions: HashMap<(SessionId, u64), PendingRelease>,
    closes: HashMap<
        u64,
        (
            PreparationToken,
            RuntimeLease,
            Option<octarium_api::SessionCloseOwner>,
        ),
    >,
}

impl ReleaseState {
    pub(in crate::backend) fn close_owner(
        &self,
        token: &PreparationToken,
    ) -> Option<&Option<octarium_api::SessionCloseOwner>> {
        self.closes
            .get(&token.sequence)
            .filter(|(original, _, _)| original == token)
            .map(|(_, _, owner)| owner)
    }

    pub(in crate::backend) fn close_committed(&self, token: &PreparationToken) -> bool {
        self.closes.contains_key(&token.sequence)
    }
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn session_preparations(&self, key: &SessionKey) -> Vec<u64> {
        let mut preparations: Vec<_> = self
            .state
            .lifecycle
            .session_closes
            .iter()
            .filter(|(_, p)| p.session == *key)
            .map(|(id, _)| *id)
            .collect();
        preparations.extend(
            self.state
                .lifecycle
                .workspace_releases
                .iter()
                .filter(|(_, p)| p.workspace == key.workspace && p.terminal.is_none())
                .map(|(id, _)| *id),
        );
        preparations.sort_unstable();
        preparations
    }

    pub(in crate::backend) fn preparation_witness(
        &self,
        key: &SessionKey,
    ) -> Result<SessionWitness, BackendError> {
        self.validate_session(key)?;
        let resource = self
            .state
            .sessions
            .sessions
            .get(&key.session)
            .ok_or_else(|| release_error(key, ErrorCode::NotOpen, "session is not retained"))?;
        Ok(SessionWitness {
            key: key.clone(),
            epoch: self
                .state
                .sessions
                .opening
                .open_epochs
                .get(&key.session)
                .copied(),
            source_revision: resource.transcript_revision().sources,
            summary: resource.summary().clone(),
            ownership: self
                .state
                .services
                .runtime
                .release_ownership(&key.session)?,
            phase: resource.close_phase(),
            context: resource.settings.context,
            settings: resource
                .settings
                .operation
                .as_ref()
                .map(|op| (op.stage, op.deadline)),
            preparations: self.session_preparations(key),
            prompt: self.preparation_prompt_version(&key.session),
            retained_work: resource.has_retained_work(),
        })
    }

    pub(in crate::backend) fn try_capture_release_session(
        &self,
        key: &SessionKey,
    ) -> Result<SessionCapture, CaptureAttemptError> {
        self.validate_session(key)?;
        // A queued start can be captured and retired. A factory holding the
        // runtime mutex cannot provide that proof until its original job settles.
        match self.try_recapture_release_session(key) {
            Err(CaptureAttemptError::MutexWouldBlock)
                if self.state.services.runtime.is_starting(&key.session) =>
            {
                Err(release_error(
                    key,
                    ErrorCode::Starting,
                    "session start owns preparation admission",
                )
                .into())
            }
            capture => capture,
        }
    }

    fn try_recapture_release_session(
        &self,
        key: &SessionKey,
    ) -> Result<SessionCapture, CaptureAttemptError> {
        self.validate_session(key)?;
        let resource = self
            .state
            .sessions
            .sessions
            .get(&key.session)
            .ok_or_else(|| release_error(key, ErrorCode::NotOpen, "session is not retained"))?;
        let runtime = self
            .state
            .services
            .runtime
            .try_release_capture(&key.session)
            .map_err(|error| match error {
                CaptureAttemptError::MutexWouldBlock => CaptureAttemptError::MutexWouldBlock,
                CaptureAttemptError::Draining { generation, status } => {
                    CaptureAttemptError::Draining { generation, status }
                }
                CaptureAttemptError::Refused(mut error) => {
                    error.resource = Some(Box::new(octarium_api::identity::ResourceKey::Session(
                        key.clone(),
                    )));
                    CaptureAttemptError::Refused(error)
                }
            })?;
        Ok(SessionCapture {
            key: key.clone(),
            epoch: self
                .state
                .sessions
                .opening
                .open_epochs
                .get(&key.session)
                .copied(),
            source_revision: resource.transcript_revision().sources,
            summary: resource.summary().clone(),
            runtime,
            phase: resource.close_phase(),
            context: resource.settings.context,
        })
    }

    pub(in crate::backend) fn capture_release_session(
        &self,
        key: &SessionKey,
    ) -> Result<SessionCapture, BackendError> {
        self.validate_session(key)?;
        let resource = self
            .state
            .sessions
            .sessions
            .get(&key.session)
            .ok_or_else(|| release_error(key, ErrorCode::NotOpen, "session is not retained"))?;
        let runtime = self
            .state
            .services
            .runtime
            .release_capture(&key.session)
            .map_err(|mut error| {
                if error.code == ErrorCode::Busy
                    && self.state.services.runtime.is_starting(&key.session)
                {
                    error.code = ErrorCode::Starting;
                    error.detail = "session start owns preparation admission".into();
                }
                error.resource = Some(Box::new(octarium_api::identity::ResourceKey::Session(
                    key.clone(),
                )));
                error
            })?;
        Ok(SessionCapture {
            key: key.clone(),
            epoch: self
                .state
                .sessions
                .opening
                .open_epochs
                .get(&key.session)
                .copied(),
            source_revision: resource.transcript_revision().sources,
            summary: resource.summary().clone(),
            runtime,
            phase: resource.close_phase(),
            context: resource.settings.context,
        })
    }

    /// Records preparation's own opening/prompt mutations without another
    /// runtime acquisition. Only used in the same successful prepare command;
    /// approval and commitment still recapture and validate the complete proof.
    pub(in crate::backend) fn refresh_preparation_capture(
        &self,
        mut capture: SessionCapture,
    ) -> Result<SessionCapture, BackendError> {
        let key = &capture.key;
        self.validate_session(key)?;
        let resource = self
            .state
            .sessions
            .sessions
            .get(&key.session)
            .ok_or_else(|| release_error(key, ErrorCode::NotOpen, "session is not retained"))?;
        self.state
            .services
            .runtime
            .refresh_prepared_release_capture(&key.session, &mut capture.runtime)
            .map_err(|mut error| {
                error.resource = Some(Box::new(octarium_api::identity::ResourceKey::Session(
                    key.clone(),
                )));
                error
            })?;
        capture.epoch = self
            .state
            .sessions
            .opening
            .open_epochs
            .get(&key.session)
            .copied();
        capture.source_revision = resource.transcript_revision().sources;
        capture.summary = resource.summary().clone();
        capture.phase = resource.close_phase();
        capture.context = resource.settings.context;
        Ok(capture)
    }

    pub(in crate::backend) fn validate_release_capture(
        &self,
        capture: &SessionCapture,
    ) -> Result<(), BackendError> {
        self.try_validate_release_capture(capture)
            .map_err(|error| match error {
                CaptureAttemptError::MutexWouldBlock => release_error(
                    &capture.key,
                    ErrorCode::Busy,
                    "runtime ownership is contended",
                ),
                CaptureAttemptError::Draining { .. } => release_error(
                    &capture.key,
                    ErrorCode::Stopping,
                    "runtime exit is draining terminal events",
                ),
                CaptureAttemptError::Refused(error) => error,
            })
    }

    fn try_validate_release_capture(
        &self,
        capture: &SessionCapture,
    ) -> Result<(), CaptureAttemptError> {
        // Existing close proofs must report changed startup ownership as stale,
        // rather than applying fresh preparation's Starting admission guard.
        let current = self.try_recapture_release_session(&capture.key)?;
        if current.epoch != capture.epoch
            || current.summary != capture.summary
            || current.phase != capture.phase
        {
            return Err(release_error(
                &capture.key,
                ErrorCode::StaleRevision,
                "retained session identity or opening changed",
            )
            .into());
        }
        if current.source_revision != capture.source_revision || current.context != capture.context
        {
            return Err(release_error(
                &capture.key,
                ErrorCode::StaleRevision,
                "session source or revision changed",
            )
            .into());
        }
        if current.runtime != capture.runtime {
            return Err(release_error(
                &capture.key,
                ErrorCode::StaleGeneration,
                "runtime or startup ownership changed",
            )
            .into());
        }
        Ok(())
    }

    pub(in crate::backend) fn validate_release_token(
        &self,
        token: &PreparationToken,
    ) -> Result<(), BackendError> {
        token
            .service
            .validate_service(&self.inner.identity.service)?;
        if token.sequence == 0 || token.revision != token.sequence {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "preparation revision changed",
            ));
        }
        Ok(())
    }

    pub(in crate::backend) fn validate_workspace_capture(
        &self,
        sequence: u64,
    ) -> Result<&WorkspaceReleasePreparation, BackendError> {
        let preparation = self.validate_workspace_runtime_capture(sequence)?;
        self.state
            .services
            .registry
            .with_release_authority(&preparation.registry, || Ok(()))?;
        Ok(preparation)
    }

    fn validate_workspace_runtime_capture(
        &self,
        sequence: u64,
    ) -> Result<&WorkspaceReleasePreparation, BackendError> {
        let preparation = self
            .state
            .lifecycle
            .workspace_releases
            .get(&sequence)
            .ok_or_else(|| {
                BackendError::new(ErrorCode::NotFound, "workspace preparation is not retained")
            })?;
        if preparation.committed {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "workspace release is committed",
            ));
        }
        if preparation.captures.len() != self.state.sessions.sessions.len() {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "workspace session membership changed",
            ));
        }
        for capture in &preparation.captures {
            self.validate_release_capture(capture)?;
        }
        Ok(preparation)
    }

    pub(in crate::backend) fn pending_release_outcome(
        &self,
        request: &RequestId,
    ) -> Option<RetainedOutcome> {
        let session = self
            .state
            .lifecycle
            .releases
            .sessions
            .values()
            .any(|release| {
                release.result.is_none()
                    && release
                        .observers
                        .iter()
                        .any(|observer| observer.id() == request)
            });
        let workspace = self
            .state
            .lifecycle
            .workspace_releases
            .values()
            .any(|preparation| {
                preparation.terminal.is_none()
                    && preparation
                        .observers
                        .iter()
                        .any(|observer| observer.id() == request)
            });
        (session || workspace).then_some(RetainedOutcome::Pending(RequestPhase::DownstreamAccepted))
    }

    fn finish_release_observer(
        &mut self,
        completion: CommandCompletion,
        result: Result<CommandResult, BackendError>,
    ) {
        let id = completion.id().clone();
        let won = matches!(completion.complete(result.clone()), Ok(true));
        self.log_command_result(completion.id(), &result, "release", false, won);
        self.state
            .retain(id, RetainedOutcome::Command(result.map(Box::new)));
    }

    pub(in crate::backend) fn admit_release_command(
        &mut self,
        command: &Command,
        completion: CommandCompletion,
    ) -> bool {
        let result = match command {
            Command::ReleaseSession { lease } => {
                self.begin_session_release(lease.clone(), None, completion.clone())
            }
            Command::CommitSessionClose { token } => {
                self.begin_close_release(token.clone(), completion.clone())
            }
            Command::CommitWorkspaceRelease { token } => {
                self.begin_workspace_release(token.clone(), completion.clone())
            }
            _ => return false,
        };
        if let Err(error) = result {
            self.finish_release_observer(completion, Err(error));
        }
        true
    }

    fn begin_session_release(
        &mut self,
        lease: RuntimeLease,
        close: Option<SessionCapture>,
        completion: CommandCompletion,
    ) -> Result<(), BackendError> {
        self.inner
            .identity
            .service
            .validate_service(&lease.service)?;
        self.validate_session(&lease.session)?;
        let key = (lease.session.session.clone(), lease.generation);
        if let Some(release) = self.state.lifecycle.releases.sessions.get_mut(&key) {
            if release.lease != lease {
                return Err(release_error(
                    &lease.session,
                    ErrorCode::StaleGeneration,
                    "release identity changed",
                ));
            }
            if let Some(result) = release.result.clone() {
                self.state.services.runtime.validate_lease(&lease)?;
                self.finish_release_observer(completion, result);
                return Ok(());
            }
            if release.observers.len() >= crate::OUTCOME_CAPACITY {
                return Err(release_error(
                    &lease.session,
                    ErrorCode::Busy,
                    "release observer capacity reached",
                ));
            }
            if close.is_some() {
                release.close = close;
            }
            let _ = completion.downstream_accepted();
            release.observers.push(completion);
            return Ok(());
        }
        self.state.services.runtime.validate_lease(&lease)?;
        self.state.services.runtime.release_capacity(1)?;
        self.trim_release_records()?;
        self.reject_prompt(
            &lease.session.session,
            ErrorCode::Rejected,
            "session release is committed",
        );
        self.state.services.runtime.note_stop_intent(
            &lease.session.session,
            if close.is_some() {
                octarium_agent_protocol::ExitReason::SessionClosed
            } else {
                octarium_agent_protocol::ExitReason::ExplicitStop
            },
        );
        self.state
            .services
            .runtime
            .stop_generation(lease.session.session.clone(), lease.generation);
        let _ = completion.downstream_accepted();
        self.state.lifecycle.releases.sessions.insert(
            key,
            PendingRelease {
                lease,
                close,
                observers: vec![completion],
                result: None,
            },
        );
        Ok(())
    }

    fn trim_release_records(&mut self) -> Result<(), BackendError> {
        while self.state.lifecycle.releases.sessions.len() >= crate::OUTCOME_CAPACITY {
            let key = self
                .state
                .lifecycle
                .releases
                .sessions
                .iter()
                .find(|(_, release)| release.result.is_some())
                .map(|(key, _)| key.clone());
            let Some(key) = key else {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "release completion ownership capacity reached",
                ));
            };
            self.state.lifecycle.releases.sessions.remove(&key);
        }
        Ok(())
    }

    fn begin_close_release(
        &mut self,
        token: PreparationToken,
        completion: CommandCompletion,
    ) -> Result<(), BackendError> {
        let draft = self
            .close_release_draft(&token)
            .map_err(|error| match error {
                CaptureAttemptError::MutexWouldBlock => {
                    BackendError::new(ErrorCode::Busy, "runtime ownership is contended")
                }
                CaptureAttemptError::Draining { .. } => BackendError::new(
                    ErrorCode::Stopping,
                    "runtime exit is draining terminal events",
                ),
                CaptureAttemptError::Refused(error) => error,
            })?;
        self.apply_close_release_draft(token, draft, completion)
    }

    pub(in crate::backend) fn close_release_draft(
        &self,
        token: &PreparationToken,
    ) -> Result<CloseReleaseDraft, CaptureAttemptError> {
        self.validate_release_token(token)?;
        if let Some((original, lease, _)) = self
            .state
            .lifecycle
            .releases
            .closes
            .get(&token.sequence)
            .cloned()
        {
            if &original != token {
                return Err(BackendError::new(
                    ErrorCode::StaleRevision,
                    "committed close token changed",
                )
                .into());
            }
            return Ok(CloseReleaseDraft::Committed(lease));
        }
        let preparation = self
            .state
            .lifecycle
            .session_closes
            .get(&token.sequence)
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::NotFound,
                    "no session-close preparation for this token",
                )
            })?;
        if &preparation.token != token {
            return Err(BackendError::new(ErrorCode::StaleRevision, "close token changed").into());
        }
        let capture = preparation.capture.clone();
        let generation = preparation.generation;
        self.try_validate_release_capture(&capture)?;
        Ok(CloseReleaseDraft::Prepared {
            capture: Box::new(capture),
            generation,
        })
    }

    pub(in crate::backend) fn apply_close_release_draft(
        &mut self,
        token: PreparationToken,
        draft: CloseReleaseDraft,
        completion: CommandCompletion,
    ) -> Result<(), BackendError> {
        let (capture, generation) = match draft {
            CloseReleaseDraft::Committed(lease) => {
                return self.begin_session_release(lease, None, completion);
            }
            CloseReleaseDraft::Prepared {
                capture,
                generation,
            } => (capture, generation),
        };
        let capture = *capture;
        if let Some(generation) = generation {
            let lease = RuntimeLease {
                service: self.inner.identity.service.clone(),
                session: capture.key.clone(),
                generation,
            };
            let owner = completion.close_owner().cloned();
            self.begin_session_release(lease.clone(), Some(capture), completion)?;
            self.state
                .lifecycle
                .releases
                .closes
                .insert(token.sequence, (token.clone(), lease.clone(), owner));
            self.state.lifecycle.session_closes.remove(&token.sequence);
            // Publication cannot turn an admitted release into a refusal.
            let _ = self.publish_session(&lease.session.session);
        } else {
            self.state
                .services
                .runtime
                .close_session(&capture.key.session, None);
            self.close_and_remove_session(&capture.key.session)?;
            self.state.lifecycle.session_closes.remove(&token.sequence);
            self.finish_release_observer(completion, Ok(CommandResult::Applied { revision: 0 }));
        }
        Ok(())
    }

    fn begin_workspace_release(
        &mut self,
        token: PreparationToken,
        completion: CommandCompletion,
    ) -> Result<(), BackendError> {
        self.validate_release_token(&token)?;
        let preparation = self
            .state
            .lifecycle
            .workspace_releases
            .get_mut(&token.sequence)
            .ok_or_else(|| {
                BackendError::new(ErrorCode::NotFound, "no workspace release for this token")
            })?;
        if preparation.token != token {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "workspace token changed",
            ));
        }
        if preparation.committed {
            if let Some(result) = preparation.terminal.clone() {
                self.finish_release_observer(completion, result);
            } else {
                if preparation.observers.len() >= crate::OUTCOME_CAPACITY {
                    return Err(BackendError::new(
                        ErrorCode::Busy,
                        "workspace release observer capacity reached",
                    ));
                }
                let _ = completion.downstream_accepted();
                preparation.observers.push(completion);
            }
            return Ok(());
        }
        if !preparation.approved {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "workspace release requires retained approval",
            ));
        }
        let registry = self.state.services.registry.clone();
        let authority = self.state.lifecycle.workspace_releases[&token.sequence]
            .registry
            .clone();
        let captures = self.state.lifecycle.workspace_releases[&token.sequence]
            .captures
            .clone();
        registry.with_release_authority(&authority, || {
            self.validate_workspace_runtime_capture(token.sequence)?;
            let leases = self.state.lifecycle.workspace_releases[&token.sequence]
                .leases
                .clone();
            self.state.services.runtime.release_capacity(leases.len())?;
            // Short serialized admission only, never a retirement wait.
            let preparation = self
                .state
                .lifecycle
                .workspace_releases
                .get_mut(&token.sequence)
                .expect("preflight retained token");
            preparation.committed = true;
            let _ = completion.downstream_accepted();
            preparation.observers.push(completion);
            let deadline = Instant::now() + crate::sessions::service::STOP_TIMEOUT;
            for lease in leases {
                self.state.services.runtime.note_stop_intent(
                    &lease.session.session,
                    octarium_agent_protocol::ExitReason::WorkspaceRelease,
                );
                self.state.services.runtime.stop_generation_until(
                    lease.session.session,
                    lease.generation,
                    deadline,
                );
            }
            Ok(())
        })?;
        for capture in captures {
            if self
                .state
                .services
                .runtime
                .generation(&capture.key.session)
                .is_none()
            {
                self.state
                    .services
                    .runtime
                    .close_session(&capture.key.session, None);
                if let Err(error) = self.remove_session(&capture.key.session) {
                    self.state
                        .lifecycle
                        .workspace_releases
                        .get_mut(&token.sequence)
                        .expect("committed token")
                        .progress
                        .failures
                        .push(error);
                }
            }
        }
        self.advance_releases(Instant::now());
        Ok(())
    }

    pub(in crate::backend) fn advance_releases(&mut self, now: Instant) {
        self.state.services.runtime.tick_releases(now);
        let keys: Vec<_> = self
            .state
            .lifecycle
            .releases
            .sessions
            .keys()
            .cloned()
            .collect();
        for key in keys {
            let release = &self.state.lifecycle.releases.sessions[&key];
            if release.result.is_some() {
                continue;
            }
            let Some(terminal) = self.state.services.runtime.release_result(&key.0, key.1) else {
                continue;
            };
            let lease = release.lease.clone();
            let close = release.close.clone();
            let mut result = terminal
                .map(|()| CommandResult::Released {
                    lease: lease.clone(),
                })
                .map_err(|mut error| {
                    error.resource = Some(Box::new(octarium_api::identity::ResourceKey::Session(
                        lease.session.clone(),
                    )));
                    error
                });
            if result.is_ok()
                && let Some(capture) = close
            {
                // Never remove a replacement opened while an old stop ran.
                if self.state.sessions.opening.open_epochs.get(&key.0).copied() != capture.epoch {
                    result = Err(release_error(
                        &capture.key,
                        ErrorCode::StaleRevision,
                        "closing incarnation was replaced",
                    ));
                } else {
                    self.state.services.runtime.close_session(&key.0, None);
                    if let Err(error) = self.close_and_remove_session(&key.0) {
                        result = Err(error);
                    }
                }
            }
            let release = self
                .state
                .lifecycle
                .releases
                .sessions
                .get_mut(&key)
                .expect("retained release");
            release.result = Some(result.clone());
            let observers = std::mem::take(&mut release.observers);
            self.state
                .lifecycle
                .releases
                .closes
                .retain(|_, (_, lease, _)| {
                    lease.session.session != key.0 || lease.generation != key.1
                });
            self.publish_release_terminal(&lease, &result);
            for observer in observers {
                self.finish_release_observer(observer, result.clone());
            }
        }
        let tokens: Vec<_> = self
            .state
            .lifecycle
            .workspace_releases
            .keys()
            .copied()
            .collect();
        for token in tokens {
            let preparation = &self.state.lifecycle.workspace_releases[&token];
            if !preparation.committed || preparation.terminal.is_some() {
                continue;
            }
            let pending = preparation.progress.pending.clone();
            for lease in pending {
                let Some(result) = self
                    .state
                    .services
                    .runtime
                    .release_result(&lease.session.session, lease.generation)
                else {
                    continue;
                };
                let result = result.and_then(|()| {
                    let capture = self.state.lifecycle.workspace_releases[&token]
                        .captures
                        .iter()
                        .find(|capture| capture.key == lease.session)
                        .expect("captured lease");
                    if self
                        .state
                        .sessions
                        .opening
                        .open_epochs
                        .get(&lease.session.session)
                        .copied()
                        != capture.epoch
                    {
                        return Err(release_error(
                            &lease.session,
                            ErrorCode::StaleRevision,
                            "workspace captured incarnation was replaced",
                        ));
                    }
                    if self
                        .state
                        .services
                        .runtime
                        .generation(&lease.session.session)
                        .is_some()
                    {
                        return Err(release_error(
                            &lease.session,
                            ErrorCode::StaleGeneration,
                            "replacement generation remains owned",
                        ));
                    }
                    self.state
                        .services
                        .runtime
                        .close_session(&lease.session.session, None);
                    self.remove_session(&lease.session.session)
                });
                self.publish_release_terminal(
                    &lease,
                    &result.clone().map(|()| CommandResult::Released {
                        lease: lease.clone(),
                    }),
                );
                let preparation = self
                    .state
                    .lifecycle
                    .workspace_releases
                    .get_mut(&token)
                    .expect("committed token");
                preparation
                    .progress
                    .pending
                    .retain(|pending| pending != &lease);
                match result {
                    Ok(()) => preparation.progress.released.push(lease),
                    Err(mut error) => {
                        error.resource = Some(Box::new(
                            octarium_api::identity::ResourceKey::Session(lease.session),
                        ));
                        preparation.progress.failures.push(error);
                    }
                }
            }
            let preparation = self
                .state
                .lifecycle
                .workspace_releases
                .get_mut(&token)
                .expect("committed token");
            if preparation.progress.pending.is_empty() {
                let result = if preparation.progress.failures.is_empty() {
                    Ok(CommandResult::Applied { revision: 0 })
                } else {
                    let mut error = BackendError::new(
                        ErrorCode::PartialTeardown,
                        "workspace release has retained resource failures",
                    );
                    error.resource =
                        Some(Box::new(octarium_api::identity::ResourceKey::Workspace(
                            preparation.workspace.clone(),
                        )));
                    Err(error)
                };
                preparation.terminal = Some(result.clone());
                let workspace = preparation.workspace.clone();
                let observers = std::mem::take(&mut preparation.observers);
                // Remaining resources after a partial failure no longer have
                // a live workspace preparation. Publish that actual transition.
                let ids: Vec<_> = self.state.sessions.ids().cloned().collect();
                for id in ids {
                    let _ = self.publish_session(&id);
                }
                if result.is_ok() {
                    let _ = self.inner.hub.publish(|_| {
                        octarium_api::events::BackendEvent::WorkspaceReleased(workspace)
                    });
                }
                for observer in observers {
                    self.finish_release_observer(observer, result.clone());
                }
            }
        }
    }

    fn publish_release_terminal(
        &self,
        lease: &RuntimeLease,
        result: &Result<CommandResult, BackendError>,
    ) {
        let _ = self.inner.hub.publish(|_| match result {
            Ok(_) => octarium_api::events::BackendEvent::SessionReleased(lease.clone()),
            Err(error) => octarium_api::events::BackendEvent::Diagnostic {
                resource: octarium_api::identity::ResourceKey::Session(lease.session.clone()),
                error: error.clone(),
            },
        });
    }
}

fn release_error(key: &SessionKey, code: ErrorCode, detail: &str) -> BackendError {
    super::opening::session_error(key, code, detail)
}
