//! Original queued preparation ownership, separate from executed operations.
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use octarium_api::{
    BackendError, Command, ErrorCode, RequestId, RequestPoll, WorkspaceKey,
    requests::{PREPARATION_ADMISSION_BUDGET, RequestPhase},
};
use octarium_domain::workspace::{ProjectMetadata, WorkspaceDefinition};

use super::release::{CloseReleaseDraft, SessionCapture, SessionWitness};
use crate::backend::CommandCompletion;
use crate::backend::LocalBackendWorker;
use crate::backend::REQUEST_CAPACITY;
use crate::backend::RetainedOutcome;
use crate::domain::SessionId;
use crate::sessions::service::CaptureAttemptError;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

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

struct Pending {
    command: Command,
    completion: CommandCompletion,
    witness: Vec<SessionWitness>,
    registry: Option<(WorkspaceDefinition, ProjectMetadata)>,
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
        leases: Vec<octarium_api::identity::RuntimeLease>,
    },
}

enum RegistryWitness {
    Session,
    Workspace(octarium_api::commands::CapturedRegistryAuthority),
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    fn preparation_workspace<'a>(&self, command: &'a Command) -> &'a WorkspaceKey {
        match command {
            Command::PrepareSessionCloseAtBy { session, .. } => &session.workspace,
            Command::PrepareWorkspaceReleaseBy { workspace, .. } => workspace,
            _ => unreachable!("only bounded preparations enter this owner"),
        }
    }

    fn logical_preparation(&self, command: &Command) -> Result<Vec<SessionWitness>, BackendError> {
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
            Command::PrepareSessionCloseAtBy {
                session,
                incarnation,
                lease,
                ..
            } => {
                self.validate_observed_close(session, *incarnation, lease)?;
                Ok(vec![self.preparation_witness(session)?])
            }
            Command::PrepareWorkspaceReleaseBy { workspace, .. } => {
                self.validate_workspace(workspace)?;
                let mut ids: Vec<_> = self.state.sessions.ids().cloned().collect();
                ids.sort_by(|a, b| a.0.cmp(&b.0));
                ids.into_iter()
                    .map(|session| {
                        self.preparation_witness(&octarium_api::SessionKey {
                            workspace: workspace.clone(),
                            session,
                        })
                    })
                    .collect()
            }
            _ => unreachable!(),
        }
    }

    fn preparation_registry(
        &self,
        command: &Command,
    ) -> Result<(WorkspaceDefinition, ProjectMetadata), BackendError> {
        let workspace = self.preparation_workspace(command);
        let (mut definition, project) = self
            .state
            .services
            .registry
            .try_registered(&workspace.workspace)?
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::NotFound,
                    "preparation workspace is not registered",
                )
            })?;
        if let Command::PrepareSessionCloseAtBy { session, .. } = command {
            definition.session_ids.retain(|id| id == &session.session);
        }
        definition.session_ids.sort_by(|a, b| a.0.cmp(&b.0));
        Ok((definition, project))
    }

    fn preparation_draft(&self, entry: &Pending) -> Result<Draft, CaptureAttemptError> {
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
        if let Some(registry) = &entry.registry
            && &self.preparation_registry(&entry.command)? != registry
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "preparation registry identity changed",
            )
            .into());
        }
        let current = self.logical_preparation(&entry.command)?;
        if current != entry.witness {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "original preparation identity or membership changed",
            )
            .into());
        }
        if let Command::CommitSessionClose { token } = &entry.command {
            return self.close_release_draft(token).map(Draft::CloseCommit);
        }
        let captures = entry
            .witness
            .iter()
            .map(|w| self.try_capture_release_session(&w.key))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(match &entry.command {
            Command::PrepareSessionCloseAtBy { session, .. } => Draft::Session {
                capture: Box::new(captures.into_iter().next().expect("session witness")),
                generation: self.state.services.runtime.generation(&session.session),
            },
            Command::PrepareWorkspaceReleaseBy { .. } => Draft::Workspace {
                leases: entry
                    .witness
                    .iter()
                    .filter_map(|w| self.state.services.runtime.lease(&w.key.session))
                    .collect(),
                captures,
            },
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
        let supplied = match command {
            Command::CommitSessionClose { token } => {
                // Observers of an already admitted release use its existing owner.
                if self.state.lifecycle.releases.close_committed(token) {
                    return false;
                }
                now + PREPARATION_ADMISSION_BUDGET
            }
            Command::PrepareSessionCloseAtBy {
                admission_deadline, ..
            }
            | Command::PrepareWorkspaceReleaseBy {
                admission_deadline, ..
            } => *admission_deadline,
            _ => return false,
        };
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
                None
            } else {
                Some(self.preparation_registry(command)?)
            };
            let authority = match command {
                Command::PrepareWorkspaceReleaseBy { .. } => RegistryWitness::Workspace(
                    self.state.services.registry.capture_release_authority()?,
                ),
                Command::PrepareSessionCloseAtBy { .. } | Command::CommitSessionClose { .. } => {
                    RegistryWitness::Session
                }
                _ => unreachable!(),
            };
            Ok::<_, BackendError>((witness, registry, authority))
        })();
        match logical {
            Ok((witness, registry, authority)) => self.probe_preparation(
                Pending {
                    command: command.clone(),
                    completion,
                    witness,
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
        match self.preparation_draft(&entry) {
            Err(CaptureAttemptError::MutexWouldBlock) => {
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
                        Command::PrepareSessionCloseAtBy { session, .. },
                        Draft::Session {
                            capture,
                            generation,
                        },
                        RegistryWitness::Session,
                    ) => self.apply_session_close_draft(session, generation, *capture),
                    (
                        Command::PrepareWorkspaceReleaseBy { workspace, .. },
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
                    || entry
                        .completion
                        .close_owner()
                        .is_some_and(octarium_api::SessionCloseOwner::is_revoked)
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
