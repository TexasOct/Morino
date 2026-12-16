//! One desktop slot's staged Backend-owned workspace replacement.
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use octarium_api::{
    BackendId, Command, CommandResult, Query, QueryResult, RequestHandle, RequestPoll, ServiceId,
    WorkspaceKey, commands::ReleasePreparation, snapshots::ReleaseProgress,
};
use octarium_sync::PoisonExt;

use super::{AdoptedSplit, HostClock, HostError, LocalBackendHost};
use crate::files::WorkspaceService;
use crate::persistence::{SplitStorePaths, load_activation, read_generation};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostBinding {
    owner: u64,
    revision: u64,
    backend: BackendId,
    workspace: Option<WorkspaceKey>,
    service: Option<ServiceId>,
}
impl HostBinding {
    pub fn backend(&self) -> &BackendId {
        &self.backend
    }
    pub fn workspace(&self) -> Option<&WorkspaceKey> {
        self.workspace.as_ref()
    }
    pub fn service(&self) -> Option<&ServiceId> {
        self.service.as_ref()
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostTransition {
    source: HostBinding,
    sequence: u64,
}
impl HostTransition {
    pub fn source(&self) -> &HostBinding {
        &self.source
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostRebindPhase {
    Preparing,
    Prepared,
    Approving,
    Approved,
    Validating,
    Releasing,
    Retiring,
    Publishing,
    Cancelling,
    Cancelled,
    Rebound,
    Failed,
}
#[derive(Clone, Debug)]
pub enum HostRebindPoll {
    Preparing,
    Prepared(Option<ReleasePreparation>),
    Approving,
    Approved(Option<ReleasePreparation>),
    Validating,
    Releasing {
        progress: Option<ReleaseProgress>,
    },
    Retiring,
    Rebound(HostBinding),
    Cancelled,
    Failed {
        phase: HostRebindPhase,
        detail: String,
        progress: Option<ReleaseProgress>,
    },
}
#[derive(Clone, Debug, PartialEq)]
struct TargetFacts {
    registry_state: crate::persistence::BackendStateV2,
    registry: Option<(
        crate::domain::workspace::WorkspaceDefinition,
        crate::domain::workspace::ProjectMetadata,
    )>,
    root: Option<PathBuf>,
    #[cfg(unix)]
    identity: Option<(u64, u64)>,
}
struct Validation {
    receive: mpsc::Receiver<Result<(), String>>,
    worker: JoinHandle<()>,
    finished_at: Arc<std::sync::Mutex<Option<Instant>>>,
}
enum CancellationProof {
    Unattempted,
    Pending(RequestHandle<QueryResult>),
    Finished(Result<(), String>),
}
pub(super) struct TransitionState {
    token: HostTransition,
    phase: HostRebindPhase,
    pub(super) candidate: Option<Box<LocalBackendHost>>,
    facts: TargetFacts,
    source_facts: TargetFacts,
    preparation: Option<ReleasePreparation>,
    command: Option<RequestHandle<CommandResult>>,
    validate: Option<RequestHandle<QueryResult>>,
    progress_query: Option<RequestHandle<QueryResult>>,
    progress: Option<ReleaseProgress>,
    validation: Option<Validation>,
    validation_retirement_error: Option<String>,
    failure: Option<(HostRebindPhase, String)>,
    cancel_requested: bool,
    committed: bool,
    released: bool,
    retirement_timeout: Duration,
    deadline: Option<Instant>,
    clock: HostClock,
    rebound: Option<HostBinding>,
    original_commands: Vec<RequestHandle<CommandResult>>,
    original_queries: Vec<RequestHandle<QueryResult>>,
    cancellation_proof: CancellationProof,
}
impl TransitionState {
    fn validation_failure(&mut self, detail: &str) -> HostError {
        error(
            self.validation_retirement_error
                .get_or_insert_with(|| detail.into())
                .clone(),
        )
    }
    fn poll_validation(&mut self, deadline: Option<Instant>) -> Result<bool, HostError> {
        let Some(validation) = self.validation.as_ref() else {
            return self
                .validation_retirement_error
                .as_ref()
                .map_or(Ok(true), |detail| Err(error(detail.clone())));
        };
        if !validation.worker.is_finished() {
            if let Some(detail) = &self.validation_retirement_error {
                return Err(error(detail.clone()));
            }
            if deadline.is_some_and(|deadline| self.clock.now() >= deadline) {
                return Err(self.validation_failure(
                    "target validation worker did not retire within the original deadline",
                ));
            }
            return Ok(false);
        }
        let validation = self.validation.take().expect("finished validation");
        if validation.worker.join().is_err() {
            return Err(self.validation_failure("target validation worker panicked"));
        }
        let at = match validation.finished_at.lock() {
            Ok(at) => *at,
            Err(_) => {
                return Err(self.validation_failure("validation completion clock poisoned"));
            }
        };
        if at.is_none()
            || (!self.clock.is_manual()
                && deadline.is_some_and(|deadline| at.is_some_and(|at| at > deadline)))
        {
            return Err(self.validation_failure(
                "target validation worker missed the original retirement deadline",
            ));
        }
        let result = match validation.receive.try_recv() {
            Ok(result) => result,
            Err(_) => {
                return Err(self.validation_failure("target validation worker lost its result"));
            }
        };
        if let Some(detail) = &self.validation_retirement_error {
            return Err(error(detail.clone()));
        }
        result.map_err(error)?;
        Ok(true)
    }
    pub(super) fn join_validation(&mut self, deadline: Instant) -> Result<(), HostError> {
        let deadline = self
            .deadline
            .map_or(deadline, |original| original.min(deadline));
        for _ in 0..20_000 {
            match self.poll_validation(Some(deadline)) {
                Ok(true) => return Ok(()),
                Ok(false) => thread::sleep(Duration::from_millis(2)),
                Err(error) if self.validation_retirement_error.is_some() => return Err(error),
                // A failed filesystem check is still a genuinely joined
                // worker; its semantic failure stays in the transition.
                Err(_) => return Ok(()),
            }
        }
        Err(self.validation_failure("validation join exceeded the retirement deadline"))
    }
}
#[cfg(test)]
pub(super) type ValidationHook = Arc<dyn Fn() + Send + Sync>;
#[cfg(test)]
pub(super) type TestFactory = Arc<
    dyn Fn(
            SplitStorePaths,
            AdoptedSplit,
            Option<WorkspaceKey>,
        ) -> Result<LocalBackendHost, HostError>
        + Send
        + Sync,
>;

pub(super) fn allocate_owner() -> Result<u64, HostError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut current = COUNTER.load(Ordering::SeqCst);
    loop {
        let next = current
            .checked_add(1)
            .ok_or_else(|| error("host binding identity exhausted"))?;
        match COUNTER.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Ok(next),
            Err(actual) => current = actual,
        }
    }
}
fn error(detail: impl Into<String>) -> HostError {
    HostError::Backend(detail.into())
}
fn backend_error(error: octarium_api::BackendError) -> HostError {
    HostError::Backend(error.to_string())
}
fn poll<T: Clone>(request: &RequestHandle<T>) -> Result<Option<T>, HostError> {
    let observed = match request.try_poll() {
        Err(error) if error.code == octarium_api::ErrorCode::Busy => return Ok(None),
        result => result.map_err(backend_error)?,
    };
    match observed {
        RequestPoll::Pending => Ok(None),
        RequestPoll::Ready(result) => result.map(Some).map_err(backend_error),
    }
}
fn read_pair(
    paths: &SplitStorePaths,
    generation: &str,
    backend: &BackendId,
) -> Result<AdoptedSplit, HostError> {
    let activation = load_activation(paths)?.ok_or(HostError::NotActivated)?;
    if activation.generation != generation || &activation.backend_id != backend {
        return Err(error("adopted activation identity or generation changed"));
    }
    let published = read_generation(paths, &activation)?;
    Ok(AdoptedSplit {
        generation: generation.into(),
        backend_id: backend.clone(),
        published,
    })
}
fn target_facts(
    adopted: &AdoptedSplit,
    target: Option<&WorkspaceKey>,
) -> Result<TargetFacts, HostError> {
    let mut facts = TargetFacts {
        registry_state: adopted.published.backend_state.clone(),
        registry: None,
        root: None,
        #[cfg(unix)]
        identity: None,
    };
    let Some(target) = target else {
        return Ok(facts);
    };
    if target.backend != adopted.backend_id {
        return Err(error("target belongs to another backend"));
    }
    let definition = adopted
        .published
        .backend_state
        .workspaces
        .get(&target.workspace)
        .ok_or_else(|| error("target workspace is not registered"))?;
    let project = adopted
        .published
        .backend_state
        .projects
        .get(&definition.project_id)
        .ok_or_else(|| error("target project is not registered"))?;
    let service = WorkspaceService::for_workspace(definition.root(), target.workspace.clone())
        .map_err(|e| HostError::Workspace(e.to_string()))?;
    facts.root = Some(service.root().to_path_buf());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(service.root()).map_err(|e| error(e.to_string()))?;
        facts.identity = Some((metadata.dev(), metadata.ino()));
    }
    facts.registry = Some((definition.clone(), project.clone()));
    Ok(facts)
}
impl LocalBackendHost {
    pub(super) fn poll_candidate_cleanup(&mut self) -> Result<bool, HostError> {
        let Some(candidate) = self.candidate_cleanup.as_mut() else {
            return Ok(true);
        };
        let deadline = candidate
            .retirement_deadline
            .expect("original candidate cleanup deadline");
        if let Err(error) = candidate.start_retirement(deadline) {
            candidate.retirement_error.get_or_insert(error.to_string());
        }
        if !candidate.poll_retirement()? {
            return Ok(false);
        }
        self.candidate_cleanup = None;
        Ok(true)
    }
    pub fn binding(&self) -> HostBinding {
        HostBinding {
            owner: self.owner,
            revision: self.revision,
            backend: self.backend_id.clone(),
            workspace: self.workspace.clone(),
            service: self.service_id(),
        }
    }
    fn check_transition(&self, token: &HostTransition) -> Result<(), HostError> {
        if self.closed
            || self
                .transition
                .as_ref()
                .is_none_or(|state| &state.token != token)
        {
            return Err(error("host transition is stale or closed"));
        }
        let state = self.transition.as_ref().expect("checked transition");
        if state.phase != HostRebindPhase::Rebound && self.binding() != token.source {
            return Err(error("source binding changed"));
        }
        Ok(())
    }
    /// Performs filesystem preparation on a background/headless caller.
    /// The candidate is private until actual release and retirement complete.
    pub fn prepare_rebind(
        &mut self,
        expected: &HostBinding,
        target: Option<WorkspaceKey>,
    ) -> Result<HostTransition, HostError> {
        if self.shared_registry.is_some() {
            return Err(error("retained workspace hosts cannot use legacy rebind"));
        }
        if self.closed || &self.binding() != expected {
            return Err(error("source binding is stale or closed"));
        }
        if !self.poll_candidate_cleanup()? {
            return Err(error("previous candidate cleanup remains owned"));
        }
        self.revision
            .checked_add(1)
            .ok_or_else(|| error("binding revision exhausted"))?;
        if self.retirement_deadline.is_some() {
            return Err(error(
                "outgoing binding is retired; accepted teardown requires recovery",
            ));
        }
        if self.transition.as_ref().is_some_and(|state| {
            !matches!(
                state.phase,
                HostRebindPhase::Rebound | HostRebindPhase::Cancelled
            )
        }) {
            return Err(error("a host transition remains owned"));
        }
        if target == self.workspace {
            return Err(error("target is already bound"));
        }
        let sequence = self
            .next_transition
            .checked_add(1)
            .ok_or_else(|| error("host transition sequence exhausted"))?;
        self.next_transition = sequence;
        let adopted = read_pair(&self.paths, &self.generation, &self.backend_id)?;
        let source_facts = target_facts(&adopted, self.workspace.as_ref())?;
        let facts = target_facts(&adopted, target.as_ref())?;
        #[cfg(test)]
        let mut candidate = if let Some(factory) = &self.factory {
            factory(self.paths.clone(), adopted, target)?
        } else {
            Self::compose_configured(
                self.paths.clone(),
                adopted,
                target,
                self.session_root_override.clone(),
                self.runtime_dependencies.clone(),
            )?
        };
        #[cfg(not(test))]
        let mut candidate = Self::compose_configured(
            self.paths.clone(),
            adopted,
            target,
            self.session_root_override.clone(),
            self.runtime_dependencies.clone(),
        )?;
        candidate.session_root_override = self.session_root_override.clone();
        candidate.clock = self.clock.clone();
        self.candidate_cleanup = Some(Box::new(candidate));
        let command = match self
            .handle()
            .map(|handle| {
                handle.command(Command::PrepareWorkspaceRelease {
                    workspace: self.workspace.clone().expect("scoped handle"),
                })
            })
            .transpose()
        {
            Ok(command) => command,
            Err(refusal) => {
                let deadline = self.clock.now() + Duration::from_secs(2);
                let candidate = self.candidate_cleanup.as_mut().expect("owned candidate");
                if let Err(error) = candidate.start_retirement(deadline) {
                    candidate.retirement_error.get_or_insert(error.to_string());
                }
                let _ = self.poll_candidate_cleanup();
                return Err(backend_error(refusal));
            }
        };
        let token = HostTransition {
            source: expected.clone(),
            sequence,
        };
        let original_commands = command.iter().cloned().collect();
        self.transition = Some(TransitionState {
            token: token.clone(),
            phase: if command.is_some() {
                HostRebindPhase::Preparing
            } else {
                HostRebindPhase::Prepared
            },
            candidate: self.candidate_cleanup.take(),
            facts,
            source_facts,
            preparation: None,
            command,
            validate: None,
            progress_query: None,
            progress: None,
            validation: None,
            validation_retirement_error: None,
            failure: None,
            cancel_requested: false,
            committed: false,
            released: false,
            retirement_timeout: Duration::ZERO,
            deadline: None,
            clock: self.clock.clone(),
            rebound: None,
            original_commands,
            original_queries: Vec::new(),
            cancellation_proof: CancellationProof::Unattempted,
        });
        Ok(token)
    }
    pub fn approve_rebind(&mut self, token: &HostTransition) -> Result<(), HostError> {
        self.check_transition(token)?;
        let state = self.transition.as_mut().expect("checked transition");
        if state.phase != HostRebindPhase::Prepared || state.cancel_requested {
            return Err(error("transition is not awaiting approval"));
        }
        if let Some(preparation) = &state.preparation {
            state.command = Some(
                self.backend
                    .as_ref()
                    .expect("prepared backend")
                    .handle()
                    .command(Command::ApproveWorkspaceRelease {
                        token: preparation.token.clone(),
                        leases: preparation.leases.clone(),
                    })
                    .map_err(backend_error)?,
            );
            state
                .original_commands
                .push(state.command.as_ref().expect("admitted approval").clone());
            state.phase = HostRebindPhase::Approving;
        } else {
            state.phase = HostRebindPhase::Approved;
        }
        Ok(())
    }
    pub fn cancel_rebind(&mut self, token: &HostTransition) -> Result<(), HostError> {
        self.check_transition(token)?;
        let state = self.transition.as_mut().expect("checked transition");
        if state.committed
            || state.cancel_requested
            || matches!(
                state.phase,
                HostRebindPhase::Cancelled
                    | HostRebindPhase::Rebound
                    | HostRebindPhase::Retiring
                    | HostRebindPhase::Publishing
            )
        {
            if let CancellationProof::Finished(Err(detail)) = &state.cancellation_proof {
                return Err(error(format!("transition cannot be cancelled: {detail}")));
            }
            return Err(error("transition cannot be cancelled"));
        }
        state.cancel_requested = true;
        Ok(())
    }
    /// Admission only. Target filesystem validation runs on an owned thread
    /// after the original Validate query settles, immediately before commit.
    pub fn commit_rebind(
        &mut self,
        token: &HostTransition,
        retirement_timeout: Duration,
    ) -> Result<(), HostError> {
        self.check_transition(token)?;
        let state = self.transition.as_mut().expect("checked transition");
        if state.phase != HostRebindPhase::Approved || state.cancel_requested {
            return Err(error("transition is not approved"));
        }
        state.retirement_timeout = retirement_timeout;
        state.validate = state
            .preparation
            .as_ref()
            .map(|p| {
                self.backend
                    .as_ref()
                    .expect("prepared backend")
                    .handle()
                    .query(Query::ValidateWorkspaceRelease {
                        token: p.token.clone(),
                    })
            })
            .transpose()
            .map_err(backend_error)?;
        state
            .original_queries
            .extend(state.validate.iter().cloned());
        state.phase = HostRebindPhase::Validating;
        Ok(())
    }

    /// Prepare a new post-release target after publication validation failed.
    /// This background/headless method preserves the original release proof
    /// and never admits another release operation on the retired source.
    pub fn recover_rebind(
        &mut self,
        failed: &HostTransition,
        target: Option<WorkspaceKey>,
        retirement_timeout: Duration,
    ) -> Result<HostTransition, HostError> {
        if self.shared_registry.is_some() {
            return Err(error("retained workspace hosts cannot use legacy rebind"));
        }
        self.check_transition(failed)?;
        if !self.poll_candidate_cleanup()? {
            return Err(error("previous candidate cleanup remains owned"));
        }
        self.revision
            .checked_add(1)
            .ok_or_else(|| error("binding revision exhausted"))?;
        let state = self.transition.as_ref().expect("checked failed transition");
        if state.phase != HostRebindPhase::Failed
            || !state.released
            || self.worker.is_some()
            || self.retirement_error.is_some()
        {
            return Err(error(
                "transition does not own recoverable successful retirement",
            ));
        }
        if state.validation.is_some() {
            return Err(error("previous target validation has not been joined"));
        }
        if state.validation_retirement_error.is_some() {
            return Err(error("previous target validation retirement failed"));
        }
        if let Some(candidate) = &state.candidate
            && (candidate.worker.is_some() || candidate.retirement_error.is_some())
        {
            return Err(error(
                "previous candidate retirement is incomplete or failed",
            ));
        }
        match (&failed.source.workspace, &state.preparation, &state.command) {
            (Some(_), Some(preparation), Some(commit)) => {
                if !matches!(
                    commit.try_poll().map_err(backend_error)?,
                    RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
                ) || state.progress.as_ref().is_none_or(|p| {
                    !p.pending.is_empty()
                        || !p.failures.is_empty()
                        || p.released.len() != preparation.leases.len()
                        || preparation
                            .leases
                            .iter()
                            .any(|lease| !p.released.contains(lease))
                }) {
                    return Err(error("original release evidence is incomplete"));
                }
            }
            (None, None, None) if failed.source.service.is_none() && self.backend.is_none() => {}
            _ => {
                return Err(error(
                    "original release provenance does not match source binding",
                ));
            }
        }
        let sequence = self
            .next_transition
            .checked_add(1)
            .ok_or_else(|| error("host transition sequence exhausted"))?;
        // Issuance is consumed even if later filesystem validation refuses it.
        self.next_transition = sequence;
        let adopted = read_pair(&self.paths, &self.generation, &self.backend_id)?;
        let facts = target_facts(&adopted, target.as_ref())?;
        #[cfg(test)]
        let mut candidate = if let Some(factory) = &self.factory {
            factory(self.paths.clone(), adopted, target)?
        } else {
            Self::compose_configured(
                self.paths.clone(),
                adopted,
                target,
                self.session_root_override.clone(),
                self.runtime_dependencies.clone(),
            )?
        };
        #[cfg(not(test))]
        let mut candidate = Self::compose_configured(
            self.paths.clone(),
            adopted,
            target,
            self.session_root_override.clone(),
            self.runtime_dependencies.clone(),
        )?;
        candidate.session_root_override = self.session_root_override.clone();
        candidate.clock = self.clock.clone();
        let mut state = self.transition.take().expect("validated recovery owner");
        let (phase, detail) = state.failure.clone().expect("failed transition");
        self.predecessor = Some((
            state.token.clone(),
            HostRebindPoll::Failed {
                phase,
                detail,
                progress: state.progress.clone(),
            },
        ));
        let token = HostTransition {
            source: self.binding(),
            sequence,
        };
        state.token = token.clone();
        state.candidate = Some(Box::new(candidate));
        state.facts = facts;
        state.failure = None;
        state.cancel_requested = false;
        state.phase = HostRebindPhase::Retiring;
        state.retirement_timeout = retirement_timeout;
        state.deadline = Some(self.clock.now() + retirement_timeout);
        self.transition = Some(state);
        Ok(token)
    }
    pub fn poll_rebind(&mut self, token: &HostTransition) -> Result<HostRebindPoll, HostError> {
        if !self.closed
            && let Some((previous, result)) = &self.predecessor
            && previous == token
        {
            return Ok(result.clone());
        }
        self.check_transition(token)?;
        let mut state = self.transition.take().expect("checked transition");
        let result = self.advance_transition(&mut state);
        if let Err(error) = result {
            // Contention does not consume ownership or replay an admission.
            state.failure = Some((state.phase, error.to_string()));
            state.phase = HostRebindPhase::Failed;
            if let Some(candidate) = state.candidate.as_mut() {
                let deadline = self.clock.now() + Duration::from_secs(2);
                let _ = candidate.start_retirement(deadline);
            }
        }
        let output = match state.phase {
            HostRebindPhase::Preparing => HostRebindPoll::Preparing,
            HostRebindPhase::Prepared => HostRebindPoll::Prepared(state.preparation.clone()),
            HostRebindPhase::Approving => HostRebindPoll::Approving,
            HostRebindPhase::Approved => HostRebindPoll::Approved(state.preparation.clone()),
            HostRebindPhase::Validating => HostRebindPoll::Validating,
            HostRebindPhase::Releasing => HostRebindPoll::Releasing {
                progress: state.progress.clone(),
            },
            HostRebindPhase::Retiring
            | HostRebindPhase::Publishing
            | HostRebindPhase::Cancelling => HostRebindPoll::Retiring,
            HostRebindPhase::Rebound => {
                HostRebindPoll::Rebound(state.rebound.clone().expect("published binding"))
            }
            HostRebindPhase::Cancelled => HostRebindPoll::Cancelled,
            HostRebindPhase::Failed => {
                let (phase, detail) = state.failure.clone().expect("retained failure");
                HostRebindPoll::Failed {
                    phase,
                    detail,
                    progress: state.progress.clone(),
                }
            }
        };
        self.transition = Some(state);
        Ok(output)
    }
    fn start_validation(&self, state: &mut TransitionState, source: bool) -> Result<(), HostError> {
        let paths = self.paths.clone();
        let generation = self.generation.clone();
        let backend = self.backend_id.clone();
        let candidate = state.candidate.as_ref().expect("private candidate");
        let target = candidate.workspace.clone();
        let facts = state.facts.clone();
        let outgoing = self.workspace.clone();
        let source_facts = state.source_facts.clone();
        let (send, receive) = mpsc::channel();
        let finished_at = Arc::new(std::sync::Mutex::new(None));
        let worker_finished_at = Arc::clone(&finished_at);
        #[cfg(test)]
        let validation_hook = self.validation_hook.clone();
        let worker = thread::Builder::new()
            .name("octarium-host-validation".into())
            .spawn(move || {
                #[cfg(test)]
                if let Some(hook) = &validation_hook {
                    hook();
                }
                let result = (|| {
                    let adopted = read_pair(&paths, &generation, &backend)?;
                    if source && target_facts(&adopted, outgoing.as_ref())? != source_facts {
                        return Err(error("outgoing registry or root changed"));
                    }
                    if target_facts(&adopted, target.as_ref())? != facts {
                        return Err(error("prepared target registry or root changed"));
                    }
                    Ok(())
                })()
                .map_err(|e: HostError| e.to_string());
                let _ = send.send(result);
                drop(paths);
                drop(generation);
                drop(backend);
                drop(target);
                drop(facts);
                drop(outgoing);
                drop(source_facts);
                #[cfg(test)]
                drop(validation_hook);
                *worker_finished_at.lock_or_recover() = Some(Instant::now());
            })
            .map_err(|e| error(e.to_string()))?;
        state.validation = Some(Validation {
            receive,
            worker,
            finished_at,
        });
        Ok(())
    }
    fn validation_result(state: &mut TransitionState) -> Result<bool, HostError> {
        state.poll_validation(state.deadline)
    }
    fn advance_transition(&mut self, state: &mut TransitionState) -> Result<(), HostError> {
        use HostRebindPhase::*;
        if !state.released && self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            self.poll_retirement()?;
            return Err(error(
                "outgoing backend worker ended before release completion",
            ));
        }
        if !matches!(state.phase, Failed | Cancelling | Cancelled)
            && let Some(candidate) = state.candidate.as_mut()
            && candidate.workspace.is_some()
            && candidate
                .worker
                .as_ref()
                .is_none_or(JoinHandle::is_finished)
        {
            candidate.poll_retirement()?;
            return Err(error("prepared backend worker ended before publication"));
        }
        if state.cancel_requested
            && !state.committed
            && state.validation_retirement_error.is_none()
            && !state
                .failure
                .as_ref()
                .is_some_and(|(phase, _)| *phase == Cancelling)
            && !matches!(state.phase, Preparing | Approving | Cancelling | Cancelled)
        {
            if let Some(p) = &state.preparation {
                state.command = Some(
                    self.handle()
                        .expect("outgoing backend")
                        .command(Command::CancelWorkspaceRelease {
                            token: p.token.clone(),
                        })
                        .map_err(backend_error)?,
                );
                state.original_commands.push(
                    state
                        .command
                        .as_ref()
                        .expect("admitted cancellation")
                        .clone(),
                );
            } else if state
                .command
                .as_ref()
                .is_some_and(|request| matches!(request.try_poll(), Ok(RequestPoll::Ready(Err(_)))))
            {
                // A refused original preparation owns no release token. Its
                // original handle stays retained while private cleanup runs.
                state.command = None;
            }
            state.phase = Cancelling;
        }
        match state.phase {
            Preparing => {
                if let Some(result) = poll(state.command.as_ref().expect("original prepare"))? {
                    let CommandResult::Prepared(p) = result else {
                        return Err(error("original prepare returned an unexpected result"));
                    };
                    if Some(&p.token.service) != self.service_id().as_ref() {
                        return Err(error("preparation belongs to a stale service"));
                    }
                    state.preparation = Some(p);
                    state.command = None;
                    state.phase = Prepared;
                }
            }
            Approving => {
                if let Some(result) = poll(state.command.as_ref().expect("original approval"))? {
                    if !matches!(result, CommandResult::Applied { .. }) {
                        return Err(error("original approval returned an unexpected result"));
                    }
                    state.command = None;
                    state.phase = Approved;
                }
            }
            Validating => {
                if let Some(request) = &state.validate {
                    let Some(result) = poll(request)? else {
                        return Ok(());
                    };
                    let QueryResult::ReleaseValidated(p) = result else {
                        return Err(error("original validation returned an unexpected result"));
                    };
                    if state.preparation.as_ref().is_none_or(|original| {
                        p.token != original.token || p.leases != original.leases
                    }) {
                        return Err(error("validated capture changed"));
                    }
                    state.validate = None;
                }
                if state.validation.is_none() {
                    self.start_validation(state, true)?;
                    return Ok(());
                }
                if !Self::validation_result(state)? {
                    return Ok(());
                }
                if let Some(p) = &state.preparation {
                    state.command = Some(
                        self.handle()
                            .expect("outgoing backend")
                            .command(Command::CommitWorkspaceRelease {
                                token: p.token.clone(),
                            })
                            .map_err(backend_error)?,
                    );
                    state
                        .original_commands
                        .push(state.command.as_ref().expect("admitted commitment").clone());
                    state.committed = true;
                    state.phase = Releasing;
                } else {
                    state.committed = true;
                    state.released = true;
                    state.phase = Retiring;
                }
            }
            Releasing => {
                // Query actual progress while preserving the original commit.
                if let Some(request) = &state.progress_query
                    && let Some(result) = poll(request)?
                {
                    let QueryResult::ReleaseProgress(progress) = result else {
                        return Err(error("progress query returned an unexpected result"));
                    };
                    state.progress = Some(progress);
                    state.progress_query = None;
                }
                let original = state.command.as_ref().expect("original commit");
                let commit = poll(original);
                if state.progress_query.is_none()
                    && (matches!(commit, Ok(None))
                        || state.progress.is_none()
                        || (matches!(commit, Ok(Some(CommandResult::Applied { .. })))
                            && state
                                .progress
                                .as_ref()
                                .is_some_and(|p| !p.pending.is_empty())))
                {
                    state.progress_query = Some(
                        self.handle()
                            .expect("outgoing backend")
                            .query(Query::WorkspaceReleaseProgress {
                                token: state
                                    .preparation
                                    .as_ref()
                                    .expect("original preparation")
                                    .token
                                    .clone(),
                            })
                            .map_err(backend_error)?,
                    );
                }
                match commit {
                    Ok(Some(CommandResult::Applied { .. })) => {
                        // Retain the final actual progress, including its exact
                        // released lease vector, before fencing its owner.
                        if state.progress.as_ref().is_some_and(|p| {
                            p.pending.is_empty()
                                && p.failures.is_empty()
                                && state.preparation.as_ref().is_some_and(|capture| {
                                    p.released.len() == capture.leases.len()
                                        && capture
                                            .leases
                                            .iter()
                                            .all(|lease| p.released.contains(lease))
                                })
                        }) {
                            state.released = true;
                            state.phase = Retiring;
                        }
                    }
                    Ok(Some(_)) => {
                        return Err(error("original commit returned an unexpected result"));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        // Finish an already-owned progress query before
                        // exposing terminal partial teardown.
                        if state
                            .progress_query
                            .as_ref()
                            .is_some_and(|q| matches!(q.try_poll(), Ok(RequestPoll::Pending)))
                        {
                            return Ok(());
                        }
                        return Err(error);
                    }
                }
            }
            Retiring => {
                if !state.released {
                    return Err(error("release completion is not owned"));
                }
                let deadline = *state
                    .deadline
                    .get_or_insert_with(|| self.clock.now() + state.retirement_timeout);
                self.start_retirement(deadline)?;
                if !self.poll_retirement()? {
                    return Ok(());
                }
                self.start_validation(state, false)?;
                state.phase = Publishing;
            }
            Publishing => {
                if !Self::validation_result(state)? {
                    return Ok(());
                }
                let revision = self
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| error("binding revision exhausted"))?;
                let mut candidate = state.candidate.take().expect("validated candidate");
                self.backend = candidate.backend.take();
                self.worker = candidate.worker.take();
                self.stop = Arc::clone(&candidate.stop);
                self.finished_at = Arc::clone(&candidate.finished_at);
                self.workspace = candidate.workspace.take();
                self.session_root_override = candidate.session_root_override.take();
                self.shared_registry = candidate.shared_registry.take();
                self.file_drafts = candidate.file_drafts.take();
                self.revision = revision;
                self.retirement_deadline = None;
                self.retirement_error = None;
                // Candidate Drop must not fence the newly published worker.
                candidate.stop = Arc::new(std::sync::atomic::AtomicBool::new(true));
                state.rebound = Some(self.binding());
                state.phase = Rebound;
            }
            Cancelling => {
                if let Some(request) = &state.command {
                    let Some(result) = poll(request)? else {
                        return Ok(());
                    };
                    if !matches!(result, CommandResult::Applied { .. }) {
                        return Err(error("original cancellation returned an unexpected result"));
                    }
                    state.command = None;
                }
                let deadline = *state
                    .deadline
                    .get_or_insert_with(|| self.clock.now() + Duration::from_secs(2));
                if state.validation.is_some() || state.validation_retirement_error.is_some() {
                    match Self::validation_result(state) {
                        Ok(false) => return Ok(()),
                        Err(error) if state.validation_retirement_error.is_some() => {
                            return Err(error);
                        }
                        Ok(true) | Err(_) => {}
                    }
                }
                if let Some(candidate) = state.candidate.as_mut() {
                    candidate.start_retirement(deadline)?;
                    if !candidate.poll_retirement()? {
                        return Ok(());
                    }
                }
                state.candidate = None;
                state.phase = Cancelled;
            }
            Failed => {
                self.observe_cancellation_proof(state);
                if let Some(candidate) = state.candidate.as_mut() {
                    if let Some(deadline) = candidate.retirement_deadline {
                        let _ = candidate.start_retirement(deadline);
                    }
                    let _ = candidate.poll_retirement();
                }
                if state.validation.is_some() {
                    let _ = Self::validation_result(state);
                }
            }
            Prepared | Approved | Cancelled | Rebound => {}
        }
        Ok(())
    }
    fn observe_cancellation_proof(&self, state: &mut TransitionState) {
        if !state.committed || state.released {
            return;
        }
        if matches!(state.cancellation_proof, CancellationProof::Unattempted) {
            let Some(original) = &state.command else {
                return;
            };
            let Ok(RequestPoll::Ready(Err(refusal))) = original.try_poll() else {
                return;
            };
            if refusal.code == octarium_api::ErrorCode::PartialTeardown {
                return;
            }
            let admitted = (|| {
                let preparation = state
                    .preparation
                    .as_ref()
                    .ok_or_else(|| error("missing original preparation"))?;
                if self.binding() != state.token.source
                    || self.service_id().as_ref() != Some(&preparation.token.service)
                    || original.id().service != preparation.token.service
                {
                    return Err(error("failed commitment source identity changed"));
                }
                self.handle()
                    .ok_or_else(|| error("failed commitment source is unavailable"))?
                    .query(Query::ValidateWorkspaceRelease {
                        token: preparation.token.clone(),
                    })
                    .map_err(backend_error)
            })();
            state.cancellation_proof = match admitted {
                Ok(request) => {
                    state.original_queries.push(request.clone());
                    CancellationProof::Pending(request)
                }
                Err(error) => CancellationProof::Finished(Err(error.to_string())),
            };
        }
        let CancellationProof::Pending(request) = &state.cancellation_proof else {
            return;
        };
        let result = match request.try_poll() {
            Ok(RequestPoll::Pending) => return,
            Err(error) if error.code == octarium_api::ErrorCode::Busy => return,
            Ok(RequestPoll::Ready(Ok(QueryResult::ReleaseValidated(proof)))) => {
                if self.cancellation_proof_matches(state, request, &proof) {
                    state.committed = false;
                    Ok(())
                } else {
                    Err("failed commitment validation identity or capture changed".into())
                }
            }
            Ok(RequestPoll::Ready(Ok(_))) => {
                Err("failed commitment validation returned an unexpected result".into())
            }
            Ok(RequestPoll::Ready(Err(error))) | Err(error) => Err(error.to_string()),
        };
        state.cancellation_proof = CancellationProof::Finished(result);
    }
    fn cancellation_proof_matches(
        &self,
        state: &TransitionState,
        request: &RequestHandle<QueryResult>,
        proof: &ReleasePreparation,
    ) -> bool {
        self.binding() == state.token.source
            && state.preparation.as_ref().is_some_and(|original| {
                proof.token == original.token
                    && proof.leases == original.leases
                    && self.service_id().as_ref() == Some(&original.token.service)
                    && request.id().service == original.token.service
            })
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::super::{WorkerWake, activate};
    use super::*;
    use crate::{
        backend::{LocalBackend, LocalBackendConfig, try_allocate_service_id},
        domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId},
        files::FileServiceAdapter,
        persistence::{
            DraftStore, GenerationDraftStore, UiMetadataStore, UiStateV3, paths_for_metadata_store,
        },
        sessions::service::RuntimeService,
        workspaces::WorkspaceRegistryAdapter,
    };
    use octarium_api::DraftScope;

    mod candidate_admission {
        use super::*;

        #[test]
        fn rework_full_prepare_refusal_retains_candidate_until_actual_successful_join() {
            let (mut f, _step, _runtime, trace, release) = stepped_fixture();
            drop(release);
            let source = f.host.binding();
            let handle = f.host.handle().unwrap();
            let requests: Vec<_> = (0..256)
                .map(|_| {
                    handle
                        .command(Command::OpenSession {
                            session: octarium_api::SessionKey {
                                workspace: f.b.clone(),
                                session: crate::domain::SessionId::new("full-join-foreign"),
                            },
                        })
                        .unwrap()
                })
                .collect();
            let before = handle.query(Query::Registry).unwrap();
            let held = hold_actual_candidates(&mut f);
            let refusal = f
                .host
                .prepare_rebind(&source, Some(f.b.clone()))
                .unwrap_err();
            assert!(refusal.to_string().contains("QueueFull"), "{refusal}");
            let after = handle.query(Query::Registry).unwrap();
            assert_eq!(after.id().sequence, before.id().sequence + 1);
            let candidate = f.host.candidate_cleanup.as_ref().unwrap();
            assert!(candidate.worker.is_some());
            assert!(!candidate.worker.as_ref().unwrap().is_finished());
            let deadline = candidate.retirement_deadline.unwrap();
            assert!(f.host.prepare_rebind(&source, Some(f.b.clone())).is_err());
            assert_eq!(
                f.host
                    .candidate_cleanup
                    .as_ref()
                    .unwrap()
                    .retirement_deadline,
                Some(deadline)
            );
            assert_eq!(held.calls.load(Ordering::SeqCst), 1);
            held.unblock();
            join_owned_candidate_cleanup(&mut f.host).unwrap();
            assert!(f.host.candidate_cleanup.is_none());
            assert_eq!(held.calls.load(Ordering::SeqCst), 1);
            assert_eq!(f.host.binding(), source);
            assert_eq!(trace.lock().unwrap().starts, 0);
            assert_eq!(trace.lock().unwrap().stops, 0);
            f.host.shutdown(Duration::from_secs(2)).unwrap();
            assert!(f.host.worker.is_none());
            assert!(
                requests
                    .iter()
                    .all(|request| matches!(request.try_poll(), Ok(RequestPoll::Ready(Err(_)))))
            );
        }

        #[test]
        fn rework_busy_cleanup_allows_only_explicit_fresh_prepare_after_join() {
            let mut f = fixture(true);
            let (trace, release) = inject(&mut f);
            drop(release);
            let source = f.host.binding();
            let cancelled = f.host.prepare_rebind(&source, None).unwrap();
            observe(&mut f.host, &cancelled, |value| {
                matches!(value, HostRebindPoll::Prepared(_))
            });
            f.host.cancel_rebind(&cancelled).unwrap();
            observe(&mut f.host, &cancelled, |value| {
                matches!(value, HostRebindPoll::Cancelled)
            });
            let healthy_factory = f.host.factory.clone();
            let handle = f.host.handle().unwrap();
            let before = handle.query(Query::Registry).unwrap();
            let held = hold_actual_candidates(&mut f);
            actual_busy_candidate_refusal(&mut f);
            let after = handle.query(Query::Registry).unwrap();
            assert_eq!(after.id().sequence, before.id().sequence + 1);
            let candidate = f.host.candidate_cleanup.as_ref().unwrap();
            let old_service = candidate.service_id().unwrap();
            let cleanup_deadline = candidate.retirement_deadline.unwrap();
            assert!(!candidate.worker.as_ref().unwrap().is_finished());
            let sequence = f.host.next_transition;
            assert!(f.host.prepare_rebind(&source, Some(f.b.clone())).is_err());
            assert!(
                f.host
                    .recover_rebind(&cancelled, None, Duration::from_secs(2))
                    .is_err()
            );
            assert_eq!(f.host.next_transition, sequence);
            assert_eq!(held.calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                f.host
                    .candidate_cleanup
                    .as_ref()
                    .unwrap()
                    .retirement_deadline,
                Some(cleanup_deadline)
            );
            held.unblock();
            join_owned_candidate_cleanup(&mut f.host).unwrap();
            assert!(f.host.candidate_cleanup.is_none());
            assert_eq!(held.calls.load(Ordering::SeqCst), 1);
            f.host.factory = healthy_factory;
            let fresh = f.host.prepare_rebind(&source, Some(f.b.clone())).unwrap();
            assert_eq!(fresh.sequence(), sequence + 1);
            assert_ne!(
                f.host
                    .transition
                    .as_ref()
                    .unwrap()
                    .candidate
                    .as_ref()
                    .unwrap()
                    .service_id()
                    .as_ref(),
                Some(&old_service)
            );
            observe(&mut f.host, &fresh, |value| {
                matches!(value, HostRebindPoll::Prepared(_))
            });
            f.host.cancel_rebind(&fresh).unwrap();
            observe(&mut f.host, &fresh, |value| {
                matches!(value, HostRebindPoll::Cancelled)
            });
            assert_eq!(f.host.binding(), source);
            assert_eq!(trace.lock().unwrap().stops, 0);
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn rework_admission_cleanup_timeout_and_panic_stay_failed_after_owned_join() {
            for panic in [false, true] {
                let mut f = fixture(true);
                let (_trace, release) = inject(&mut f);
                drop(release);
                let source = f.host.binding();
                let held = hold_actual_candidates(&mut f);
                actual_busy_candidate_refusal(&mut f);
                let deadline = f
                    .host
                    .candidate_cleanup
                    .as_ref()
                    .unwrap()
                    .retirement_deadline
                    .unwrap();
                if panic {
                    held.candidates.lock().unwrap()[0]
                        .trace
                        .lock()
                        .unwrap()
                        .panic_poll = true;
                } else {
                    while Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(2));
                    }
                    let first = f
                        .host
                        .prepare_rebind(&source, Some(f.b.clone()))
                        .unwrap_err()
                        .to_string();
                    assert!(
                        first.contains("did not stop within the deadline"),
                        "{first}"
                    );
                    assert!(f.host.candidate_cleanup.as_ref().unwrap().worker.is_some());
                    assert_eq!(
                        f.host
                            .prepare_rebind(&source, Some(f.b.clone()))
                            .unwrap_err()
                            .to_string(),
                        first
                    );
                }
                held.unblock();
                let error = join_owned_candidate_cleanup(&mut f.host)
                    .unwrap_err()
                    .to_string();
                assert!(
                    error.contains(if panic {
                        "worker panicked"
                    } else {
                        "did not stop within the deadline"
                    }),
                    "{error}"
                );
                let candidate = f.host.candidate_cleanup.as_ref().unwrap();
                assert!(candidate.worker.is_none());
                assert_eq!(candidate.retirement_deadline, Some(deadline));
                for _ in 0..3 {
                    assert_eq!(
                        f.host
                            .prepare_rebind(&source, Some(f.b.clone()))
                            .unwrap_err()
                            .to_string(),
                        error
                    );
                    assert_eq!(f.host.binding(), source);
                    assert_eq!(f.host.next_transition, 1);
                    assert_eq!(held.calls.load(Ordering::SeqCst), 1);
                }
                assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
                let join_deadline = Instant::now() + Duration::from_secs(1);
                while f.host.worker.is_some() {
                    let _ = f.host.poll_retirement();
                    assert!(Instant::now() < join_deadline);
                    thread::sleep(Duration::from_millis(2));
                }
                assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
            }
        }

        #[test]
        fn rework_shutdown_retains_admission_cleanup_under_original_deadlines() {
            let mut f = fixture(true);
            let (_trace, release) = inject(&mut f);
            drop(release);
            let held = hold_actual_candidates(&mut f);
            actual_busy_candidate_refusal(&mut f);
            let candidate_deadline = f
                .host
                .candidate_cleanup
                .as_ref()
                .unwrap()
                .retirement_deadline
                .unwrap();
            let first = f
                .host
                .shutdown(Duration::from_millis(100))
                .unwrap_err()
                .to_string();
            assert!(
                first.contains("candidate cleanup did not retire within the shutdown deadline"),
                "{first}"
            );
            let shutdown_deadline = f.host.retirement_deadline.unwrap();
            assert!(shutdown_deadline < candidate_deadline);
            assert!(f.host.candidate_cleanup.as_ref().unwrap().worker.is_some());
            assert_eq!(
                f.host
                    .candidate_cleanup
                    .as_ref()
                    .unwrap()
                    .retirement_deadline,
                Some(candidate_deadline)
            );
            assert_eq!(
                f.host
                    .shutdown(Duration::from_secs(5))
                    .unwrap_err()
                    .to_string(),
                first
            );
            assert_eq!(f.host.retirement_deadline, Some(shutdown_deadline));
            assert_eq!(held.calls.load(Ordering::SeqCst), 1);
            held.unblock();
            join_owned_candidate_cleanup(&mut f.host).unwrap();
            assert!(f.host.candidate_cleanup.is_none());
            assert_eq!(
                f.host
                    .shutdown(Duration::from_secs(5))
                    .unwrap_err()
                    .to_string(),
                first
            );
            assert!(f.host.worker.is_none());
        }

        #[test]
        fn rework_full_prepare_admission_cannot_create_a_second_unjoined_candidate() {
            let (mut f, _step, _runtime, _trace, release) = stepped_fixture();
            drop(release);
            let source = f.host.binding();
            let handle = f.host.handle().unwrap();
            let foreign = octarium_api::SessionKey {
                workspace: f.b.clone(),
                session: crate::domain::SessionId::new("wrong-workspace-full-admission"),
            };
            let requests: Vec<_> = (0..256)
                .map(|_| {
                    handle
                        .command(Command::OpenSession {
                            session: foreign.clone(),
                        })
                        .unwrap()
                })
                .collect();
            let held = hold_actual_candidates(&mut f);
            let refusal = f
                .host
                .prepare_rebind(&source, Some(f.b.clone()))
                .unwrap_err();
            assert!(refusal.to_string().contains("QueueFull"), "{refusal}");
            assert_eq!(f.host.binding(), source);
            assert!(f.host.transition.is_none());
            assert_eq!(held.calls.load(Ordering::SeqCst), 1);
            assert!(
                requests
                    .iter()
                    .all(|r| matches!(r.try_poll(), Ok(RequestPoll::Pending)))
            );
            assert!(f.host.prepare_rebind(&source, Some(f.b.clone())).is_err());
            assert_eq!(
                held.calls.load(Ordering::SeqCst),
                1,
                "a second real candidate escaped before cleanup"
            );
            assert_eq!(f.host.next_transition, 1);
        }

        #[test]
        fn rework_busy_prepare_admission_cannot_create_a_second_unjoined_candidate() {
            let (mut f, _step, _runtime, _trace, release) = stepped_fixture();
            drop(release);
            let source = f.host.binding();
            let held = hold_actual_candidates(&mut f);
            let backend = f.host.backend.take().unwrap();
            let admitted = backend.test_with_admission_held(|same_owner| {
                f.host.backend = Some(same_owner);
                assert_eq!(f.host.binding(), source);
                let refusal = f
                    .host
                    .prepare_rebind(&source, Some(f.b.clone()))
                    .unwrap_err();
                assert!(refusal.to_string().contains("Busy"), "{refusal}");
                assert_eq!(f.host.binding(), source);
                assert!(f.host.transition.is_none());
                assert_eq!(held.calls.load(Ordering::SeqCst), 1);
                assert!(f.host.prepare_rebind(&source, Some(f.b.clone())).is_err());
                assert_eq!(
                    held.calls.load(Ordering::SeqCst),
                    1,
                    "a second real candidate escaped before cleanup"
                );
                assert_eq!(f.host.next_transition, 1);
            });
            if admitted.is_err() {
                f.host.backend = Some(backend);
            }
            admitted.unwrap();
        }
    }
    mod commit_admission {
        use super::*;

        #[test]
        fn actual_commit_busy_requires_one_matching_owner_proof_then_real_cancel_and_fresh_transaction()
         {
            let (mut f, step, runtime, trace, release) = stepped_fixture();
            drop(release);
            stepped_attach(&mut f, &step);
            let token = stepped_approved(&mut f, &step);
            step_to_commit_validation(&mut f, &step, &token);
            let lock = runtime.lock().unwrap();
            assert!(matches!(
                f.host.poll_rebind(&token).unwrap(),
                HostRebindPoll::Releasing { .. }
            ));
            let original = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .command
                .as_ref()
                .unwrap()
                .clone();
            stepped_failed_commit(&mut f, &step, &token);
            assert!(
                matches!(original.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Busy)
            );
            assert!(f.host.cancel_rebind(&token).is_err());
            let failed = format!("{:?}", f.host.poll_rebind(&token).unwrap());
            let proof = match &f.host.transition.as_ref().unwrap().cancellation_proof {
                CancellationProof::Pending(request) => request.clone(),
                _ => panic!("one owned pending proof required"),
            };
            let queries = f.host.transition.as_ref().unwrap().original_queries.len();
            for _ in 0..3 {
                assert_eq!(format!("{:?}", f.host.poll_rebind(&token).unwrap()), failed);
                assert!(matches!(proof.try_poll().unwrap(), RequestPoll::Pending));
                assert_eq!(
                    f.host.transition.as_ref().unwrap().original_queries.len(),
                    queries
                );
                assert!(f.host.cancel_rebind(&token).is_err());
            }
            drop(lock);
            step.run_jobs();
            step.poll(&mut f.host, &token);
            assert!(!f.host.transition.as_ref().unwrap().committed);
            assert!(matches!(
                proof.try_poll().unwrap(),
                RequestPoll::Ready(Ok(QueryResult::ReleaseValidated(_)))
            ));
            let actual = match proof.try_poll().unwrap() {
                RequestPoll::Ready(Ok(QueryResult::ReleaseValidated(value))) => value,
                _ => unreachable!(),
            };
            let state = f.host.transition.as_ref().unwrap();
            assert!(f.host.cancellation_proof_matches(state, &proof, &actual));
            let mut wrong_leases = actual.clone();
            wrong_leases.leases.clear();
            assert!(
                !f.host
                    .cancellation_proof_matches(state, &proof, &wrong_leases)
            );
            let mut wrong_token = actual.clone();
            wrong_token.token.sequence += 1;
            assert!(
                !f.host
                    .cancellation_proof_matches(state, &proof, &wrong_token)
            );
            let mut wrong_revision = actual.clone();
            wrong_revision.token.revision += 1;
            assert!(
                !f.host
                    .cancellation_proof_matches(state, &proof, &wrong_revision)
            );
            let mut wrong_service = actual.clone();
            wrong_service.token.service.epoch += 1;
            assert!(
                !f.host
                    .cancellation_proof_matches(state, &proof, &wrong_service)
            );
            f.host.cancel_rebind(&token).unwrap();
            f.host.poll_rebind(&token).unwrap();
            let cancellation = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .original_commands
                .last()
                .unwrap()
                .clone();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if matches!(step.poll(&mut f.host, &token), HostRebindPoll::Cancelled) {
                    break;
                }
                assert!(Instant::now() < deadline);
            }
            assert!(matches!(
                cancellation.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            let fresh = stepped_approved(&mut f, &step);
            assert!(fresh.sequence() > token.sequence());
            assert!(f.host.poll_rebind(&token).is_err());
            assert!(
                matches!(original.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Busy)
            );
            assert_eq!(trace.lock().unwrap().stops, 0);
            f.host
                .commit_rebind(&fresh, Duration::from_secs(2))
                .unwrap();
            loop {
                step.run_jobs();
                if !f.host.transition.as_ref().unwrap().released {
                    step.pump();
                }
                let status = f.host.poll_rebind(&fresh).unwrap();
                if matches!(status, HostRebindPoll::Rebound(_)) {
                    break;
                }
                assert!(
                    !matches!(
                        status,
                        HostRebindPoll::Failed { .. } | HostRebindPoll::Cancelled
                    ),
                    "fresh transaction failed {status:?}"
                );
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(trace.lock().unwrap().stops, 1);
            assert!(matches!(
                f.host
                    .transition
                    .as_ref()
                    .unwrap()
                    .command
                    .as_ref()
                    .unwrap()
                    .try_poll()
                    .unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            eprintln!(
                "controlled refused {:?}, proof {:?}, cancellation {:?}, fresh transaction {}",
                original.id(),
                proof.id(),
                cancellation.id(),
                fresh.sequence()
            );
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_committed_observer_capacity_busy_cannot_become_cancellable() {
            let (mut f, step, _runtime, trace, release) = stepped_fixture();
            stepped_attach(&mut f, &step);
            let token = stepped_approved(&mut f, &step);
            step_to_commit_validation(&mut f, &step, &token);
            let handle = f.host.handle().unwrap();
            let preparation = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .preparation
                .clone()
                .unwrap();
            let mut observers = Vec::new();
            for _ in 0..4 {
                for _ in 0..256 {
                    observers.push(
                        handle
                            .command(Command::CommitWorkspaceRelease {
                                token: preparation.token.clone(),
                            })
                            .unwrap(),
                    );
                }
                step.pump();
            }
            assert!(
                observers
                    .iter()
                    .all(|request| matches!(request.try_poll().unwrap(), RequestPoll::Pending))
            );
            f.host.poll_rebind(&token).unwrap();
            let original = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .command
                .as_ref()
                .unwrap()
                .clone();
            stepped_failed_commit(&mut f, &step, &token);
            assert!(
                matches!(original.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Busy)
            );
            let failed = format!("{:?}", f.host.poll_rebind(&token).unwrap());
            let proof = match &f.host.transition.as_ref().unwrap().cancellation_proof {
                CancellationProof::Pending(request) => request.clone(),
                _ => panic!("owned proof must remain pending"),
            };
            step.pump();
            assert_eq!(format!("{:?}", f.host.poll_rebind(&token).unwrap()), failed);
            assert!(
                matches!(proof.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Rejected)
            );
            let queries = f.host.transition.as_ref().unwrap().original_queries.len();
            for _ in 0..4 {
                assert_eq!(format!("{:?}", f.host.poll_rebind(&token).unwrap()), failed);
                assert!(f.host.transition.as_ref().unwrap().committed);
                assert!(f.host.cancel_rebind(&token).is_err());
                assert_eq!(
                    f.host.transition.as_ref().unwrap().original_queries.len(),
                    queries
                );
            }
            drop(release);
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                step.run_jobs();
                step.pump();
                if matches!(
                    observers[0].try_poll().unwrap(),
                    RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
                ) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "original committed work did not complete: {:?}",
                    observers[0].try_poll().unwrap()
                );
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(trace.lock().unwrap().stops, 1);
            assert!(observers.iter().all(|request| matches!(
                request.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            )));
            assert!(
                matches!(original.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Busy)
            );
            assert!(f.host.cancel_rebind(&token).is_err());
            eprintln!(
                "committed capacity refused {:?}, single rejected proof {:?}, successful original {:?}, 1024 observers, one actual stop",
                original.id(),
                proof.id(),
                observers[0].id()
            );
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_failed_zero_effect_proof_is_cached_after_runtime_unlock() {
            let (mut f, step, runtime, trace, release) = stepped_fixture();
            drop(release);
            stepped_attach(&mut f, &step);
            let token = stepped_approved(&mut f, &step);
            step_to_commit_validation(&mut f, &step, &token);
            let lock = runtime.lock().unwrap();
            f.host.poll_rebind(&token).unwrap();
            stepped_failed_commit(&mut f, &step, &token);
            f.host.poll_rebind(&token).unwrap();
            let proof = match &f.host.transition.as_ref().unwrap().cancellation_proof {
                CancellationProof::Pending(request) => request.clone(),
                _ => panic!("owned proof required"),
            };
            step.pump();
            f.host.poll_rebind(&token).unwrap();
            assert!(
                matches!(proof.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Busy)
            );
            let queries = f.host.transition.as_ref().unwrap().original_queries.len();
            drop(lock);
            step.run_jobs();
            for _ in 0..4 {
                f.host.poll_rebind(&token).unwrap();
                assert!(f.host.transition.as_ref().unwrap().committed);
                assert_eq!(
                    f.host.transition.as_ref().unwrap().original_queries.len(),
                    queries
                );
                assert!(f.host.cancel_rebind(&token).is_err());
            }
            assert_eq!(trace.lock().unwrap().stops, 0);
            // The real source can still cancel its uncommitted preparation. The host
            // retains uncertainty because its one validation did not prove that fact.
            let cancel = f
                .host
                .handle()
                .unwrap()
                .command(Command::CancelWorkspaceRelease {
                    token: f
                        .host
                        .transition
                        .as_ref()
                        .unwrap()
                        .preparation
                        .as_ref()
                        .unwrap()
                        .token
                        .clone(),
                })
                .unwrap();
            step.pump();
            assert!(matches!(
                cancel.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            step.run_jobs();
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_full_proof_admission_is_not_retried_after_capacity_recovers() {
            let (mut f, step, runtime, trace, release) = stepped_fixture();
            drop(release);
            stepped_attach(&mut f, &step);
            let token = stepped_approved(&mut f, &step);
            step_to_commit_validation(&mut f, &step, &token);
            let lock = runtime.lock().unwrap();
            f.host.poll_rebind(&token).unwrap();
            stepped_failed_commit(&mut f, &step, &token);
            let handle = f.host.handle().unwrap();
            let queries = f.host.transition.as_ref().unwrap().original_queries.len();
            let blockers: Vec<_> = (0..256)
                .map(|_| handle.query(Query::Registry).unwrap())
                .collect();
            f.host.poll_rebind(&token).unwrap();
            assert!(
                matches!(&f.host.transition.as_ref().unwrap().cancellation_proof, CancellationProof::Finished(Err(detail)) if detail.contains("QueueFull"))
            );
            drop(lock);
            step.run_jobs();
            step.pump();
            assert!(blockers.iter().all(|request| matches!(
                request.try_poll().unwrap(),
                RequestPoll::Ready(Ok(QueryResult::Registry(_)))
            )));
            for _ in 0..4 {
                f.host.poll_rebind(&token).unwrap();
                assert_eq!(
                    f.host.transition.as_ref().unwrap().original_queries.len(),
                    queries
                );
                assert!(f.host.cancel_rebind(&token).is_err());
            }
            assert_eq!(trace.lock().unwrap().stops, 0);
            let cancellation = handle
                .command(Command::CancelWorkspaceRelease {
                    token: f
                        .host
                        .transition
                        .as_ref()
                        .unwrap()
                        .preparation
                        .as_ref()
                        .unwrap()
                        .token
                        .clone(),
                })
                .unwrap();
            step.pump();
            assert!(matches!(
                cancellation.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            step.run_jobs();
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_competing_commit_after_positive_proof_refuses_cancellation_without_rollback() {
            let (mut f, step, runtime, trace, release) = stepped_fixture();
            drop(release);
            stepped_attach(&mut f, &step);
            let token = stepped_approved(&mut f, &step);
            step_to_commit_validation(&mut f, &step, &token);
            let lock = runtime.lock().unwrap();
            f.host.poll_rebind(&token).unwrap();
            stepped_failed_commit(&mut f, &step, &token);
            f.host.poll_rebind(&token).unwrap();
            drop(lock);
            step.run_jobs();
            step.poll(&mut f.host, &token);
            assert!(!f.host.transition.as_ref().unwrap().committed);
            let handle = f.host.handle().unwrap();
            let competing = handle
                .command(Command::CommitWorkspaceRelease {
                    token: f
                        .host
                        .transition
                        .as_ref()
                        .unwrap()
                        .preparation
                        .as_ref()
                        .unwrap()
                        .token
                        .clone(),
                })
                .unwrap();
            step.pump();
            assert!(matches!(
                competing.try_poll().unwrap(),
                RequestPoll::Pending
            ));
            f.host.cancel_rebind(&token).unwrap();
            f.host.poll_rebind(&token).unwrap();
            let cancellation = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .original_commands
                .last()
                .unwrap()
                .clone();
            let status = step.poll(&mut f.host, &token);
            assert!(matches!(
                status,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Cancelling,
                    ..
                }
            ));
            assert!(
                matches!(cancellation.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Rejected)
            );
            step.run_jobs();
            step.pump();
            assert!(matches!(
                competing.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            assert_eq!(trace.lock().unwrap().stops, 1);
            assert_eq!(f.host.binding(), *token.source());
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }
    }
    mod controlled_runtime {
        use super::*;

        #[test]
        fn controlled_attachment_settings_initialization_requires_runtime_availability() {
            for hold_runtime in [true, false] {
                let (mut f, step, runtime, trace, release) = stepped_fixture();
                drop(release);
                let key = octarium_api::SessionKey {
                    workspace: f.a.clone(),
                    session: crate::domain::SessionId::new("attachment-coordination"),
                };
                let handle = f.host.handle().unwrap();
                let open = handle
                    .command(Command::OpenSession {
                        session: key.clone(),
                    })
                    .unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                let before = loop {
                    step.run_jobs();
                    let request = handle
                        .query(Query::Session {
                            session: key.clone(),
                        })
                        .unwrap();
                    step.pump();
                    if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                        request.try_poll().unwrap()
                        && snapshot.settings.catalog_loaded
                        && !snapshot.settings.pending
                    {
                        break snapshot;
                    }
                    assert!(Instant::now() < deadline, "opening did not settle");
                    thread::yield_now();
                };
                assert!(matches!(
                    open.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(_))
                ));
                assert!(before.generation.is_none());
                assert!(before.settings.failure.is_none());
                let ensure = handle
                    .command(Command::EnsureSessionRuntime {
                        session: key.clone(),
                    })
                    .unwrap();
                step.pump();
                assert!(matches!(ensure.try_poll().unwrap(), RequestPoll::Pending));
                // Physically finish the original start before its completion is adopted.
                step.run_jobs();
                let guard = hold_runtime.then(|| runtime.lock().unwrap());
                step.pump();
                let first = handle
                    .query(Query::Session {
                        session: key.clone(),
                    })
                    .unwrap();
                step.pump();
                let first = match first.try_poll().unwrap() {
                    RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) => snapshot,
                    other => panic!("attachment observation missing: {other:?}"),
                };
                let commands_while_held = trace.lock().unwrap().commands.clone();
                drop(guard);
                let settled = {
                    loop {
                        step.run_jobs();
                        let request = handle
                            .query(Query::Session {
                                session: key.clone(),
                            })
                            .unwrap();
                        step.pump();
                        if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                            request.try_poll().unwrap()
                            && !snapshot.settings.pending
                        {
                            break snapshot;
                        }
                        assert!(Instant::now() < deadline, "attachment reads did not settle");
                    }
                };
                assert!(matches!(
                    ensure.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
                ));
                let commands = trace.lock().unwrap().commands.clone();
                // Keep the actual queued runtime owner alive through bounded retirement
                // and physically return every scheduled producer before reporting red.
                let jobs = Arc::clone(&step.jobs);
                let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let driver_finished = Arc::clone(&finished);
                let driver = thread::spawn(move || {
                    while !driver_finished.load(Ordering::Acquire) {
                        let batch = std::mem::take(&mut *jobs.lock().unwrap());
                        for job in batch {
                            job();
                        }
                        thread::yield_now();
                    }
                });
                let shutdown = f.host.shutdown(Duration::from_secs(2));
                finished.store(true, Ordering::Release);
                driver.join().unwrap();
                shutdown.unwrap();
                assert_eq!(first.generation, Some(1));
                assert!(!first.transition_prepared);
                assert!(before.settings.context < first.settings.context);
                if hold_runtime {
                    assert!(matches!(
                        first.runtime,
                        crate::domain::RuntimeState::Starting
                    ));
                    assert!(
                        first.settings.pending,
                        "lock contention retains the original unsent read owner"
                    );
                    assert!(
                        first.settings.failure.is_none(),
                        "internal contention is not an agent refusal"
                    );
                    assert!(first.settings.confirmed.is_none());
                    assert!(first.settings.confirmed_lease.is_none());
                    assert!(
                        commands_while_held.is_empty(),
                        "no transport admission while the runtime mutex is held"
                    );
                }
                {
                    assert!(
                        settled.settings.failure.is_none(),
                        "hold_runtime={hold_runtime}; before={before:?}; first={first:?}; settled={settled:?}; commands={commands:?}"
                    );
                    assert!(settled.settings.confirmed.is_some());
                    assert_eq!(
                        settled
                            .settings
                            .confirmed_lease
                            .as_ref()
                            .map(|lease| lease.generation),
                        Some(1)
                    );
                    assert_eq!(
                        commands
                            .iter()
                            .map(|(_, _, command)| command["type"].as_str().unwrap())
                            .collect::<Vec<_>>(),
                        ["get_state", "get_available_thinking_levels", "get_entries"]
                    );
                }
            }
        }

        #[test]
        fn controlled_approval_busy_requires_exact_cancellation_before_a_fresh_transaction() {
            let (mut f, step, runtime, trace, release) = controlled_host_fixture();
            controlled_attach(&mut f, &step, "held-real-poll-approval");
            let source = f.host.binding();
            let token = f.host.prepare_rebind(&source, None).unwrap();
            assert!(matches!(
                step.poll(&mut f.host, &token),
                HostRebindPoll::Prepared(_)
            ));
            // Preparation pauses normal polls; hold the actual runtime mutex rather
            // than inventing a queued poll while that gate is closed.
            let guard = runtime.lock().unwrap();
            f.host.approve_rebind(&token).unwrap();
            let approval = f.host.transition.as_ref().unwrap().command.clone().unwrap();
            let refused = step.poll(&mut f.host, &token);
            drop(guard);
            drop(release);
            assert!(
                matches!(
                    &refused,
                    HostRebindPoll::Failed {
                        phase: HostRebindPhase::Approving,
                        detail,
                        progress: None,
                    } if detail.contains("Busy: runtime ownership is contended")
                ),
                "{refused:?}"
            );
            assert!(matches!(
                approval.try_poll().unwrap(),
                RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Busy
            ));
            assert_eq!(f.host.binding(), source);
            assert_eq!(trace.lock().unwrap().stops, 0);
            assert!(!f.host.transition.as_ref().unwrap().committed);
            assert!(!f.host.transition.as_ref().unwrap().released);
            assert!(f.host.approve_rebind(&token).is_err());
            assert!(
                f.host
                    .commit_rebind(&token, Duration::from_secs(2))
                    .is_err()
            );

            step.run_jobs();
            f.host.cancel_rebind(&token).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                step.run_jobs();
                let value = step.poll(&mut f.host, &token);
                if matches!(value, HostRebindPoll::Cancelled) {
                    break;
                }
                assert!(!matches!(value, HostRebindPoll::Failed { .. }), "{value:?}");
                assert!(Instant::now() < deadline, "cancellation stalled: {value:?}");
            }
            let cancellation = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .original_commands
                .last()
                .unwrap();
            assert!(matches!(
                cancellation.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            assert_ne!(cancellation.id(), approval.id());
            assert_eq!(f.host.binding(), source);
            assert_eq!(trace.lock().unwrap().stops, 0);

            let fresh = controlled_approved(&mut f, &step, None);
            assert_ne!(fresh.sequence(), token.sequence());
            assert_eq!(f.host.binding(), source);
            assert_eq!(trace.lock().unwrap().starts, 1);
            assert!(matches!(
                approval.try_poll().unwrap(),
                RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Busy
            ));
            f.host.cancel_rebind(&fresh).unwrap();
            loop {
                step.run_jobs();
                let value = step.poll(&mut f.host, &fresh);
                if matches!(value, HostRebindPoll::Cancelled) {
                    break;
                }
                assert!(!matches!(value, HostRebindPoll::Failed { .. }), "{value:?}");
                assert!(
                    Instant::now() < deadline,
                    "fresh cancellation stalled: {value:?}"
                );
            }
            step.run_jobs();
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn controlled_real_poll_exposes_unsequenced_validation_assumption() {
            let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
            controlled_attach(&mut f, &step, "held-real-poll-validate");
            let token = controlled_approved(&mut f, &step, None);
            let poll = controlled_held_poll(&step, &trace);
            f.host
                .commit_rebind(&token, Duration::from_secs(2))
                .unwrap();
            let value = step.poll(&mut f.host, &token);
            drop(release);
            poll.join().unwrap();
            assert!(
                matches!(&value, HostRebindPoll::Failed {
                phase: HostRebindPhase::Validating, detail, progress: None,
            } if detail.contains("Busy: runtime ownership is contended")),
                "{value:?}"
            );
            let failure = format!("{value:?}");
            let validation = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .original_queries
                .last()
                .unwrap()
                .clone();
            assert!(
                matches!(validation.try_poll().unwrap(), RequestPoll::Ready(Err(error))
                if error.code == octarium_api::ErrorCode::Busy)
            );
            assert_eq!(trace.lock().unwrap().stops, 0);
            assert!(!f.host.transition.as_ref().unwrap().committed);
            assert!(f.host.transition.as_ref().unwrap().validation.is_none());
            step.run_jobs();
            assert_eq!(
                format!("{:?}", f.host.poll_rebind(&token).unwrap()),
                failure
            );
            assert!(
                f.host
                    .commit_rebind(&token, Duration::from_secs(2))
                    .is_err()
            );
            assert!(
                f.host
                    .recover_rebind(&token, None, Duration::from_secs(2))
                    .is_err()
            );
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn controlled_real_poll_commit_refusal_keeps_original_failure_and_zero_effects() {
            let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
            controlled_attach(&mut f, &step, "held-real-poll-commit");
            let source = f.host.binding();
            let token = controlled_approved(&mut f, &step, None);
            f.host
                .commit_rebind(&token, Duration::from_secs(2))
                .unwrap();
            assert!(matches!(
                step.poll(&mut f.host, &token),
                HostRebindPoll::Validating
            ));
            let deadline = Instant::now() + Duration::from_secs(2);
            while !f
                .host
                .transition
                .as_ref()
                .unwrap()
                .validation
                .as_ref()
                .unwrap()
                .worker
                .is_finished()
            {
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
            let poll = controlled_held_poll(&step, &trace);
            assert!(matches!(
                f.host.poll_rebind(&token).unwrap(),
                HostRebindPoll::Releasing { .. }
            ));
            let commit = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .command
                .as_ref()
                .unwrap()
                .clone();
            stepped_failed_commit(&mut f, &step, &token);
            assert!(
                matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error))
                if error.code == octarium_api::ErrorCode::Busy)
            );
            let failure = format!("{:?}", f.host.poll_rebind(&token).unwrap());
            let proof = match &f.host.transition.as_ref().unwrap().cancellation_proof {
                CancellationProof::Pending(request) => request.clone(),
                _ => panic!("actual failed Commit owns one proof request"),
            };
            // Run the retained proof under the same genuine poll mutex ownership.
            step.pump();
            f.host.poll_rebind(&token).unwrap();
            assert!(
                matches!(proof.try_poll().unwrap(), RequestPoll::Ready(Err(error))
                if error.code == octarium_api::ErrorCode::Busy)
            );
            drop(release);
            poll.join().unwrap();
            step.run_jobs();
            let queries = f.host.transition.as_ref().unwrap().original_queries.len();
            for _ in 0..3 {
                assert_eq!(
                    format!("{:?}", f.host.poll_rebind(&token).unwrap()),
                    failure
                );
                assert_eq!(f.host.binding(), source);
                assert_eq!(
                    f.host.transition.as_ref().unwrap().original_queries.len(),
                    queries
                );
                assert!(f.host.cancel_rebind(&token).is_err());
                assert!(
                    f.host
                        .commit_rebind(&token, Duration::from_secs(2))
                        .is_err()
                );
                assert!(
                    f.host
                        .recover_rebind(&token, None, Duration::from_secs(2))
                        .is_err()
                );
            }
            assert_eq!(trace.lock().unwrap().stops, 0);
            assert_eq!(trace.lock().unwrap().starts, 1);
            assert!(
                matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error))
                if error.code == octarium_api::ErrorCode::Busy)
            );
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn controlled_exact_stop_timed_out_once_and_queued_expiry_never_dispatches_or_revives() {
            for queued_expiry in [false, true] {
                let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
                drop(release);
                trace.lock().unwrap().fail_stop = true;
                controlled_attach(&mut f, &step, "controlled-stop-deadline");
                let source = f.host.binding();
                let token = controlled_approved(&mut f, &step, None);
                let preparation = f
                    .host
                    .transition
                    .as_ref()
                    .unwrap()
                    .preparation
                    .clone()
                    .unwrap();
                controlled_commit_admission(&mut f, &step, &token, Duration::from_secs(2));
                let commit = f
                    .host
                    .transition
                    .as_ref()
                    .unwrap()
                    .command
                    .as_ref()
                    .unwrap()
                    .clone();
                let value = if queued_expiry {
                    // The real committed deadline began before its acknowledgement.
                    // Keep its registered exact worker queued for the unchanged750ms.
                    let elapsed_deadline = Instant::now() + crate::sessions::service::STOP_TIMEOUT;
                    while Instant::now() < elapsed_deadline {
                        thread::yield_now();
                    }
                    assert_eq!(trace.lock().unwrap().stops, 0);
                    let observation_deadline = Instant::now() + Duration::from_secs(1);
                    loop {
                        let value = step.poll(&mut f.host, &token);
                        if matches!(value, HostRebindPoll::Failed { .. }) {
                            break value;
                        }
                        assert!(
                            matches!(value, HostRebindPoll::Releasing { .. }),
                            "{value:?}"
                        );
                        assert!(Instant::now() < observation_deadline);
                    }
                } else {
                    controlled_release_result(&mut f, &step, &token)
                };
                let HostRebindPoll::Failed {
                    phase,
                    detail,
                    progress: Some(progress),
                } = &value
                else {
                    panic!("exact release must retain its real failure: {value:?}");
                };
                assert_eq!(*phase, HostRebindPhase::Releasing);
                assert!(detail.contains("PartialTeardown"));
                assert!(progress.pending.is_empty());
                assert!(progress.released.is_empty());
                assert_eq!(progress.failures.len(), 1);
                assert_eq!(
                    progress.failures[0].code,
                    octarium_api::ErrorCode::DeadlineExceeded
                );
                assert_eq!(
                    progress.failures[0].resource.as_deref(),
                    Some(&octarium_api::identity::ResourceKey::Session(
                        preparation.leases[0].session.clone()
                    ))
                );
                assert_eq!(trace.lock().unwrap().stops, usize::from(!queued_expiry));
                assert!(
                    matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error))
                    if error.code == octarium_api::ErrorCode::PartialTeardown)
                );
                eprintln!(
                    "queued_expiry={queued_expiry}, original={:?}, progress={progress:?}",
                    commit.id()
                );
                let failure = format!("{value:?}");
                // Execute the original registered job late; its actual deadline check
                // must prevent dispatch and cannot replace the retained failure.
                step.run_jobs();
                step.pump();
                step.run_jobs();
                for _ in 0..3 {
                    assert_eq!(
                        format!("{:?}", f.host.poll_rebind(&token).unwrap()),
                        failure
                    );
                    assert_eq!(f.host.binding(), source);
                    assert_eq!(trace.lock().unwrap().stops, usize::from(!queued_expiry));
                    assert!(
                        f.host
                            .commit_rebind(&token, Duration::from_secs(2))
                            .is_err()
                    );
                    assert!(f.host.cancel_rebind(&token).is_err());
                    assert!(
                        f.host
                            .recover_rebind(&token, None, Duration::from_secs(2))
                            .is_err()
                    );
                }
                assert_eq!(
                    f.host
                        .transition
                        .as_ref()
                        .unwrap()
                        .command
                        .as_ref()
                        .unwrap()
                        .id(),
                    commit.id()
                );
                f.host.shutdown(Duration::from_secs(2)).unwrap();
            }
        }
    }
    mod host_switching {
        use super::*;

        #[test]
        fn actual_host_two_workspaces_and_none_keep_split_and_drafts_and_retire_admission() {
            let mut f = fixture(false);
            let original = std::fs::read(f.metadata.path()).unwrap();
            let activation = std::fs::read(f.host.paths.activation_path()).unwrap();
            let client =
                std::fs::read(f.host.paths.client_state_path(f.host.generation())).unwrap();
            let backend =
                std::fs::read(f.host.paths.backend_state_path(f.host.generation())).unwrap();
            let generation = f.host.generation.clone();
            let paths = f.host.paths.root().to_path_buf();
            let rollback_draft = f._dir.path().join("drafts-v1/preserved-draft");
            std::fs::create_dir_all(rollback_draft.parent().unwrap()).unwrap();
            std::fs::write(&rollback_draft, b"unsubmitted rollback bytes").unwrap();
            let client_draft = f
                .host
                .paths
                .client_drafts_dir(&generation)
                .join("preserved-client-draft");
            std::fs::create_dir_all(client_draft.parent().unwrap()).unwrap();
            std::fs::write(&client_draft, b"independent client draft bytes").unwrap();
            let preference_store = crate::persistence::open_paired_client_store(
                f.host.paths.clone(),
                generation.clone(),
            );
            let preferences = preference_store.load().unwrap();
            let first = switch(&mut f.host, Some(f.a.clone()));
            let handle = f.host.handle().unwrap();
            let service = handle.identity();
            let registry = handle.query(Query::Registry).unwrap();
            assert!(matches!(
                registry.wait_timeout(Duration::from_secs(2)).unwrap(),
                RequestPoll::Ready(Ok(QueryResult::Registry(_)))
            ));
            let subscription = handle
                .snapshot_subscribe(vec![], None)
                .unwrap()
                .subscription;
            let second = switch(&mut f.host, Some(f.b.clone()));
            assert_ne!(f.host.service_id().unwrap(), service);
            assert!(f.host.approve_rebind(&first).is_err());
            assert!(
                handle
                    .command(Command::PrepareWorkspaceRelease {
                        workspace: f.a.clone()
                    })
                    .is_err()
            );
            assert!(handle.snapshot_subscribe(vec![], None).is_err());
            let outcome = handle
                .query(Query::RequestOutcome {
                    request: registry.id().clone(),
                })
                .unwrap();
            assert_eq!(outcome.id().service, service);
            assert!(outcome.id().sequence > registry.id().sequence);
            assert!(matches!(
                outcome.try_poll().unwrap(),
                RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
                    octarium_api::requests::RetainedOutcome::Query(Ok(_))
                )))
            ));
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                if matches!(
                    subscription.try_poll().unwrap(),
                    octarium_api::SubscriptionPoll::Closed
                ) {
                    break;
                }
                assert!(Instant::now() < deadline);
            }
            assert!(matches!(
                f.host.poll_rebind(&second).unwrap(),
                HostRebindPoll::Rebound(_)
            ));
            switch(&mut f.host, None);
            assert!(f.host.handle().is_none());
            assert!(f.host.file_drafts().is_none());
            switch(&mut f.host, Some(f.a));
            assert_eq!(f.host.generation(), generation);
            assert_eq!(f.host.paths.root(), paths);
            assert_eq!(
                std::fs::read(&rollback_draft).unwrap(),
                b"unsubmitted rollback bytes"
            );
            assert_eq!(
                std::fs::read(&client_draft).unwrap(),
                b"independent client draft bytes"
            );
            assert_eq!(preference_store.load().unwrap(), preferences);
            assert_eq!(std::fs::read(f.metadata.path()).unwrap(), original);
            assert_eq!(
                std::fs::read(f.host.paths.activation_path()).unwrap(),
                activation
            );
            assert_eq!(
                std::fs::read(f.host.paths.client_state_path(&generation)).unwrap(),
                client
            );
            assert_eq!(
                std::fs::read(f.host.paths.backend_state_path(&generation)).unwrap(),
                backend
            );
            let mut preferences = preferences;
            preferences.appearance =
                crate::domain::settings::appearance::AppearancePreference::Dark;
            preference_store.apply(&preferences).unwrap();
            assert_eq!(preference_store.load().unwrap(), preferences);
            let current = read_pair(&f.host.paths, &generation, &f.host.backend_id).unwrap();
            assert_eq!(
                current.published.client_state.appearance,
                preferences.appearance
            );
            assert_eq!(
                std::fs::read(f.host.paths.backend_state_path(&generation)).unwrap(),
                backend
            );
            assert_eq!(std::fs::read(f.metadata.path()).unwrap(), original);
            assert_eq!(
                std::fs::read(f.host.paths.activation_path()).unwrap(),
                activation
            );
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_prepare_cancel_requires_explicit_approval_and_preserves_binding() {
            let mut f = fixture(true);
            let source = f.host.binding();
            let token = f.host.prepare_rebind(&source, Some(f.b.clone())).unwrap();
            let result = observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Prepared(_))
            });
            let HostRebindPoll::Prepared(Some(p)) = result else {
                panic!("actual capture");
            };
            assert_eq!(p.token.service, source.service.clone().unwrap());
            assert!(
                f.host
                    .commit_rebind(&token, Duration::from_secs(1))
                    .is_err()
            );
            f.host.cancel_rebind(&token).unwrap();
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Cancelled)
            });
            assert_eq!(f.host.binding(), source);
            assert!(f.host.cancel_rebind(&token).is_err());
            assert!(f.host.approve_rebind(&token).is_err());
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn invalid_target_and_pair_changes_preserve_source_without_release_replay() {
            let mut f = fixture(true);
            let source = f.host.binding();
            let foreign = WorkspaceKey {
                backend: BackendId::parse("foreign").unwrap(),
                workspace: f.b.workspace.clone(),
            };
            assert!(f.host.prepare_rebind(&source, Some(foreign)).is_err());
            let missing = WorkspaceKey {
                backend: f.b.backend.clone(),
                workspace: WorkspaceId::parse("missing").unwrap(),
            };
            assert!(f.host.prepare_rebind(&source, Some(missing)).is_err());
            assert_eq!(f.host.binding(), source);
            let token = f.host.prepare_rebind(&source, Some(f.b)).unwrap();
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Prepared(_))
            });
            f.host.approve_rebind(&token).unwrap();
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Approved(_))
            });
            let path = f.host.paths.activation_path();
            let bytes = std::fs::read(&path).unwrap();
            std::fs::write(&path, b"corrupt fixture").unwrap();
            f.host
                .commit_rebind(&token, Duration::from_secs(2))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if matches!(
                    f.host.poll_rebind(&token).unwrap(),
                    HostRebindPoll::Failed {
                        phase: HostRebindPhase::Validating,
                        ..
                    }
                ) {
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(f.host.binding(), source);
            assert!(!f.host.transition.as_ref().unwrap().committed);
            assert!(
                f.host
                    .commit_rebind(&token, Duration::from_secs(2))
                    .is_err()
            );
            std::fs::write(&path, bytes).unwrap();
            f.host.cancel_rebind(&token).unwrap();
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Cancelled)
            });
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }
    }
    mod recovery {
        use super::*;

        #[test]
        fn rework_recovery_helper_rejects_ineligible_target_without_repeated_successor_issuance() {
            let mut f = fixture(true);
            // Establish the publication failure before testing recovery eligibility.
            // Held-poll Busy behavior has its own explicitly controlled tests.
            let (trace, release) = inject_with_executor(
                &mut f,
                crate::sessions::service::WorkerSpawner::new(|job| job()),
            );
            drop(release);
            attach(&mut f.host, &f.a, "ineligible-helper-recovery");
            let (failed, root) = actual_publication_failure(&mut f);
            std::fs::create_dir(&root).unwrap();
            let source = f.host.binding();
            let state = f.host.transition.as_ref().unwrap();
            let sequence = f.host.next_transition;
            let commands: Vec<_> = state
                .original_commands
                .iter()
                .map(|r| r.id().clone())
                .collect();
            let queries: Vec<_> = state
                .original_queries
                .iter()
                .map(|r| r.id().clone())
                .collect();
            let target = WorkspaceKey {
                backend: BackendId::parse("foreign-recovery-helper").unwrap(),
                workspace: f.b.workspace.clone(),
            };
            let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                actual_recovery(&mut f, &failed, Some(target))
            }));
            assert!(refused.is_err());
            assert_eq!(
                f.host.next_transition, sequence,
                "the fixture retried a real ineligible recovery error"
            );
            assert_eq!(f.host.binding(), source);
            let state = f.host.transition.as_ref().unwrap();
            assert_eq!(state.token, failed);
            assert_eq!(
                state
                    .original_commands
                    .iter()
                    .map(|r| r.id().clone())
                    .collect::<Vec<_>>(),
                commands
            );
            assert_eq!(
                state
                    .original_queries
                    .iter()
                    .map(|r| r.id().clone())
                    .collect::<Vec<_>>(),
                queries
            );
            assert_eq!(trace.lock().unwrap().stops, 1);
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_recovery_to_former_source_uses_a_fresh_service_without_reviving_lease_or_replaying_release()
         {
            let mut f = fixture(true);
            // This control targets publication failure and service/lease replacement,
            // not adversarial producer contention. Execute its fake adapter jobs in
            // order; the actual host Backend worker and its retirement still run.
            let (trace, release) = inject_with_executor(
                &mut f,
                crate::sessions::service::WorkerSpawner::new(|job| job()),
            );
            drop(release);
            attach(&mut f.host, &f.a, "recover-former-source");
            let source = f.host.binding();
            let handle = f.host.handle().unwrap();
            assert!(f.host.prepare_rebind(&source, Some(f.a.clone())).is_err());
            let (failed, root) = actual_publication_failure(&mut f);
            let original = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .command
                .as_ref()
                .unwrap()
                .clone();
            let lease = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .preparation
                .as_ref()
                .unwrap()
                .leases[0]
                .clone();
            let predecessor = f.host.poll_rebind(&failed).unwrap();
            std::fs::create_dir(&root).unwrap();
            let target = Some(f.a.clone());
            let successor = actual_recovery(&mut f, &failed, target);
            observe(&mut f.host, &successor, |p| {
                matches!(p, HostRebindPoll::Rebound(_))
            });
            assert_ne!(f.host.service_id().as_ref(), source.service());
            assert!(f.host.binding().revision() > source.revision());
            assert_eq!(f.host.workspace(), Some(&f.a));
            assert_eq!(
                f.host
                    .transition
                    .as_ref()
                    .unwrap()
                    .command
                    .as_ref()
                    .unwrap()
                    .id(),
                original.id()
            );
            assert!(matches!(
                original.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            assert_eq!(
                format!("{:?}", f.host.poll_rebind(&failed).unwrap()),
                format!("{predecessor:?}")
            );
            assert!(f.host.approve_rebind(&failed).is_err());
            assert!(
                handle
                    .command(Command::PrepareWorkspaceRelease {
                        workspace: f.a.clone()
                    })
                    .is_err()
            );
            assert!(handle.snapshot_subscribe(vec![], None).is_err());
            let outcome = handle
                .query(Query::RequestOutcome {
                    request: original.id().clone(),
                })
                .unwrap();
            assert!(matches!(
                outcome.try_poll().unwrap(),
                RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
                    octarium_api::requests::RetainedOutcome::Command(Ok(_))
                )))
            ));
            let stale = f
                .host
                .handle()
                .unwrap()
                .command(Command::ReleaseSession { lease })
                .unwrap();
            assert!(
                matches!(stale.wait_timeout(Duration::from_secs(2)).unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::StaleService)
            );
            assert_eq!(trace.lock().unwrap().starts, 1);
            assert_eq!(trace.lock().unwrap().stops, 1);
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_none_source_recovers_to_none_without_service_worker_runtime_or_invented_release_proof()
         {
            let mut f = fixture(false);
            let source = f.host.binding();
            assert!(f.host.prepare_rebind(&source, None).is_err());
            let constructions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let observed = Arc::clone(&constructions);
            let trace = Arc::new(std::sync::Mutex::new(RuntimeTrace::default()));
            let factory_trace = Arc::clone(&trace);
            f.host.factory = Some(Arc::new(move |paths, adopted, target| {
                let trace = Arc::clone(&factory_trace);
                let constructions = Arc::clone(&observed);
                LocalBackendHost::compose_with(
                    paths,
                    adopted,
                    target,
                    move |service, root| {
                        constructions.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        RuntimeService::with_runtime(
                            service,
                            ControlledRuntime {
                                trace,
                                stop_gate: Arc::new(std::sync::Mutex::new(None)),
                            },
                            crate::sessions::service::WorkerSpawner::threaded(),
                            root.join("isolated-sessions"),
                        )
                    },
                    Arc::new(|_| {
                        Ok(octarium_agent_protocol::ModelCatalog {
                            models: vec![],
                            capabilities: vec![],
                            default: octarium_agent_protocol::ModelDefaults {
                                model: None,
                                thinking: None,
                            },
                            session_options: Vec::new(),
                        })
                    }),
                )
            }));
            let (failed, _root) = actual_publication_failure(&mut f);
            let state = f.host.transition.as_ref().unwrap();
            assert!(
                state.command.is_none() && state.preparation.is_none() && state.progress.is_none()
            );
            assert!(state.original_commands.is_empty() && state.original_queries.is_empty());
            assert!(failed.source.service.is_none());
            assert!(f.host.worker.is_none());
            let before = constructions.load(std::sync::atomic::Ordering::SeqCst);
            let predecessor = f.host.poll_rebind(&failed).unwrap();
            let successor = actual_recovery(&mut f, &failed, None);
            assert!(successor.sequence() > failed.sequence());
            observe(&mut f.host, &successor, |p| {
                matches!(p, HostRebindPoll::Rebound(_))
            });
            assert!(
                f.host.handle().is_none()
                    && f.host.worker.is_none()
                    && f.host.workspace().is_none()
            );
            assert!(f.host.binding().revision() > source.revision());
            assert!(f.host.file_drafts().is_none());
            assert_eq!(
                constructions.load(std::sync::atomic::Ordering::SeqCst),
                before
            );
            assert_eq!(trace.lock().unwrap().starts, 0);
            assert_eq!(trace.lock().unwrap().stops, 0);
            assert_eq!(
                format!("{:?}", f.host.poll_rebind(&failed).unwrap()),
                format!("{predecessor:?}")
            );
            assert!(
                f.host
                    .recover_rebind(&failed, None, Duration::from_secs(2))
                    .is_err()
            );
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_host_retirement_timeout_with_a_real_owned_poll_stays_failed_after_physical_completion()
         {
            let mut f = fixture(true);
            let (trace, release) = inject(&mut f);
            trace.lock().unwrap().hold_poll = true;
            let deadline = Instant::now() + Duration::from_secs(2);
            while !trace.lock().unwrap().poll_started {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert!(f.host.shutdown(Duration::from_millis(10)).is_err());
            assert!(f.host.worker.is_some());
            assert!(f.host.retirement_error.is_some());
            release.send(()).unwrap();
            while !f.host.worker.as_ref().unwrap().is_finished() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
            assert!(f.host.worker.is_none());
            assert!(f.host.retirement_error.is_some());
            assert_eq!(trace.lock().unwrap().starts, 0);
            assert_eq!(trace.lock().unwrap().stops, 0);
        }

        #[test]
        fn actual_host_missing_catalog_submission_fails_real_join_and_refuses_recovery_without_release_replay()
         {
            let mut f = fixture(true);
            let (trace, release) = inject(&mut f);
            drop(release);
            trace.lock().unwrap().panic_catalog = true;
            let key = octarium_api::SessionKey {
                workspace: f.a.clone(),
                session: crate::domain::SessionId::new("actual-catalog-fault"),
            };
            let opened = f
                .host
                .handle()
                .unwrap()
                .command(Command::OpenSession { session: key })
                .unwrap();
            assert!(matches!(
                opened.wait_timeout(Duration::from_secs(2)).unwrap(),
                RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
            ));
            let deadline = Instant::now() + Duration::from_secs(3);
            while !trace.lock().unwrap().panicked_catalog {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            let source = f.host.binding();
            let token = f.host.prepare_rebind(&source, Some(f.b)).unwrap();
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Prepared(_))
            });
            f.host.approve_rebind(&token).unwrap();
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Approved(_))
            });
            f.host
                .commit_rebind(&token, Duration::from_secs(2))
                .unwrap();
            loop {
                if let HostRebindPoll::Failed { phase, detail, .. } =
                    f.host.poll_rebind(&token).unwrap()
                {
                    assert_eq!(phase, HostRebindPhase::Retiring);
                    assert!(detail.contains("panicked"));
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert!(f.host.worker.is_none());
            assert!(f.host.retirement_error.is_some());
            assert_eq!(f.host.binding(), source);
            let state = f.host.transition.as_ref().unwrap();
            let original = state.command.as_ref().unwrap().clone();
            let original_id = original.id().clone();
            assert!(matches!(
                original.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            assert!(state.progress.as_ref().unwrap().pending.is_empty());
            assert!(
                f.host
                    .recover_rebind(&token, None, Duration::from_secs(2))
                    .is_err()
            );
            assert!(
                f.host
                    .commit_rebind(&token, Duration::from_secs(2))
                    .is_err()
            );
            assert!(matches!(
                f.host.poll_rebind(&token).unwrap(),
                HostRebindPoll::Failed { .. }
            ));
            assert_eq!(
                f.host
                    .transition
                    .as_ref()
                    .unwrap()
                    .command
                    .as_ref()
                    .unwrap()
                    .id(),
                &original_id
            );
            assert_eq!(trace.lock().unwrap().starts, 0);
            assert_eq!(trace.lock().unwrap().stops, 0);
            assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
        }
    }
    mod release_retirement {
        use super::*;

        #[test]
        fn actual_host_commit_waits_for_original_exact_stop_and_retains_lease_progress_without_replay()
         {
            let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
            controlled_attach(&mut f, &step, "held-stop");
            let key = octarium_api::SessionKey {
                workspace: f.a.clone(),
                session: crate::domain::SessionId::new("held-stop"),
            };
            let source = f.host.binding();
            let outgoing = f.host.handle().unwrap();
            let target = f.b.clone();
            let token = controlled_approved(&mut f, &step, Some(target));
            let p = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .preparation
                .as_ref()
                .unwrap()
                .clone();
            assert_eq!(p.leases.len(), 1);
            assert_eq!(p.leases[0].session, key);
            controlled_commit_admission(&mut f, &step, &token, Duration::from_secs(2));
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Releasing { .. })
            });
            let commit = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .command
                .as_ref()
                .unwrap()
                .clone();
            let jobs = std::mem::take(&mut *step.jobs.lock().unwrap());
            assert!(!jobs.is_empty(), "registered exact-stop work required");
            let stop = thread::spawn(move || {
                for job in jobs {
                    job();
                }
            });
            let held = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let deadline = Instant::now() + Duration::from_secs(2);
                while trace.lock().unwrap().stops == 0 {
                    assert!(Instant::now() < deadline, "actual exact stop did not enter");
                    thread::yield_now();
                }
                assert_eq!(trace.lock().unwrap().stops, 1);
                assert!(matches!(commit.try_poll().unwrap(), RequestPoll::Pending));
                for _ in 0..5 {
                    let result = f.host.poll_rebind(&token).unwrap();
                    assert!(matches!(result, HostRebindPoll::Releasing { .. }));
                }
                assert_eq!(f.host.binding(), source);
                assert!(f.host.cancel_rebind(&token).is_err());
            }));
            drop(release);
            stop.join().expect("registered exact-stop worker panicked");
            if let Err(panic) = held {
                std::panic::resume_unwind(panic);
            }
            assert!(matches!(
                controlled_release_result(&mut f, &step, &token),
                HostRebindPoll::Retiring
            ));
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Rebound(_))
            });
            assert!(matches!(
                commit.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            let progress = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .progress
                .as_ref()
                .unwrap();
            assert_eq!(progress.released, p.leases);
            assert!(progress.pending.is_empty());
            assert!(progress.failures.is_empty());
            assert_eq!(trace.lock().unwrap().stops, 1);
            assert_eq!(trace.lock().unwrap().starts, 1);
            for _ in 0..3 {
                let query = outgoing
                    .query(Query::RequestOutcome {
                        request: commit.id().clone(),
                    })
                    .unwrap();
                assert!(matches!(
                    query.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
                        octarium_api::requests::RetainedOutcome::Command(Ok(_))
                    )))
                ));
                assert!(matches!(
                    f.host.poll_rebind(&token).unwrap(),
                    HostRebindPoll::Rebound(_)
                ));
            }
            assert_eq!(trace.lock().unwrap().stops, 1);
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_host_partial_release_failure_keeps_outgoing_owner_and_original_progress() {
            let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
            trace.lock().unwrap().fail_stop = true;
            drop(release);
            controlled_attach(&mut f, &step, "failed-stop");
            let source = f.host.binding();
            let token = controlled_approved(&mut f, &step, None);
            controlled_commit_admission(&mut f, &step, &token, Duration::from_secs(2));
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if let HostRebindPoll::Failed {
                    phase,
                    detail,
                    progress,
                } = controlled_release_result(&mut f, &step, &token)
                {
                    assert_eq!(phase, HostRebindPhase::Releasing);
                    assert!(detail.contains("PartialTeardown"));
                    eprintln!(
                        "actual exact-stop failure: {:?}",
                        progress.as_ref().unwrap().failures
                    );
                    assert_eq!(
                        progress.as_ref().unwrap().failures[0].code,
                        octarium_api::ErrorCode::DeadlineExceeded
                    );
                    assert_eq!(progress.unwrap().failures.len(), 1);
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(f.host.binding(), source);
            assert_eq!(trace.lock().unwrap().stops, 1);
            assert!(
                f.host
                    .commit_rebind(&token, Duration::from_secs(2))
                    .is_err()
            );
            assert!(f.host.cancel_rebind(&token).is_err());
            assert!(matches!(
                f.host.poll_rebind(&token).unwrap(),
                HostRebindPoll::Failed { .. }
            ));
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_release_publication_failure_recovers_with_original_proof_and_cached_predecessor()
        {
            let mut f = fixture(true);
            let (trace, release) = inject(&mut f);
            drop(release);
            attach(&mut f.host, &f.a, "recover-stop");
            let source = f.host.binding();
            let deadline = Instant::now() + Duration::from_secs(3);
            let failed = commit_until_retiring(&mut f.host, Some(f.b.clone()), deadline);
            let root = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .facts
                .root
                .clone()
                .unwrap();
            let original = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .command
                .as_ref()
                .unwrap()
                .clone();
            let original_id = original.id().clone();
            assert!(matches!(
                original.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            std::fs::remove_dir_all(&root).unwrap();
            loop {
                let status = f.host.poll_rebind(&failed).unwrap();
                if matches!(
                    status,
                    HostRebindPoll::Failed {
                        phase: HostRebindPhase::Publishing,
                        ..
                    }
                ) {
                    break;
                }
                assert!(
                    !matches!(
                        status,
                        HostRebindPoll::Failed { .. } | HostRebindPoll::Cancelled
                    ),
                    "unexpected publication outcome {status:?}"
                );
                assert!(
                    Instant::now() < deadline,
                    "publication did not settle {status:?}"
                );
                thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(f.host.binding(), source);
            assert_eq!(trace.lock().unwrap().stops, 1);
            std::fs::create_dir(&root).unwrap();
            let successor = loop {
                f.host.poll_rebind(&failed).unwrap();
                match f
                    .host
                    .recover_rebind(&failed, Some(f.b.clone()), Duration::from_secs(2))
                {
                    Ok(token) => break token,
                    Err(error) => {
                        let state = f.host.transition.as_ref().unwrap();
                        assert!(f.host.retirement_error.is_none());
                        assert!(state.validation_retirement_error.is_none());
                        assert!(
                            state
                                .candidate
                                .as_ref()
                                .is_none_or(|candidate| candidate.retirement_error.is_none())
                        );
                        assert!(
                            f.host.worker.is_some()
                                || state.validation.is_some()
                                || state
                                    .candidate
                                    .as_ref()
                                    .is_some_and(|candidate| candidate.worker.is_some()),
                            "recovery refusal has no pending owned cleanup: {error}"
                        );
                        assert!(Instant::now() < deadline, "cleanup did not settle: {error}");
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            };
            assert!(successor.sequence() > failed.sequence());
            assert!(f.host.approve_rebind(&failed).is_err());
            assert!(
                f.host
                    .recover_rebind(&failed, None, Duration::from_secs(2))
                    .is_err()
            );
            assert!(matches!(
                f.host.poll_rebind(&failed).unwrap(),
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Publishing,
                    ..
                }
            ));
            observe_until(&mut f.host, &successor, deadline, |p| {
                matches!(p, HostRebindPoll::Rebound(_))
            });
            assert_eq!(
                f.host
                    .transition
                    .as_ref()
                    .unwrap()
                    .command
                    .as_ref()
                    .unwrap()
                    .id(),
                &original_id
            );
            assert_eq!(trace.lock().unwrap().stops, 1);
            assert_eq!(trace.lock().unwrap().starts, 1);
            assert!(matches!(
                f.host.poll_rebind(&failed).unwrap(),
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Publishing,
                    ..
                }
            ));
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_outgoing_registry_mutation_cannot_publish_a_stale_candidate_registry() {
            let mut f = fixture(true);
            let source = f.host.binding();
            let token = f.host.prepare_rebind(&source, Some(f.b)).unwrap();
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Prepared(_))
            });
            f.host.approve_rebind(&token).unwrap();
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Approved(_))
            });
            let adopted = read_pair(&f.host.paths, &f.host.generation, &f.host.backend_id).unwrap();
            let mut project = adopted
                .published
                .backend_state
                .projects
                .values()
                .next()
                .unwrap()
                .clone();
            project.display_name = "Accepted outgoing change".into();
            let command = f
                .host
                .handle()
                .unwrap()
                .command(Command::UpdateProject {
                    project: project.clone(),
                })
                .unwrap();
            assert!(matches!(
                command.wait_timeout(Duration::from_secs(2)).unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            f.host
                .commit_rebind(&token, Duration::from_secs(2))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if matches!(
                    f.host.poll_rebind(&token).unwrap(),
                    HostRebindPoll::Failed {
                        phase: HostRebindPhase::Validating,
                        ..
                    }
                ) {
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(f.host.binding(), source);
            assert!(!f.host.transition.as_ref().unwrap().committed);
            f.host.cancel_rebind(&token).unwrap();
            observe(&mut f.host, &token, |p| {
                matches!(p, HostRebindPoll::Cancelled)
            });
            let current = read_pair(&f.host.paths, &f.host.generation, &f.host.backend_id).unwrap();
            assert_eq!(
                current.published.backend_state.projects.get(&project.id),
                Some(&project)
            );
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_host_rejects_foreign_none_bindings_and_exhausted_transition_issuance() {
            let mut f = fixture(false);
            let mut other = fixture(false);
            let source = f.host.binding();
            let foreign = other
                .host
                .prepare_rebind(&other.host.binding(), Some(other.a))
                .unwrap();
            assert!(f.host.poll_rebind(&foreign).is_err());
            assert!(f.host.approve_rebind(&foreign).is_err());
            assert!(
                f.host
                    .prepare_rebind(&other.host.binding(), Some(f.a.clone()))
                    .is_err()
            );
            assert_eq!(f.host.binding(), source);
            f.host.next_transition = u64::MAX;
            assert!(f.host.prepare_rebind(&source, Some(f.a.clone())).is_err());
            assert_eq!(f.host.next_transition, u64::MAX);
            assert!(f.host.transition.is_none());
            assert_eq!(f.host.binding(), source);
            other.host.cancel_rebind(&foreign).unwrap();
            observe(&mut other.host, &foreign, |p| {
                matches!(p, HostRebindPoll::Cancelled)
            });
            f.host.shutdown(Duration::from_secs(2)).unwrap();
            other.host.shutdown(Duration::from_secs(2)).unwrap();
            assert!(f.host.prepare_rebind(&source, Some(f.a)).is_err());
        }

        #[test]
        fn actual_runtime_replacement_invalidates_approval_and_preserves_cancellable_source() {
            let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
            drop(release);
            controlled_attach(&mut f, &step, "replace-before-approval");
            let source = f.host.binding();
            let token = f.host.prepare_rebind(&source, Some(f.b.clone())).unwrap();
            assert!(matches!(
                step.poll(&mut f.host, &token),
                HostRebindPoll::Prepared(_)
            ));
            trace
                .lock()
                .unwrap()
                .generations
                .insert(crate::domain::SessionId::new("replace-before-approval"), 99);
            // The stepped fixture has physically returned attachment jobs and does
            // not run queued polls during approval. This isolates stale generation
            // from the separate, valid runtime-contention refusal.
            f.host.approve_rebind(&token).unwrap();
            let refused = step.poll(&mut f.host, &token);
            let HostRebindPoll::Failed { phase, detail, .. } = refused else {
                panic!("expected the original approval refusal: {refused:?}");
            };
            assert_eq!(phase, HostRebindPhase::Approving);
            assert!(detail.contains("StaleGeneration"), "{detail}");
            assert_eq!(f.host.binding(), source);
            assert_eq!(trace.lock().unwrap().stops, 0);
            step.run_jobs();
            f.host.cancel_rebind(&token).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                step.run_jobs();
                let value = step.poll(&mut f.host, &token);
                if matches!(value, HostRebindPoll::Cancelled) {
                    break;
                }
                assert!(!matches!(value, HostRebindPoll::Failed { .. }), "{value:?}");
                assert!(Instant::now() < deadline, "cancellation stalled: {value:?}");
                thread::yield_now();
            }
            assert_eq!(f.host.binding(), source);
            assert_eq!(trace.lock().unwrap().stops, 0);
            step.run_jobs();
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn actual_backend_retirement_error_and_panicked_runtime_poll_cannot_be_join_success() {
            let mut f = fixture(true);
            let (trace, release) = inject(&mut f);
            drop(release);
            trace.lock().unwrap().panic_poll = true;
            let deadline = Instant::now() + Duration::from_secs(2);
            while !trace.lock().unwrap().panicked_poll {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert!(
                f.host
                    .shutdown(Duration::from_secs(2))
                    .unwrap_err()
                    .to_string()
                    .contains("panicked")
            );
            assert!(
                f.host
                    .shutdown(Duration::from_secs(2))
                    .unwrap_err()
                    .to_string()
                    .contains("panicked")
            );
            assert!(f.host.retirement_error.is_some());
        }

        #[test]
        fn actual_host_revision_exhaustion_refuses_before_backend_request_or_candidate_mutation() {
            let mut f = fixture(true);
            f.host.revision = u64::MAX;
            let source = f.host.binding();
            let handle = f.host.handle().unwrap();
            let before = handle.query(Query::Registry).unwrap();
            assert!(f.host.prepare_rebind(&source, Some(f.b)).is_err());
            let after = handle.query(Query::Registry).unwrap();
            assert_eq!(after.id().sequence, before.id().sequence + 1);
            assert_eq!(f.host.binding(), source);
            assert!(f.host.transition.is_none());
            assert_eq!(f.host.next_transition, 0);
            assert!(matches!(
                after.wait_timeout(Duration::from_secs(2)).unwrap(),
                RequestPoll::Ready(Ok(QueryResult::Registry(_)))
            ));
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }
    }
    mod runtime_dependencies {
        use std::{
            path::{Path, PathBuf},
            sync::{
                Mutex,
                atomic::{AtomicUsize, Ordering},
            },
            time::Instant,
        };

        use octarium_agent_protocol::RecordedSelection;
        use octarium_api::{
            Command, CommandResult, ErrorCode, Query, QueryResult, RequestPoll, WorkspaceKey,
        };

        use super::{super::*, prepare_approved_until};
        use crate::domain::SessionId;
        use crate::domain::workspace::ProjectId;
        use crate::domain::workspace::ProjectMetadata;
        use crate::domain::workspace::WorkspaceDefinition;
        use crate::domain::workspace::WorkspaceId;
        use crate::persistence::DraftStore;
        use crate::persistence::UiMetadataStore;
        use crate::persistence::UiStateV3;
        use crate::persistence::paths_for_metadata_store;
        use crate::pi::process::RuntimeEvent;
        use crate::pi::process::RuntimeEventKind;
        use crate::pi::protocol::ExtensionUiResponse;
        use crate::pi::protocol::ExtensionUiResponsePayload;
        use crate::runtime::EventReadyWake;
        use crate::runtime::RuntimeCommandError;
        use crate::runtime::RuntimeStatus;
        use crate::runtime::RuntimeStopOutcome;
        use crate::{RuntimeDependencies, activate};
        use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

        #[derive(Default)]
        struct Trace {
            starts: Vec<(usize, SessionId, PathBuf, PathBuf)>,
            stops: Vec<(usize, SessionId, Duration)>,
            polls: Vec<usize>,
            readers: Vec<PathBuf>,
        }

        struct Runtime {
            index: usize,
            trace: Arc<Mutex<Trace>>,
            running: std::collections::HashSet<SessionId>,
        }

        impl RuntimeAdapter for Runtime {
            fn status(&self, id: &SessionId) -> RuntimeStatus {
                if self.running.contains(id) {
                    RuntimeStatus::Running { generation: 41 }
                } else {
                    RuntimeStatus::NotRunning
                }
            }
            fn start(
                &mut self,
                request: octarium_agent_protocol::AgentLaunchRequest,
            ) -> Result<
                octarium_agent_protocol::AgentStartResult,
                octarium_agent_protocol::AgentStartError,
            > {
                let native = crate::test_support::native_identity(&request);
                let id = request.session;
                let workspace = request.workspace.as_path();
                let root = request
                    .storage_root
                    .as_deref()
                    .expect("fixture storage authority");
                let file = request
                    .resume
                    .as_ref()
                    .and_then(octarium_agent_protocol::NativeSessionRef::as_file);
                assert!(file.is_none());
                self.trace.lock().unwrap().starts.push((
                    self.index,
                    id.clone(),
                    workspace.to_path_buf(),
                    root.to_path_buf(),
                ));
                self.running.insert(id);
                Ok(octarium_agent_protocol::AgentStartResult::new(41, native))
            }
            fn send(
                &mut self,
                _: &SessionId,
                _: octarium_agent_protocol::SessionIntent,
            ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
                Ok(octarium_agent_protocol::Receipt::new("supplied-receipt"))
            }
            fn extension_response_typed(
                &mut self,
                _: &SessionId,
                _: octarium_agent_protocol::ExtensionReply,
            ) -> Result<(), RuntimeCommandError> {
                Ok(())
            }
            fn stop(&mut self, id: &SessionId, timeout: Duration) -> RuntimeStopOutcome {
                self.trace
                    .lock()
                    .unwrap()
                    .stops
                    .push((self.index, id.clone(), timeout));
                assert!(self.running.remove(id));
                RuntimeStopOutcome::Stopped {
                    session_id: id.clone(),
                    generation: 41,
                    code: Some(0),
                }
            }
            fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
                let events: Vec<crate::pi::process::RuntimeEvent> = {
                    self.trace.lock().unwrap().polls.push(self.index);
                    Vec::new()
                };
                events.into_iter().map(Into::into).collect()
            }
        }

        fn policy(trace: &Arc<Mutex<Trace>>, count: &Arc<AtomicUsize>) -> RuntimeDependencies {
            let runtime_trace = Arc::clone(trace);
            let count = Arc::clone(count);
            let reader_trace = Arc::clone(trace);
            RuntimeDependencies::new(
                move || {
                    Box::new(Runtime {
                        index: count.fetch_add(1, Ordering::SeqCst),
                        trace: Arc::clone(&runtime_trace),
                        running: Default::default(),
                    })
                },
                Arc::new(move |root| {
                    reader_trace
                        .lock()
                        .unwrap()
                        .readers
                        .push(root.to_path_buf());
                    serde_json::from_value(serde_json::json!({
                        "models":[{"provider":"isolated","id":"model","name":"Injected","reasoning":false}],
                        "capabilities":[],
                        "default":{"model":{"provider":"isolated","modelId":"model"},"thinking":"off"}
                    }))
                    .map_err(|error| error.to_string())
                }),
            )
        }

        struct Fixture {
            _directory: tempfile::TempDir,
            store: UiMetadataStore,
            drafts: DraftStore,
            roots: [PathBuf; 2],
            keys: [WorkspaceKey; 2],
            rollback: Vec<u8>,
        }

        fn fixture() -> Fixture {
            let directory = tempfile::tempdir().unwrap();
            let roots = [
                directory.path().join("project-a"),
                directory.path().join("project-b"),
            ];
            let mut state = UiStateV3::default();
            let mut ids = Vec::new();
            for (index, root) in roots.iter().enumerate() {
                std::fs::create_dir(root).unwrap();
                let project =
                    ProjectId::from_persisted_path(&root.canonicalize().unwrap()).unwrap();
                let id = WorkspaceId::parse(format!("injected-{index}")).unwrap();
                state.project_order.push(project.clone());
                state.projects.insert(
                    project.clone(),
                    ProjectMetadata {
                        id: project.clone(),
                        display_name: format!("Project {index}"),
                        description: None,
                    },
                );
                state.workspace_order.push(id.clone());
                state.workspaces.insert(
                    id.clone(),
                    WorkspaceDefinition {
                        id: id.clone(),
                        project_id: project,
                        checkout: None,
                        name: format!("Workspace {index}"),
                        session_ids: vec![],
                    },
                );
                state.snapshots.insert(
                    id.clone(),
                    crate::workspaces::dock::WorkspaceSnapshot::for_workspace(
                        id.clone(),
                        &root.canonicalize().unwrap(),
                    ),
                );
                ids.push(id);
            }
            let store = UiMetadataStore::new(directory.path().join("metadata.json"));
            store.save(&state).unwrap();
            let rollback = std::fs::read(store.path()).unwrap();
            let drafts = DraftStore::for_metadata_path(store.path());
            let adopted = activate(&paths_for_metadata_store(&store), &store, &drafts).unwrap();
            let keys = std::array::from_fn(|index| WorkspaceKey {
                backend: adopted.backend_id.clone(),
                workspace: ids[index].clone(),
            });
            Fixture {
                _directory: directory,
                store,
                drafts,
                roots: roots.map(|root| root.canonicalize().unwrap()),
                keys,
                rollback,
            }
        }

        fn observe(
            host: &mut LocalBackendHost,
            token: &HostTransition,
            done: impl Fn(&HostRebindPoll) -> bool,
        ) -> HostRebindPoll {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let value = host.poll_rebind(token).unwrap();
                if done(&value) {
                    return value;
                }
                assert!(Instant::now() < deadline, "transition stalled: {value:?}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        /// Admission is refusable while the owner thread holds its lifecycle gate; a
        /// `Busy` with no request handle is retryable, exactly as the daemon dispatch
        /// treats it.
        fn admit<T>(mut attempt: impl FnMut() -> Result<T, octarium_api::BackendError>) -> T {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match attempt() {
                    Ok(value) => return value,
                    Err(error)
                        if error.code == octarium_api::ErrorCode::Busy
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => panic!("admission failed: {error}"),
                }
            }
        }

        fn attach(host: &LocalBackendHost) -> octarium_api::SessionKey {
            let handle = host.handle().unwrap();
            let created = admit(|| {
                handle.command(Command::CreateSession {
                    workspace: host.workspace().unwrap().clone(),
                })
            });
            let RequestPoll::Ready(Ok(CommandResult::SessionCreated(key))) =
                created.wait_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("create did not complete")
            };
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let query = admit(|| {
                    handle.query(Query::Settings {
                        session: key.clone(),
                    })
                });
                let RequestPoll::Ready(Ok(QueryResult::Settings(settings))) =
                    query.wait_timeout(Duration::from_secs(2)).unwrap()
                else {
                    panic!("settings query did not complete")
                };
                if settings.catalog_loaded {
                    assert_eq!(settings.models[0].name, "Injected");
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(matches!(
                handle
                    .command(Command::Prompt {
                        session: key.clone(),
                        text: "isolated prompt".into(),
                        mode: octarium_api::commands::PromptMode::Prompt
                    })
                    .unwrap()
                    .wait_timeout(Duration::from_secs(2))
                    .unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
            ));
            key
        }

        fn release_scoped_runtime(host: &LocalBackendHost, session: octarium_api::SessionKey) {
            let handle = host.handle().unwrap();
            let lease = octarium_api::identity::RuntimeLease {
                service: handle.identity(),
                session,
                generation: 41,
            };
            let deadline = Instant::now() + Duration::from_secs(2);
            let request = loop {
                match handle.command(Command::ReleaseSession {
                    lease: lease.clone(),
                }) {
                    Ok(request) => break request,
                    Err(error)
                        if error.code == ErrorCode::Busy
                            && error.detail == "backend admission is busy" =>
                    {
                        assert!(Instant::now() < deadline, "release admission stalled");
                        std::thread::yield_now();
                    }
                    Err(error) => panic!("release admission failed: {error}"),
                }
            };
            assert!(matches!(
                request
                    .wait_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Released { .. }))
            ));
        }

        #[test]
        fn production_initial_candidate_and_rebound_keep_policy_roots_identities_and_release() {
            for explicit in [false, true] {
                let f = fixture();
                let trace = Arc::new(Mutex::new(Trace::default()));
                let count = Arc::new(AtomicUsize::new(0));
                let raw = explicit.then(|| f._directory.path().join("raw-policy/../sessions"));
                let mut host = LocalBackendHost::open_with_runtime_dependencies(
                    &f.store,
                    &f.drafts,
                    Some(f.keys[0].clone()),
                    raw.clone(),
                    policy(&trace, &count),
                )
                .unwrap();
                assert!(host.factory.is_none());
                let source = host.binding();
                let initial = host.service_id().unwrap();
                assert_eq!(host.handle().unwrap().identity(), initial);
                let first = attach(&host);
                let mut attempts = 0;
                // A refused approval is terminal for its original token. The shared
                // fixture cancels that preparation before requesting a fresh one.
                let token = prepare_approved_until(
                    &mut host,
                    Some(f.keys[1].clone()),
                    Instant::now() + Duration::from_secs(3),
                    &mut attempts,
                );
                assert_eq!(host.binding(), source);
                assert_eq!(count.load(Ordering::SeqCst), 1 + attempts);
                let candidate = host
                    .transition
                    .as_ref()
                    .unwrap()
                    .candidate
                    .as_ref()
                    .unwrap();
                assert!(candidate.factory.is_none());
                let next = candidate.service_id().unwrap();
                assert_ne!(initial, next);
                assert_eq!(next.backend, initial.backend);
                assert_eq!(candidate.session_root_override, raw);
                host.commit_rebind(&token, Duration::from_secs(2)).unwrap();
                assert!(matches!(
                    observe(&mut host, &token, |value| matches!(
                        value,
                        HostRebindPoll::Rebound(_) | HostRebindPoll::Failed { .. }
                    )),
                    HostRebindPoll::Rebound(_)
                ));
                assert_eq!(host.service_id(), Some(next));
                assert_eq!(host.workspace(), Some(&f.keys[1]));
                let state = host.transition.as_ref().unwrap();
                assert_eq!(state.original_commands.len(), 3);
                assert!(state.original_commands.iter().all(|request| matches!(
                    request.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(_))
                )));
                assert_eq!(state.progress.as_ref().unwrap().released[0].session, first);
                assert!(state.validation.is_none());
                let rebound_session = attach(&host);
                release_scoped_runtime(&host, rebound_session);
                host.shutdown(Duration::from_secs(2)).unwrap();
                assert!(host.worker.is_none());
                let trace = trace.lock().unwrap();
                assert_eq!(trace.starts.len(), 2);
                for (index, (runtime, _, workspace, root)) in trace.starts.iter().enumerate() {
                    assert_eq!(workspace, &f.roots[index]);
                    assert_eq!(
                        root,
                        &raw.clone().unwrap_or_else(|| RuntimeDependencies::default()
                            .storage_root(&f.roots[index])
                            .unwrap())
                    );
                    assert!(trace.polls.contains(runtime));
                }
                assert_eq!(trace.readers, f.roots);
                assert_eq!(trace.stops.len(), 2);
                assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
            }
        }

        #[test]
        fn none_and_invalid_targets_invoke_neither_boundary_and_defaults_are_lazy() {
            let f = fixture();
            let defaults = RuntimeDependencies::default();
            let _clone = defaults.clone();
            let trace = Arc::new(Mutex::new(Trace::default()));
            let count = Arc::new(AtomicUsize::new(0));
            let raw = Some(PathBuf::from("unresolved/../raw"));
            let mut host = LocalBackendHost::open_with_runtime_dependencies(
                &f.store,
                &f.drafts,
                None,
                raw.clone(),
                policy(&trace, &count),
            )
            .unwrap();
            assert_eq!(host.session_root_override, raw);
            assert!(host.handle().is_none());
            assert!(host.service_id().is_none());
            let foreign = WorkspaceKey {
                backend: octarium_api::BackendId::parse("foreign").unwrap(),
                workspace: f.keys[0].workspace.clone(),
            };
            assert!(host.prepare_rebind(&host.binding(), Some(foreign)).is_err());
            let missing = WorkspaceKey {
                backend: f.keys[0].backend.clone(),
                workspace: WorkspaceId::parse("missing").unwrap(),
            };
            assert!(host.prepare_rebind(&host.binding(), Some(missing)).is_err());
            assert_eq!(count.load(Ordering::SeqCst), 0);
            assert!(trace.lock().unwrap().readers.is_empty());
            host.shutdown(Duration::from_secs(2)).unwrap();
            assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
        }

        #[test]
        fn production_recovery_uses_fresh_adapter_after_actual_failed_candidate_join() {
            let f = fixture();
            let trace = Arc::new(Mutex::new(Trace::default()));
            let count = Arc::new(AtomicUsize::new(0));
            let raw = Some(f._directory.path().join("retained-policy"));
            let mut host = LocalBackendHost::open_with_runtime_dependencies(
                &f.store,
                &f.drafts,
                Some(f.keys[0].clone()),
                raw.clone(),
                policy(&trace, &count),
            )
            .unwrap();
            attach(&host);
            let initial = host.service_id().unwrap();
            let mut attempts = 0;
            let token = prepare_approved_until(
                &mut host,
                Some(f.keys[1].clone()),
                Instant::now() + Duration::from_secs(3),
                &mut attempts,
            );
            assert_eq!(count.load(Ordering::SeqCst), 1 + attempts);
            let candidate_id = host
                .transition
                .as_ref()
                .unwrap()
                .candidate
                .as_ref()
                .unwrap()
                .service_id()
                .unwrap();
            host.commit_rebind(&token, Duration::from_secs(2)).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                host.poll_rebind(&token).unwrap();
                if host.transition.as_ref().unwrap().phase == HostRebindPhase::Retiring {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            std::fs::remove_dir(&f.roots[1]).unwrap();
            let failed = observe(&mut host, &token, |value| {
                matches!(value, HostRebindPoll::Failed { .. })
            });
            assert!(matches!(
                failed,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Publishing,
                    ..
                }
            ));
            let release_ids: Vec<_> = host
                .transition
                .as_ref()
                .unwrap()
                .original_commands
                .iter()
                .map(|request| request.id().clone())
                .collect();
            while host
                .transition
                .as_ref()
                .unwrap()
                .candidate
                .as_ref()
                .unwrap()
                .worker
                .is_some()
            {
                assert_eq!(
                    format!("{:?}", host.poll_rebind(&token).unwrap()),
                    format!("{failed:?}")
                );
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(host.worker.is_none());
            std::fs::create_dir(&f.roots[1]).unwrap();
            let recovery = host
                .recover_rebind(&token, Some(f.keys[1].clone()), Duration::from_secs(2))
                .unwrap();
            assert_eq!(count.load(Ordering::SeqCst), 2 + attempts);
            let candidate = host
                .transition
                .as_ref()
                .unwrap()
                .candidate
                .as_ref()
                .unwrap();
            let recovered = candidate.service_id().unwrap();
            assert_ne!(recovered, candidate_id);
            assert_ne!(recovered, initial);
            assert_eq!(candidate.session_root_override, raw);
            assert!(candidate.factory.is_none());
            assert!(matches!(
                observe(&mut host, &recovery, |value| matches!(
                    value,
                    HostRebindPoll::Rebound(_) | HostRebindPoll::Failed { .. }
                )),
                HostRebindPoll::Rebound(_)
            ));
            assert_eq!(host.service_id(), Some(recovered));
            assert_eq!(
                host.transition
                    .as_ref()
                    .unwrap()
                    .original_commands
                    .iter()
                    .map(|request| request.id().clone())
                    .collect::<Vec<_>>(),
                release_ids
            );
            assert_eq!(
                format!("{:?}", host.poll_rebind(&token).unwrap()),
                format!("{failed:?}")
            );
            let recovered_session = attach(&host);
            release_scoped_runtime(&host, recovered_session);
            host.shutdown(Duration::from_secs(2)).unwrap();
            assert_eq!(
                trace
                    .lock()
                    .unwrap()
                    .starts
                    .iter()
                    .map(|row| row.0)
                    .collect::<Vec<_>>(),
                [0, 1 + attempts]
            );
            assert_eq!(trace.lock().unwrap().stops.len(), 2);
            assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
        }

        #[test]
        fn boxed_delegate_preserves_every_payload_wake_receipt_and_error_category() {
            #[derive(Default)]
            struct DelegateTrace {
                calls: Vec<String>,
                error: Option<RuntimeCommandError>,
                observation: Option<octarium_agent_protocol::AgentObservation>,
            }
            struct Delegate(Arc<Mutex<DelegateTrace>>);
            impl RuntimeAdapter for Delegate {
                fn set_event_ready_wake(&mut self, wake: Option<EventReadyWake>) {
                    self.0
                        .lock()
                        .unwrap()
                        .calls
                        .push(format!("wake:{}", wake.is_some()));
                    if let Some(wake) = wake {
                        wake();
                    }
                }
                fn status(&self, id: &SessionId) -> RuntimeStatus {
                    self.0
                        .lock()
                        .unwrap()
                        .calls
                        .push(format!("status:{}", id.0));
                    RuntimeStatus::Stopping { generation: 73 }
                }
                fn start(
                    &mut self,
                    request: octarium_agent_protocol::AgentLaunchRequest,
                ) -> Result<
                    octarium_agent_protocol::AgentStartResult,
                    octarium_agent_protocol::AgentStartError,
                > {
                    let native = crate::test_support::native_identity(&request);
                    let id = request.session;
                    let workspace = request.workspace.as_path();
                    let root = request
                        .storage_root
                        .as_deref()
                        .expect("fixture storage authority");
                    let file = request
                        .resume
                        .as_ref()
                        .and_then(octarium_agent_protocol::NativeSessionRef::as_file);
                    let selection = &request.selection;
                    self.0.lock().unwrap().calls.push(format!(
                        "start:{id}:{workspace:?}:{root:?}:{file:?}:{selection:?}"
                    ));
                    Ok(octarium_agent_protocol::AgentStartResult::new(73, native))
                }
                fn send(
                    &mut self,
                    id: &SessionId,
                    command: octarium_agent_protocol::SessionIntent,
                ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
                    let command = crate::pi::agent::commands::encode_intent(command)?;

                    let mut trace = self.0.lock().unwrap();
                    trace.calls.push(format!("command:{id}:{command}"));
                    trace.error.clone().map_or_else(
                        || Ok(octarium_agent_protocol::Receipt::new("original-receipt")),
                        Err,
                    )
                }
                fn extension_response_typed(
                    &mut self,
                    id: &SessionId,
                    response: octarium_agent_protocol::ExtensionReply,
                ) -> Result<(), RuntimeCommandError> {
                    let response: crate::pi::protocol::ExtensionUiResponse = response.into();

                    let mut trace = self.0.lock().unwrap();
                    trace.calls.push(format!("extension:{id}:{response:?}"));
                    trace.error.clone().map_or(Ok(()), Err)
                }
                fn stop(&mut self, id: &SessionId, timeout: Duration) -> RuntimeStopOutcome {
                    self.0
                        .lock()
                        .unwrap()
                        .calls
                        .push(format!("stop:{id}:{timeout:?}"));
                    RuntimeStopOutcome::Forced {
                        session_id: id.clone(),
                        generation: 73,
                        code: Some(9),
                    }
                }
                fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
                    let events: Vec<crate::pi::process::RuntimeEvent> = {
                        self.0.lock().unwrap().calls.push("poll".into());
                        let observation = octarium_agent_protocol::AgentObservation::synthetic();
                        self.0.lock().unwrap().observation = Some(observation.clone());
                        vec![RuntimeEvent {
                            observation,
                            session_id: SessionId("delegate".into()),
                            generation: 73,
                            kind: RuntimeEventKind::Stderr("verbatim".into()),
                        }]
                    };
                    events.into_iter().map(Into::into).collect()
                }
            }
            let trace = Arc::new(Mutex::new(DelegateTrace::default()));
            let factory_trace = Arc::clone(&trace);
            let dependencies = RuntimeDependencies::new(
                move || Box::new(Delegate(Arc::clone(&factory_trace))),
                Arc::new(|_| panic!("delegate control must not read settings")),
            );
            let mut adapter = dependencies.runtime();
            let wakes = Arc::new(AtomicUsize::new(0));
            let invoked = Arc::clone(&wakes);
            adapter.set_event_ready_wake(Some(Arc::new(move || {
                invoked.fetch_add(1, Ordering::SeqCst);
            })));
            adapter.set_event_ready_wake(None);
            assert_eq!(wakes.load(Ordering::SeqCst), 1);
            let id = SessionId("delegate".into());
            assert_eq!(
                adapter.status(&id),
                RuntimeStatus::Stopping { generation: 73 }
            );
            let selection = RecordedSelection {
                thinking: Some(octarium_agent_protocol::ThinkingLevel::High),
                has_messages: true,
                ..Default::default()
            };
            assert_eq!(
                adapter
                    .start(octarium_agent_protocol::AgentLaunchRequest {
                        fresh_membership_epoch: None,
                        session: id.clone(),
                        workspace: Path::new("workspace").to_path_buf(),
                        storage_root: Some(Path::new("raw/../root").to_path_buf()),
                        resume: Some(octarium_agent_protocol::NativeSessionRef::file(Path::new(
                            "file"
                        ))),
                        selection: selection.clone(),
                    })
                    .unwrap()
                    .generation,
                73
            );
            let command = serde_json::json!({"type":"bash","command":"echo controlled"});
            assert_eq!(
                adapter
                    .send(
                        &id,
                        crate::pi::agent::commands::intent_from_command(command.clone()).unwrap()
                    )
                    .map(|receipt| receipt.0)
                    .unwrap(),
                "original-receipt"
            );
            let response = ExtensionUiResponse::new(
                "original-extension",
                ExtensionUiResponsePayload::Confirm { confirmed: false },
            );
            adapter
                .extension_response_typed(&id, response.clone().into())
                .unwrap();
            for error in [
                RuntimeCommandError::NotRunning {
                    session_id: id.clone(),
                },
                RuntimeCommandError::Stopping {
                    session_id: id.clone(),
                },
                RuntimeCommandError::Backpressure {
                    session_id: id.clone(),
                    capacity: 17,
                },
                RuntimeCommandError::Disconnected {
                    session_id: id.clone(),
                },
                RuntimeCommandError::InvalidCommand,
            ] {
                trace.lock().unwrap().error = Some(error.clone());
                assert_eq!(
                    adapter
                        .send(
                            &id,
                            crate::pi::agent::commands::intent_from_command(command.clone())
                                .unwrap()
                        )
                        .map(|receipt| receipt.0),
                    Err(error.clone())
                );
                assert_eq!(
                    adapter.extension_response_typed(&id, response.clone().into()),
                    Err(error)
                );
            }
            assert_eq!(
                adapter.stop(&id, Duration::from_millis(321)),
                RuntimeStopOutcome::Forced {
                    session_id: id.clone(),
                    generation: 73,
                    code: Some(9)
                }
            );
            assert_eq!(
                adapter.poll(),
                [RuntimeEvent {
                    observation: trace.lock().unwrap().observation.clone().unwrap(),
                    session_id: id.clone(),
                    generation: 73,
                    kind: RuntimeEventKind::Stderr("verbatim".into())
                }
                .into()]
            );
            let calls = &trace.lock().unwrap().calls;
            assert_eq!(&calls[..3], ["wake:true", "wake:false", "status:delegate"]);
            assert_eq!(
                calls[3],
                format!(
                    "start:{id}:{:?}:{:?}:{:?}:{selection:?}",
                    Path::new("workspace"),
                    Path::new("raw/../root"),
                    Some(Path::new("file"))
                )
            );
            assert_eq!(calls[4], format!("command:{id}:{command}"));
            assert_eq!(calls[5], format!("extension:{id}:{response:?}"));
            assert_eq!(calls.len(), 18);
            assert_eq!(&calls[16..], ["stop:delegate:321ms", "poll"]);
        }
    }
    mod validation_lifecycle {
        use super::*;

        #[test]
        fn rework_initial_and_recovery_validation_keep_timeout_proof_after_late_join() {
            for recovery in [false, true] {
                let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
                drop(release);
                controlled_attach(&mut f, &step, "held-validation-owned-source");
                let token = if recovery {
                    let (failed, root) = controlled_publication_failure(&mut f, &step);
                    std::fs::create_dir(&root).unwrap();
                    let cleanup_deadline = f.host.transition.as_ref().unwrap().deadline.unwrap();
                    while f
                        .host
                        .transition
                        .as_ref()
                        .unwrap()
                        .candidate
                        .as_ref()
                        .unwrap()
                        .worker
                        .is_some()
                    {
                        let value = f.host.poll_rebind(&failed).unwrap();
                        assert!(
                            matches!(
                                value,
                                HostRebindPoll::Failed {
                                    phase: HostRebindPhase::Publishing,
                                    ..
                                }
                            ),
                            "{value:?}"
                        );
                        actual_recovery_guard(&f.host, &failed, None).unwrap();
                        assert!(Instant::now() < cleanup_deadline);
                        thread::sleep(Duration::from_millis(2));
                    }
                    f.host
                        .recover_rebind(&failed, None, Duration::from_millis(300))
                        .unwrap()
                } else {
                    controlled_retirement_phase(&mut f, &step, Duration::from_millis(300))
                };
                let mut held = hold_actual_validation(&mut f);
                enter_actual_validation(&mut f, &token, &held.entered);
                verify_sticky_validation_and_late_join(&mut f, &token, || {
                    drop(held.release.take())
                });
                assert_eq!(trace.lock().unwrap().stops, 1);
            }
        }

        #[test]
        fn rework_healthy_validation_publishes_only_after_actual_join() {
            // Order admission against real backend turns; validation still owns its
            // genuine held thread and must observe the original physical join.
            let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
            drop(release);
            controlled_attach(&mut f, &step, "healthy-held-validation");
            let source = f.host.binding();
            let token = controlled_retirement_phase(&mut f, &step, Duration::from_secs(2));
            let mut held = hold_actual_validation(&mut f);
            enter_actual_validation(&mut f, &token, &held.entered);
            assert!(matches!(
                f.host.poll_rebind(&token).unwrap(),
                HostRebindPoll::Retiring
            ));
            assert_eq!(f.host.binding(), source);
            drop(held.release.take());
            observe(&mut f.host, &token, |value| {
                matches!(value, HostRebindPoll::Rebound(_))
            });
            assert!(f.host.transition.as_ref().unwrap().validation.is_none());
            assert!(f.host.workspace().is_none());
            assert!(f.host.service_id().is_none());
            assert_eq!(trace.lock().unwrap().stops, 1);
            f.host.shutdown(Duration::from_secs(2)).unwrap();
        }

        #[test]
        fn rework_actual_validation_thread_panic_stays_failed_and_refuses_recovery() {
            for _ in 0..3 {
                if validation_panic_attempt() {
                    return;
                }
            }
            panic!("validation panic scenario stayed contended");
        }

        #[test]
        fn rework_validation_result_sent_before_thread_completion_cannot_publish_or_erase_timeout()
        {
            let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
            drop(release);
            controlled_attach(&mut f, &step, "sent-result-unfinished-validation");
            let token = controlled_retirement_phase(&mut f, &step, Duration::from_millis(300));
            let (unblock, receive) = mpsc::channel::<()>();
            let (entered, observed) = mpsc::channel();
            let (called, call_observed) = mpsc::channel();
            let (continue_validation, before_read) = mpsc::channel::<()>();
            let before_read = std::sync::Mutex::new(Some(before_read));
            let owned_gate = ValidationResultSentGate {
                entered,
                receive: std::sync::Mutex::new(receive),
            };
            f.host.validation_hook = Some(Arc::new(move || {
                let _ = &owned_gate;
                called.send(()).unwrap();
                let _ = before_read.lock().unwrap().take().unwrap().recv();
            }));
            enter_actual_validation(&mut f, &token, &call_observed);
            // Leave the actual worker as the last hook owner. Its capture is dropped
            // after the real result send and before the real completion timestamp.
            drop(f.host.validation_hook.take());
            drop(continue_validation);
            observed.recv_timeout(Duration::from_secs(1)).unwrap();
            let validation = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .validation
                .as_ref()
                .unwrap();
            assert!(!validation.worker.is_finished());
            assert!(validation.finished_at.lock().unwrap().is_none());
            assert!(matches!(
                f.host.poll_rebind(&token).unwrap(),
                HostRebindPoll::Retiring
            ));
            verify_sticky_validation_and_late_join(&mut f, &token, || drop(unblock));
            assert_eq!(trace.lock().unwrap().stops, 1);
        }

        #[test]
        fn rework_cancellation_validation_deadline_is_sticky_through_late_join() {
            // This control tests a held filesystem-validation worker and its original
            // cancellation deadline, not incidental runtime-mutex capture contention.
            // Step the genuine Backend so the earlier validation query is deterministic.
            let (mut f, step, _runtime, trace, release) = controlled_host_fixture();
            drop(release);
            controlled_attach(&mut f, &step, "cancel-held-validation");
            let source = f.host.binding();
            let token = controlled_approved(&mut f, &step, None);
            let mut held = hold_actual_validation(&mut f);
            f.host
                .commit_rebind(&token, Duration::from_secs(2))
                .unwrap();
            let fixture_deadline = Instant::now() + Duration::from_secs(1);
            while held.entered.try_recv().is_err() {
                let value = step.poll(&mut f.host, &token);
                assert!(matches!(value, HostRebindPoll::Validating), "{value:?}");
                assert!(Instant::now() < fixture_deadline);
                thread::sleep(Duration::from_millis(2));
            }
            f.host.cancel_rebind(&token).unwrap();
            let deadline = loop {
                let value = step.poll(&mut f.host, &token);
                assert!(matches!(value, HostRebindPoll::Retiring), "{value:?}");
                if let Some(deadline) = f.host.transition.as_ref().unwrap().deadline {
                    break deadline;
                }
                assert!(Instant::now() < fixture_deadline);
                thread::sleep(Duration::from_millis(2));
            };
            let cancellation = f
                .host
                .transition
                .as_ref()
                .unwrap()
                .original_commands
                .last()
                .unwrap()
                .clone();
            assert!(matches!(
                cancellation.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            while Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            let first = f.host.poll_rebind(&token).unwrap();
            assert!(
                matches!(
                    first,
                    HostRebindPoll::Failed {
                        phase: HostRebindPhase::Cancelling,
                        ..
                    }
                ),
                "{first:?}"
            );
            assert!(f.host.transition.as_ref().unwrap().validation.is_some());
            assert!(!f.host.transition.as_ref().unwrap().released);
            assert_eq!(trace.lock().unwrap().stops, 0);
            assert_eq!(
                format!("{:?}", f.host.poll_rebind(&token).unwrap()),
                format!("{first:?}")
            );
            drop(held.release.take());
            let join_deadline = Instant::now() + Duration::from_secs(1);
            while f.host.transition.as_ref().unwrap().validation.is_some() {
                step.run_jobs();
                step.pump();
                assert_eq!(
                    format!("{:?}", f.host.poll_rebind(&token).unwrap()),
                    format!("{first:?}")
                );
                assert!(Instant::now() < join_deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert!(f.host.cancel_rebind(&token).is_err());
            assert!(
                f.host
                    .recover_rebind(&token, None, Duration::from_secs(2))
                    .is_err()
            );
            assert_eq!(f.host.binding(), source);
            assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
            while f.host.worker.is_some() {
                step.run_jobs();
                let _ = f.host.poll_retirement();
                assert!(Instant::now() < join_deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
        }

        #[test]
        fn rework_unfinished_publication_validation_fails_at_original_deadline() {
            for _ in 0..3 {
                if publication_deadline_attempt() {
                    return;
                }
            }
            panic!("publication deadline scenario stayed contended");
        }
    }

    fn actual_busy_candidate_refusal(f: &mut Fixture) -> HostError {
        let source = f.host.binding();
        let backend = f.host.backend.take().unwrap();
        let mut refusal = None;
        let admission = backend.test_with_admission_held(|same_owner| {
            f.host.backend = Some(same_owner);
            assert_eq!(f.host.binding(), source);
            refusal = Some(
                f.host
                    .prepare_rebind(&source, Some(f.b.clone()))
                    .unwrap_err(),
            );
        });
        if admission.is_err() {
            f.host.backend = Some(backend);
        }
        admission.unwrap();
        let refusal = refusal.unwrap();
        assert!(refusal.to_string().contains("Busy"), "{refusal}");
        refusal
    }
    fn join_owned_candidate_cleanup(host: &mut LocalBackendHost) -> Result<(), HostError> {
        let observation_deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let result = host.poll_candidate_cleanup();
            if host
                .candidate_cleanup
                .as_ref()
                .is_none_or(|candidate| candidate.worker.is_none())
            {
                return result.map(|_| ());
            }
            assert!(
                Instant::now() < observation_deadline,
                "owned candidate did not physically finish: {result:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }
    fn actual_retirement_phase(f: &mut Fixture, timeout: Duration) -> HostTransition {
        let token = prepare_approved(&mut f.host, None);
        retry_host_busy(|| f.host.commit_rebind(&token, timeout));
        observe(&mut f.host, &token, |value| {
            matches!(value, HostRebindPoll::Retiring)
        });
        assert_eq!(
            f.host.transition.as_ref().unwrap().phase,
            HostRebindPhase::Retiring
        );
        assert!(f.host.transition.as_ref().unwrap().released);
        token
    }

    struct HeldValidation {
        release: Option<mpsc::Sender<()>>,
        entered: mpsc::Receiver<()>,
    }
    fn hold_actual_validation(f: &mut Fixture) -> HeldValidation {
        let (release, receive) = mpsc::channel::<()>();
        let receive = std::sync::Mutex::new(Some(receive));
        let (entered, observed) = mpsc::channel();
        f.host.validation_hook = Some(Arc::new(move || {
            entered.send(()).unwrap();
            let _ = receive.lock().unwrap().take().unwrap().recv();
        }));
        HeldValidation {
            release: Some(release),
            entered: observed,
        }
    }
    fn enter_actual_validation(
        f: &mut Fixture,
        token: &HostTransition,
        entered: &mpsc::Receiver<()>,
    ) {
        let deadline = Instant::now() + Duration::from_secs(1);
        while entered.try_recv().is_err() {
            let value = f.host.poll_rebind(token).unwrap();
            assert!(
                matches!(value, HostRebindPoll::Retiring),
                "unexpected publication observation {value:?}"
            );
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        assert!(f.host.worker.is_none());
        assert_eq!(
            f.host.transition.as_ref().unwrap().phase,
            HostRebindPhase::Publishing
        );
    }
    fn verify_sticky_validation_and_late_join(
        f: &mut Fixture,
        token: &HostTransition,
        unblock: impl FnOnce(),
    ) {
        let source = f.host.binding();
        let state = f.host.transition.as_ref().unwrap();
        let deadline = state.deadline.unwrap();
        let commit = state.command.as_ref().unwrap().clone();
        let progress = format!("{:?}", state.progress);
        let queries: Vec<_> = state
            .original_queries
            .iter()
            .map(|request| request.id().clone())
            .collect();
        assert!(matches!(
            commit.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        let first = f.host.poll_rebind(token).unwrap();
        assert!(
            matches!(
                first,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Publishing,
                    ..
                }
            ),
            "{first:?}"
        );
        let failure = format!("{first:?}");
        let sequence = f.host.next_transition;
        for _ in 0..3 {
            assert_eq!(format!("{:?}", f.host.poll_rebind(token).unwrap()), failure);
            assert_eq!(f.host.binding(), source);
            let state = f.host.transition.as_ref().unwrap();
            assert_eq!(state.deadline, Some(deadline));
            assert!(!state.validation.as_ref().unwrap().worker.is_finished());
            assert_eq!(format!("{:?}", state.progress), progress);
            assert!(
                f.host
                    .recover_rebind(token, None, Duration::from_secs(2))
                    .is_err()
            );
            assert_eq!(f.host.next_transition, sequence);
        }
        let sticky = f
            .host
            .transition
            .as_ref()
            .unwrap()
            .validation_retirement_error
            .clone()
            .unwrap();
        assert!(
            f.host
                .transition
                .as_mut()
                .unwrap()
                .join_validation(deadline)
                .unwrap_err()
                .to_string()
                .contains(&sticky)
        );
        assert!(f.host.transition.as_ref().unwrap().validation.is_some());
        unblock();
        let join_deadline = Instant::now() + Duration::from_secs(1);
        while f.host.transition.as_ref().unwrap().validation.is_some() {
            assert_eq!(format!("{:?}", f.host.poll_rebind(token).unwrap()), failure);
            assert!(Instant::now() < join_deadline);
            thread::sleep(Duration::from_millis(2));
        }
        let state = f.host.transition.as_ref().unwrap();
        assert_eq!(state.validation_retirement_error.as_ref(), Some(&sticky));
        assert_eq!(state.deadline, Some(deadline));
        assert_eq!(state.command.as_ref().unwrap().id(), commit.id());
        assert_eq!(
            state
                .original_queries
                .iter()
                .map(|request| request.id().clone())
                .collect::<Vec<_>>(),
            queries
        );
        assert_eq!(format!("{:?}", state.progress), progress);
        assert_eq!(f.host.binding(), source);
        assert!(
            f.host
                .recover_rebind(token, None, Duration::from_secs(2))
                .is_err()
        );
        assert_eq!(f.host.next_transition, sequence);
        assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
        assert!(f.host.worker.is_none());
    }
    /// One panicking-validation scenario. `false` means the rebind lost its runtime
    /// ownership to transient contention before validation started; a fresh host is
    /// retried instead of treating admission loss as a semantic result.
    fn validation_panic_attempt() -> bool {
        let mut f = fixture(true);
        let (trace, release) = inject(&mut f);
        drop(release);
        attach(&mut f.host, &f.a, "panicking-validation");
        f.host.install_manual_clock();
        let source = f.host.binding();
        let token = actual_retirement_phase(&mut f, Duration::from_secs(2));
        f.host.validation_hook = Some(Arc::new(|| panic!("actual owned validation panic")));
        let first = observe(&mut f.host, &token, |value| {
            matches!(
                value,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Publishing,
                    ..
                }
            ) || matches!(
                value,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Validating,
                    detail,
                    ..
                } if detail.contains("Busy: runtime ownership is contended")
            )
        });
        if !matches!(
            first,
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Publishing,
                ..
            }
        ) {
            return false;
        }
        assert!(f.host.transition.as_ref().unwrap().validation.is_none());
        assert!(
            f.host
                .transition
                .as_ref()
                .unwrap()
                .validation_retirement_error
                .as_ref()
                .unwrap()
                .contains("worker panicked")
        );
        for _ in 0..3 {
            assert_eq!(
                format!("{:?}", f.host.poll_rebind(&token).unwrap()),
                format!("{first:?}")
            );
            assert!(
                f.host
                    .recover_rebind(&token, None, Duration::from_secs(2))
                    .is_err()
            );
            assert_eq!(f.host.binding(), source);
        }
        assert_eq!(trace.lock().unwrap().stops, 1);
        assert!(f.host.shutdown(Duration::from_secs(2)).is_err());
        true
    }
    struct ValidationResultSentGate {
        entered: mpsc::Sender<()>,
        receive: std::sync::Mutex<mpsc::Receiver<()>>,
    }
    impl Drop for ValidationResultSentGate {
        fn drop(&mut self) {
            let _ = self.entered.send(());
            let _ = self.receive.lock().unwrap().recv();
        }
    }
    struct HeldCandidate {
        trace: Arc<std::sync::Mutex<RuntimeTrace>>,
        finished_at: Arc<std::sync::Mutex<Option<Instant>>>,
    }

    struct HeldCandidates {
        calls: Arc<AtomicU64>,
        candidates: Arc<std::sync::Mutex<Vec<HeldCandidate>>>,
        release: Arc<std::sync::Mutex<Vec<mpsc::Sender<()>>>>,
    }
    impl HeldCandidates {
        fn unblock(&self) {
            self.release.lock().unwrap().clear();
        }
    }
    impl Drop for HeldCandidates {
        fn drop(&mut self) {
            self.unblock();
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline
                && self.candidates.lock().unwrap().iter().any(|candidate| {
                    candidate.finished_at.lock().unwrap().is_none()
                        && !candidate.trace.lock().unwrap().panicked_poll
                })
            {
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
    fn hold_actual_candidates(f: &mut Fixture) -> HeldCandidates {
        let controls = HeldCandidates {
            calls: Arc::new(AtomicU64::new(0)),
            candidates: Arc::new(std::sync::Mutex::new(Vec::new())),
            release: Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let calls = Arc::clone(&controls.calls);
        let candidates = Arc::clone(&controls.candidates);
        let release = Arc::clone(&controls.release);
        f.host.factory = Some(Arc::new(move |paths, adopted, workspace| {
            calls.fetch_add(1, Ordering::SeqCst);
            let trace = Arc::new(std::sync::Mutex::new(RuntimeTrace {
                hold_poll: true,
                ..Default::default()
            }));
            let (send, receive) = mpsc::channel();
            release.lock().unwrap().push(send);
            let candidate = LocalBackendHost::compose_with(
                paths,
                adopted,
                workspace,
                |service, root| {
                    RuntimeService::with_runtime(
                        service,
                        ControlledRuntime {
                            trace: Arc::clone(&trace),
                            stop_gate: Arc::new(std::sync::Mutex::new(Some(receive))),
                        },
                        crate::sessions::service::WorkerSpawner::threaded(),
                        root.join("held-candidate-sessions"),
                    )
                },
                Arc::new(|_| {
                    Ok(octarium_agent_protocol::ModelCatalog {
                        models: vec![],
                        capabilities: vec![],
                        default: octarium_agent_protocol::ModelDefaults {
                            model: None,
                            thinking: None,
                        },
                        session_options: Vec::new(),
                    })
                }),
            )?;
            let deadline = Instant::now() + Duration::from_secs(2);
            while !trace.lock().unwrap().poll_started {
                assert!(
                    Instant::now() < deadline,
                    "actual candidate poll did not start"
                );
                thread::sleep(Duration::from_millis(2));
            }
            candidates.lock().unwrap().push(HeldCandidate {
                trace,
                finished_at: Arc::clone(&candidate.finished_at),
            });
            Ok(candidate)
        }));
        controls
    }

    /// One publication-deadline scenario. `false` means the rebind lost its runtime
    /// ownership to transient contention before validation started; a fresh host is
    /// retried instead of treating admission loss as a semantic result.
    fn publication_deadline_attempt() -> bool {
        let mut f = fixture(true);
        let (trace, release) = inject(&mut f);
        drop(release);
        attach(&mut f.host, &f.a, "validation-deadline-source");
        let source = f.host.binding();
        let token = prepare_approved(&mut f.host, None);
        let (unblock, blocked) = mpsc::channel::<()>();
        let blocked = Arc::new(std::sync::Mutex::new(Some(blocked)));
        let (entered, observed) = mpsc::channel();
        let calls = Arc::new(AtomicU64::new(0));
        f.host.validation_hook = Some(Arc::new(move || {
            if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                entered.send(()).unwrap();
                let _ = blocked.lock().unwrap().take().unwrap().recv();
            }
        }));
        f.host.install_manual_clock();
        retry_host_busy(|| f.host.commit_rebind(&token, Duration::from_millis(150)));
        let mut polls = 0;
        while observed.try_recv().is_err() {
            let value = f.host.poll_rebind(&token).unwrap();
            if matches!(
                &value,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Validating,
                    detail,
                    ..
                } if detail.contains("Busy: runtime ownership is contended")
            ) {
                return false;
            }
            assert!(
                !matches!(
                    value,
                    HostRebindPoll::Failed { .. }
                        | HostRebindPoll::Cancelled
                        | HostRebindPoll::Rebound(_)
                ),
                "{value:?}"
            );
            polls += 1;
            assert!(polls < 20_000, "publication validation did not enter");
            thread::sleep(Duration::from_millis(1));
        }
        let deadline = {
            let state = f.host.transition.as_ref().unwrap();
            assert_eq!(state.phase, HostRebindPhase::Publishing);
            assert!(state.released);
            assert!(f.host.worker.is_none());
            assert!(matches!(
                state.command.as_ref().unwrap().try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            state.deadline.expect("retirement deadline")
        };
        assert_eq!(trace.lock().unwrap().stops, 1);
        let remaining = deadline.saturating_duration_since(f.host.clock_now());
        f.host.advance_clock(remaining + Duration::from_millis(1));
        let first = f.host.poll_rebind(&token).unwrap();
        assert!(
            matches!(
                first,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Publishing,
                    ..
                }
            ),
            "unfinished validation stayed pending after original deadline: {first:?}"
        );
        assert_eq!(f.host.binding(), source);
        drop(unblock);
        true
    }

    struct Fixture {
        _dir: TempDir,
        metadata: UiMetadataStore,
        host: LocalBackendHost,
        a: WorkspaceKey,
        b: WorkspaceKey,
    }
    fn fixture(selected: bool) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let project = ProjectId::from_persisted_path(&root).unwrap();
        let mut state = UiStateV3::default();
        state.projects.insert(
            project.clone(),
            ProjectMetadata {
                id: project.clone(),
                display_name: "Project".into(),
                description: None,
            },
        );
        state.project_order.push(project.clone());
        for name in ["a", "b"] {
            let id = WorkspaceId::parse(name).unwrap();
            state.workspaces.insert(
                id.clone(),
                WorkspaceDefinition {
                    id: id.clone(),
                    project_id: project.clone(),
                    checkout: None,
                    name: name.into(),
                    session_ids: vec![],
                },
            );
            state.snapshots.insert(
                id.clone(),
                crate::workspaces::dock::WorkspaceSnapshot::for_workspace(id.clone(), &root),
            );
            state.workspace_order.push(id);
        }
        let metadata = UiMetadataStore::new(dir.path().join("ui-metadata.json"));
        metadata.save(&state).unwrap();
        let drafts = DraftStore::for_metadata_path(metadata.path());
        let paths = paths_for_metadata_store(&metadata);
        let adopted = activate(&paths, &metadata, &drafts).unwrap();
        let a = WorkspaceKey {
            backend: adopted.backend_id.clone(),
            workspace: WorkspaceId::parse("a").unwrap(),
        };
        let b = WorkspaceKey {
            backend: adopted.backend_id.clone(),
            workspace: WorkspaceId::parse("b").unwrap(),
        };
        let host = LocalBackendHost::open(
            &metadata,
            &drafts,
            selected.then(|| a.clone()),
            crate::RuntimeDependencies::default(),
        )
        .unwrap();
        Fixture {
            _dir: dir,
            metadata,
            host,
            a,
            b,
        }
    }
    fn observe(
        host: &mut LocalBackendHost,
        token: &HostTransition,
        until: impl Fn(&HostRebindPoll) -> bool,
    ) -> HostRebindPoll {
        let deadline = host.clock_now() + Duration::from_secs(3);
        observe_until(host, token, deadline, until)
    }
    fn observe_until(
        host: &mut LocalBackendHost,
        token: &HostTransition,
        deadline: Instant,
        until: impl Fn(&HostRebindPoll) -> bool,
    ) -> HostRebindPoll {
        for _ in 0..20_000 {
            let value = host.poll_rebind(token).unwrap();
            if until(&value) {
                return value;
            }
            assert!(
                !matches!(value, HostRebindPoll::Failed { .. }),
                "unexpected failure {value:?}"
            );
            assert!(
                host.clock_now() < deadline,
                "transition timed out {value:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
        panic!("transition did not settle before the poll budget");
    }
    fn switch(host: &mut LocalBackendHost, target: Option<WorkspaceKey>) -> HostTransition {
        let token = prepare_approved(host, target);
        host.commit_rebind(&token, Duration::from_secs(2)).unwrap();
        observe(host, &token, |p| matches!(p, HostRebindPoll::Rebound(_)));
        token
    }

    fn host_busy(error: &HostError) -> bool {
        matches!(error, HostError::Backend(detail) if detail.contains("Busy: backend admission is busy"))
    }

    /// Host control-plane commands surface admission contention as `Busy`. Fixtures
    /// retry like a real client so CPU contention does not fail a valid transition.
    fn retry_host_busy<T>(mut operation: impl FnMut() -> Result<T, HostError>) -> T {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match operation() {
                Ok(value) => return value,
                Err(error) if host_busy(&error) => {
                    assert!(
                        Instant::now() < deadline,
                        "host admission stayed busy: {error:?}"
                    );
                    thread::yield_now();
                }
                Err(error) => panic!("host operation failed: {error:?}"),
            }
        }
    }

    fn prepare_approved(
        host: &mut LocalBackendHost,
        target: Option<WorkspaceKey>,
    ) -> HostTransition {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut attempts = 0;
        prepare_approved_until(host, target, deadline, &mut attempts)
    }

    fn prepare_approved_until(
        host: &mut LocalBackendHost,
        target: Option<WorkspaceKey>,
        deadline: Instant,
        attempts: &mut usize,
    ) -> HostTransition {
        loop {
            assert!(*attempts < 3, "three distinct transactions exhausted");
            assert!(Instant::now() < deadline);
            *attempts += 1;
            let source = host.binding();
            let token = retry_host_busy(|| host.prepare_rebind(&source, target.clone()));
            loop {
                let status = host.poll_rebind(&token).unwrap();
                match status {
                    HostRebindPoll::Prepared(_) => {
                        host.approve_rebind(&token).unwrap();
                    }
                    HostRebindPoll::Approved(_) => return token,
                    HostRebindPoll::Failed {
                        phase: HostRebindPhase::Preparing | HostRebindPhase::Approving,
                        ..
                    } => {
                        let state = host.transition.as_ref().unwrap();
                        assert!(!state.committed && !state.released);
                        assert!(
                            matches!(state.command.as_ref().unwrap().try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Busy)
                        );
                        assert_eq!(host.binding(), source);
                        cancel_busy(host, &token, deadline);
                        assert!(Instant::now() < deadline);
                        break;
                    }
                    HostRebindPoll::Failed { .. } => {
                        panic!("unexpected preflight failure {status:?}")
                    }
                    _ => {}
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
        }
    }

    fn cancel_busy(host: &mut LocalBackendHost, token: &HostTransition, deadline: Instant) {
        let state = host.transition.as_ref().unwrap();
        assert!(!state.released);
        assert_eq!(host.binding(), *token.source());
        let phase = state.failure.as_ref().unwrap().0;
        let commands = state.original_commands.clone();
        let queries = state.original_queries.clone();
        let preparation = state.preparation.clone();
        let original = match phase {
            HostRebindPhase::Validating => {
                let query = state
                    .validate
                    .as_ref()
                    .expect("original refused validation");
                assert!(
                    matches!(query.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Busy)
                );
                format!("validation {:?}", query.id())
            }
            HostRebindPhase::Preparing
            | HostRebindPhase::Approving
            | HostRebindPhase::Releasing => {
                let command = state.command.as_ref().expect("original refused command");
                assert!(
                    matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == octarium_api::ErrorCode::Busy)
                );
                format!("command {:?}", command.id())
            }
            _ => panic!("ineligible Busy fixture phase {phase:?}"),
        };
        while host.transition.as_ref().unwrap().committed {
            let status = host.poll_rebind(token).unwrap();
            let state = host.transition.as_ref().unwrap();
            if let CancellationProof::Finished(Err(detail)) = &state.cancellation_proof {
                panic!("failed zero-effect proof {status:?}: {detail}");
            }
            assert!(!state.released);
            assert_eq!(host.binding(), *token.source());
            assert!(
                Instant::now() < deadline,
                "zero-effect proof did not settle {status:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
        host.cancel_rebind(token).unwrap();
        loop {
            let status = host.poll_rebind(token).unwrap();
            if matches!(status, HostRebindPoll::Cancelled) {
                break;
            }
            assert!(
                !matches!(status, HostRebindPoll::Failed { .. }),
                "actual cancellation failed {status:?}"
            );
            assert!(
                Instant::now() < deadline,
                "actual cancellation did not settle {status:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
        let state = host.transition.as_ref().unwrap();
        assert!(state.candidate.is_none() && state.validation.is_none());
        assert_eq!(host.binding(), *token.source());
        let cancellation = preparation.as_ref().map(|_| {
            let request = state.original_commands.last().unwrap();
            assert!(matches!(
                request.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            request.id().clone()
        });
        for command in commands {
            assert!(matches!(command.try_poll().unwrap(), RequestPoll::Ready(_)));
        }
        for query in queries {
            assert!(matches!(query.try_poll().unwrap(), RequestPoll::Ready(_)));
        }
        eprintln!(
            "refused transaction {}: {phase:?}, {original}, preparation {preparation:?}, actual cancellation {cancellation:?}",
            token.sequence()
        );
    }

    fn commit_until_retiring(
        host: &mut LocalBackendHost,
        target: Option<WorkspaceKey>,
        deadline: Instant,
    ) -> HostTransition {
        let mut attempts = 0;
        loop {
            let token = prepare_approved_until(host, target.clone(), deadline, &mut attempts);
            host.commit_rebind(&token, Duration::from_secs(2)).unwrap();
            loop {
                let status = host.poll_rebind(&token).unwrap();
                if host.transition.as_ref().unwrap().phase == HostRebindPhase::Retiring {
                    eprintln!(
                        "successful Commit transaction {}, total distinct transactions {attempts}",
                        token.sequence()
                    );
                    return token;
                }
                match status {
                    HostRebindPoll::Failed {
                        phase: HostRebindPhase::Validating | HostRebindPhase::Releasing,
                        ..
                    } => {
                        cancel_busy(host, &token, deadline);
                        break;
                    }
                    HostRebindPoll::Failed { .. } | HostRebindPoll::Cancelled => {
                        panic!("unexpected commit result {status:?}")
                    }
                    _ => {}
                }
                assert!(
                    Instant::now() < deadline,
                    "commit did not reach retirement {status:?}"
                );
                thread::sleep(Duration::from_millis(2));
            }
        }
    }

    #[derive(Default)]
    struct RuntimeTrace {
        panic_catalog: bool,
        panicked_catalog: bool,
        hold_poll: bool,
        poll_started: bool,
        panic_poll: bool,
        panicked_poll: bool,
        generations: std::collections::HashMap<crate::domain::SessionId, u64>,
        starts: usize,
        stops: usize,
        sends: usize,
        commands: Vec<(crate::domain::SessionId, String, serde_json::Value)>,
        responses: Vec<crate::pi::process::RuntimeEvent>,
        fail_stop: bool,
    }
    struct ControlledRuntime {
        trace: Arc<std::sync::Mutex<RuntimeTrace>>,
        stop_gate: Arc<std::sync::Mutex<Option<mpsc::Receiver<()>>>>,
    }
    impl octarium_agent_protocol::QueueCustody for ControlledRuntime {
        fn reserve(&mut self, id: &crate::domain::SessionId, generation: u64) -> bool {
            // responses remains owned across removal from generations; poll takes
            // its original frames. No native join/drain proof is simulated here.
            self.trace.lock().unwrap().generations.get(id) == Some(&generation)
        }
        fn drained(&mut self, _: &crate::domain::SessionId, _: u64) -> bool {
            false // This fixture supplies no physical producer join/drain proof.
        }
        fn release(&mut self, _: &crate::domain::SessionId, _: u64) {}
    }

    impl octarium_agent_protocol::AgentRuntimeHost for ControlledRuntime {
        fn queue_custody(&mut self) -> Option<&mut dyn octarium_agent_protocol::QueueCustody> {
            Some(self)
        }
        fn status(&self, id: &crate::domain::SessionId) -> crate::runtime::RuntimeStatus {
            self.trace.lock().unwrap().generations.get(id).map_or(
                crate::runtime::RuntimeStatus::NotRunning,
                |generation| crate::runtime::RuntimeStatus::Running {
                    generation: *generation,
                },
            )
        }
        fn start(
            &mut self,
            request: octarium_agent_protocol::AgentLaunchRequest,
        ) -> Result<
            octarium_agent_protocol::AgentStartResult,
            octarium_agent_protocol::AgentStartError,
        > {
            let native = crate::test_support::native_identity(&request);
            let id = request.session;
            let mut trace = self.trace.lock().unwrap();
            trace.starts += 1;
            let generation = trace.starts as u64;
            trace.generations.insert(id, generation);
            Ok(octarium_agent_protocol::AgentStartResult::new(
                generation, native,
            ))
        }
        fn send(
            &mut self,
            session: &crate::domain::SessionId,
            command: octarium_agent_protocol::SessionIntent,
        ) -> Result<octarium_agent_protocol::Receipt, crate::runtime::RuntimeCommandError> {
            let command = crate::pi::agent::commands::encode_intent(command)?;

            let mut trace = self.trace.lock().unwrap();
            trace.sends += 1;
            let request = format!("controlled-{}", trace.sends);
            // Automatic attachment reads are actual observations, retained in the
            // same trace and answered through ordinary correlated runtime polling.
            let data = match command["type"].as_str() {
                Some("get_state") => Some(serde_json::json!({
                    "sessionId":session.0,
                    "model":{"provider":"controlled","id":"plain","name":"Controlled","reasoning":false},
                    "thinkingLevel":"off"
                })),
                Some("get_available_thinking_levels") => {
                    Some(serde_json::json!({"levels":["off"]}))
                }
                Some("get_entries") => Some(serde_json::json!({"entries":[],"leafId":null})),
                _ => None,
            };
            if let Some(data) = data {
                let generation = trace.generations[session];
                trace.responses.push(crate::pi::process::RuntimeEvent {
                    observation: octarium_agent_protocol::AgentObservation::synthetic(),
    session_id: session.clone(),
                    generation,
                    kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(
                        serde_json::json!({"type":"response","id":request,"command":command["type"],"success":true,"data":data}),
                    )),
                });
            }
            trace
                .commands
                .push((session.clone(), request.clone(), command));
            Ok(octarium_agent_protocol::Receipt::new(request))
        }
        fn extension_response_typed(
            &mut self,
            _: &crate::domain::SessionId,
            _: octarium_agent_protocol::ExtensionReply,
        ) -> Result<(), crate::runtime::RuntimeCommandError> {
            unreachable!("no extension injection");
        }
        fn stop(
            &mut self,
            id: &crate::domain::SessionId,
            _: Duration,
        ) -> crate::runtime::RuntimeStopOutcome {
            {
                self.trace.lock().unwrap().stops += 1;
            }
            if let Some(gate) = self.stop_gate.lock().unwrap().take() {
                let _ = gate.recv();
            }
            let mut trace = self.trace.lock().unwrap();
            let generation = *trace
                .generations
                .get(id)
                .expect("actual controlled runtime generation");
            if trace.fail_stop {
                crate::runtime::RuntimeStopOutcome::TimedOut {
                    session_id: id.clone(),
                    generation,
                }
            } else {
                trace.generations.remove(id);
                crate::runtime::RuntimeStopOutcome::Stopped {
                    session_id: id.clone(),
                    generation,
                    code: Some(0),
                }
            }
        }
        fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
            let events: Vec<crate::pi::process::RuntimeEvent> = {
                let hold = self.trace.lock().unwrap().hold_poll;
                if hold && let Some(gate) = self.stop_gate.lock().unwrap().take() {
                    self.trace.lock().unwrap().poll_started = true;
                    let _ = gate.recv();
                }
                let panic = {
                    let mut trace = self.trace.lock().unwrap();
                    if trace.panic_poll {
                        trace.panicked_poll = true;
                    }
                    trace.panic_poll
                };
                assert!(!panic, "actual owned runtime poll panic");
                std::mem::take(&mut self.trace.lock().unwrap().responses)
            };
            events.into_iter().map(Into::into).collect()
        }
    }
    fn inject(f: &mut Fixture) -> (Arc<std::sync::Mutex<RuntimeTrace>>, mpsc::Sender<()>) {
        inject_with_executor(f, crate::sessions::service::WorkerSpawner::threaded())
    }

    fn inject_with_executor(
        f: &mut Fixture,
        executor: crate::sessions::service::WorkerSpawner,
    ) -> (Arc<std::sync::Mutex<RuntimeTrace>>, mpsc::Sender<()>) {
        f.host.shutdown(Duration::from_secs(2)).unwrap();
        let trace = Arc::new(std::sync::Mutex::new(RuntimeTrace::default()));
        let (send, receive) = mpsc::channel();
        let gate = Arc::new(std::sync::Mutex::new(Some(receive)));
        let factory: TestFactory = Arc::new({
            let trace = Arc::clone(&trace);
            let gate = Arc::clone(&gate);
            move |paths, adopted, workspace| {
                let reader_trace = Arc::clone(&trace);
                LocalBackendHost::compose_with(
                    paths,
                    adopted,
                    workspace,
                    |service, root| {
                        RuntimeService::with_runtime(
                            service,
                            ControlledRuntime {
                                trace: Arc::clone(&trace),
                                stop_gate: Arc::clone(&gate),
                            },
                            executor.clone(),
                            root.join("isolated-sessions"),
                        )
                    },
                    Arc::new(move |_| {
                        let panic = {
                            let mut trace = reader_trace.lock().unwrap();
                            if trace.panic_catalog {
                                trace.panicked_catalog = true;
                            }
                            trace.panic_catalog
                        };
                        assert!(!panic, "actual owned catalog producer panic");
                        Ok(octarium_agent_protocol::ModelCatalog {
                            models: vec![],
                            capabilities: vec![],
                            default: octarium_agent_protocol::ModelDefaults {
                                model: None,
                                thinking: None,
                            },
                            session_options: Vec::new(),
                        })
                    }),
                )
            }
        });
        let adopted = read_pair(&f.host.paths, &f.host.generation, &f.host.backend_id).unwrap();
        f.host = factory(f.host.paths.clone(), adopted, Some(f.a.clone())).unwrap();
        f.host.factory = Some(factory);
        (trace, send)
    }
    /// Admission is non-blocking by design: a concurrent owner observes `Busy`
    /// instead of waiting. Fixtures retry like a real client so CPU contention does
    /// not read as an admission failure.
    fn issue_admitted<T>(mut issue: impl FnMut() -> Result<T, octarium_api::BackendError>) -> T {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match issue() {
                Ok(value) => return value,
                Err(error) if error.code == octarium_api::ErrorCode::Busy => {
                    assert!(Instant::now() < deadline, "command admission stayed busy");
                    thread::yield_now();
                }
                Err(error) => panic!("command admission failed: {error:?}"),
            }
        }
    }
    fn attach(
        host: &mut LocalBackendHost,
        workspace: &WorkspaceKey,
        name: &str,
    ) -> octarium_api::SessionKey {
        let key = octarium_api::SessionKey {
            workspace: workspace.clone(),
            session: crate::domain::SessionId::new(name),
        };
        let handle = host.handle().unwrap();
        let open = issue_admitted(|| {
            handle.command(Command::OpenSession {
                session: key.clone(),
            })
        });
        assert!(matches!(
            open.wait_timeout(Duration::from_secs(2)).unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        let ensure = issue_admitted(|| {
            handle.command(Command::EnsureSessionRuntime {
                session: key.clone(),
            })
        });
        assert!(matches!(
            ensure.wait_timeout(Duration::from_secs(2)).unwrap(),
            RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let query = match handle.query(Query::Session {
                session: key.clone(),
            }) {
                Ok(query) => query,
                Err(error) if error.code == octarium_api::ErrorCode::Busy => {
                    assert!(
                        Instant::now() < deadline,
                        "session query admission stayed busy"
                    );
                    thread::yield_now();
                    continue;
                }
                Err(error) => panic!("session query admission failed: {error:?}"),
            };
            if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                query.wait_timeout(Duration::from_secs(1)).unwrap()
                && snapshot.generation.is_some()
                && !snapshot.settings.pending
            {
                if snapshot.settings.failure.as_ref().is_some_and(|error| {
                    error.code == octarium_api::ErrorCode::Busy
                        && error.detail == "Could not read agent settings: Busy"
                }) {
                    // A real threaded poll may hold the adapter during attachment.
                    // Recover through the same public read-only protocol before
                    // entering the cancellation/retirement control under test.
                    let retry = handle
                        .command(Command::Settings {
                            session: key.clone(),
                            intent: octarium_api::commands::SettingsIntent::Retry,
                        })
                        .unwrap();
                    match retry.wait_timeout(Duration::from_secs(2)).unwrap() {
                        RequestPoll::Ready(Ok(_)) => {}
                        RequestPoll::Ready(Err(error))
                            if error.code == octarium_api::ErrorCode::Busy => {}
                        outcome => panic!("actual startup read-only recovery: {outcome:?}"),
                    }
                    assert!(Instant::now() < deadline);
                    continue;
                }
                assert!(
                    snapshot.settings.failure.is_none(),
                    "actual startup failure before cancellation control: key={:?} generation={:?} revision={} settings={:?} opening={:?} runtime={:?}",
                    snapshot.key,
                    snapshot.generation,
                    snapshot.revision,
                    snapshot.settings,
                    snapshot.opening,
                    snapshot.runtime
                );
                break;
            }
            assert!(Instant::now() < deadline);
        }
        key
    }

    struct Stepper {
        send: mpsc::Sender<()>,
        receive: mpsc::Receiver<()>,
        jobs:
            Arc<std::sync::Mutex<std::collections::VecDeque<crate::sessions::service::WorkerJob>>>,
    }
    impl Stepper {
        fn run_jobs(&self) {
            let jobs = std::mem::take(&mut *self.jobs.lock().unwrap());
            for job in jobs {
                job();
            }
        }
        fn pump(&self) {
            self.send.send(()).unwrap();
            self.receive.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        fn poll(&self, host: &mut LocalBackendHost, token: &HostTransition) -> HostRebindPoll {
            self.pump();
            host.poll_rebind(token).unwrap()
        }
    }

    type SteppedFixture = (
        Fixture,
        Stepper,
        Arc<std::sync::Mutex<ControlledRuntime>>,
        Arc<std::sync::Mutex<RuntimeTrace>>,
        mpsc::Sender<()>,
    );

    fn stepped_fixture() -> SteppedFixture {
        let mut f = fixture(true);
        f.host.shutdown(Duration::from_secs(2)).unwrap();
        let adopted = read_pair(&f.host.paths, &f.host.generation, &f.host.backend_id).unwrap();
        let root = adopted
            .published
            .backend_state
            .projects
            .values()
            .next()
            .unwrap()
            .id
            .as_path()
            .to_path_buf();
        let service = try_allocate_service_id(f.host.backend_id.clone()).unwrap();
        let trace = Arc::new(std::sync::Mutex::new(RuntimeTrace::default()));
        let (release, gate) = mpsc::channel();
        let jobs = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let runtime = RuntimeService::with_runtime(
            service,
            ControlledRuntime {
                trace: Arc::clone(&trace),
                stop_gate: Arc::new(std::sync::Mutex::new(Some(gate))),
            },
            crate::sessions::service::WorkerSpawner::queued(Arc::clone(&jobs)),
            root.join("isolated-sessions"),
        );
        let runtime_owner = runtime.test_runtime();
        let registry = WorkspaceRegistryAdapter::open_published(
            f.host.paths.clone(),
            f.host.generation.clone(),
            f.host.backend_id.clone(),
        )
        .unwrap();
        let files = FileServiceAdapter::new(
            WorkspaceService::for_workspace(&root, f.a.workspace.clone()).unwrap(),
            f.a.clone(),
        );
        let (backend, mut worker) = LocalBackend::new(
            LocalBackendConfig {
                backend_id: f.host.backend_id.clone(),
                workspace: f.a.clone(),
                capabilities: octarium_service::capabilities::desktop(),
                offline_reader: Arc::new(|_| {
                    Ok(octarium_agent_protocol::ModelCatalog {
                        models: vec![],
                        capabilities: vec![],
                        default: octarium_agent_protocol::ModelDefaults {
                            model: None,
                            thinking: None,
                        },
                        session_options: Vec::new(),
                    })
                }),
            },
            runtime,
            files,
            registry,
        );
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let finished_at = Arc::new(std::sync::Mutex::new(None));
        let worker_finished_at = Arc::clone(&finished_at);
        let (send, requests) = mpsc::channel();
        let (acknowledge, receive) = mpsc::channel();
        let thread = thread::spawn(move || {
            loop {
                if worker_stop.load(Ordering::Acquire) {
                    worker.begin_retirement();
                    worker.pump();
                    match worker.finish_retirement() {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(error) if error.code == octarium_api::ErrorCode::Busy => {}
                        Err(error) => panic!("actual stepped worker retirement failed: {error}"),
                    }
                }
                if requests.recv_timeout(Duration::from_millis(2)).is_ok() {
                    worker.pump();
                    let _ = acknowledge.send(());
                }
            }
            drop(worker);
            *worker_finished_at.lock().unwrap() = Some(Instant::now());
        });
        f.host = LocalBackendHost {
            backend: Some(backend),
            worker: Some(thread),
            stop,
            wake: WorkerWake::default(),
            paths: f.host.paths.clone(),
            generation: f.host.generation.clone(),
            backend_id: f.host.backend_id.clone(),
            file_drafts: Some(GenerationDraftStore::new(
                f.host.paths.clone(),
                f.host.generation.clone(),
                DraftScope::new(f.host.backend_id.clone(), f.a.workspace.clone()),
            )),
            workspace: Some(f.a.clone()),
            session_root_override: f.host.session_root_override.clone(),
            runtime_dependencies: crate::RuntimeDependencies::default(),
            shared_registry: None,
            owner: allocate_owner().unwrap(),
            revision: 1,
            next_transition: 0,
            transition: None,
            candidate_cleanup: None,
            predecessor: None,
            retirement_deadline: None,
            retirement_error: None,
            closed: false,
            finished_at,
            clock: Default::default(),
            factory: None,
            validation_hook: None,
        };
        (
            f,
            Stepper {
                send,
                receive,
                jobs,
            },
            runtime_owner,
            trace,
            release,
        )
    }

    fn stepped_approved(f: &mut Fixture, step: &Stepper) -> HostTransition {
        let token = f.host.prepare_rebind(&f.host.binding(), None).unwrap();
        assert!(matches!(
            step.poll(&mut f.host, &token),
            HostRebindPoll::Prepared(_)
        ));
        f.host.approve_rebind(&token).unwrap();
        assert!(matches!(
            step.poll(&mut f.host, &token),
            HostRebindPoll::Approved(_)
        ));
        token
    }

    fn stepped_attach(f: &mut Fixture, step: &Stepper) {
        let key = octarium_api::SessionKey {
            workspace: f.a.clone(),
            session: crate::domain::SessionId::new("stepped"),
        };
        let handle = f.host.handle().unwrap();
        let open = handle
            .command(Command::OpenSession {
                session: key.clone(),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            step.run_jobs();
            step.pump();
            match open.try_poll().unwrap() {
                RequestPoll::Ready(Ok(_)) => break,
                RequestPoll::Ready(Err(error)) => panic!("actual opening failed: {error}"),
                RequestPoll::Pending => {}
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        let ensure = handle
            .command(Command::EnsureSessionRuntime {
                session: key.clone(),
            })
            .unwrap();
        step.pump();
        assert!(matches!(ensure.try_poll().unwrap(), RequestPoll::Pending));
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            step.run_jobs();
            let query = handle
                .query(Query::Session {
                    session: key.clone(),
                })
                .unwrap();
            step.pump();
            if matches!(query.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Session(s))) if s.generation.is_some() && !s.settings.pending && s.settings.failure.is_none())
            {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(matches!(
            ensure.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
        ));
    }

    fn step_to_commit_validation(f: &mut Fixture, step: &Stepper, token: &HostTransition) {
        f.host.commit_rebind(token, Duration::from_secs(2)).unwrap();
        assert!(matches!(
            step.poll(&mut f.host, token),
            HostRebindPoll::Validating
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !f
            .host
            .transition
            .as_ref()
            .unwrap()
            .validation
            .as_ref()
            .unwrap()
            .worker
            .is_finished()
        {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn stepped_failed_commit(f: &mut Fixture, step: &Stepper, token: &HostTransition) {
        for _ in 0..3 {
            let status = step.poll(&mut f.host, token);
            if matches!(
                status,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Releasing,
                    ..
                }
            ) {
                return;
            }
            assert!(
                matches!(status, HostRebindPoll::Releasing { .. }),
                "unexpected original commitment result {status:?}"
            );
        }
        panic!("original terminal refusal did not become Failed after actual progress receipt");
    }

    fn actual_publication_failure(f: &mut Fixture) -> (HostTransition, PathBuf) {
        let token = prepare_approved(&mut f.host, Some(f.b.clone()));
        retry_host_busy(|| f.host.commit_rebind(&token, Duration::from_secs(2)));
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let value = f.host.poll_rebind(&token).unwrap_or_else(|error| {
                panic!("publication fixture lost its original transition: {error}")
            });
            match value {
                HostRebindPoll::Retiring => {
                    assert_eq!(
                        f.host.transition.as_ref().unwrap().phase,
                        HostRebindPhase::Retiring,
                        "unexpected retirement observation {value:?}"
                    );
                    break;
                }
                HostRebindPoll::Validating | HostRebindPoll::Releasing { .. } => {}
                _ => panic!("publication fixture failed before outgoing retirement: {value:?}"),
            }
            assert!(
                Instant::now() < deadline,
                "outgoing retirement timed out: {value:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
        assert!(f.host.transition.as_ref().unwrap().released);
        let root = f
            .host
            .transition
            .as_ref()
            .unwrap()
            .facts
            .root
            .clone()
            .unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        loop {
            let value = f.host.poll_rebind(&token).unwrap_or_else(|error| {
                panic!("publication fixture lost its retained transition: {error}")
            });
            match value {
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Publishing,
                    ..
                } => break,
                HostRebindPoll::Retiring => {
                    assert!(
                        matches!(
                            f.host.transition.as_ref().unwrap().phase,
                            HostRebindPhase::Retiring | HostRebindPhase::Publishing
                        ),
                        "unexpected cleanup phase {value:?}"
                    );
                }
                _ => panic!(
                    "publication fixture did not reach its intended filesystem failure: {value:?}"
                ),
            }
            assert!(
                Instant::now() < deadline,
                "publication failure timed out: {value:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
        (token, root)
    }
    fn actual_recovery(
        f: &mut Fixture,
        failed: &HostTransition,
        target: Option<WorkspaceKey>,
    ) -> HostTransition {
        recover_after_actual_cleanup(f, failed, target)
            .unwrap_or_else(|error| panic!("actual recovery fixture refused: {error}"))
    }
    fn actual_recovery_guard(
        host: &LocalBackendHost,
        failed: &HostTransition,
        target: Option<&WorkspaceKey>,
    ) -> Result<(Instant, TargetFacts), String> {
        host.check_transition(failed)
            .map_err(|error| error.to_string())?;
        let state = host.transition.as_ref().expect("checked original failure");
        if state.phase != HostRebindPhase::Failed
            || state
                .failure
                .as_ref()
                .is_none_or(|(phase, _)| *phase != HostRebindPhase::Publishing)
            || !state.released
            || !state.committed
            || state.cancel_requested
            || host.worker.is_some()
            || host.retirement_error.is_some()
            || host.candidate_cleanup.is_some()
            || state.validation_retirement_error.is_some()
            || state
                .candidate
                .as_ref()
                .is_none_or(|candidate| candidate.retirement_error.is_some())
        {
            return Err(format!(
                "ineligible original failure/cleanup: phase={:?}, failure={:?}, released={}, outgoing_owned={}, outgoing_error={:?}, validation_error={:?}",
                state.phase,
                state.failure,
                state.released,
                host.worker.is_some(),
                host.retirement_error,
                state.validation_retirement_error
            ));
        }
        match (&failed.source.workspace, &state.preparation, &state.command) {
            (Some(_), Some(preparation), Some(commit)) => {
                if Some(&preparation.token.service) != failed.source.service.as_ref()
                    || commit.id().service != preparation.token.service
                    || !state
                        .original_commands
                        .iter()
                        .any(|original| original.id() == commit.id())
                    || !matches!(
                        commit.try_poll().map_err(|error| error.to_string())?,
                        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
                    )
                    || state.progress.as_ref().is_none_or(|progress| {
                        !progress.pending.is_empty()
                            || !progress.failures.is_empty()
                            || progress.released.len() != preparation.leases.len()
                            || preparation
                                .leases
                                .iter()
                                .any(|lease| !progress.released.contains(lease))
                    })
                {
                    return Err("original successful release provenance is incomplete".into());
                }
            }
            (None, None, None) if failed.source.service.is_none() && host.backend.is_none() => {}
            _ => return Err("original release/source provenance changed".into()),
        }
        let deadline = state
            .deadline
            .ok_or("missing original retirement deadline")?;
        let adopted = read_pair(&host.paths, &host.generation, &host.backend_id)
            .map_err(|error| error.to_string())?;
        let facts = target_facts(&adopted, target).map_err(|error| error.to_string())?;
        Ok((deadline, facts))
    }
    fn recover_after_actual_cleanup(
        f: &mut Fixture,
        failed: &HostTransition,
        target: Option<WorkspaceKey>,
    ) -> Result<HostTransition, String> {
        let (deadline, facts) = actual_recovery_guard(&f.host, failed, target.as_ref())?;
        let state = f
            .host
            .transition
            .as_ref()
            .expect("eligible failed transition");
        let original_failure = format!("{:?}", state.failure);
        let original_progress = format!("{:?}", state.progress);
        let candidate = state
            .candidate
            .as_ref()
            .expect("owned failed candidate")
            .binding();
        let commands: Vec<_> = state
            .original_commands
            .iter()
            .map(|request| request.id().clone())
            .collect();
        let queries: Vec<_> = state
            .original_queries
            .iter()
            .map(|request| request.id().clone())
            .collect();
        loop {
            let (current_deadline, current_facts) =
                actual_recovery_guard(&f.host, failed, target.as_ref())?;
            let state = f
                .host
                .transition
                .as_ref()
                .expect("rechecked original failure");
            let current_candidate = state.candidate.as_ref().expect("rechecked candidate");
            if current_deadline != deadline
                || current_facts != facts
                || current_candidate.binding() != candidate
                || format!("{:?}", state.failure) != original_failure
                || format!("{:?}", state.progress) != original_progress
                || state
                    .original_commands
                    .iter()
                    .map(|request| request.id().clone())
                    .collect::<Vec<_>>()
                    != commands
                || state
                    .original_queries
                    .iter()
                    .map(|request| request.id().clone())
                    .collect::<Vec<_>>()
                    != queries
            {
                return Err(
                    "original target, deadline, candidate or release evidence changed during cleanup"
                        .into(),
                );
            }
            if state.validation.is_none() && current_candidate.worker.is_none() {
                break;
            }
            if Instant::now() >= deadline {
                return Err(
                    "proven candidate/validation cleanup missed the original deadline".into(),
                );
            }
            let value = f
                .host
                .poll_rebind(failed)
                .map_err(|error| error.to_string())?;
            if !matches!(
                value,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Publishing,
                    ..
                }
            ) {
                return Err(format!(
                    "original publication failure changed while joining cleanup: {value:?}"
                ));
            }
            thread::sleep(Duration::from_millis(2));
        }
        f.host
            .recover_rebind(failed, target, Duration::from_secs(2))
            .map_err(|error| {
                format!("one-shot recovery admission failed after proven cleanup: {error}")
            })
    }

    mod configured_root_policy {
        use super::{
            Duration, HostRebindPoll, LocalBackendHost, Query, QueryResult, RequestPoll,
            actual_publication_failure, actual_recovery, fixture, observe, switch,
        };
        use crate::persistence::DraftStore;

        #[test]
        fn configured_none_candidates_cancel_publish_and_recover_keep_raw_policy() {
            let mut f = fixture(false);
            let sessions = f._dir.path().join("exact-session-directory");
            std::fs::create_dir(&sessions).unwrap();
            f.host = LocalBackendHost::open_published_with_session_root_override(
                &f.metadata,
                None,
                Some(sessions.clone()),
                crate::RuntimeDependencies::default(),
            )
            .unwrap();
            assert!(f.host.handle().is_none());
            assert!(f.host.worker.is_none());
            let source = f.host.binding();
            let cancelled = f.host.prepare_rebind(&source, Some(f.a.clone())).unwrap();
            assert_eq!(
                f.host
                    .transition
                    .as_ref()
                    .unwrap()
                    .candidate
                    .as_ref()
                    .unwrap()
                    .session_root_override
                    .as_ref(),
                Some(&sessions)
            );
            f.host.cancel_rebind(&cancelled).unwrap();
            observe(&mut f.host, &cancelled, |p| {
                matches!(p, HostRebindPoll::Cancelled)
            });
            assert_eq!(f.host.binding(), source);
            for target in [
                Some(f.a.clone()),
                Some(f.b.clone()),
                None,
                Some(f.a.clone()),
            ] {
                switch(&mut f.host, target.clone());
                assert_eq!(f.host.session_root_override.as_ref(), Some(&sessions));
                if let Some(workspace) = target {
                    let root = f
                        .host
                        .transition
                        .as_ref()
                        .unwrap()
                        .facts
                        .root
                        .as_ref()
                        .unwrap();
                    let bytes = format!(
                        "{{\"type\":\"session\",\"version\":3,\"id\":\"policy-header\",\"cwd\":{}}}\n",
                        serde_json::to_string(root).unwrap()
                    );
                    let path = sessions.join("policy.jsonl");
                    std::fs::write(&path, &bytes).unwrap();
                    let request = f
                        .host
                        .handle()
                        .unwrap()
                        .query(Query::DiscoverSessions {
                            workspace: workspace.clone(),
                        })
                        .unwrap();
                    let RequestPoll::Ready(Ok(QueryResult::Sessions(records))) =
                        request.wait_timeout(Duration::from_secs(2)).unwrap()
                    else {
                        panic!("isolated discovery failed");
                    };
                    assert_eq!(records.len(), 1);
                    assert_eq!(records[0].key.workspace, workspace);
                    assert_eq!(records[0].summary.session_file.as_ref(), Some(&path));
                    assert_eq!(std::fs::read(path).unwrap(), bytes.as_bytes());
                } else {
                    assert!(f.host.handle().is_none() && f.host.worker.is_none());
                }
            }
            let (failed, root) = actual_publication_failure(&mut f);
            std::fs::create_dir(&root).unwrap();
            let recovery_target = Some(f.b.clone());
            let recovery = actual_recovery(&mut f, &failed, recovery_target);
            observe(&mut f.host, &recovery, |p| {
                matches!(p, HostRebindPoll::Rebound(_))
            });
            assert_eq!(f.host.session_root_override.as_ref(), Some(&sessions));
            assert_eq!(f.host.workspace(), Some(&f.b));
            f.host.shutdown(Duration::from_secs(2)).unwrap();
            let mut default = LocalBackendHost::open(
                &f.metadata,
                &DraftStore::for_metadata_path(f.metadata.path()),
                None,
                crate::RuntimeDependencies::default(),
            )
            .unwrap();
            assert!(default.session_root_override.is_none());
            assert!(default.handle().is_none() && default.worker.is_none());
            for target in [Some(f.a.clone()), Some(f.b.clone()), None] {
                switch(&mut default, target.clone());
                assert!(default.session_root_override.is_none());
                assert_eq!(default.workspace(), target.as_ref());
            }
            default.shutdown(Duration::from_secs(2)).unwrap();
        }
    }

    fn controlled_host_fixture() -> SteppedFixture {
        let (mut f, step, runtime, trace, release) = stepped_fixture();
        f.host.factory = Some(Arc::new(|paths, adopted, target| {
            LocalBackendHost::compose_with(
                paths,
                adopted,
                target,
                |service, root| {
                    RuntimeService::with_runtime(
                        service,
                        ControlledRuntime {
                            trace: Arc::new(std::sync::Mutex::new(RuntimeTrace::default())),
                            stop_gate: Arc::new(std::sync::Mutex::new(None)),
                        },
                        crate::sessions::service::WorkerSpawner::threaded(),
                        root.join("isolated-sessions"),
                    )
                },
                Arc::new(|_| {
                    Ok(octarium_agent_protocol::ModelCatalog {
                        models: vec![],
                        capabilities: vec![],
                        default: octarium_agent_protocol::ModelDefaults {
                            model: None,
                            thinking: None,
                        },
                        session_options: Vec::new(),
                    })
                }),
            )
        }));
        (f, step, runtime, trace, release)
    }

    fn controlled_attach(f: &mut Fixture, step: &Stepper, name: &str) {
        let key = octarium_api::SessionKey {
            workspace: f.a.clone(),
            session: crate::domain::SessionId::new(name),
        };
        let handle = f.host.handle().unwrap();
        let open = handle
            .command(Command::OpenSession {
                session: key.clone(),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            step.run_jobs();
            step.pump();
            match open.try_poll().unwrap() {
                RequestPoll::Ready(Ok(CommandResult::SessionOpened(_))) => break,
                RequestPoll::Ready(Err(error)) => panic!("controlled opening failed: {error}"),
                RequestPoll::Pending => {}
                other => panic!("unexpected original opening result {other:?}"),
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        let ensure = handle
            .command(Command::EnsureSessionRuntime {
                session: key.clone(),
            })
            .unwrap();
        step.pump();
        assert!(matches!(ensure.try_poll().unwrap(), RequestPoll::Pending));
        loop {
            step.run_jobs();
            let query = handle
                .query(Query::Session {
                    session: key.clone(),
                })
                .unwrap();
            step.pump();
            if matches!(query.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Session(s)))
                if s.generation.is_some() && !s.settings.pending && s.settings.failure.is_none())
            {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(matches!(
            ensure.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
        ));
        // Physically return queued poll/start jobs before any release capture.
        step.run_jobs();
    }

    fn controlled_approved(
        f: &mut Fixture,
        step: &Stepper,
        target: Option<WorkspaceKey>,
    ) -> HostTransition {
        step.run_jobs();
        let token = f.host.prepare_rebind(&f.host.binding(), target).unwrap();
        assert!(matches!(
            step.poll(&mut f.host, &token),
            HostRebindPoll::Prepared(_)
        ));
        f.host.approve_rebind(&token).unwrap();
        assert!(matches!(
            step.poll(&mut f.host, &token),
            HostRebindPoll::Approved(_)
        ));
        token
    }

    fn controlled_commit_admission(
        f: &mut Fixture,
        step: &Stepper,
        token: &HostTransition,
        timeout: Duration,
    ) {
        f.host.commit_rebind(token, timeout).unwrap();
        assert!(matches!(
            step.poll(&mut f.host, token),
            HostRebindPoll::Validating
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !f
            .host
            .transition
            .as_ref()
            .unwrap()
            .validation
            .as_ref()
            .unwrap()
            .worker
            .is_finished()
        {
            assert!(
                Instant::now() < deadline,
                "actual source validation did not finish"
            );
            thread::yield_now();
        }
        assert!(matches!(
            f.host.poll_rebind(token).unwrap(),
            HostRebindPoll::Releasing { .. }
        ));
        step.pump();
        assert!(matches!(
            f.host
                .transition
                .as_ref()
                .unwrap()
                .command
                .as_ref()
                .unwrap()
                .try_poll()
                .unwrap(),
            RequestPoll::Pending
        ));
    }

    fn controlled_release_result(
        f: &mut Fixture,
        step: &Stepper,
        token: &HostTransition,
    ) -> HostRebindPoll {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            step.run_jobs();
            step.pump();
            let value = f.host.poll_rebind(token).unwrap();
            match value {
                HostRebindPoll::Retiring | HostRebindPoll::Failed { .. } => {
                    // Drain the last registered poll physically. Retirement's real
                    // receiver must still claim its result; queue emptiness is no proof.
                    step.run_jobs();
                    return value;
                }
                HostRebindPoll::Releasing { .. } => {}
                _ => panic!("unexpected original release observation {value:?}"),
            }
            assert!(
                Instant::now() < deadline,
                "original release did not settle {value:?}"
            );
            thread::yield_now();
        }
    }

    fn controlled_retirement_phase(
        f: &mut Fixture,
        step: &Stepper,
        timeout: Duration,
    ) -> HostTransition {
        let token = controlled_approved(f, step, None);
        controlled_commit_admission(f, step, &token, timeout);
        let value = controlled_release_result(f, step, &token);
        assert!(matches!(value, HostRebindPoll::Retiring), "{value:?}");
        assert_eq!(
            f.host.transition.as_ref().unwrap().phase,
            HostRebindPhase::Retiring
        );
        assert!(f.host.transition.as_ref().unwrap().released);
        token
    }

    fn controlled_publication_failure(
        f: &mut Fixture,
        step: &Stepper,
    ) -> (HostTransition, PathBuf) {
        let token = controlled_approved(f, step, Some(f.b.clone()));
        controlled_commit_admission(f, step, &token, Duration::from_secs(2));
        let value = controlled_release_result(f, step, &token);
        assert!(matches!(value, HostRebindPoll::Retiring), "{value:?}");
        assert!(f.host.transition.as_ref().unwrap().released);
        let root = f
            .host
            .transition
            .as_ref()
            .unwrap()
            .facts
            .root
            .clone()
            .unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        observe(&mut f.host, &token, |value| {
            matches!(
                value,
                HostRebindPoll::Failed {
                    phase: HostRebindPhase::Publishing,
                    ..
                }
            )
        });
        assert!(f.host.worker.is_none());
        (token, root)
    }

    fn controlled_held_poll(
        step: &Stepper,
        trace: &Arc<std::sync::Mutex<RuntimeTrace>>,
    ) -> JoinHandle<()> {
        trace.lock().unwrap().hold_poll = true;
        let job = step
            .jobs
            .lock()
            .unwrap()
            .pop_front()
            .expect("actual queued poll");
        let worker = thread::spawn(job);
        let deadline = Instant::now() + Duration::from_secs(1);
        while !trace.lock().unwrap().poll_started {
            assert!(Instant::now() < deadline, "real poll did not enter");
            thread::yield_now();
        }
        worker
    }
}
