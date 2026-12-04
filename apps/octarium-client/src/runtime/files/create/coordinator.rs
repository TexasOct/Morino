//! Bounded off-UI file-create custody. Recovery has no Execute path.
use std::{
    collections::HashSet,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use octarium_api::{
    BackendError, BackendId, ErrorCode, ServiceId,
    files::operations::{
        FileCreateKind, FileCreateObservation, FileOperationId, FileOperationIntent,
        FileOperationKey,
    },
};

use crate::{CapturedFileDirectory, FileCreateOutcome, PreparedFileCreate, RemoteWorkspace};

#[cfg(test)]
use crate::{ClientControl, FileCreateOriginal};

#[cfg(test)]
mod tests;

const MAX_ACTIVE: usize = 8;
const WAITING: u8 = 0;
const WITHDRAWN: u8 = 1;
const ADMITTED: u8 = 2;

/// Shared runtime authority fence. Final dispatch admission and revocation are
/// RMWs on this same atomic, so a stop never needs to wait for a UI-side lock.
#[derive(Clone)]
pub(crate) struct AdmissionFence(Arc<AtomicU64>);
impl Default for AdmissionFence {
    fn default() -> Self {
        Self(Arc::new(AtomicU64::new(1)))
    }
}
impl AdmissionFence {
    pub(crate) fn admission(&self) -> Result<Admission, BackendError> {
        let generation = self.0.load(Ordering::Acquire);
        if generation == u64::MAX {
            return Err(withdrawn());
        }
        Ok(Admission {
            state: Arc::new(AtomicU8::new(WAITING)),
            fence: Some((self.clone(), generation)),
        })
    }
    pub(crate) fn invalidate(&self) -> Result<(), BackendError> {
        // Exhaustion closes the fence permanently; generations never wrap.
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |generation| {
                generation.checked_add(1)
            })
            .map(|_| ())
            .map_err(|_| withdrawn())
    }
    pub(crate) fn close(&self) {
        self.0.swap(u64::MAX, Ordering::AcqRel);
    }
}

/// Withdrawal can prevent dispatch only before admission. A false return means
/// it did not win, not proof that an Execute happened. Admitted originals retain
/// custody independently of UI/connection-owner lifetime.
#[derive(Clone, Default)]
pub struct Admission {
    state: Arc<AtomicU8>,
    fence: Option<(AdmissionFence, u64)>,
}
impl Admission {
    pub(crate) fn is_waiting(&self) -> bool {
        self.state.load(Ordering::Acquire) == WAITING
            && self
                .fence
                .as_ref()
                .is_none_or(|(fence, generation)| fence.0.load(Ordering::Acquire) == *generation)
    }
    pub fn withdraw(&self) -> bool {
        self.state
            .compare_exchange(WAITING, WITHDRAWN, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    fn check(&self) -> Result<(), BackendError> {
        if self.is_waiting() {
            Ok(())
        } else {
            Err(withdrawn())
        }
    }
    fn admit(&self) -> Result<(), BackendError> {
        self.state
            .compare_exchange(WAITING, ADMITTED, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| withdrawn())?;
        if let Some((fence, generation)) = &self.fence {
            // This RMW is the shared admission linearization point. Even a
            // same-value CAS participates in modification order with close and
            // invalidate. A load before an independent token CAS is insufficient.
            if fence
                .0
                .compare_exchange(
                    *generation,
                    *generation,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                self.state.store(WITHDRAWN, Ordering::Release);
                return Err(withdrawn());
            }
        }
        Ok(())
    }
}
fn withdrawn() -> BackendError {
    error(
        ErrorCode::StaleRevision,
        "file-create admission was withdrawn or consumed",
    )
}

/// Reclaim preparation capacity on every exit, including reservation/spawn
/// failure and panic. Withdrawal is a no-op after final admission has won.
struct WithdrawOnExit(Admission);
impl Drop for WithdrawOnExit {
    fn drop(&mut self) {
        self.0.withdraw();
    }
}

pub use octarium_ui_files::create_receipts::Progress;
#[derive(Clone)]
pub struct Ticket(Arc<Mutex<Progress>>);
impl Ticket {
    fn pending() -> Self {
        Self(Arc::new(Mutex::new(Progress {
            finished: false,
            original: None,
            observation: None,
            error: None,
        })))
    }
    pub fn progress(&self) -> Progress {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn remember(&self, original: FileOperationIntent) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).original = Some(original);
    }
    fn received(&self, observation: FileCreateObservation) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).observation = Some(observation);
    }
    fn complete(&self, error: Option<BackendError>) {
        let mut progress = self.0.lock().unwrap_or_else(|e| e.into_inner());
        progress.finished = true;
        progress.error = error;
    }
}

struct Inner {
    active: Mutex<HashSet<BackendId>>,
    preparations: Mutex<Option<Pool>>,
    #[cfg(test)]
    execute_reply: Mutex<Option<ExecuteReplyProbe>>,
}
/// At most eight running jobs, one per backend. No hidden queue or retry.
#[derive(Clone)]
pub struct Coordinator(Arc<Inner>);
impl Coordinator {
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            active: Mutex::default(),
            preparations: Mutex::new(None),
            #[cfg(test)]
            execute_reply: Mutex::new(None),
        }))
    }

    #[cfg(test)]
    pub(super) fn probe_execute_reply(&self, probe: ExecuteReplyProbe) {
        assert!(
            self.0
                .execute_reply
                .lock()
                .unwrap()
                .replace(probe)
                .is_none()
        );
    }

    /// The exact acquired workspace stays alive through capture, Execute and
    /// the result. Callers withdraw Admission when their captured UI
    /// scope retires; this does not cancel a dispatch already admitted.
    pub fn create(
        &self,
        workspace: Arc<RemoteWorkspace>,
        expected: ServiceId,
        parent_relative: String,
        name: String,
        admission: Admission,
    ) -> Result<Ticket, BackendError> {
        let backend = expected.backend.clone();
        self.create_with(backend, admission, move || {
            let files = workspace.files();
            let captured = files
                .capture_file_directory(&expected, parent_relative)
                .map_err(remote_error)?;
            let prepared = captured
                .prepare(FileOperationId::generate()?, name)
                .map_err(|error| remote_error(error.into()))?;
            // Retain the whole acquired owner, not just its RemoteFiles clone.
            Ok((prepared, Some(workspace)))
        })
    }

    /// Explicit user-requested observation, never fresh execution. BackendOwner
    /// may have changed; the supplied control must still serve this exact backend.
    #[cfg(test)]
    pub fn inspect(
        &self,
        intent: FileOperationIntent,
        control: ClientControl,
    ) -> Result<Ticket, BackendError> {
        let permit = self.reserve(intent.key.backend.clone())?;
        let original = FileCreateOriginal::from_intent(intent.clone())?;
        self.spawn(permit, move |ticket| {
            ticket.remember(intent);
            ticket.received(observation(control.inspect_file_create(&original)));
            Ok(())
        })
    }

    fn create_with(
        &self,
        backend: BackendId,
        admission: Admission,
        prepare: impl FnOnce()
            -> Result<(PreparedFileCreate, Option<Arc<RemoteWorkspace>>), BackendError>
        + Send
        + 'static,
    ) -> Result<Ticket, BackendError> {
        let withdraw = WithdrawOnExit(admission.clone());
        admission.check()?;
        let permit = self.reserve(backend.clone())?;
        self.spawn(permit, move |ticket| {
            let _withdraw = withdraw;
            admission.check()?;
            let (prepared, _workspace) = prepare()?;
            admission.check()?;
            execute_prepared(
                ticket,
                &backend,
                &admission,
                prepared,
                || Ok(()),
                #[cfg(test)]
                None,
            )
        })
    }

    fn reserve(&self, backend: BackendId) -> Result<Permit, BackendError> {
        let mut active = self
            .0
            .active
            .lock()
            .map_err(|_| error(ErrorCode::WorkerFailed, "file-create owner poisoned"))?;
        if active.contains(&backend) || active.len() == MAX_ACTIVE {
            return Err(error(
                ErrorCode::Busy,
                "file-create backend is busy or executor capacity is exhausted",
            ));
        }
        active.insert(backend.clone());
        Ok(Permit {
            owner: self.0.clone(),
            backend,
        })
    }

    fn spawn(
        &self,
        permit: Permit,
        run: impl FnOnce(&Ticket) -> Result<(), BackendError> + Send + 'static,
    ) -> Result<Ticket, BackendError> {
        let ticket = Ticket::pending();
        let completion = Completion(ticket.clone());
        crate::async_runtime::spawn_blocking(move || {
            let result = run(&completion.0);
            drop(permit);
            completion.0.complete(result.err());
        });
        Ok(ticket)
    }
}
struct Permit {
    owner: Arc<Inner>,
    backend: BackendId,
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.owner
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.backend);
    }
}

struct Completion(Ticket);
impl Drop for Completion {
    fn drop(&mut self) {
        let mut progress = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        if !progress.finished {
            progress.finished = true;
            progress.error = Some(error(
                ErrorCode::UnknownOutcome,
                "file-create executor ended without a confirmed outcome; inspect the original, never replay",
            ));
        }
    }
}
#[cfg(test)]
pub(super) type ExecuteReplyProbe = Box<dyn FnOnce(&FileCreateObservation) + Send>;

/// Both creation entry points consume the prepared grant on this single path.
fn execute_prepared(
    ticket: &Ticket,
    backend: &BackendId,
    admission: &Admission,
    prepared: PreparedFileCreate,
    before_admit: impl FnOnce() -> Result<(), BackendError>,
    #[cfg(test)] probe: Option<ExecuteReplyProbe>,
) -> Result<(), BackendError> {
    let intent = prepared.original().intent().clone();
    if &intent.key.backend != backend {
        return Err(error(
            ErrorCode::WrongBackend,
            "prepared file belongs to another backend",
        ));
    }
    before_admit()?;
    admission.admit()?;
    ticket.remember(intent);
    let observation = observation(prepared.execute());
    #[cfg(test)]
    if let Some(probe) = probe {
        probe(&observation);
    }
    ticket.received(observation);
    Ok(())
}

fn observation(outcome: FileCreateOutcome) -> FileCreateObservation {
    match outcome {
        FileCreateOutcome::Record(record) => FileCreateObservation::Record { record },
        FileCreateOutcome::Missing => FileCreateObservation::Missing,
        FileCreateOutcome::Busy(detail) => FileCreateObservation::Busy {
            detail: bounded_detail(detail),
        },
        FileCreateOutcome::Unknown(detail) => FileCreateObservation::Unknown {
            detail: bounded_detail(detail),
        },
    }
}
fn bounded_detail(mut detail: String) -> String {
    if detail.is_empty() {
        return "original file outcome unavailable".into();
    }
    let mut end = detail.len().min(4096);
    while !detail.is_char_boundary(end) {
        end -= 1;
    }
    detail.truncate(end);
    detail
}
fn error(code: ErrorCode, detail: impl Into<String>) -> BackendError {
    BackendError::new(code, detail)
}
fn remote_error(failure: crate::RemoteError) -> BackendError {
    error(
        ErrorCode::UnknownOutcome,
        bounded_detail(failure.to_string()),
    )
}

const MAX_PREPARATIONS: usize = 8;
// The daemon expires grants after 30s. Start BEFORE Capture, conservatively;
// expiry is a refusal, never permission to capture a replacement directory.
const CAPTURE_LIFETIME: Duration = Duration::from_secs(25);
const REVOCATION_POLL: Duration = Duration::from_millis(25);

pub use octarium_ui_files::create::PreparationPhase;
#[derive(Clone)]
pub struct PreparationProgress {
    pub phase: PreparationPhase,
    /// Evidence for display only, never authority to reconstruct a grant.
    pub authority: Option<octarium_api::files::operations::FileOperationAuthority>,
    pub ready_until: Option<Instant>,
    /// Busy/invalid-name errors leave Ready and the original grant intact.
    pub error: Option<BackendError>,
    /// Original custody outlives this preparation, including unknown outcomes.
    pub execution: Option<Ticket>,
}
struct State {
    progress: PreparationProgress,
    confirmation: Option<(String, FileCreateKind)>,
}
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    admission: Admission,
}
#[derive(Clone)]
pub struct PreparationTicket(Arc<Shared>);
impl PreparationTicket {
    pub fn progress(&self) -> PreparationProgress {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .progress
            .clone()
    }
    /// Enqueue one explicit confirmation. This does not admit dispatch.
    /// Invalid names and executor Busy retain the same capture, without auto-retry.
    #[cfg(test)]
    pub fn confirm(&self, name: String) -> Result<(), BackendError> {
        self.confirm_kind(name, FileCreateKind::File)
    }

    pub(crate) fn confirm_kind(
        &self,
        name: String,
        kind: FileCreateKind,
    ) -> Result<(), BackendError> {
        // One bounded message, no hidden queue of arbitrary-size GUI strings.
        if name.len() > 255 {
            return Err(error(
                ErrorCode::InvalidInput,
                "file name exceeds 255 bytes",
            ));
        }
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        self.0.admission.check()?;
        if state.progress.phase != PreparationPhase::Ready {
            return Err(error(
                ErrorCode::Busy,
                "directory preparation is not ready for confirmation",
            ));
        }
        check_deadline(state.progress.ready_until.expect("ready deadline"))?;
        state.confirmation = Some((name, kind));
        state.progress.phase = PreparationPhase::Confirming;
        state.progress.error = None;
        drop(state);
        self.0.changed.notify_one();
        Ok(())
    }
    /// Immediate per-form withdrawal, independent of confirmation queue state.
    /// A false result is not proof of an Execute. Dropping an observer does not
    /// cancel: its worker remains bounded until expiry or completion.
    pub fn withdraw(&self) -> bool {
        let won = self.0.admission.withdraw();
        self.0.changed.notify_one();
        won
    }
}

impl Coordinator {
    /// Prepare the actual root before asking for a name. Call only after exact
    /// runtime scope admission. This never captures a caller-provided path.
    ///
    /// The workspace is borrowed so reservation / pool-start failure cannot drop
    /// the caller's last acquired owner on the GUI thread. Its clone is deposited
    /// directly into a prestarted worker slot; all clone destruction is off-UI.
    #[cfg(test)]
    pub fn prepare_root(
        &self,
        workspace: &Arc<RemoteWorkspace>,
        expected: ServiceId,
        admission: Admission,
    ) -> Result<PreparationTicket, BackendError> {
        self.prepare_root_for(workspace, expected, admission, CAPTURE_LIFETIME)
    }

    #[cfg(test)]
    pub(super) fn prepare_root_for(
        &self,
        workspace: &Arc<RemoteWorkspace>,
        expected: ServiceId,
        admission: Admission,
        lifetime: Duration,
    ) -> Result<PreparationTicket, BackendError> {
        self.prepare_directory_for(workspace, expected, String::new(), admission, lifetime)
    }

    /// Prepare one frozen lexical parent. The daemon resolves and pins authority
    /// before the naming form becomes ready; confirmation cannot replace it.
    pub fn prepare_directory(
        &self,
        workspace: &Arc<RemoteWorkspace>,
        expected: ServiceId,
        parent_relative: String,
        admission: Admission,
    ) -> Result<PreparationTicket, BackendError> {
        self.prepare_directory_for(
            workspace,
            expected,
            parent_relative,
            admission,
            CAPTURE_LIFETIME,
        )
    }

    fn prepare_directory_for(
        &self,
        workspace: &Arc<RemoteWorkspace>,
        expected: ServiceId,
        parent_relative: String,
        admission: Admission,
        lifetime: Duration,
    ) -> Result<PreparationTicket, BackendError> {
        let withdraw = WithdrawOnExit(admission.clone());
        admission.check()?;
        if workspace.key().backend != expected.backend {
            return Err(error(
                ErrorCode::WrongBackend,
                "directory preparation belongs to another backend",
            ));
        }
        let mut pools = self.0.preparations.lock().map_err(|_| {
            error(
                ErrorCode::WorkerFailed,
                "directory preparation pool poisoned",
            )
        })?;
        if pools.is_none() {
            *pools = Some(Pool::start()?);
        }
        pools.as_ref().expect("started pool").submit(
            self.clone(),
            workspace,
            PreparationRequest {
                expected,
                parent_relative,
                lifetime,
            },
            admission,
            withdraw,
        )
    }
}

/// Immutable capture inputs. The acquired workspace stays borrowed until a
/// worker slot is reserved, so refusal never drops its last owner on the UI.
struct PreparationRequest {
    expected: ServiceId,
    parent_relative: String,
    lifetime: Duration,
}

struct Reservation {
    _permit: tokio::sync::OwnedSemaphorePermit,
    backends: Arc<Mutex<HashSet<BackendId>>>,
    backend: BackendId,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.backends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.backend);
    }
}
/// Pool bounds directory preparations to `MAX_PREPARATIONS` via semaphore and
/// dispatches each job on the shared blocking pool, keeping zero idle threads.
pub(super) struct Pool {
    permits: Arc<tokio::sync::Semaphore>,
    backends: Arc<Mutex<HashSet<BackendId>>>,
}
impl Pool {
    fn start() -> Result<Self, BackendError> {
        Ok(Self {
            permits: Arc::new(tokio::sync::Semaphore::new(MAX_PREPARATIONS)),
            backends: Arc::new(Mutex::new(HashSet::new())),
        })
    }
    fn submit(
        &self,
        coordinator: Coordinator,
        workspace: &Arc<RemoteWorkspace>,
        request: PreparationRequest,
        admission: Admission,
        withdraw: WithdrawOnExit,
    ) -> Result<PreparationTicket, BackendError> {
        let PreparationRequest {
            expected,
            parent_relative,
            lifetime,
        } = request;
        let mut backends = self.backends.lock().map_err(|_| {
            error(
                ErrorCode::WorkerFailed,
                "directory preparation reservations poisoned",
            )
        })?;
        if backends.contains(&expected.backend) {
            return Err(error(
                ErrorCode::Busy,
                "this backend already has a directory preparation",
            ));
        }
        let permit = self.permits.clone().try_acquire_owned().map_err(|_| {
            error(
                ErrorCode::Busy,
                "directory preparation capacity is exhausted",
            )
        })?;
        admission.check()?;
        let ticket = PreparationTicket(Arc::new(Shared {
            state: Mutex::new(State {
                progress: PreparationProgress {
                    phase: PreparationPhase::Capturing,
                    authority: None,
                    ready_until: None,
                    error: None,
                    execution: None,
                },
                confirmation: None,
            }),
            changed: Condvar::new(),
            admission,
        }));
        backends.insert(expected.backend.clone());
        let job = Job {
            coordinator,
            workspace: Some(workspace.clone()),
            expected,
            parent_relative,
            ticket: ticket.clone(),
            lifetime,
            _withdraw: withdraw,
            reservation: Some(Reservation {
                _permit: permit,
                backends: self.backends.clone(),
                backend: workspace.key().backend.clone(),
            }),
        };
        drop(backends);
        crate::async_runtime::spawn_blocking(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()));
        });
        Ok(ticket)
    }
}
struct Job {
    coordinator: Coordinator,
    workspace: Option<Arc<RemoteWorkspace>>,
    expected: ServiceId,
    parent_relative: String,
    ticket: PreparationTicket,
    lifetime: Duration,
    _withdraw: WithdrawOnExit,
    reservation: Option<Reservation>,
}
impl Job {
    fn run(mut self) {
        let result = self.prepare_and_wait();
        self.ticket.0.admission.withdraw();
        // Destruction can synchronously release an acquired workspace. Finish it
        // off-UI and release reservation BEFORE publishing terminal preparation.
        drop(self.workspace.take());
        drop(self.reservation.take());
        let mut state = self
            .ticket
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.progress.phase = PreparationPhase::Finished;
        state.progress.error = result.err();
    }
    fn prepare_and_wait(&self) -> Result<(), BackendError> {
        self.ticket.0.admission.check()?;
        let workspace = self.workspace.as_ref().expect("worker acquired owner");
        let deadline = Instant::now() + self.lifetime;
        let captured = workspace
            .files()
            .capture_file_directory(&self.expected, self.parent_relative.clone())
            .map_err(remote_error)?;
        check_deadline(deadline)?;
        self.ticket.0.admission.check()?;
        {
            let mut state = self
                .ticket
                .0
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.progress.authority = Some(captured.authority().clone());
            state.progress.ready_until = Some(deadline);
            state.progress.phase = PreparationPhase::Ready;
        }
        self.await_confirmation(captured, deadline)
    }
    fn await_confirmation(
        &self,
        captured: CapturedFileDirectory,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        loop {
            self.ticket.0.admission.check()?;
            check_deadline(deadline)?;
            let (name, kind) = {
                let mut state = self
                    .ticket
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                while state.confirmation.is_none() {
                    self.ticket.0.admission.check()?;
                    check_deadline(deadline)?;
                    let wait = deadline
                        .saturating_duration_since(Instant::now())
                        .min(REVOCATION_POLL);
                    state = self
                        .ticket
                        .0
                        .changed
                        .wait_timeout(state, wait)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
                state
                    .confirmation
                    .take()
                    .expect("one explicit confirmation")
            };
            // Validate only a copy of evidence. Never consume the live capture on
            // invalid input or Busy, and never reconstruct it from this intent.
            let intent = FileOperationIntent {
                key: FileOperationKey {
                    backend: self.expected.backend.clone(),
                    workspace: self
                        .workspace
                        .as_ref()
                        .expect("acquired owner")
                        .key()
                        .workspace
                        .clone(),
                    operation: FileOperationId::generate()?,
                },
                authority: captured.authority().clone(),
                kind,
                name,
            };
            if let Err(failure) = intent.validate() {
                self.ready_error(failure);
                continue;
            }
            let permit = match self.coordinator.reserve(self.expected.backend.clone()) {
                Ok(permit) => permit,
                Err(failure) if failure.code == ErrorCode::Busy => {
                    self.ready_error(failure);
                    continue;
                }
                Err(failure) => return Err(failure),
            };
            self.ticket.0.admission.check()?;
            check_deadline(deadline)?;
            let prepared = captured
                .prepare_kind(intent.key.operation, intent.name, intent.kind)
                .map_err(|error| remote_error(error.into()))?;
            let execution = Ticket::pending();
            let completion = Completion(execution.clone());
            {
                let mut state = self
                    .ticket
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                state.progress.phase = PreparationPhase::Executing;
                state.progress.error = None;
                state.progress.execution = Some(execution.clone());
            }
            #[cfg(test)]
            let probe = self.coordinator.0.execute_reply.lock().unwrap().take();
            let result = execute_prepared(
                &execution,
                &self.expected.backend,
                &self.ticket.0.admission,
                prepared,
                || check_deadline(deadline),
                #[cfg(test)]
                probe,
            );
            drop(permit);
            execution.complete(result.as_ref().err().cloned());
            drop(completion);
            return result;
        }
    }
    fn ready_error(&self, failure: BackendError) {
        let mut state = self
            .ticket
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.progress.phase = PreparationPhase::Ready;
        state.progress.error = Some(failure);
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.ticket.0.admission.withdraw();
        drop(self.workspace.take());
        drop(self.reservation.take());
        let mut state = self
            .ticket
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.progress.phase != PreparationPhase::Finished {
            state.progress.phase = PreparationPhase::Finished;
            state.progress.error = Some(error(
                ErrorCode::WorkerFailed,
                "directory preparation ended without a confirmed result",
            ));
        }
    }
}
fn check_deadline(deadline: Instant) -> Result<(), BackendError> {
    if Instant::now() < deadline {
        Ok(())
    } else {
        Err(error(
            ErrorCode::StaleRevision,
            "captured directory expired; reopen explicitly, never recapture",
        ))
    }
}
