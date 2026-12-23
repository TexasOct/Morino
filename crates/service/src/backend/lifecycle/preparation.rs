//! Original queued preparation ownership, separate from executed operations.
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use octarium_agent_protocol::AgentRuntimeHost;
use octarium_api::{
    BackendError, Command, ErrorCode, RequestId, RequestPoll, SessionCloseOwner, SessionKey,
    WorkspaceKey,
    commands::CapturedRegistryAuthority,
    identity::RuntimeLease,
    requests::{PREPARATION_ADMISSION_BUDGET, RequestPhase, RetainedOutcome},
};
use octarium_domain::{
    SessionId,
    workspace::{ProjectMetadata, WorkspaceDefinition},
};
use octarium_sessions::service::CaptureAttemptError;
use octarium_store::workspaces::RegistryAccess;

use super::release::{CloseReleaseDraft, SessionCapture, SessionWitness};
use crate::{
    REQUEST_CAPACITY,
    backend::{LocalBackendWorker, queue::completion::CommandCompletion},
};

const PROBE_INTERVAL: Duration = Duration::from_millis(5);

#[derive(Default)]
pub(in crate::backend) struct PreparationAdmission {
    pending: HashMap<RequestId, Pending>,
    terminal: HashSet<RequestId>,
}

impl PreparationAdmission {
    /// Earliest queued admission probe. Only a contended capture schedules one,
    /// so an idle worker has no reason to poll.
    pub(in crate::backend) fn next_probe(&self) -> Option<Instant> {
        self.pending.values().map(|entry| entry.next_probe).min()
    }

    pub(in crate::backend) fn owns_session(&self, id: &SessionId) -> bool {
        self.pending
            .values()
            .any(|entry| entry.witness.iter().any(|w| &w.key.session == id))
    }
}

enum RegistrySnapshot {
    NotNeeded,
    Pending,
    Captured((WorkspaceDefinition, ProjectMetadata)),
}

struct Pending {
    command: Command,
    completion: CommandCompletion,
    witness: Vec<SessionWitness>,
    draining: HashMap<SessionId, u64>,
    registry: RegistrySnapshot,
    authority: RegistryWitness,
    deadline: Instant,
    next_probe: Instant,
}

enum Draft {
    CloseCommit(CloseReleaseDraft),
    Session {
        capture: Box<SessionCapture>,
        generation: Option<u64>,
    },
    Workspace {
        captures: Vec<SessionCapture>,
        leases: Vec<RuntimeLease>,
    },
}

enum RegistryWitness {
    Session,
    Workspace(CapturedRegistryAuthority),
}

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    fn preparation_workspace<'a>(&self, command: &'a Command) -> &'a WorkspaceKey {
        match command {
            Command::PrepareSessionClose { session }
            | Command::PrepareSessionCloseAt { session, .. }
            | Command::PrepareSessionCloseAtBy { session, .. } => &session.workspace,
            Command::PrepareWorkspaceRelease { workspace }
            | Command::PrepareWorkspaceReleaseBy { workspace, .. } => workspace,
            _ => unreachable!("only bounded preparations enter this owner"),
        }
    }

    fn logical_preparation(&self, command: &Command) -> Result<Vec<SessionWitness>, BackendError> {
        self.logical_preparation_with_drain(command, &HashMap::new())
    }

    fn logical_preparation_with_drain(
        &self,
        command: &Command,
        draining: &HashMap<SessionId, u64>,
    ) -> Result<Vec<SessionWitness>, BackendError> {
        match command {
            Command::CommitSessionClose { token } => {
                self.validate_release_token(token)?;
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
                    return Err(BackendError::new(
                        ErrorCode::StaleRevision,
                        "close token changed",
                    ));
                }
                Ok(vec![self.preparation_witness(&preparation.session)?])
            }
            Command::PrepareSessionClose { session } => {
                self.validate_session(session)?;
                if !self.is_open(&session.session) {
                    return Err(BackendError::new(ErrorCode::NotOpen, "session is not open"));
                }
                Ok(vec![self.preparation_witness(session)?])
            }
            Command::PrepareSessionCloseAt {
                session,
                incarnation,
                lease,
            }
            | Command::PrepareSessionCloseAtBy {
                session,
                incarnation,
                lease,
                ..
            } => {
                if let Some(observed) = lease
                    && draining.get(&session.session) == Some(&observed.generation)
                    && self
                        .state
                        .services
                        .runtime
                        .generation(&session.session)
                        .is_none()
                {
                    // Drained naturally to Dormant since admission; check
                    // identity/incarnation without rejecting the finished gen.
                    self.validate_observed_close(session, *incarnation, &None)?;
                } else {
                    self.validate_observed_close(session, *incarnation, lease)?;
                }
                Ok(vec![self.preparation_witness(session)?])
            }
            Command::PrepareWorkspaceRelease { workspace }
            | Command::PrepareWorkspaceReleaseBy { workspace, .. } => {
                self.validate_workspace(workspace)?;
                let mut ids: Vec<_> = self.state.sessions.ids().cloned().collect();
                ids.sort_by(|a, b| a.0.cmp(&b.0));
                ids.into_iter()
                    .map(|session| {
                        self.preparation_witness(&SessionKey {
                            workspace: workspace.clone(),
                            session,
                        })
                    })
                    .collect()
            }
            _ => unreachable!(),
        }
    }

    fn preparation_registry_access(
        &self,
        command: &Command,
    ) -> Result<(WorkspaceDefinition, ProjectMetadata), CaptureAttemptError> {
        let workspace = self.preparation_workspace(command);
        let registered = match self
            .state
            .services
            .registry
            .try_registered_access(&workspace.workspace)
            .map_err(CaptureAttemptError::Refused)?
        {
            RegistryAccess::Ready(Some(registered)) => registered,
            RegistryAccess::Ready(None) => {
                return Err(BackendError::new(
                    ErrorCode::NotFound,
                    "preparation workspace is not registered",
                )
                .into());
            }
            RegistryAccess::WouldBlock => return Err(CaptureAttemptError::MutexWouldBlock),
        };
        let (mut definition, project) = registered;
        if let Command::PrepareSessionClose { session }
        | Command::PrepareSessionCloseAt { session, .. }
        | Command::PrepareSessionCloseAtBy { session, .. } = command
        {
            definition.session_ids.retain(|id| id == &session.session);
        }
        definition.session_ids.sort_by(|a, b| a.0.cmp(&b.0));
        Ok((definition, project))
    }

    fn preparation_draft(&self, entry: &mut Pending) -> Result<Draft, CaptureAttemptError> {
        if self.state.services.runtime.retirement_started() {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "backend retirement owns preparation",
            )
            .into());
        }
        self.queue_mutation_guard(&entry.command)?;
        if let Command::CommitSessionClose { token } = &entry.command
            && self.state.lifecycle.releases.close_committed(token)
        {
            // Another observer of this exact token may have admitted the stop
            // while both originals were waiting for the same runtime lock.
            return self.close_release_draft(token).map(Draft::CloseCommit);
        }
        if !matches!(entry.command, Command::CommitSessionClose { .. }) {
            self.preparation_capacity_ready()?;
        }
        if let RegistryWitness::Workspace(authority) = &entry.authority {
            self.state
                .services
                .registry
                .with_release_authority(authority, || Ok(()))?;
        }
        match &entry.registry {
            RegistrySnapshot::NotNeeded => {}
            RegistrySnapshot::Pending => {
                let snapshot = self.preparation_registry_access(&entry.command)?;
                entry.registry = RegistrySnapshot::Captured(snapshot);
            }
            RegistrySnapshot::Captured(expected) => {
                if &self.preparation_registry_access(&entry.command)? != expected {
                    return Err(BackendError::new(
                        ErrorCode::StaleRevision,
                        "preparation registry identity changed",
                    )
                    .into());
                }
            }
        }
        let current = self.logical_preparation_with_drain(&entry.command, &entry.draining)?;
        let witness_matches = current.len() == entry.witness.len()
            && entry
                .witness
                .iter()
                .zip(current.iter())
                .all(|(expected, actual)| {
                    if expected == actual {
                        return true;
                    }
                    !matches!(entry.command, Command::CommitSessionClose { .. })
                        && entry
                            .draining
                            .get(&expected.key.session)
                            .is_some_and(|g| expected.reconciles_drained_generation(actual, *g))
                });
        if !witness_matches {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "original preparation identity or membership changed",
            )
            .into());
        }
        entry.witness = current;
        if let Command::CommitSessionClose { token } = &entry.command {
            return self.close_release_draft(token).map(Draft::CloseCommit);
        }
        let mut captures = Vec::with_capacity(entry.witness.len());
        for w in &entry.witness {
            match self.try_capture_release_session(&w.key) {
                Ok(capture) => captures.push(capture),
                Err(CaptureAttemptError::Draining { generation, status }) => {
                    entry.draining.insert(w.key.session.clone(), generation);
                    return Err(CaptureAttemptError::Draining { generation, status });
                }
                Err(error) => return Err(error),
            }
        }
        Ok(match &entry.command {
            Command::PrepareSessionClose { session }
            | Command::PrepareSessionCloseAt { session, .. }
            | Command::PrepareSessionCloseAtBy { session, .. } => Draft::Session {
                capture: Box::new(captures.into_iter().next().expect("session witness")),
                generation: self.state.services.runtime.generation(&session.session),
            },
            Command::PrepareWorkspaceRelease { .. } | Command::PrepareWorkspaceReleaseBy { .. } => {
                Draft::Workspace {
                    leases: entry
                        .witness
                        .iter()
                        .filter_map(|w| self.state.services.runtime.lease(&w.key.session))
                        .collect(),
                    captures,
                }
            }
            _ => unreachable!(),
        })
    }

    fn retain_preparation_completion(&mut self, completion: &CommandCompletion) {
        let id = completion.id().clone();
        let outcome = match completion.handle().try_poll() {
            Ok(RequestPoll::Ready(result)) => RetainedOutcome::Command(result.map(Box::new)),
            _ => RetainedOutcome::Expired,
        };
        self.state
            .lifecycle
            .preparations
            .terminal
            .insert(id.clone());
        self.state.retain(id, outcome);
    }

    pub(in crate::backend) fn refuse_preparation(
        &mut self,
        completion: &CommandCompletion,
        error: BackendError,
    ) {
        let result = Err(error.clone());
        let won = matches!(completion.refuse_before_execution(error), Ok(true));
        self.log_command_result(completion.id(), &result, "command", false, won);
        self.retain_preparation_completion(completion);
    }

    pub(in crate::backend) fn admit_preparation(
        &mut self,
        command: &Command,
        completion: CommandCompletion,
        now: Instant,
    ) -> bool {
        self.abandon_session_closes();
        let (supplied, plain_prepare) = match command {
            Command::CommitSessionClose { token } => {
                // Observers of an already admitted release use its existing owner.
                if self.state.lifecycle.releases.close_committed(token) {
                    return false;
                }
                (now + PREPARATION_ADMISSION_BUDGET, false)
            }
            Command::PrepareSessionCloseAtBy {
                admission_deadline, ..
            }
            | Command::PrepareWorkspaceReleaseBy {
                admission_deadline, ..
            } => (*admission_deadline, false),
            Command::PrepareSessionClose { .. }
            | Command::PrepareSessionCloseAt { .. }
            | Command::PrepareWorkspaceRelease { .. } => (now + PREPARATION_ADMISSION_BUDGET, true),
            _ => return false,
        };
        if plain_prepare {
            let Ok(witness) = self.logical_preparation(command) else {
                return false;
            };
            let any_draining = witness.iter().any(|w| {
                matches!(
                    self.try_capture_release_session(&w.key),
                    Err(CaptureAttemptError::Draining { .. })
                )
            });
            if !any_draining {
                return false;
            }
        }
        let deadline = supplied.min(now + PREPARATION_ADMISSION_BUDGET);
        if now >= deadline {
            self.refuse_preparation(&completion, expired());
            return true;
        }
        if self.state.lifecycle.preparations.pending.len() >= REQUEST_CAPACITY {
            self.refuse_preparation(
                &completion,
                BackendError::new(ErrorCode::Busy, "parked preparation capacity reached (256)"),
            );
            return true;
        }
        let logical = (|| {
            self.queue_mutation_guard(command)?;
            let commit = matches!(command, Command::CommitSessionClose { .. });
            if !commit {
                self.preparation_capacity_ready()?;
            }
            let witness = self.logical_preparation(command)?;
            let registry = if commit {
                RegistrySnapshot::NotNeeded
            } else {
                match self.preparation_registry_access(command) {
                    Ok(snapshot) => RegistrySnapshot::Captured(snapshot),
                    Err(CaptureAttemptError::MutexWouldBlock) => RegistrySnapshot::Pending,
                    Err(CaptureAttemptError::Draining { .. }) => unreachable!(),
                    Err(CaptureAttemptError::Refused(error)) => return Err(error),
                }
            };
            let authority = match command {
                Command::PrepareWorkspaceRelease { .. }
                | Command::PrepareWorkspaceReleaseBy { .. } => RegistryWitness::Workspace(
                    self.state.services.registry.capture_release_authority()?,
                ),
                Command::PrepareSessionClose { .. }
                | Command::PrepareSessionCloseAt { .. }
                | Command::PrepareSessionCloseAtBy { .. }
                | Command::CommitSessionClose { .. } => RegistryWitness::Session,
                _ => unreachable!(),
            };
            let draining = witness
                .iter()
                .filter_map(|w| {
                    self.state
                        .services
                        .runtime
                        .draining_generation(&w.key.session)
                        .map(|generation| (w.key.session.clone(), generation))
                })
                .collect();
            Ok::<_, BackendError>((witness, draining, registry, authority))
        })();
        match logical {
            Ok((witness, draining, registry, authority)) => self.probe_preparation(
                Pending {
                    command: command.clone(),
                    completion,
                    witness,
                    draining,
                    registry,
                    authority,
                    deadline,
                    next_probe: now,
                },
                now,
            ),
            Err(error) => self.refuse_preparation(&completion, error),
        }
        true
    }

    fn probe_preparation(&mut self, mut entry: Pending, now: Instant) {
        if let Err(error) = self.validate_close_owner(&entry.command, &entry.completion) {
            self.refuse_preparation(&entry.completion, error);
            return;
        }
        match entry.completion.phase() {
            Ok(RequestPhase::Queued) => {}
            Ok(_) => {
                if let Ok(RequestPoll::Ready(result)) = entry.completion.handle().try_poll() {
                    self.log_command_result(
                        entry.completion.id(),
                        &result,
                        "command",
                        false,
                        false,
                    );
                }
                self.retain_preparation_completion(&entry.completion);
                return;
            }
            Err(error) => {
                self.refuse_preparation(&entry.completion, error);
                return;
            }
        }
        if now >= entry.deadline {
            self.refuse_preparation(&entry.completion, expired());
            return;
        }
        match self.preparation_draft(&mut entry) {
            Err(CaptureAttemptError::MutexWouldBlock) => {
                entry.next_probe = now + PROBE_INTERVAL;
                self.state
                    .lifecycle
                    .preparations
                    .pending
                    .insert(entry.completion.id().clone(), entry);
            }
            Err(CaptureAttemptError::Draining { .. }) => {
                let _ = self.state.services.runtime.request_poll();
                entry.next_probe = now + PROBE_INTERVAL;
                self.state
                    .lifecycle
                    .preparations
                    .pending
                    .insert(entry.completion.id().clone(), entry);
            }
            Err(CaptureAttemptError::Refused(error)) => {
                self.refuse_preparation(&entry.completion, error)
            }
            Ok(draft) => {
                // The complete physical proof exists while still Queued. Check
                // real expiry again immediately before atomic execution admission.
                if Instant::now() >= entry.deadline {
                    self.refuse_preparation(&entry.completion, expired());
                    return;
                }
                match entry.completion.begin_execution() {
                    Ok(true) => {}
                    Ok(false) => {
                        self.log_command_result(
                            entry.completion.id(),
                            &Err(BackendError::new(ErrorCode::Cancelled, "")),
                            "command",
                            false,
                            false,
                        );
                        self.retain_preparation_completion(&entry.completion);
                        return;
                    }
                    Err(error) => {
                        self.refuse_preparation(&entry.completion, error);
                        return;
                    }
                }
                let result = match (entry.command, draft, entry.authority) {
                    (
                        Command::CommitSessionClose { token },
                        Draft::CloseCommit(draft),
                        RegistryWitness::Session,
                    ) => {
                        if let Err(error) =
                            self.apply_close_release_draft(token, draft, entry.completion.clone())
                        {
                            let result = Err(error);
                            let won = matches!(entry.completion.complete(result.clone()), Ok(true));
                            self.log_command_result(
                                entry.completion.id(),
                                &result,
                                "release",
                                false,
                                won,
                            );
                        }
                        // Physical release may still be pending. Its original
                        // completion belongs to ReleaseState after admission.
                        if matches!(
                            entry.completion.handle().try_poll(),
                            Ok(RequestPoll::Ready(_))
                        ) {
                            self.retain_preparation_completion(&entry.completion);
                        }
                        return;
                    }
                    (
                        Command::PrepareSessionClose { session }
                        | Command::PrepareSessionCloseAt { session, .. }
                        | Command::PrepareSessionCloseAtBy { session, .. },
                        Draft::Session {
                            capture,
                            generation,
                        },
                        RegistryWitness::Session,
                    ) => self.apply_session_close_draft(session, generation, *capture),
                    (
                        Command::PrepareWorkspaceRelease { workspace }
                        | Command::PrepareWorkspaceReleaseBy { workspace, .. },
                        Draft::Workspace { captures, leases },
                        RegistryWitness::Workspace(authority),
                    ) => self.apply_workspace_release_draft(workspace, leases, captures, authority),
                    _ => unreachable!(),
                };
                self.retain_close_owner(&result, &entry.completion);
                let won = matches!(entry.completion.complete(result.clone()), Ok(true));
                self.log_command_result(entry.completion.id(), &result, "command", false, won);
                self.retain_preparation_completion(&entry.completion);
            }
        }
    }

    pub(in crate::backend) fn advance_preparation_admission(&mut self, now: Instant) -> usize {
        let ids: Vec<_> = self
            .state
            .lifecycle
            .preparations
            .pending
            .iter()
            .filter(|(_, entry)| {
                now >= entry.next_probe
                    || entry.draining.iter().any(|(session, generation)| {
                        self.state.services.runtime.generation(session) != Some(*generation)
                    })
                    || entry
                        .completion
                        .close_owner()
                        .is_some_and(SessionCloseOwner::is_revoked)
                    || now >= entry.deadline
                    || entry
                        .completion
                        .phase()
                        .is_ok_and(|phase| phase == RequestPhase::Completed)
            })
            .map(|(id, _)| id.clone())
            .collect();
        let mut terminal = 0;
        for id in ids {
            let entry = self
                .state
                .lifecycle
                .preparations
                .pending
                .remove(&id)
                .expect("original pending entry");
            self.probe_preparation(entry, now);
            terminal += usize::from(!self.state.lifecycle.preparations.pending.contains_key(&id));
        }
        terminal
    }

    pub(in crate::backend) fn evict_preparation_outcomes(&mut self) {
        let evicted: Vec<_> = self
            .state
            .lifecycle
            .preparations
            .terminal
            .iter()
            .filter(|id| !self.state.outcomes.order.contains(id))
            .cloned()
            .collect();
        if evicted.is_empty() {
            return;
        }
        // Only these new original owners are removed; other subsystems retain
        // their existing request/eviction semantics.
        if let Ok(mut completions) = self.inner.command_completions.try_lock() {
            for id in evicted {
                self.state.lifecycle.preparations.terminal.remove(&id);
                self.state.outcomes.outcomes.remove(&id);
                completions.remove(&id);
            }
        }
    }
}

fn expired() -> BackendError {
    BackendError::new(
        ErrorCode::DeadlineExceeded,
        "preparation admission deadline exceeded",
    )
}
