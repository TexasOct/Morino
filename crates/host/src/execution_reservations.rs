//! Shared execution admission, independent of processes and registry storage.
//!
//! Claims survive handle drop and failed startup. There is intentionally no
//! release interface until exact physical cleanup can supply its proof.
//! RuntimeService's existing start/send paths are not yet wired to this module.

use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    num::{NonZeroU64, NonZeroUsize},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use octarium_api::{
    BackendError, ErrorCode, ServiceId, SessionKey, WorkspaceKey, identity::ResourceKey,
};

use crate::domain::SessionId;

/// Captured service and workspace identity, validated before admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReservationOwner {
    service: ServiceId,
    session: SessionKey,
}

impl ReservationOwner {
    pub fn new(service: ServiceId, session: SessionKey) -> Result<Self, BackendError> {
        service.validate_workspace(&session.workspace)?;
        if session.session.0.is_empty() {
            return Err(error(ErrorCode::InvalidInput, "empty session identity"));
        }
        Ok(Self { service, session })
    }

    pub fn service(&self) -> &ServiceId {
        &self.service
    }
    pub fn workspace(&self) -> &WorkspaceKey {
        &self.session.workspace
    }
    pub fn session(&self) -> &SessionId {
        &self.session.session
    }
}

/// Opaque authority-scoped identity; cloning/dropping cannot release ownership.
#[derive(Clone, Debug)]
pub struct ExecutionClaim {
    authority: Arc<Mutex<State>>,
    sequence: NonZeroU64,
}

impl ExecutionClaim {
    pub fn sequence(&self) -> NonZeroU64 {
        self.sequence
    }
}

#[derive(Clone)]
pub struct ExecutionReservations(
    Arc<Mutex<State>>,
    Arc<dyn octarium_agent_protocol::AgentCatalog>,
);
impl std::fmt::Debug for ExecutionReservations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutionReservations")
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct State {
    capacity: usize,
    next: u64,
    next_attempt: u64,
    claims: Vec<Record>,
}

#[derive(Debug)]
struct Record {
    sequence: NonZeroU64,
    owner: ReservationOwner,
    plan: Plan,
    saved: Option<PathBuf>,
    generation: Option<u64>,
    attempt: Option<NonZeroU64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Header {
    session: SessionId,
    cwd: PathBuf,
    version: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Plan {
    project_input: PathBuf,
    root_input: PathBuf,
    file_input: Option<PathBuf>,
    project: PathBuf,
    root: PathBuf,
    candidate: Option<PathBuf>,
    header: Option<Header>,
}

#[cfg(test)]
impl Default for ExecutionReservations {
    fn default() -> Self {
        Self::new(NonZeroUsize::new(128).expect("nonzero reservation capacity"))
    }
}

impl ExecutionReservations {
    pub(crate) fn with_policy(
        mut self,
        catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
    ) -> Self {
        self.1 = catalog;
        self
    }

    #[cfg(test)]
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self::new_with_catalog(
            capacity,
            Arc::new(crate::pi::agent::catalog::PiCatalog::default()),
        )
    }
    pub fn with_catalog(catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>) -> Self {
        Self::new_with_catalog(NonZeroUsize::new(128).unwrap(), catalog)
    }
    pub fn new_with_catalog(
        capacity: NonZeroUsize,
        catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
    ) -> Self {
        Self(
            Arc::new(Mutex::new(State {
                capacity: capacity.get(),
                next: 0,
                next_attempt: 0,
                claims: Vec::new(),
            })),
            catalog,
        )
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>, BackendError> {
        self.0
            .lock()
            .map_err(|_| error(ErrorCode::WorkerFailed, "reservation authority poisoned"))
    }

    /// Read-only preflight and atomic admission. Saved conflicts use path alone;
    /// every claim also retains canonical root plus original session identity.
    /// Relative captured roots/files resolve against the explicit project.
    pub fn admit(
        &self,
        owner: ReservationOwner,
        project: &Path,
        session_root: &Path,
        session_file: Option<&Path>,
    ) -> Result<ExecutionClaim, BackendError> {
        let mut state = self.lock()?;
        if state.claims.len() >= state.capacity {
            return Err(error(
                ErrorCode::Busy,
                "execution reservation capacity reached",
            ));
        }
        let next = state
            .next
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or_else(|| error(ErrorCode::Busy, "execution claim sequence exhausted"))?;
        let plan = Plan::read(&owner, project, session_root, session_file, self.1.as_ref())?;
        for held in &state.claims {
            if plan.candidate.is_some() && held.saved == plan.candidate
                || held.plan.root == plan.root
                    && held.owner.session() == owner.session()
                    && (held.plan.file_input.is_none() || plan.file_input.is_none())
                || plan.candidate.is_some() && held.plan.root == plan.root && held.saved.is_none()
            {
                return Err(busy(held));
            }
        }
        state.next = next.get();
        state.claims.push(Record {
            sequence: next,
            owner,
            saved: plan.candidate.clone(),
            plan,
            generation: None,
            attempt: None,
        });
        Ok(ExecutionClaim {
            authority: Arc::clone(&self.0),
            sequence: next,
        })
    }

    fn index(
        &self,
        state: &State,
        claim: &ExecutionClaim,
        owner: &ReservationOwner,
    ) -> Result<usize, BackendError> {
        if !Arc::ptr_eq(&self.0, &claim.authority) {
            return Err(error(
                ErrorCode::StaleService,
                "claim belongs to another authority",
            ));
        }
        state
            .claims
            .iter()
            .position(|held| held.sequence == claim.sequence && &held.owner == owner)
            .ok_or_else(|| error(ErrorCode::StaleGeneration, "execution claim owner changed"))
    }

    /// Verify a captured owner and exact attached generation without applying
    /// new-admission barriers to a holder that already owns execution.
    pub fn verify(
        &self,
        claim: &ExecutionClaim,
        owner: &ReservationOwner,
        generation: Option<u64>,
    ) -> Result<(), BackendError> {
        let state = self.lock()?;
        let held = &state.claims[self.index(&state, claim, owner)?];
        if held.generation != generation {
            return Err(error(
                ErrorCode::StaleGeneration,
                "execution generation changed",
            ));
        }
        Ok(())
    }

    /// Revalidate and commit a checked attempt, then release the authority before
    /// the effect. Callback unwind becomes a retained failure without poisoning
    /// the authority. Finalization requires the same claim, owner, plan and attempt.
    pub fn with_start(
        &self,
        claim: &ExecutionClaim,
        owner: &ReservationOwner,
        effect: impl FnOnce(&Path, &Path, Option<&Path>) -> Result<u64, BackendError>,
    ) -> Result<u64, BackendError> {
        let (attempt, current) = {
            let mut state = self.lock()?;
            let index = self.index(&state, claim, owner)?;
            let held = &state.claims[index];
            if held.attempt.is_some() {
                return Err(error(
                    ErrorCode::Busy,
                    "execution startup already attempted",
                ));
            }
            let current = Plan::read(
                owner,
                &held.plan.project_input,
                &held.plan.root_input,
                held.plan.file_input.as_deref(),
                self.1.as_ref(),
            )?;
            if current != held.plan {
                return Err(error(
                    ErrorCode::ChangedDuringOperation,
                    "execution preflight changed",
                ));
            }
            let attempt = state
                .next_attempt
                .checked_add(1)
                .and_then(NonZeroU64::new)
                .ok_or_else(|| {
                    error(
                        ErrorCode::Busy,
                        "execution startup attempt sequence exhausted",
                    )
                })?;
            state.next_attempt = attempt.get();
            state.claims[index].attempt = Some(attempt);
            (attempt, current)
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            effect(
                &current.project,
                &current.root,
                current.candidate.as_deref(),
            )
        }))
        .unwrap_or_else(|_| Err(error(ErrorCode::WorkerFailed, "execution startup panicked")));
        let mut state = self.lock()?;
        let index = self.index(&state, claim, owner)?;
        let held = &mut state.claims[index];
        if held.attempt != Some(attempt) || held.plan != current || held.generation.is_some() {
            return Err(error(
                ErrorCode::StaleGeneration,
                "execution startup attempt changed",
            ));
        }
        let generation = outcome?;
        if generation == 0 {
            return Err(error(ErrorCode::InvalidInput, "zero runtime generation"));
        }
        held.generation = Some(generation);
        Ok(generation)
    }

    /// Bind a trusted correlated runtime path before its first mutation. The
    /// caller still must validate the get_state receipt and its startup lease.
    /// Promotion keeps root+ID ownership and removes only this broad root barrier.
    pub fn bind_saved(
        &self,
        claim: &ExecutionClaim,
        owner: &ReservationOwner,
        generation: u64,
        session_file: &Path,
    ) -> Result<PathBuf, BackendError> {
        let mut state = self.lock()?;
        let index = self.index(&state, claim, owner)?;
        let held = &state.claims[index];
        if held.generation != Some(generation) || generation == 0 {
            return Err(error(
                ErrorCode::StaleGeneration,
                "saved binding generation changed",
            ));
        }
        if canonical_future(&held.plan.root_input)? != held.plan.root
            || held.plan.project_input.canonicalize().map_err(read_error)? != held.plan.project
        {
            return Err(error(
                ErrorCode::ChangedDuringOperation,
                "binding ancestry changed",
            ));
        }
        let input = absolute(&held.plan.project, session_file);
        let path = canonical_future(&input)?;
        if held.saved.is_none() && path.parent() != Some(held.plan.root.as_path()) {
            return Err(error(
                ErrorCode::InvalidInput,
                "eventual saved path is outside the captured session root",
            ));
        }
        if let Some(bound) = &held.saved
            && bound != &path
        {
            return Err(error(
                ErrorCode::ChangedDuringOperation,
                "claim already bound to another saved path",
            ));
        }
        for (other_index, other) in state.claims.iter().enumerate() {
            if other_index != index && other.saved.as_ref() == Some(&path) {
                return Err(busy(other));
            }
        }
        match fs::symlink_metadata(&input) {
            Ok(_) => {
                let header = read_header(&input, owner.session(), self.1.as_ref())?;
                validate_header(owner, &held.plan.project, &header)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(read_error(error)),
        }
        // Revalidation refuses changed symlink ancestry before publication.
        if canonical_future(&input)? != path {
            return Err(error(
                ErrorCode::ChangedDuringOperation,
                "saved binding path changed",
            ));
        }
        state.claims[index].saved = Some(path.clone());
        Ok(path)
    }
}

impl Plan {
    fn read(
        owner: &ReservationOwner,
        project: &Path,
        root: &Path,
        file: Option<&Path>,
        catalog: &dyn octarium_agent_protocol::AgentCatalog,
    ) -> Result<Self, BackendError> {
        if !project.is_absolute() {
            return Err(error(
                ErrorCode::InvalidInput,
                "project root must be explicit and absolute",
            ));
        }
        let canonical_project = project.canonicalize().map_err(read_error)?;
        if !canonical_project.is_dir() {
            return Err(error(
                ErrorCode::NotRegularFile,
                "project root is not a directory",
            ));
        }
        let root_input = absolute(&canonical_project, root);
        let canonical_root = canonical_future(&root_input)?;
        match fs::metadata(&root_input) {
            Ok(meta) if !meta.is_dir() => {
                return Err(error(
                    ErrorCode::NotRegularFile,
                    "session root is not a directory",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(read_error(error)),
        }
        let file_input = file.map(|file| absolute(&canonical_project, file));
        let selected = catalog
            .execution_file(
                &canonical_project,
                &root_input,
                owner.session(),
                file_input.as_deref(),
            )
            .map_err(|cause| {
                error(
                    match cause {
                        octarium_agent_protocol::AgentCatalogError::Conflict { .. } => {
                            ErrorCode::Conflict
                        }
                        octarium_agent_protocol::AgentCatalogError::Io { .. }
                        | octarium_agent_protocol::AgentCatalogError::Corrupt { .. } => {
                            ErrorCode::ReadFailed
                        }
                        _ => ErrorCode::InvalidInput,
                    },
                    cause.to_string(),
                )
            })?;
        let (candidate, header) = if let Some(file) = selected {
            let path = canonical_future(&file)?;
            let header = match fs::symlink_metadata(&file) {
                Ok(_) => Some(read_header(&file, owner.session(), catalog)?),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(read_error(error)),
            };
            if let Some(header) = &header {
                validate_header(owner, &canonical_project, header)?;
            }
            (Some(path), header)
        } else {
            (None, None)
        };
        if canonical_future(&root_input)? != canonical_root
            || project.canonicalize().map_err(read_error)? != canonical_project
        {
            return Err(error(
                ErrorCode::ChangedDuringOperation,
                "preflight ancestry changed",
            ));
        }
        Ok(Self {
            project_input: project.to_path_buf(),
            root_input,
            file_input,
            project: canonical_project,
            root: canonical_root,
            candidate,
            header,
        })
    }
}

fn read_header(
    path: &Path,
    expected: &SessionId,
    catalog: &dyn octarium_agent_protocol::AgentCatalog,
) -> Result<Header, BackendError> {
    if !fs::metadata(path).map_err(read_error)?.is_file() {
        return Err(error(
            ErrorCode::NotRegularFile,
            "session candidate is not a regular file",
        ));
    }
    let mut line = String::new();
    BufReader::new(File::open(path).map_err(read_error)?)
        .take(8193)
        .read_line(&mut line)
        .map_err(read_error)?;
    if line.len() > 8192 {
        return Err(error(
            ErrorCode::InvalidInput,
            "session header exceeds bound",
        ));
    }
    let header = catalog
        .source_identity_for(expected, line.as_bytes())
        .map_err(read_error)?;
    Ok(Header {
        session: header.session,
        cwd: header.workspace.canonicalize().map_err(read_error)?,
        version: header.format_version,
    })
}

fn validate_header(
    owner: &ReservationOwner,
    project: &Path,
    header: &Header,
) -> Result<(), BackendError> {
    if &header.session != owner.session() || header.cwd != project {
        return Err(error(
            ErrorCode::InvalidInput,
            "saved header identity or project changed",
        ));
    }
    Ok(())
}

fn absolute(project: &Path, input: &Path) -> PathBuf {
    if input.is_absolute() {
        input.to_path_buf()
    } else {
        project.join(input)
    }
}

/// Resolve existing ancestry without creating directories or suppressing errors.
/// A dangling symlink is an error; only genuinely missing normal leaves extend
/// an existing canonical directory. Missing '..' ancestry is refused.
fn canonical_future(path: &Path) -> Result<PathBuf, BackendError> {
    if !path.is_absolute() {
        return Err(error(
            ErrorCode::InvalidInput,
            "canonical path must be absolute",
        ));
    }
    let mut cursor = path;
    let mut leaves = Vec::new();
    loop {
        match fs::symlink_metadata(cursor) {
            Ok(_) => {
                let mut canonical = cursor.canonicalize().map_err(read_error)?;
                if !leaves.is_empty() && !canonical.is_dir() {
                    return Err(error(
                        ErrorCode::NotRegularFile,
                        "missing leaf ancestry is not a directory",
                    ));
                }
                for leaf in leaves.into_iter().rev() {
                    canonical.push(leaf);
                }
                return Ok(canonical);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let leaf = cursor.file_name().ok_or_else(|| {
                    crate::execution_reservations::error(
                        ErrorCode::InvalidInput,
                        "missing path has unsafe ancestry",
                    )
                })?;
                leaves.push(leaf.to_os_string());
                cursor = cursor.parent().ok_or_else(|| {
                    crate::execution_reservations::error(
                        ErrorCode::InvalidInput,
                        "missing path has no existing ancestor",
                    )
                })?;
            }
            Err(error) => return Err(read_error(error)),
        }
    }
}

fn error(code: ErrorCode, detail: impl Into<String>) -> BackendError {
    BackendError::new(code, detail)
}
fn read_error(error: impl std::fmt::Display) -> BackendError {
    BackendError::new(ErrorCode::ReadFailed, error.to_string())
}
fn busy(held: &Record) -> BackendError {
    let mut error = error(
        ErrorCode::Busy,
        format!(
            "execution owned by workspace {} service {} claim {}",
            held.owner.workspace().workspace,
            held.owner.service().epoch,
            held.sequence
        ),
    );
    error.resource = Some(Box::new(ResourceKey::Workspace(
        held.owner.workspace().clone(),
    )));
    error
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use octarium_agent_protocol::RecordedSelection;
    use octarium_api::BackendId;

    use super::*;
    use crate::RuntimeDependencies;
    use crate::domain::workspace::WorkspaceId;
    use crate::runtime::RuntimeCommandError;
    use crate::runtime::RuntimeStatus;
    use crate::runtime::RuntimeStopOutcome;
    use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

    mod startup {
        use std::{
            sync::{
                atomic::{AtomicBool, AtomicUsize, Ordering},
                mpsc::{self, Receiver, Sender},
            },
            thread::{self, JoinHandle},
            time::Duration,
        };

        use octarium_agent_protocol::RecordedSelection;
        use octarium_api::BackendId;

        use super::super::*;
        use crate::RuntimeDependencies;
        use crate::domain::workspace::WorkspaceId;
        use crate::runtime::RuntimeCommandError;
        use crate::runtime::RuntimeStatus;
        use crate::runtime::RuntimeStopOutcome;
        use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

        struct Fixture {
            _dir: tempfile::TempDir,
            project: PathBuf,
            root: PathBuf,
        }

        impl Fixture {
            fn new() -> Self {
                let dir = tempfile::tempdir().unwrap();
                let project = dir.path().join("project");
                let root = dir.path().join("history");
                fs::create_dir(&project).unwrap();
                fs::create_dir(&root).unwrap();
                Self {
                    _dir: dir,
                    project: project.canonicalize().unwrap(),
                    root: root.canonicalize().unwrap(),
                }
            }

            fn owner(&self, id: &str) -> ReservationOwner {
                let backend = BackendId::parse("r2a-boundary").unwrap();
                ReservationOwner::new(
                    ServiceId {
                        backend: backend.clone(),
                        epoch: 17,
                    },
                    SessionKey {
                        workspace: WorkspaceKey {
                            backend,
                            workspace: WorkspaceId::parse("retained").unwrap(),
                        },
                        session: SessionId::new(id),
                    },
                )
                .unwrap()
            }

            fn saved(&self, id: &str, version: u64) -> PathBuf {
                let path = self.root.join(format!("{id}.jsonl"));
                fs::write(
                    &path,
                    format!(
                        "{}\n",
                        serde_json::json!({"type":"session","version":version,"id":id,"cwd":self.project})
                    ),
                )
                .unwrap();
                path
            }
        }

        #[derive(Clone, Copy)]
        enum Outcome {
            Success,
            Error,
            Zero,
            Panic,
        }

        struct Producer {
            release: Option<Sender<()>>,
            thread: Option<JoinHandle<()>>,
        }

        impl Producer {
            fn join(&mut self) {
                if let Some(release) = self.release.take() {
                    let _ = release.send(());
                }
                if let Some(thread) = self.thread.take() {
                    thread.join().unwrap();
                }
            }
        }

        impl Drop for Producer {
            fn drop(&mut self) {
                self.join();
            }
        }

        struct Adapter {
            outcome: Outcome,
            producer: Option<Producer>,
            live: Arc<AtomicBool>,
            joined: Arc<AtomicUsize>,
            drops: Arc<AtomicUsize>,
            calls: usize,
            commands: Vec<serde_json::Value>,
            entered: Option<Sender<()>>,
            unblock: Option<Receiver<()>>,
            stopped: bool,
        }

        impl Adapter {
            fn new(outcome: Outcome) -> Self {
                Self {
                    outcome,
                    producer: None,
                    live: Arc::new(AtomicBool::new(false)),
                    joined: Arc::new(AtomicUsize::new(0)),
                    drops: Arc::new(AtomicUsize::new(0)),
                    calls: 0,
                    commands: Vec::new(),
                    entered: None,
                    unblock: None,
                    stopped: false,
                }
            }

            fn cleanup(&mut self) {
                if let Some(mut producer) = self.producer.take() {
                    producer.join();
                    self.joined.fetch_add(1, Ordering::SeqCst);
                }
            }
        }

        impl Drop for Adapter {
            fn drop(&mut self) {
                self.cleanup();
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }

        impl RuntimeAdapter for Adapter {
            fn status(&self, _: &SessionId) -> RuntimeStatus {
                if self.stopped {
                    RuntimeStatus::Stopping { generation: 17 }
                } else if self.producer.is_some() {
                    RuntimeStatus::Running { generation: 17 }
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
                let project = request.workspace.as_path();
                let root = request
                    .storage_root
                    .as_deref()
                    .expect("fixture storage authority");
                let file = request
                    .resume
                    .as_ref()
                    .and_then(octarium_agent_protocol::NativeSessionRef::as_file);
                (|| -> anyhow::Result<u64> {
                    self.calls += 1;
                    assert!(root.is_dir());
                    if let Some(file) = file {
                        let header: serde_json::Value =
                            serde_json::from_str(fs::read_to_string(file)?.trim())?;
                        assert_eq!(header["id"], id.0);
                        assert_eq!(header["cwd"], project.to_str().unwrap());
                    }
                    let (release, wait) = mpsc::channel();
                    let (ready, started) = mpsc::channel();
                    let live = Arc::clone(&self.live);
                    let producer = thread::spawn(move || {
                        live.store(true, Ordering::SeqCst);
                        ready.send(()).unwrap();
                        let _ = wait.recv();
                        live.store(false, Ordering::SeqCst);
                    });
                    self.producer = Some(Producer {
                        release: Some(release),
                        thread: Some(producer),
                    });
                    started.recv_timeout(Duration::from_secs(2)).unwrap();
                    if let Some(entered) = self.entered.take() {
                        entered.send(()).unwrap();
                    }
                    if let Some(wait) = self.unblock.take() {
                        let _ = wait.recv();
                    }
                    match self.outcome {
                        Outcome::Success => Ok(17),
                        Outcome::Error => {
                            anyhow::bail!("original startup error after producer publication")
                        }
                        Outcome::Zero => Ok(0),
                        Outcome::Panic => {
                            panic!("controlled startup unwind after producer publication")
                        }
                    }
                })()
                .map(|generation| {
                    octarium_agent_protocol::AgentStartResult::new(generation, native)
                })
                .map_err(|error| {
                    octarium_agent_protocol::AgentStartError::Transport {
                        detail: error.to_string(),
                        phase: "unknown",
                        reason: "unknown",
                    }
                })
            }

            fn send(
                &mut self,
                _: &SessionId,
                command: octarium_agent_protocol::SessionIntent,
            ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
                let command = crate::pi::agent::commands::encode_intent(command)?;

                self.commands.push(command);
                Ok(octarium_agent_protocol::Receipt::new(
                    "original-retained-owner-receipt",
                ))
            }
            fn extension_response_typed(
                &mut self,
                _: &SessionId,
                _: octarium_agent_protocol::ExtensionReply,
            ) -> Result<(), RuntimeCommandError> {
                Ok(())
            }
            fn stop(&mut self, id: &SessionId, _: Duration) -> RuntimeStopOutcome {
                self.stopped = true;
                RuntimeStopOutcome::Stopped {
                    session_id: id.clone(),
                    generation: 17,
                    code: Some(0),
                }
            }
            fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
                let events: Vec<crate::pi::process::RuntimeEvent> = Vec::new();
                events.into_iter().map(Into::into).collect()
            }
        }

        fn policy() -> (RuntimeDependencies, Arc<AtomicUsize>) {
            let count = Arc::new(AtomicUsize::new(0));
            let called = Arc::clone(&count);
            (
                RuntimeDependencies::new(
                    move || {
                        called.fetch_add(1, Ordering::SeqCst);
                        panic!("caller-owned startup must not construct a replacement adapter")
                    },
                    Arc::new(|_| panic!("startup must not read offline settings")),
                ),
                count,
            )
        }

        fn retained_failure(outcome: Outcome, expected: ErrorCode) {
            let f = Fixture::new();
            let path = f.saved("original", 3);
            let owner = f.owner("original");
            let (deps, factories) = policy();
            let authority = deps.execution_reservations();
            let claim = authority
                .admit(owner.clone(), &f.project, &f.root, Some(&path))
                .unwrap();
            let runtime = Arc::new(Mutex::new(Adapter::new(outcome)));
            let live = Arc::clone(&runtime.lock().unwrap().live);
            let drops = Arc::clone(&runtime.lock().unwrap().drops);
            let worker_owner = Arc::clone(&runtime);
            let worker_deps = deps.clone();
            let worker_claim = claim.clone();
            let worker_identity = owner.clone();
            let result = thread::spawn(move || {
                worker_deps.start_reserved_on(
                    &worker_claim,
                    &worker_identity,
                    &mut *worker_owner.lock().unwrap(),
                    &RecordedSelection::default(),
                )
            })
            .join()
            .unwrap();
            assert_eq!(result.unwrap_err().code, expected);
            assert_eq!(factories.load(Ordering::SeqCst), 0);
            assert_eq!(drops.load(Ordering::SeqCst), 0);
            assert!(live.load(Ordering::SeqCst));
            let mut retained = runtime
                .lock()
                .expect("caught callback unwind must not poison caller owner");
            assert_eq!(
                retained.status(owner.session()),
                RuntimeStatus::Running { generation: 17 }
            );
            authority.verify(&claim, &owner, None).unwrap();
            assert_eq!(
                authority.verify(&claim, &owner, Some(17)).unwrap_err().code,
                ErrorCode::StaleGeneration
            );
            assert_eq!(
                deps.start_reserved_on(
                    &claim,
                    &owner,
                    &mut *retained,
                    &RecordedSelection::default()
                )
                .unwrap_err()
                .code,
                ErrorCode::Busy
            );
            assert_eq!(retained.calls, 1);
            assert_eq!(
                retained
                    .send(
                        owner.session(),
                        octarium_agent_protocol::SessionIntent::ReadSelection
                    )
                    .map(|receipt| receipt.0)
                    .unwrap(),
                "original-retained-owner-receipt"
            );
            assert_eq!(retained.commands, [serde_json::json!({"type":"get_state"})]);
            assert!(matches!(
                retained.stop(owner.session(), Duration::from_millis(1)),
                RuntimeStopOutcome::Stopped { generation: 17, .. }
            ));
            assert!(live.load(Ordering::SeqCst));
            assert_eq!(
                authority
                    .admit(f.owner("original"), &f.project, &f.root, Some(&path))
                    .unwrap_err()
                    .code,
                ErrorCode::Busy
            );
            retained.cleanup();
            assert!(!live.load(Ordering::SeqCst));
            assert_eq!(retained.joined.load(Ordering::SeqCst), 1);
            assert_eq!(drops.load(Ordering::SeqCst), 0);
            assert_eq!(
                authority
                    .admit(f.owner("unrelated"), &f.project, &f.root, None)
                    .unwrap()
                    .sequence()
                    .get(),
                2
            );
        }

        #[test]
        fn startup_error_retains_actual_adapter_and_producer_without_status_adoption() {
            retained_failure(Outcome::Error, ErrorCode::WorkerFailed);
        }

        #[test]
        fn zero_generation_retains_actual_adapter_and_producer() {
            retained_failure(Outcome::Zero, ErrorCode::InvalidInput);
        }

        #[test]
        fn startup_unwind_retains_actual_adapter_and_producer_without_poison() {
            retained_failure(Outcome::Panic, ErrorCode::WorkerFailed);
        }

        struct StartupWorker {
            release: Option<Sender<()>>,
            thread: Option<JoinHandle<Result<u64, BackendError>>>,
        }
        impl StartupWorker {
            fn finish(&mut self) -> Result<u64, BackendError> {
                if let Some(release) = self.release.take() {
                    let _ = release.send(());
                }
                self.thread.take().unwrap().join().unwrap()
            }
        }
        impl Drop for StartupWorker {
            fn drop(&mut self) {
                if self.thread.is_some() {
                    let _ = self.finish();
                }
            }
        }

        #[test]
        fn blocked_effect_allows_holder_receipts_and_admission_but_refuses_same_attempt() {
            let f = Fixture::new();
            let (deps, factories) = policy();
            let authority = deps.execution_reservations();
            let holder = f.owner("holder");
            let holder_path = f.saved("holder", 3);
            let holder_claim = authority
                .admit(holder.clone(), &f.project, &f.root, Some(&holder_path))
                .unwrap();
            let mut holder_runtime = Adapter::new(Outcome::Success);
            assert_eq!(
                deps.start_reserved_on(
                    &holder_claim,
                    &holder,
                    &mut holder_runtime,
                    &RecordedSelection::default()
                )
                .unwrap(),
                17
            );
            let owner = f.owner("blocked");
            let claim = authority
                .admit(owner.clone(), &f.project, &f.root, None)
                .unwrap();
            let (entered, waiting) = mpsc::channel();
            let (release, unblock) = mpsc::channel();
            let mut adapter = Adapter::new(Outcome::Success);
            adapter.entered = Some(entered);
            adapter.unblock = Some(unblock);
            let runtime = Arc::new(Mutex::new(adapter));
            let worker_runtime = Arc::clone(&runtime);
            let worker_deps = deps.clone();
            let worker_claim = claim.clone();
            let worker_owner = owner.clone();
            let mut worker = StartupWorker {
                release: Some(release),
                thread: Some(thread::spawn(move || {
                    worker_deps.start_reserved_on(
                        &worker_claim,
                        &worker_owner,
                        &mut *worker_runtime.lock().unwrap(),
                        &RecordedSelection::default(),
                    )
                })),
            };
            waiting.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(
                authority.0.try_lock().is_ok(),
                "physical effect retained the shared authority lock"
            );
            authority.verify(&holder_claim, &holder, Some(17)).unwrap();
            assert_eq!(
                holder_runtime
                    .send(
                        holder.session(),
                        crate::pi::agent::commands::intent_from_command(
                            serde_json::json!({"type":"set_session_name","name":"continuing"})
                        )
                        .unwrap()
                    )
                    .map(|receipt| receipt.0)
                    .unwrap(),
                "original-retained-owner-receipt"
            );
            authority
                .admit(f.owner("another-unsaved"), &f.project, &f.root, None)
                .unwrap();
            let saved_new = f.saved("new-saved", 3);
            assert_eq!(
                authority
                    .admit(f.owner("new-saved"), &f.project, &f.root, Some(&saved_new))
                    .unwrap_err()
                    .code,
                ErrorCode::Busy
            );
            let other_root = f.project.join("permitted-history");
            authority
                .admit(f.owner("other-root"), &f.project, &other_root, None)
                .unwrap();
            assert!(!other_root.exists());
            assert_eq!(
                authority
                    .with_start(&claim, &owner, |_, _, _| panic!(
                        "second effect must never run"
                    ))
                    .unwrap_err()
                    .code,
                ErrorCode::Busy
            );
            assert_eq!(factories.load(Ordering::SeqCst), 0);
            assert_eq!(worker.finish().unwrap(), 17);
            authority.verify(&claim, &owner, Some(17)).unwrap();
            assert_eq!(runtime.lock().unwrap().calls, 1);
            runtime.lock().unwrap().cleanup();
            holder_runtime.cleanup();
            assert_eq!(runtime.lock().unwrap().joined.load(Ordering::SeqCst), 1);
            assert_eq!(holder_runtime.joined.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn changed_preflight_refuses_borrowed_start_before_factory_or_producer() {
            let f = Fixture::new();
            let path = f.saved("changed", 3);
            let (deps, factories) = policy();
            let authority = deps.execution_reservations();
            let owner = f.owner("changed");
            let claim = authority
                .admit(owner.clone(), &f.project, &f.root, Some(&path))
                .unwrap();
            f.saved("changed", 2);
            let mut runtime = Adapter::new(Outcome::Success);
            assert_eq!(
                deps.start_reserved_on(&claim, &owner, &mut runtime, &RecordedSelection::default())
                    .unwrap_err()
                    .code,
                ErrorCode::ChangedDuringOperation
            );
            assert_eq!(factories.load(Ordering::SeqCst), 0);
            assert_eq!(runtime.calls, 0);
            assert!(runtime.producer.is_none());
            assert!(authority.0.lock().unwrap().claims[0].attempt.is_none());
        }

        #[test]
        fn checked_attempt_exhaustion_and_wrong_owner_have_no_directory_or_start_effect() {
            let f = Fixture::new();
            let root = f.project.join("must-remain-missing");
            let (deps, factories) = policy();
            let authority = deps.execution_reservations();
            let owner = f.owner("original");
            let claim = authority
                .admit(owner.clone(), &f.project, &root, None)
                .unwrap();
            let mut runtime = Adapter::new(Outcome::Success);
            assert_eq!(
                deps.start_reserved_on(
                    &claim,
                    &f.owner("wrong"),
                    &mut runtime,
                    &RecordedSelection::default()
                )
                .unwrap_err()
                .code,
                ErrorCode::StaleGeneration
            );
            authority.0.lock().unwrap().next_attempt = u64::MAX;
            assert_eq!(
                deps.start_reserved_on(&claim, &owner, &mut runtime, &RecordedSelection::default())
                    .unwrap_err()
                    .code,
                ErrorCode::Busy
            );
            assert!(!root.exists());
            assert_eq!(factories.load(Ordering::SeqCst), 0);
            assert_eq!(runtime.calls, 0);
            assert!(runtime.producer.is_none());
            authority.verify(&claim, &owner, None).unwrap();
            assert!(authority.0.lock().unwrap().claims[0].attempt.is_none());
        }

        #[test]
        fn finalization_rejects_changed_attempt_or_owner_without_generation_publication() {
            for changed_owner in [false, true] {
                let f = Fixture::new();
                let authority = ExecutionReservations::default();
                let owner = f.owner("original");
                let claim = authority
                    .admit(owner.clone(), &f.project, &f.root, None)
                    .unwrap();
                let result = authority.with_start(&claim, &owner, |_, _, _| {
                    let mut state = authority.0.lock().unwrap();
                    if changed_owner {
                        state.claims[0].owner = f.owner("replacement");
                    } else {
                        state.claims[0].attempt = NonZeroU64::new(999);
                    }
                    Ok(17)
                });
                assert_eq!(result.unwrap_err().code, ErrorCode::StaleGeneration);
                assert!(authority.0.lock().unwrap().claims[0].generation.is_none());
            }
        }

        #[test]
        fn compatibility_factory_panic_keeps_claim_and_authority_but_publishes_no_adapter() {
            let f = Fixture::new();
            let (deps, factories) = policy();
            let authority = deps.execution_reservations();
            let owner = f.owner("unpublished");
            let claim = authority
                .admit(owner.clone(), &f.project, &f.root, None)
                .unwrap();
            assert_eq!(
                deps.start_reserved(&claim, &owner, &RecordedSelection::default())
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::WorkerFailed
            );
            assert_eq!(factories.load(Ordering::SeqCst), 1);
            authority.verify(&claim, &owner, None).unwrap();
            authority
                .admit(f.owner("independent"), &f.project, &f.root, None)
                .unwrap();
            assert_eq!(
                deps.start_reserved(&claim, &owner, &RecordedSelection::default())
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::Busy
            );
            assert_eq!(factories.load(Ordering::SeqCst), 1);
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        projects: [PathBuf; 2],
        root: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let projects = [dir.path().join("project-a"), dir.path().join("project-b")];
            for project in &projects {
                fs::create_dir(project).unwrap();
            }
            let root = dir.path().join("history");
            fs::create_dir(&root).unwrap();
            Self {
                _dir: dir,
                projects: projects.map(|path| path.canonicalize().unwrap()),
                root: root.canonicalize().unwrap(),
            }
        }

        fn file(&self, name: &str, id: &str, project: usize) -> PathBuf {
            let file = self.root.join(name);
            fs::write(&file, format!("{}\n", serde_json::json!({"type":"session","version":3,"id":id,"cwd":self.projects[project]}))).unwrap();
            file
        }
    }

    fn owner(index: usize, id: &str) -> ReservationOwner {
        let backend = BackendId::parse("retained-test").unwrap();
        ReservationOwner::new(
            ServiceId {
                backend: backend.clone(),
                epoch: (index + 1) as u128,
            },
            SessionKey {
                workspace: WorkspaceKey {
                    backend,
                    workspace: WorkspaceId::parse(format!("scope-{index}")).unwrap(),
                },
                session: SessionId::new(id),
            },
        )
        .unwrap()
    }

    #[derive(Default)]
    struct Trace {
        starts: Vec<(SessionId, PathBuf, PathBuf, Option<PathBuf>)>,
        commands: Vec<serde_json::Value>,
    }

    struct Adapter {
        trace: Arc<Mutex<Trace>>,
        marker: PathBuf,
    }

    impl RuntimeAdapter for Adapter {
        fn status(&self, _: &SessionId) -> RuntimeStatus {
            RuntimeStatus::Running { generation: 73 }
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
            let project = request.workspace.as_path();
            let root = request
                .storage_root
                .as_deref()
                .expect("fixture storage authority");
            let file = request
                .resume
                .as_ref()
                .and_then(octarium_agent_protocol::NativeSessionRef::as_file);
            (|| -> anyhow::Result<u64> {
                if let Some(file) = file {
                    let raw: serde_json::Value =
                        serde_json::from_str(fs::read_to_string(file)?.trim())?;
                    anyhow::ensure!(
                        raw["id"].as_str() == Some(&id.0),
                        "captured header identity changed"
                    );
                }
                fs::write(&self.marker, "startup reached process boundary")?;
                self.trace.lock().unwrap().starts.push((
                    id,
                    project.to_path_buf(),
                    root.to_path_buf(),
                    file.map(Path::to_path_buf),
                ));
                Ok(73)
            })()
            .map(|generation| octarium_agent_protocol::AgentStartResult::new(generation, native))
            .map_err(
                |error| octarium_agent_protocol::AgentStartError::Transport {
                    detail: error.to_string(),
                    phase: "unknown",
                    reason: "unknown",
                },
            )
        }
        fn send(
            &mut self,
            _: &SessionId,
            command: octarium_agent_protocol::SessionIntent,
        ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
            let command = crate::pi::agent::commands::encode_intent(command)?;

            self.trace.lock().unwrap().commands.push(command);
            Ok(octarium_agent_protocol::Receipt::new(
                "actual-owned-receipt",
            ))
        }
        fn extension_response_typed(
            &mut self,
            _: &SessionId,
            _: octarium_agent_protocol::ExtensionReply,
        ) -> Result<(), RuntimeCommandError> {
            Ok(())
        }
        fn stop(&mut self, id: &SessionId, _: Duration) -> RuntimeStopOutcome {
            RuntimeStopOutcome::Stopped {
                session_id: id.clone(),
                generation: 73,
                code: Some(0),
            }
        }
        fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
            let events: Vec<crate::pi::process::RuntimeEvent> = Vec::new();
            events.into_iter().map(Into::into).collect()
        }
    }

    fn policy(
        f: &Fixture,
    ) -> (
        RuntimeDependencies,
        Arc<AtomicUsize>,
        Arc<Mutex<Trace>>,
        PathBuf,
    ) {
        let count = Arc::new(AtomicUsize::new(0));
        let trace = Arc::new(Mutex::new(Trace::default()));
        let marker = f._dir.path().join("process-effect");
        let calls = Arc::clone(&count);
        let runtime_trace = Arc::clone(&trace);
        let runtime_marker = marker.clone();
        (
            RuntimeDependencies::new(
                move || {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Box::new(Adapter {
                        trace: Arc::clone(&runtime_trace),
                        marker: runtime_marker.clone(),
                    })
                },
                Arc::new(|_| panic!("reservation admission must not call offline reader")),
            ),
            count,
            trace,
            marker,
        )
    }

    #[test]
    fn unique_unsaved_candidate_is_captured_through_the_existing_start_argument() {
        let f = Fixture::new();
        let file = f.file("original.jsonl", "s", 0);
        let (deps, count, trace, marker) = policy(&f);
        let authority = deps.execution_reservations();
        let claim = authority
            .admit(owner(0, "s"), &f.projects[0], &f.root, None)
            .unwrap();
        assert!(!marker.exists());
        let (mut runtime, generation) = deps
            .start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
            .unwrap();
        assert_eq!(generation, 73);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            trace.lock().unwrap().starts,
            [(
                SessionId::new("s"),
                f.projects[0].clone(),
                f.root.clone(),
                Some(file)
            )]
        );
        assert_eq!(
            fs::read_to_string(marker).unwrap(),
            "startup reached process boundary"
        );
        assert_eq!(
            runtime
                .send(
                    &SessionId::new("s"),
                    crate::pi::agent::commands::intent_from_command(
                        serde_json::json!({"type":"prompt","message":"original"})
                    )
                    .unwrap()
                )
                .map(|receipt| receipt.0)
                .unwrap(),
            "actual-owned-receipt"
        );
        assert_eq!(trace.lock().unwrap().commands[0]["message"], "original");
        authority
            .verify(&claim, &owner(0, "s"), Some(generation))
            .unwrap();
    }

    #[test]
    fn dependencies_clones_share_authority_and_saved_conflicts_use_path_alone() {
        let f = Fixture::new();
        let first = f.file("first.jsonl", "same-header", 0);
        let second = f.file("different-path.jsonl", "same-header", 0);
        let (deps, count, _, marker) = policy(&f);
        let authority = deps.execution_reservations();
        let claim = authority
            .admit(
                owner(0, "same-header"),
                &f.projects[0],
                &f.root,
                Some(&first),
            )
            .unwrap();
        let shared = deps.clone().execution_reservations();
        let refusal = shared
            .admit(
                owner(1, "same-header"),
                &f.projects[0],
                &f.root,
                Some(&first),
            )
            .unwrap_err();
        assert_eq!(refusal.code, ErrorCode::Busy);
        assert_eq!(
            refusal.resource,
            Some(Box::new(ResourceKey::Workspace(
                owner(0, "same-header").workspace().clone()
            )))
        );
        shared
            .admit(
                owner(1, "same-header"),
                &f.projects[0],
                &f.root,
                Some(&second),
            )
            .unwrap();
        drop(claim);
        assert_eq!(
            shared
                .admit(
                    owner(2, "same-header"),
                    &f.projects[0],
                    &f.root,
                    Some(&first)
                )
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(!marker.exists());
    }

    #[cfg(unix)]
    #[test]
    fn saved_and_root_symlink_aliases_cannot_create_a_second_owner() {
        let f = Fixture::new();
        let file = f.file("saved.jsonl", "s", 0);
        let alias = f._dir.path().join("alias.jsonl");
        std::os::unix::fs::symlink(&file, &alias).unwrap();
        let root_alias = f._dir.path().join("history-alias");
        std::os::unix::fs::symlink(&f.root, &root_alias).unwrap();
        let authority = ExecutionReservations::default();
        authority
            .admit(owner(0, "s"), &f.projects[0], &f.root, Some(&file))
            .unwrap();
        assert_eq!(
            authority
                .admit(owner(1, "s"), &f.projects[0], &root_alias, Some(&alias))
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        let unsaved = authority
            .admit(owner(0, "new"), &f.projects[0], &f.root, None)
            .unwrap();
        assert_eq!(
            authority
                .admit(owner(1, "new"), &f.projects[1], &root_alias, None)
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        authority.verify(&unsaved, &owner(0, "new"), None).unwrap();
    }

    #[test]
    fn changed_header_cannot_evade_held_path_through_unsaved_adoption() {
        let f = Fixture::new();
        let file = f.file("held.jsonl", "old", 0);
        let (deps, count, _, marker) = policy(&f);
        let authority = deps.execution_reservations();
        let claim = authority
            .admit(owner(0, "old"), &f.projects[0], &f.root, Some(&file))
            .unwrap();
        f.file("held.jsonl", "replacement", 1);
        let refusal = authority
            .admit(owner(1, "replacement"), &f.projects[1], &f.root, None)
            .unwrap_err();
        assert_eq!(refusal.code, ErrorCode::Busy);
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(!marker.exists());
        authority.verify(&claim, &owner(0, "old"), None).unwrap();
        assert_eq!(
            fs::read_to_string(file)
                .unwrap()
                .matches("replacement")
                .count(),
            1
        );
    }

    #[test]
    fn configured_shared_root_filters_candidates_by_canonical_project() {
        let f = Fixture::new();
        f.file("other-project.jsonl", "s", 1);
        let (deps, _, trace, _) = policy(&f);
        let authority = deps.execution_reservations();
        let claim = authority
            .admit(owner(0, "s"), &f.projects[0], &f.root, None)
            .unwrap();
        let (_runtime, _) = deps
            .start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
            .unwrap();
        assert_eq!(trace.lock().unwrap().starts[0].3, None);
        assert_eq!(
            authority
                .admit(owner(1, "s"), &f.projects[1], &f.root, None)
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
    }

    #[test]
    fn ambiguous_and_malformed_candidates_refuse_before_effects() {
        let f = Fixture::new();
        f.file("one.jsonl", "s", 0);
        let second = f.file("two.jsonl", "s", 0);
        let (deps, count, _, marker) = policy(&f);
        let authority = deps.execution_reservations();
        assert_eq!(
            authority
                .admit(owner(0, "s"), &f.projects[0], &f.root, None)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        fs::remove_file(second).unwrap();
        fs::write(f.root.join("broken.jsonl"), "not-json\n").unwrap();
        assert_eq!(
            authority
                .admit(owner(0, "s"), &f.projects[0], &f.root, None)
                .unwrap_err()
                .code,
            ErrorCode::ReadFailed
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(!marker.exists());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_candidates_and_dangling_root_ancestry_are_errors() {
        let f = Fixture::new();
        std::os::unix::fs::symlink(f.root.join("missing"), f.root.join("unreadable.jsonl"))
            .unwrap();
        let (deps, count, _, marker) = policy(&f);
        let authority = deps.execution_reservations();
        assert_eq!(
            authority
                .admit(owner(0, "s"), &f.projects[0], &f.root, None)
                .unwrap_err()
                .code,
            ErrorCode::ReadFailed
        );
        let root = f._dir.path().join("dangling-root");
        std::os::unix::fs::symlink(f._dir.path().join("absent"), &root).unwrap();
        assert_eq!(
            authority
                .admit(owner(0, "s"), &f.projects[0], &root, None)
                .unwrap_err()
                .code,
            ErrorCode::ReadFailed
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(!marker.exists());
        assert!(!f._dir.path().join("absent").exists());
    }

    #[test]
    fn missing_roots_and_eventual_leaves_use_validated_existing_ancestry() {
        let f = Fixture::new();
        let root = f._dir.path().canonicalize().unwrap().join("missing/nested");
        let (deps, count, _, _) = policy(&f);
        let authority = deps.execution_reservations();
        let claim = authority
            .admit(owner(0, "s"), &f.projects[0], &root, None)
            .unwrap();
        assert!(!root.exists());
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let (_runtime, generation) = deps
            .start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
            .unwrap();
        let leaf = root.join("eventual.jsonl");
        assert_eq!(
            authority
                .bind_saved(&claim, &owner(0, "s"), generation, &leaf)
                .unwrap(),
            leaf
        );
        assert!(!leaf.exists());
        assert!(root.is_dir());
    }

    #[test]
    fn capacity_and_checked_sequence_exhaustion_leave_no_effects_or_new_claim() {
        let f = Fixture::new();
        let authority = ExecutionReservations::new(NonZeroUsize::new(1).unwrap());
        let claim = authority
            .admit(owner(0, "a"), &f.projects[0], &f.root, None)
            .unwrap();
        assert_eq!(
            authority
                .admit(owner(1, "b"), &f.projects[1], &f.root, None)
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        authority.verify(&claim, &owner(0, "a"), None).unwrap();
        let (deps, count, _, marker) = policy(&f);
        let exhausted = deps.execution_reservations();
        exhausted.0.lock().unwrap().next = u64::MAX;
        assert_eq!(
            exhausted
                .admit(owner(0, "s"), &f.projects[0], &f.root, None)
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        assert!(exhausted.0.lock().unwrap().claims.is_empty());
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(!marker.exists());
    }

    #[test]
    fn multiple_unsaved_barriers_narrow_atomically_and_do_not_suspend_existing_holders() {
        let f = Fixture::new();
        let saved = f.file("live.jsonl", "live", 0);
        let other = f.file("other.jsonl", "other", 0);
        let (deps, _, trace, _) = policy(&f);
        let authority = deps.execution_reservations();
        let live = authority
            .admit(owner(0, "live"), &f.projects[0], &f.root, Some(&saved))
            .unwrap();
        let (mut runtime, generation) = deps
            .start_reserved(&live, &owner(0, "live"), &RecordedSelection::default())
            .unwrap();
        let a = authority
            .admit(owner(1, "a"), &f.projects[0], &f.root, None)
            .unwrap();
        let b = authority
            .admit(owner(2, "b"), &f.projects[1], &f.root, None)
            .unwrap();
        assert_eq!(
            authority
                .admit(owner(3, "other"), &f.projects[0], &f.root, Some(&other))
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        authority
            .verify(&live, &owner(0, "live"), Some(generation))
            .unwrap();
        assert_eq!(
            runtime
                .send(
                    &SessionId::new("live"),
                    crate::pi::agent::commands::intent_from_command(
                        serde_json::json!({"type":"set_session_name","name":"kept"})
                    )
                    .unwrap()
                )
                .map(|receipt| receipt.0)
                .unwrap(),
            "actual-owned-receipt"
        );
        assert_eq!(trace.lock().unwrap().commands[0]["name"], "kept");
        authority
            .with_start(&a, &owner(1, "a"), |_, _, _| Ok(11))
            .unwrap();
        authority
            .with_start(&b, &owner(2, "b"), |_, _, _| Ok(12))
            .unwrap();
        let a_path = f.root.join("a-future.jsonl");
        authority
            .bind_saved(&a, &owner(1, "a"), 11, &a_path)
            .unwrap();
        assert_eq!(
            authority
                .admit(owner(3, "other"), &f.projects[0], &f.root, Some(&other))
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        authority
            .bind_saved(&b, &owner(2, "b"), 12, &f.root.join("b-future.jsonl"))
            .unwrap();
        authority
            .admit(owner(3, "other"), &f.projects[0], &f.root, Some(&other))
            .unwrap();
        assert_eq!(
            authority
                .admit(owner(4, "a"), &f.projects[1], &f.root, None)
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        assert_eq!(
            authority
                .bind_saved(&b, &owner(2, "b"), 12, &a_path)
                .unwrap_err()
                .code,
            ErrorCode::ChangedDuringOperation
        );
    }

    #[test]
    fn wrong_owner_generation_and_foreign_token_cannot_mutate_claims() {
        let f = Fixture::new();
        let authority = ExecutionReservations::default();
        let claim = authority
            .admit(owner(0, "s"), &f.projects[0], &f.root, None)
            .unwrap();
        authority
            .with_start(&claim, &owner(0, "s"), |_, _, _| Ok(21))
            .unwrap();
        let path = f.root.join("future.jsonl");
        assert_eq!(
            authority
                .bind_saved(&claim, &owner(1, "s"), 21, &path)
                .unwrap_err()
                .code,
            ErrorCode::StaleGeneration
        );
        assert_eq!(
            authority
                .bind_saved(&claim, &owner(0, "s"), 22, &path)
                .unwrap_err()
                .code,
            ErrorCode::StaleGeneration
        );
        assert_eq!(
            ExecutionReservations::default()
                .verify(&claim, &owner(0, "s"), Some(21))
                .unwrap_err()
                .code,
            ErrorCode::StaleService
        );
        let forged = ExecutionClaim {
            authority: Arc::clone(&authority.0),
            sequence: NonZeroU64::new(claim.sequence().get() + 1).unwrap(),
        };
        assert_eq!(
            authority
                .bind_saved(&forged, &owner(0, "s"), 21, &path)
                .unwrap_err()
                .code,
            ErrorCode::StaleGeneration
        );
        authority.verify(&claim, &owner(0, "s"), Some(21)).unwrap();
        assert!(authority.0.lock().unwrap().claims[0].saved.is_none());
        assert!(!path.exists());
    }

    #[test]
    fn binding_conflict_retains_original_unsaved_barrier_and_header_checks() {
        let f = Fixture::new();
        let held_path = f.file("held.jsonl", "held", 0);
        let authority = ExecutionReservations::default();
        authority
            .admit(owner(0, "held"), &f.projects[0], &f.root, Some(&held_path))
            .unwrap();
        let claim = authority
            .admit(owner(1, "new"), &f.projects[0], &f.root, None)
            .unwrap();
        authority
            .with_start(&claim, &owner(1, "new"), |_, _, _| Ok(31))
            .unwrap();
        f.file("held.jsonl", "new", 0);
        assert_eq!(
            authority
                .bind_saved(&claim, &owner(1, "new"), 31, &held_path)
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        assert!(authority.0.lock().unwrap().claims[1].saved.is_none());
        let mismatch = f.file("mismatch.jsonl", "wrong", 0);
        assert_eq!(
            authority
                .bind_saved(&claim, &owner(1, "new"), 31, &mismatch)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            authority
                .bind_saved(
                    &claim,
                    &owner(1, "new"),
                    31,
                    &f.projects[0].join("outside.jsonl")
                )
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }

    #[test]
    fn changed_preflight_and_failed_start_remain_owned_without_automatic_replay() {
        let f = Fixture::new();
        let file = f.file("candidate.jsonl", "s", 0);
        let (deps, count, _, marker) = policy(&f);
        let authority = deps.execution_reservations();
        let claim = authority
            .admit(owner(0, "s"), &f.projects[0], &f.root, None)
            .unwrap();
        fs::write(
            &file,
            format!(
                "{}\n",
                serde_json::json!({"type":"session","version":2,"id":"s","cwd":f.projects[0]})
            ),
        )
        .unwrap();
        assert_eq!(
            deps.start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
                .err()
                .unwrap()
                .code,
            ErrorCode::ChangedDuringOperation
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(!marker.exists());
        f.file("candidate.jsonl", "s", 0);
        assert_eq!(
            authority
                .with_start(&claim, &owner(0, "s"), |_, _, _| Err(error(
                    ErrorCode::WorkerFailed,
                    "injected startup failure"
                )))
                .unwrap_err()
                .code,
            ErrorCode::WorkerFailed
        );
        assert_eq!(
            deps.start_reserved(&claim, &owner(0, "s"), &RecordedSelection::default())
                .err()
                .unwrap()
                .code,
            ErrorCode::Busy
        );
        assert_eq!(
            authority
                .admit(owner(1, "s"), &f.projects[0], &f.root, Some(&file))
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(!marker.exists());
    }
}
