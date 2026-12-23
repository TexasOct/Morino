//! Bounded off-UI file-create custody. Recovery has no Execute path.
use std::{
    collections::HashSet,
    panic::AssertUnwindSafe,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use octarium_api::{
    BackendError, BackendId, ErrorCode, ServiceId,
    files::operations::{
        FileCreateKind, FileCreateObservation, FileOperationAuthority, FileOperationId,
        FileOperationIntent, FileOperationKey,
    },
};
use octarium_sync::PoisonExt;
use octarium_ui_core::ipc::{async_runtime::spawn_blocking, request::RequestError};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

#[cfg(any(test, feature = "test-support"))]
use super::exchange::FileCreateOriginal;
use super::exchange::{
    CapturedFileDirectory, FileCreateOutcome, FileCreateTarget, PreparedFileCreate,
};

/// An exact Files lane with the workspace acquisition retained until the job settles.
#[derive(Clone)]
pub struct AcquiredDirectory {
    target: FileCreateTarget,
    _lease: Arc<dyn Send + Sync>,
}

impl AcquiredDirectory {
    pub fn new(target: FileCreateTarget, lease: Arc<dyn Send + Sync>) -> Self {
        Self {
            target,
            _lease: lease,
        }
    }
}

pub const MAX_ACTIVE: usize = 8;
const WAITING: u8 = 0;
const WITHDRAWN: u8 = 1;
const ADMITTED: u8 = 2;

pub const MAX_WAITING: usize = 8;

#[derive(Clone, Default)]
pub struct Admissions {
    fence: AdmissionFence,
    // Only atomics live here. Never hold this gate over IO, thread spawning,
    // workspace destruction or the action-slot lock.
    waiting: Arc<Mutex<Vec<Admission>>>,
}

impl Admissions {
    /// Navigation/stop and registration share this gate. Withdrawal only wins
    /// before the coordinator's final Admission CAS; dispatched originals live on.
    ///
    /// The fence is invalidated first, so every waiting token stops being live
    /// even while registration holds the queue lock (`with_waiting`). Cleaning
    /// the list is best effort and never blocks navigation.
    pub fn withdraw(&self) {
        let _ = self.fence.invalidate();
        if let Ok(mut waiting) = self.waiting.try_lock() {
            Self::withdraw_waiting(&mut waiting);
        }
    }

    pub fn advance(&self, request: &AtomicU64, stop: &AtomicBool, next: u64) -> Result<(), String> {
        self.advance_with(stop, || {
            request.store(next, Ordering::Release);
            Ok(())
        })
    }

    /// Coordinate invalidating pending preparations with an outer request-gate chain.
    pub fn advance_with(
        &self,
        stop: &AtomicBool,
        commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let mut waiting = self
            .waiting
            .try_lock()
            .map_err(|_| "File-create admission is busy; try navigation again".to_owned())?;
        if stop.load(Ordering::Acquire) {
            return Err("The connection worker has stopped".into());
        }
        self.fence.invalidate().map_err(|error| error.to_string())?;
        Self::withdraw_waiting(&mut waiting);
        commit()
    }

    pub fn stop(&self, stop: &AtomicBool) {
        // Revocation and final dispatch admission share this atomic order, even
        // when registration holds the bookkeeping mutex. No UI-side wait.
        self.fence.close();
        stop.store(true, Ordering::Release);
        if let Ok(mut waiting) = self.waiting.try_lock() {
            Self::withdraw_waiting(&mut waiting);
        }
    }

    fn withdraw_waiting(waiting: &mut Vec<Admission>) {
        for admission in waiting.drain(..) {
            admission.withdraw();
        }
    }

    /// Register only atomics and bounded mailbox work under the admission gate.
    pub fn register<T>(
        &self,
        captured_request: u64,
        request: &AtomicU64,
        stop: &AtomicBool,
        enqueue: impl FnOnce(Admission) -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        let mut waiting = self
            .waiting
            .try_lock()
            .map_err(|_| BackendError::new(ErrorCode::Busy, "File-create admission is busy"))?;
        if stop.load(Ordering::Acquire) || request.load(Ordering::Acquire) != captured_request {
            return Err(error(
                ErrorCode::StaleRevision,
                "The captured file-create scope was withdrawn",
            ));
        }
        waiting.retain(Admission::is_waiting);
        if waiting.len() == MAX_WAITING {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "File-create preparation capacity is exhausted",
            ));
        }
        let admission = self.fence.admission()?;
        let ticket = enqueue(admission.clone())?;
        // Opportunistic bookkeeping only: the shared fence already prevents a
        // final admission after stop, including after this last stop read.
        if stop.load(Ordering::Acquire) {
            admission.withdraw();
        }
        waiting.push(admission);
        Ok(ticket)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_waiting<T>(&self, inspect: impl FnOnce(&[Admission]) -> T) -> T {
        inspect(&self.waiting.lock_or_recover())
    }
}

/// Shared runtime authority fence. Final dispatch admission and revocation are
/// RMWs on this same atomic, so a stop never needs to wait for a UI-side lock.
#[derive(Clone)]
pub struct AdmissionFence(Arc<AtomicU64>);
impl Default for AdmissionFence {
    fn default() -> Self {
        Self(Arc::new(AtomicU64::new(1)))
    }
}
impl AdmissionFence {
    pub fn admission(&self) -> Result<Admission, BackendError> {
        let generation = self.0.load(Ordering::Acquire);
        if generation == u64::MAX {
            return Err(withdrawn());
        }
        Ok(Admission {
            state: Arc::new(AtomicU8::new(WAITING)),
            fence: Some((self.clone(), generation)),
        })
    }
    pub fn invalidate(&self) -> Result<(), BackendError> {
        // Exhaustion closes the fence permanently; generations never wrap.
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |generation| {
                generation.checked_add(1)
            })
            .map(|_| ())
            .map_err(|_| withdrawn())
    }
    pub fn close(&self) {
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
    pub fn is_waiting(&self) -> bool {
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
    #[cfg(any(test, feature = "test-support"))]
    pub fn admit_for_test(&self) -> Result<(), BackendError> {
        self.admit()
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

pub use super::receipts::Progress;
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

#[derive(Default)]
struct Inner {
    active: Mutex<HashSet<BackendId>>,
    preparations: Mutex<Option<Pool>>,
    #[cfg(any(test, feature = "test-support"))]
    execute_reply: Mutex<Option<ExecuteReplyProbe>>,
}
/// At most eight running jobs, one per backend. No hidden queue or retry.
#[derive(Clone, Default)]
pub struct Coordinator(Arc<Inner>, Admissions);
impl Coordinator {
    pub fn ingress(&self) -> Admissions {
        self.1.clone()
    }

    pub fn withdraw(&self) {
        self.1.withdraw();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn probe_execute_reply(&self, probe: ExecuteReplyProbe) {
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
    #[cfg(any(test, feature = "test-support"))]
    pub fn create(
        &self,
        workspace: AcquiredDirectory,
        expected: ServiceId,
        parent_relative: String,
        name: String,
        admission: Admission,
    ) -> Result<Ticket, BackendError> {
        let backend = expected.backend.clone();
        self.create_with(backend, admission, move || {
            let captured = workspace
                .target
                .capture_file_directory(&expected, parent_relative)
                .map_err(remote_error)?;
            let prepared = captured
                .prepare(FileOperationId::generate()?, name)
                .map_err(remote_error)?;
            // Retain the whole acquired owner, not just its RemoteFiles clone.
            Ok((prepared, Some(workspace)))
        })
    }

    /// Explicit user-requested observation, never fresh execution. BackendOwner
    /// may have changed; the supplied control must still serve this exact backend.
    #[cfg(any(test, feature = "test-support"))]
    pub fn inspect(
        &self,
        intent: FileOperationIntent,
        inspect: impl FnOnce(&FileCreateOriginal) -> FileCreateOutcome + Send + 'static,
    ) -> Result<Ticket, BackendError> {
        let permit = self.reserve(intent.key.backend.clone())?;
        let original = FileCreateOriginal::from_intent(intent.clone())?;
        self.spawn(permit, move |ticket| {
            ticket.remember(intent);
            ticket.received(observation(inspect(&original)));
            Ok(())
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn create_with(
        &self,
        backend: BackendId,
        admission: Admission,
        prepare: impl FnOnce() -> Result<(PreparedFileCreate, Option<AcquiredDirectory>), BackendError>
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
                #[cfg(any(test, feature = "test-support"))]
                None,
            )
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_idle(&self) -> bool {
        self.0.active.lock().unwrap().is_empty()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_execution_slot(&self, backend: BackendId) -> Result<impl Drop, BackendError> {
        self.reserve(backend)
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

    #[cfg(any(test, feature = "test-support"))]
    fn spawn(
        &self,
        permit: Permit,
        run: impl FnOnce(&Ticket) -> Result<(), BackendError> + Send + 'static,
    ) -> Result<Ticket, BackendError> {
        let ticket = Ticket::pending();
        let completion = Completion(ticket.clone());
        spawn_blocking(move || {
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
#[cfg(any(test, feature = "test-support"))]
type ExecuteReplyProbe = Box<dyn FnOnce(&FileCreateObservation) + Send>;

/// Both creation entry points consume the prepared grant on this single path.
fn execute_prepared(
    ticket: &Ticket,
    backend: &BackendId,
    admission: &Admission,
    prepared: PreparedFileCreate,
    before_admit: impl FnOnce() -> Result<(), BackendError>,
    #[cfg(any(test, feature = "test-support"))] probe: Option<ExecuteReplyProbe>,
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
    #[cfg(any(test, feature = "test-support"))]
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
fn remote_error(failure: RequestError) -> BackendError {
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

use crate::create::PreparationPhase;
#[derive(Clone)]
pub struct PreparationProgress {
    pub phase: PreparationPhase,
    /// Evidence for display only, never authority to reconstruct a grant.
    pub authority: Option<FileOperationAuthority>,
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

/// One mailbox request. Drop withdraws admission if dispatch never started.
pub struct QueuedPreparation {
    parent: Option<String>,
    ticket: RootTicket,
}

impl QueuedPreparation {
    pub fn new(parent: String, admission: Admission) -> (Self, RootTicket) {
        let ticket = RootTicket {
            state: Arc::new(Mutex::new(PreparationState::Queued)),
            admission,
        };
        (
            Self {
                parent: Some(parent),
                ticket: ticket.clone(),
            },
            ticket,
        )
    }

    pub fn start(
        mut self,
        coordinator: &Coordinator,
        acquire: impl FnOnce() -> Result<(AcquiredDirectory, ServiceId), BackendError>,
    ) {
        let parent = self.parent.take().expect("consume queued capture once");
        let result = acquire().and_then(|(directory, daemon)| {
            coordinator.prepare_directory(&directory, daemon, parent, self.ticket.admission.clone())
        });
        *self.ticket.state.lock_or_recover() = match result {
            Ok(started) => PreparationState::Started(started),
            Err(error) => {
                self.ticket.admission.withdraw();
                PreparationState::Refused(error)
            }
        };
    }
}

impl Drop for QueuedPreparation {
    fn drop(&mut self) {
        if self.parent.is_some() {
            self.ticket.admission.withdraw();
            *self.ticket.state.lock_or_recover() = PreparationState::Refused(error(
                ErrorCode::StaleRevision,
                "The connection closed before directory capture started",
            ));
        }
    }
}

#[derive(Clone)]
pub struct RootTicket {
    state: Arc<Mutex<PreparationState>>,
    admission: Admission,
}

enum PreparationState {
    Queued,
    Started(PreparationTicket),
    Refused(BackendError),
}

impl RootTicket {
    /// Mailbox admission is not a live grant or a durable original.
    pub fn progress(&self) -> Result<Option<PreparationProgress>, BackendError> {
        match &*self.state.lock_or_recover() {
            PreparationState::Queued => Ok(None),
            PreparationState::Started(ticket) => Ok(Some(ticket.progress())),
            PreparationState::Refused(error) => Err(error.clone()),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn confirm(&self, name: String) -> Result<(), BackendError> {
        self.confirm_kind(name, FileCreateKind::File)
    }

    pub fn confirm_kind(&self, name: String, kind: FileCreateKind) -> Result<(), BackendError> {
        match &*self.state.lock_or_recover() {
            PreparationState::Queued => {
                Err(error(ErrorCode::Busy, "Directory capture has not started"))
            }
            PreparationState::Started(ticket) => ticket.confirm_kind(name, kind),
            PreparationState::Refused(error) => Err(error.clone()),
        }
    }

    pub fn withdraw(&self) -> bool {
        match &*self.state.lock_or_recover() {
            PreparationState::Started(ticket) => ticket.withdraw(),
            _ => self.admission.withdraw(),
        }
    }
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
    #[cfg(any(test, feature = "test-support"))]
    pub fn confirm(&self, name: String) -> Result<(), BackendError> {
        self.confirm_kind(name, FileCreateKind::File)
    }

    pub fn confirm_kind(&self, name: String, kind: FileCreateKind) -> Result<(), BackendError> {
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
    #[cfg(any(test, feature = "test-support"))]
    pub fn prepare_root(
        &self,
        workspace: &AcquiredDirectory,
        expected: ServiceId,
        admission: Admission,
    ) -> Result<PreparationTicket, BackendError> {
        self.prepare_root_for(workspace, expected, admission, CAPTURE_LIFETIME)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn prepare_root_for(
        &self,
        workspace: &AcquiredDirectory,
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
        workspace: &AcquiredDirectory,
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
        workspace: &AcquiredDirectory,
        expected: ServiceId,
        parent_relative: String,
        admission: Admission,
        lifetime: Duration,
    ) -> Result<PreparationTicket, BackendError> {
        let withdraw = WithdrawOnExit(admission.clone());
        admission.check()?;
        if workspace.target.workspace().backend != expected.backend {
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
    _permit: OwnedSemaphorePermit,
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
struct Pool {
    permits: Arc<Semaphore>,
    backends: Arc<Mutex<HashSet<BackendId>>>,
}
impl Pool {
    fn start() -> Result<Self, BackendError> {
        Ok(Self {
            permits: Arc::new(Semaphore::new(MAX_PREPARATIONS)),
            backends: Arc::new(Mutex::new(HashSet::new())),
        })
    }
    fn submit(
        &self,
        coordinator: Coordinator,
        workspace: &AcquiredDirectory,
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
                backend: workspace.target.workspace().backend.clone(),
            }),
        };
        drop(backends);
        spawn_blocking(move || {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| job.run()));
        });
        Ok(ticket)
    }
}
struct Job {
    coordinator: Coordinator,
    workspace: Option<AcquiredDirectory>,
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
            .target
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
                        .target
                        .workspace()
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
                .map_err(remote_error)?;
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
            #[cfg(any(test, feature = "test-support"))]
            let probe = self.coordinator.0.execute_reply.lock().unwrap().take();
            let result = execute_prepared(
                &execution,
                &self.expected.backend,
                &self.ticket.0.admission,
                prepared,
                || check_deadline(deadline),
                #[cfg(any(test, feature = "test-support"))]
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

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::{Duration, Instant},
    };

    use octarium_api::{
        BackendError, BackendId, ErrorCode, ServiceId, WorkspaceKey,
        files::operations::{FileCreateObservation, FileOperationId, FileOperationStatus},
    };
    use octarium_protocol::{OperationRequest, Outcome};
    use octarium_wire::files::create::{
        OPERATION_FILE_CREATE, WireFileCreateAction, WireFileCreateRequest,
    };

    use super::*;
    use crate::create::{
        PreparedFileCreate,
        test_requests::{
            ScriptedRequests, authority, backend, capture_reply, original_reply, receipt, service,
            workspace,
        },
    };

    mod admission {
        //! Final dispatch competes atomically with runtime revocation, without UI locks.
        use super::*;

        #[test]
        fn preparation_refusal_panic_and_reservation_refusal_withdraw_unused_admission() {
            let coordinator = Coordinator::default();
            for panic in [false, true] {
                let admission = Admission::default();
                let ticket = coordinator
                    .create_with(backend(), admission.clone(), move || {
                        if panic {
                            panic!("scripted preparation panic");
                        }
                        Err(BackendError::new(
                            ErrorCode::InvalidInput,
                            "scripted preparation refusal",
                        ))
                    })
                    .unwrap();
                let progress = finish(&ticket);
                assert_eq!(
                    progress.error.unwrap().code,
                    if panic {
                        ErrorCode::UnknownOutcome
                    } else {
                        ErrorCode::InvalidInput
                    }
                );
                assert!(!admission.is_waiting());
            }
            let permit = coordinator.hold_execution_slot(backend()).unwrap();
            let admission = Admission::default();
            let error = coordinator
                .create_with(backend(), admission.clone(), || {
                    panic!("busy reservation must not prepare")
                })
                .err()
                .unwrap();
            assert_eq!(error.code, ErrorCode::Busy);
            assert!(!admission.is_waiting());
            drop(permit);
        }

        #[test]
        fn revocation_after_preparation_never_executes_and_admission_first_keeps_original_custody()
        {
            for stop in [false, true] {
                let executes = Arc::new(AtomicUsize::new(0));
                let calls = executes.clone();
                let peer = peer(move |request| {
                    if request.name.as_str() != OPERATION_FILE_CREATE {
                        return None;
                    }
                    let request: WireFileCreateRequest =
                        serde_json::from_value(request.arguments.clone()).unwrap();
                    Some(match request.action {
                        WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
                        WireFileCreateAction::Execute { intent, .. } => {
                            calls.fetch_add(1, Ordering::SeqCst);
                            original_reply(&receipt(intent.to_api().unwrap()))
                        }
                        _ => panic!("no implicit inspection"),
                    })
                });
                let prepared = prepared(&peer);
                let fence = AdmissionFence::default();
                let admission = fence.admission().unwrap();
                if stop {
                    fence.close();
                } else {
                    fence.invalidate().unwrap();
                }
                assert_eq!(
                    admission.admit_for_test().unwrap_err().code,
                    ErrorCode::StaleRevision
                );
                drop(prepared);
            }

            let (entered, waiting) = mpsc::channel();
            let (release, released) = mpsc::channel();
            let released = Mutex::new(released);
            let executes = Arc::new(AtomicUsize::new(0));
            let calls = executes.clone();
            let peer = peer(move |request| {
                if request.name.as_str() != OPERATION_FILE_CREATE {
                    return None;
                }
                let request: WireFileCreateRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                Some(match request.action {
                    WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
                    WireFileCreateAction::Execute { intent, .. } => {
                        calls.fetch_add(1, Ordering::SeqCst);
                        entered.send(()).unwrap();
                        released.lock().unwrap().recv().unwrap();
                        original_reply(&receipt(intent.to_api().unwrap()))
                    }
                    _ => panic!("no replay"),
                })
            });
            let prepared = prepared(&peer);
            let coordinator = Coordinator::default();
            let fence = AdmissionFence::default();
            let admission = fence.admission().unwrap();
            let ticket = coordinator
                .create_with(backend(), admission.clone(), move || Ok((prepared, None)))
                .unwrap();
            waiting.recv_timeout(Duration::from_secs(2)).unwrap();
            fence.invalidate().unwrap();
            fence.close();
            assert!(!admission.withdraw());
            release.send(()).unwrap();
            let progress = finish(&ticket);
            assert!(progress.error.is_none());
            assert!(matches!(
                progress.observation,
                Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. })
            ));
            assert_eq!(executes.load(Ordering::SeqCst), 1);
            drop((coordinator, ticket));
        }
    }

    mod backends {
        //! Concurrent authenticated lanes share the coordinator, not custody identity.
        use super::*;

        fn prepared_at(peer: &ScriptedRequests, backend: &BackendId) -> PreparedFileCreate {
            peer.target(WorkspaceKey {
                backend: backend.clone(),
                workspace: workspace().workspace,
            })
            .capture_file_directory(
                &ServiceId {
                    backend: backend.clone(),
                    epoch: 7,
                },
                "alias".into(),
            )
            .unwrap()
            .prepare(FileOperationId::generate().unwrap(), "new.rs".into())
            .unwrap()
        }

        #[test]
        fn a_blocked_backend_does_not_block_or_mix_another_backend_original() {
            let coordinator = Coordinator::default();
            let a = BackendId::parse("daemon-a").unwrap();
            let b = BackendId::parse("daemon-b").unwrap();
            let (entered, waiting) = mpsc::channel();
            let (release, released) = mpsc::channel();
            let released = Mutex::new(released);
            let calls_a = Arc::new(AtomicUsize::new(0));
            let count_a = calls_a.clone();
            let peer_a = ScriptedRequests::new(a.clone(), move |request| {
                if request.name.as_str() != OPERATION_FILE_CREATE {
                    return None;
                }
                let request: WireFileCreateRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                Some(match request.action {
                    WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
                    WireFileCreateAction::Execute { intent, .. } => {
                        count_a.fetch_add(1, Ordering::SeqCst);
                        let receipt = receipt(intent.to_api().unwrap());
                        entered.send(receipt.intent.clone()).unwrap();
                        released.lock().unwrap().recv().unwrap();
                        original_reply(&receipt)
                    }
                    _ => panic!("unexpected A observation"),
                })
            });
            let calls_b = Arc::new(AtomicUsize::new(0));
            let count_b = calls_b.clone();
            let peer_b = ScriptedRequests::new(b.clone(), move |request| {
                if request.name.as_str() != OPERATION_FILE_CREATE {
                    return None;
                }
                let request: WireFileCreateRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                Some(match request.action {
                    WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
                    WireFileCreateAction::Execute { intent, .. } => {
                        count_b.fetch_add(1, Ordering::SeqCst);
                        original_reply(&receipt(intent.to_api().unwrap()))
                    }
                    _ => panic!("unexpected B observation"),
                })
            });
            let prepared = prepared_at(&peer_a, &a);
            let ticket_a = coordinator
                .create_with(a.clone(), Admission::default(), move || {
                    Ok((prepared, None))
                })
                .unwrap();
            let intent_a = waiting.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(
                matches!(coordinator.create_with(a.clone(), Admission::default(), || unreachable!()), Err(failure) if failure.code == ErrorCode::Busy)
            );
            let prepared = prepared_at(&peer_b, &b);
            let original_b = prepared.original().intent().clone();
            let ticket_b = coordinator
                .create_with(b.clone(), Admission::default(), move || {
                    Ok((prepared, None))
                })
                .unwrap();
            let result_b = finish(&ticket_b);
            assert!(result_b.error.is_none());
            assert_eq!(result_b.original, Some(original_b));
            assert!(
                matches!(result_b.observation, Some(FileCreateObservation::Record { record }) if record.intent.key.backend == b)
            );
            assert!(!ticket_a.progress().finished);
            release.send(()).unwrap();
            let result_a = finish(&ticket_a);
            assert!(result_a.error.is_none());
            assert_eq!(result_a.original, Some(intent_a));
            assert!(
                matches!(result_a.observation, Some(FileCreateObservation::Record { record }) if record.intent.key.backend == a)
            );
            assert_eq!(calls_a.load(Ordering::SeqCst), 1);
            assert_eq!(calls_b.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn an_inspection_on_a_foreign_backend_never_sends_the_original_key() {
            let a = BackendId::parse("daemon-a").unwrap();
            let b = BackendId::parse("daemon-b").unwrap();
            let peer_a = ScriptedRequests::new(a.clone(), |request| {
                if request.name.as_str() != OPERATION_FILE_CREATE {
                    return None;
                }
                let request: WireFileCreateRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                let WireFileCreateAction::Capture { scope, .. } = request.action else {
                    panic!("no Execute")
                };
                Some(capture_reply(scope))
            });
            let original = prepared_at(&peer_a, &a).original().intent().clone();
            let calls = Arc::new(AtomicUsize::new(0));
            let seen = calls.clone();
            let peer_b = ScriptedRequests::new(b, move |request| {
                if request.name.as_str() == OPERATION_FILE_CREATE {
                    seen.fetch_add(1, Ordering::SeqCst);
                    panic!("foreign backend must not receive the original key");
                }
                None
            });
            let coordinator = Coordinator::default();
            let requests_b = peer_b.requests.clone();
            let ticket = coordinator
                .inspect(original.clone(), move |original| {
                    original.inspect_on(&requests_b)
                })
                .unwrap();
            let progress = finish(&ticket);
            assert!(
                progress.error.is_none(),
                "the incompatible backend produces an unavailable outcome"
            );
            assert_eq!(progress.original, Some(original));
            assert!(matches!(
                progress.observation,
                Some(FileCreateObservation::Unknown { .. })
            ));
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }
    }

    mod preparation {
        //! A name is chosen only after the actual root grant has been captured.
        use super::*;

        mod boundaries {
            //! Bounded pre-name ownership, cancellation and original-only recovery.
            use super::*;

            #[test]
            fn preparation_capacity_is_separate_bounded_and_reclaimed_without_sending_execute() {
                let coordinator = Coordinator::default();
                let mut peers = vec![];
                let mut dirs = vec![];
                let mut leases = vec![];
                let mut tickets = vec![];
                for index in 0..MAX_ACTIVE + 1 {
                    let backend = BackendId::parse(format!("preparation-{index}")).unwrap();
                    let peer = ScriptedRequests::new(backend.clone(), |request| {
                        if request.name.as_str() != OPERATION_FILE_CREATE {
                            return None;
                        }
                        let request: WireFileCreateRequest =
                            serde_json::from_value(request.arguments.clone()).unwrap();
                        let WireFileCreateAction::Capture {
                            scope,
                            parent_relative,
                        } = request.action
                        else {
                            panic!("capacity / discovery never dispatches a create");
                        };
                        assert!(parent_relative.is_empty());
                        Some(capture_reply(scope))
                    });
                    let key = WorkspaceKey {
                        backend: backend.clone(),
                        workspace: workspace().workspace,
                    };
                    let (dir, lease) = peer.acquired(key, Arc::new(AtomicUsize::new(0)));
                    let expected = ServiceId {
                        backend: backend.clone(),
                        epoch: 7,
                    };
                    if index < MAX_ACTIVE {
                        let ticket = coordinator
                            .prepare_root(&dir, expected.clone(), Admission::default())
                            .unwrap();
                        ready(&ticket);
                        tickets.push(ticket);
                        let rejected = Admission::default();
                        assert_eq!(
                            coordinator
                                .prepare_root(&dir, expected, rejected.clone())
                                .err()
                                .unwrap()
                                .code,
                            ErrorCode::Busy
                        );
                        assert!(
                            !rejected.is_waiting(),
                            "failed admission cannot leak runtime waiting capacity"
                        );
                        assert!(
                            coordinator.hold_execution_slot(backend).is_ok(),
                            "naming holds no execution permit"
                        );
                    } else {
                        let rejected = Admission::default();
                        assert_eq!(
                            coordinator
                                .prepare_root(&dir, expected.clone(), rejected.clone())
                                .err()
                                .unwrap()
                                .code,
                            ErrorCode::Busy
                        );
                        assert!(!rejected.is_waiting());
                        tickets[0].withdraw();
                        finished(&tickets[0]);
                        let next = coordinator
                            .prepare_root(&dir, expected, Admission::default())
                            .unwrap();
                        ready(&next);
                        tickets.push(next);
                    }
                    peers.push(peer);
                    dirs.push(dir);
                    leases.push(lease);
                }
                for ticket in &tickets {
                    ticket.withdraw();
                    finished(ticket);
                }
                drop((dirs, leases, peers));
            }

            #[test]
            fn withdrawal_during_capture_and_observer_drop_never_retarget_or_execute() {
                let coordinator = Coordinator::default();
                let (entered, waiting) = mpsc::channel();
                let (release, released) = mpsc::channel();
                let released = Mutex::new(released);
                let peer = peer(move |request| {
                    if request.name.as_str() != OPERATION_FILE_CREATE {
                        return None;
                    }
                    let request: WireFileCreateRequest =
                        serde_json::from_value(request.arguments.clone()).unwrap();
                    let WireFileCreateAction::Capture { scope, .. } = request.action else {
                        panic!("withdrawn capture must not execute");
                    };
                    entered.send(()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                    Some(capture_reply(scope))
                });
                let (dir, _lease) = peer.acquired(workspace(), Arc::new(AtomicUsize::new(0)));
                let fence = AdmissionFence::default();
                let ticket = coordinator
                    .prepare_root(&dir, service(7), fence.admission().unwrap())
                    .unwrap();
                waiting.recv_timeout(Duration::from_secs(2)).unwrap();
                fence.close();
                release.send(()).unwrap();
                assert_eq!(
                    finished(&ticket).error.unwrap().code,
                    ErrorCode::StaleRevision
                );
                assert!(ticket.progress().authority.is_none());

                // An abandoned ticket is not an implicit cancellation. Its slot expires on
                // the worker; the last acquired Arc never gets dropped by the GUI observer.
                drop((dir, _lease, peer));
                let captures = Arc::new(AtomicUsize::new(0));
                let executes = Arc::new(AtomicUsize::new(0));
                let peer = counting_peer(captures.clone(), executes.clone());
                let (dir, lease) = peer.acquired(workspace(), Arc::new(AtomicUsize::new(0)));
                let weak = Arc::downgrade(&lease);
                let ticket = coordinator
                    .prepare_root_for(
                        &dir,
                        service(7),
                        Admission::default(),
                        Duration::from_millis(150),
                    )
                    .unwrap();
                ready(&ticket);
                drop((dir, lease, ticket, coordinator));
                let deadline = Instant::now() + Duration::from_secs(5);
                while weak.upgrade().is_some() {
                    assert!(
                        Instant::now() < deadline,
                        "worker must release an expired abandoned preparation"
                    );
                    std::thread::yield_now();
                }
                assert_eq!(captures.load(Ordering::SeqCst), 1);
                assert_eq!(executes.load(Ordering::SeqCst), 0);
            }

            #[test]
            fn lost_confirmation_reply_recovers_by_inspecting_the_original_never_recapturing() {
                let coordinator = Coordinator::default();
                let (entered, waiting) = mpsc::channel();
                let (release, released) = mpsc::channel();
                let released = Mutex::new(released);
                let captures = Arc::new(AtomicUsize::new(0));
                let executes = Arc::new(AtomicUsize::new(0));
                let count_captures = captures.clone();
                let count_executes = executes.clone();
                let peer = peer(move |request| {
                    if request.name.as_str() != OPERATION_FILE_CREATE {
                        return None;
                    }
                    let request: WireFileCreateRequest =
                        serde_json::from_value(request.arguments.clone()).unwrap();
                    Some(match request.action {
                        WireFileCreateAction::Capture { scope, .. } => {
                            count_captures.fetch_add(1, Ordering::SeqCst);
                            capture_reply(scope)
                        }
                        WireFileCreateAction::Execute { intent, .. } => {
                            count_executes.fetch_add(1, Ordering::SeqCst);
                            let receipt = receipt(intent.to_api().unwrap());
                            entered.send(receipt.clone()).unwrap();
                            released.lock().unwrap().recv().unwrap();
                            original_reply(&receipt)
                        }
                        _ => panic!("original lane never reconnects or replays"),
                    })
                });
                let (dir, _lease) = peer.acquired(workspace(), Arc::new(AtomicUsize::new(0)));
                let ticket = coordinator
                    .prepare_root(&dir, service(7), Admission::default())
                    .unwrap();
                ready(&ticket);
                ticket.confirm("original.rs".into()).unwrap();
                let receipt = waiting.recv_timeout(Duration::from_secs(2)).unwrap();
                let execution = ticket.progress().execution.unwrap();
                peer.disconnect("lost two-stage original reply");
                release.send(()).unwrap();
                let result = finish(&execution);
                assert!(result.error.is_none());
                assert!(matches!(
                    result.observation,
                    Some(FileCreateObservation::Unknown { .. })
                ));
                let original = result.original.unwrap();
                assert_eq!(original, receipt.intent);
                finished(&ticket);
                drop((dir, _lease, ticket, peer));

                let key = receipt.intent.key.clone();
                let expected = key.clone();
                let replacement = self::peer(move |request| {
                    if request.name.as_str() != OPERATION_FILE_CREATE {
                        return None;
                    }
                    let request: WireFileCreateRequest =
                        serde_json::from_value(request.arguments.clone()).unwrap();
                    let WireFileCreateAction::Inspect { key } = request.action else {
                        panic!("only original Inspect after restart");
                    };
                    assert_eq!(key.to_api().unwrap(), expected);
                    Some(original_reply(&receipt))
                });
                let replacement_requests = replacement.requests.clone();
                let result = finish(
                    &coordinator
                        .inspect(original, move |original| {
                            original.inspect_on(&replacement_requests)
                        })
                        .unwrap(),
                );
                assert!(result.error.is_none());
                assert!(matches!(
                    result.observation,
                    Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. })
                ));
                assert_eq!(captures.load(Ordering::SeqCst), 1);
                assert_eq!(executes.load(Ordering::SeqCst), 1);
            }
        }

        fn until(
            ticket: &PreparationTicket,
            predicate: impl Fn(&PreparationProgress) -> bool,
        ) -> PreparationProgress {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let progress = ticket.progress();
                if predicate(&progress) {
                    return progress;
                }
                assert!(
                    Instant::now() < deadline,
                    "preparation stalled at {:?}",
                    progress.phase
                );
                std::thread::yield_now();
            }
        }

        fn ready(ticket: &PreparationTicket) -> PreparationProgress {
            until(ticket, |progress| progress.phase == PreparationPhase::Ready)
        }

        fn finished(ticket: &PreparationTicket) -> PreparationProgress {
            until(ticket, |progress| {
                progress.phase == PreparationPhase::Finished
            })
        }

        fn counting_peer(
            captures: Arc<AtomicUsize>,
            executes: Arc<AtomicUsize>,
        ) -> ScriptedRequests {
            peer(move |request| {
                if request.name.as_str() != OPERATION_FILE_CREATE {
                    return None;
                }
                let request: WireFileCreateRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                Some(match request.action {
                    WireFileCreateAction::Capture {
                        scope,
                        parent_relative,
                    } => {
                        assert!(
                            parent_relative.is_empty(),
                            "compatibility root preparation remains explicit"
                        );
                        captures.fetch_add(1, Ordering::SeqCst);
                        capture_reply(scope)
                    }
                    WireFileCreateAction::Execute { intent, grant, .. } => {
                        assert_eq!(grant, 8, "confirmation must consume the original grant");
                        executes.fetch_add(1, Ordering::SeqCst);
                        original_reply(&receipt(intent.to_api().unwrap()))
                    }
                    _ => panic!("preparation never automatically inspects"),
                })
            })
        }

        #[test]
        fn invalid_name_and_executor_busy_keep_the_original_root_capture() {
            let coordinator = Coordinator::default();
            let captures = Arc::new(AtomicUsize::new(0));
            let executes = Arc::new(AtomicUsize::new(0));
            let peer = counting_peer(captures.clone(), executes.clone());
            let (dir, _lease) = peer.acquired(workspace(), Arc::new(AtomicUsize::new(0)));
            let ticket = coordinator
                .prepare_root(&dir, service(7), Admission::default())
                .unwrap();
            let initial = ready(&ticket);
            assert_eq!(initial.authority, Some(authority()));
            assert_eq!(captures.load(Ordering::SeqCst), 1);
            assert_eq!(executes.load(Ordering::SeqCst), 0);
            assert_eq!(
                ticket.confirm("x".repeat(256)).unwrap_err().code,
                ErrorCode::InvalidInput
            );
            ticket.confirm("../escape".into()).unwrap();
            let rejected = until(&ticket, |progress| {
                progress.phase == PreparationPhase::Ready && progress.error.is_some()
            });
            assert_eq!(rejected.error.unwrap().code, ErrorCode::InvalidInput);
            assert_eq!(rejected.authority, initial.authority);

            let busy = coordinator.hold_execution_slot(backend()).unwrap();
            ticket.confirm("chosen.rs".into()).unwrap();
            let rejected = until(&ticket, |progress| {
                progress.phase == PreparationPhase::Ready && progress.error.is_some()
            });
            assert_eq!(rejected.error.unwrap().code, ErrorCode::Busy);
            assert_eq!(
                rejected.ready_until, initial.ready_until,
                "Busy never renews a grant"
            );
            drop(busy);
            ticket.confirm("chosen.rs".into()).unwrap();
            let progress = finished(&ticket);
            assert!(progress.error.is_none());
            let execution = finish(&progress.execution.unwrap());
            assert!(execution.error.is_none());
            let original = execution.original.unwrap();
            assert_eq!(original.name, "chosen.rs");
            assert_eq!(original.authority, authority());
            assert_eq!(captures.load(Ordering::SeqCst), 1);
            assert_eq!(executes.load(Ordering::SeqCst), 1);
            assert!(ticket.confirm("second.rs".into()).is_err());
        }

        #[test]
        fn expiry_and_withdrawal_do_not_recapture_or_execute() {
            for expire in [false, true] {
                let coordinator = Coordinator::default();
                let captures = Arc::new(AtomicUsize::new(0));
                let executes = Arc::new(AtomicUsize::new(0));
                let peer = counting_peer(captures.clone(), executes.clone());
                let (dir, _lease) = peer.acquired(workspace(), Arc::new(AtomicUsize::new(0)));
                let ticket = coordinator
                    .prepare_root_for(
                        &dir,
                        service(7),
                        Admission::default(),
                        if expire {
                            Duration::from_millis(120)
                        } else {
                            Duration::from_secs(5)
                        },
                    )
                    .unwrap();
                ready(&ticket);
                if !expire {
                    assert!(ticket.withdraw());
                }
                let progress = finished(&ticket);
                assert_eq!(progress.error.unwrap().code, ErrorCode::StaleRevision);
                assert!(ticket.confirm("late.rs".into()).is_err());
                assert_eq!(captures.load(Ordering::SeqCst), 1);
                assert_eq!(executes.load(Ordering::SeqCst), 0);
                // The fixed pool remains reusable; no stale backend reservation leaks.
                let another = coordinator
                    .prepare_root(&dir, service(7), Admission::default())
                    .unwrap();
                ready(&another);
                another.withdraw();
                finished(&another);
            }
        }

        #[test]
        fn a_late_capture_reply_is_not_ready_and_never_starts_a_replacement_capture() {
            let coordinator = Coordinator::default();
            let (entered, waiting) = mpsc::channel();
            let (release, released) = mpsc::channel();
            let released = Mutex::new(released);
            let captures = Arc::new(AtomicUsize::new(0));
            let count = captures.clone();
            let peer = peer(move |request| {
                if request.name.as_str() != OPERATION_FILE_CREATE {
                    return None;
                }
                let request: WireFileCreateRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                Some(match request.action {
                    WireFileCreateAction::Capture { scope, .. } => {
                        count.fetch_add(1, Ordering::SeqCst);
                        entered.send(()).unwrap();
                        released.lock().unwrap().recv().unwrap();
                        capture_reply(scope)
                    }
                    _ => panic!("expired capture must never execute or inspect"),
                })
            });
            let (dir, _lease) = peer.acquired(workspace(), Arc::new(AtomicUsize::new(0)));
            let ticket = coordinator
                .prepare_root_for(&dir, service(7), Admission::default(), Duration::ZERO)
                .unwrap();
            waiting.recv_timeout(Duration::from_secs(2)).unwrap();
            release.send(()).unwrap();
            let progress = finished(&ticket);
            assert_eq!(progress.error.unwrap().code, ErrorCode::StaleRevision);
            assert!(progress.authority.is_none());
            assert!(progress.execution.is_none());
            assert_eq!(captures.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn admitted_confirmation_retains_workspace_and_original_after_form_owners_drop() {
            let coordinator = Coordinator::default();
            let (entered, waiting) = mpsc::channel();
            let (release, released) = mpsc::channel();
            let released = Mutex::new(released);
            let peer = peer(move |request| {
                if request.name.as_str() != OPERATION_FILE_CREATE {
                    return None;
                }
                let request: WireFileCreateRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                Some(match request.action {
                    WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
                    WireFileCreateAction::Execute { intent, .. } => {
                        entered.send(intent.to_api().unwrap()).unwrap();
                        released.lock().unwrap().recv().unwrap();
                        original_reply(&receipt(intent.to_api().unwrap()))
                    }
                    _ => panic!("no implicit inspection"),
                })
            });
            let (dir, lease) = peer.acquired(workspace(), Arc::new(AtomicUsize::new(0)));
            let weak = Arc::downgrade(&lease);
            let admission = Admission::default();
            let ticket = coordinator
                .prepare_root(&dir, service(7), admission.clone())
                .unwrap();
            ready(&ticket);
            ticket.confirm("retained.rs".into()).unwrap();
            let original = waiting.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(!ticket.withdraw());
            assert!(!admission.withdraw());
            let execution = ticket.progress().execution.unwrap();
            drop((dir, lease, ticket, coordinator));
            assert!(weak.upgrade().is_some());
            release.send(()).unwrap();
            let progress = finish(&execution);
            assert!(progress.error.is_none());
            assert_eq!(progress.original.unwrap(), original);
            let deadline = Instant::now() + Duration::from_secs(5);
            while weak.upgrade().is_some() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            assert!(matches!(
                progress.observation,
                Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. })
            ));
        }

        #[test]
        fn frozen_selected_parent_is_captured_once_before_name_only_confirmation() {
            let coordinator = Coordinator::default();
            let captures = Arc::new(AtomicUsize::new(0));
            let executes = Arc::new(AtomicUsize::new(0));
            let capture_count = captures.clone();
            let execute_count = executes.clone();
            let peer = peer(move |request| {
                if request.name.as_str() != OPERATION_FILE_CREATE {
                    return None;
                }
                let request: WireFileCreateRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                Some(match request.action {
                    WireFileCreateAction::Capture {
                        scope,
                        parent_relative,
                    } => {
                        assert_eq!(parent_relative, "src/linked-folder");
                        capture_count.fetch_add(1, Ordering::SeqCst);
                        capture_reply(scope)
                    }
                    WireFileCreateAction::Execute { intent, grant, .. } => {
                        assert_eq!(grant, 8);
                        assert_eq!(intent.name, " untouched .rs ");
                        execute_count.fetch_add(1, Ordering::SeqCst);
                        original_reply(&receipt(intent.to_api().unwrap()))
                    }
                    _ => panic!("no automatic recovery or recapture"),
                })
            });
            let (dir, _lease) = peer.acquired(workspace(), Arc::new(AtomicUsize::new(0)));
            let ticket = coordinator
                .prepare_directory(
                    &dir,
                    service(7),
                    "src/linked-folder".into(),
                    Admission::default(),
                )
                .unwrap();
            ready(&ticket);
            assert_eq!(captures.load(Ordering::SeqCst), 1);
            assert_eq!(executes.load(Ordering::SeqCst), 0);
            ticket.confirm(" untouched .rs ".into()).unwrap();
            assert!(ticket.confirm("replacement".into()).is_err());
            finished(&ticket);
            assert_eq!(captures.load(Ordering::SeqCst), 1);
            assert_eq!(executes.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn outcome_detail_is_nonempty_and_truncated_at_a_character_boundary() {
        assert_eq!(bounded_detail("好".repeat(2000)).len(), 4095);
        assert!(!bounded_detail(String::new()).is_empty());
    }

    #[test]
    fn stop_and_navigation_first_refuse_final_admission_and_exhaustion_never_wraps() {
        for stop in [false, true] {
            let fence = AdmissionFence::default();
            let admission = fence.admission().unwrap();
            // Force the vulnerable interleaving: the per-request token CAS won,
            // but the final shared fence CAS has not occurred yet.
            admission
                .state
                .compare_exchange(WAITING, ADMITTED, Ordering::AcqRel, Ordering::Acquire)
                .unwrap();
            if stop {
                fence.close();
            } else {
                fence.invalidate().unwrap();
            }
            let (original, generation) = admission.fence.as_ref().unwrap();
            assert!(
                original
                    .0
                    .compare_exchange(
                        *generation,
                        *generation,
                        Ordering::AcqRel,
                        Ordering::Acquire
                    )
                    .is_err()
            );
            let old = Admission {
                state: Arc::new(AtomicU8::new(WAITING)),
                fence: admission.fence.clone(),
            };
            assert_eq!(old.admit().unwrap_err().code, ErrorCode::StaleRevision);
            assert_eq!(old.state.load(Ordering::Acquire), WITHDRAWN);
            if stop {
                assert_eq!(
                    fence.admission().err().unwrap().code,
                    ErrorCode::StaleRevision
                );
            } else {
                fence.admission().unwrap().admit().unwrap();
            }
        }
        let fence = AdmissionFence::default();
        fence.0.store(u64::MAX - 1, Ordering::Release);
        let last = fence.admission().unwrap();
        fence.invalidate().unwrap();
        assert!(last.admit().is_err());
        assert!(fence.invalidate().is_err());
        assert!(fence.admission().is_err());
        assert_eq!(fence.0.load(Ordering::Acquire), u64::MAX);
    }

    fn peer(
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> ScriptedRequests {
        ScriptedRequests::new(backend(), operations)
    }

    fn prepared(peer: &ScriptedRequests) -> PreparedFileCreate {
        peer.target(workspace())
            .capture_file_directory(&service(7), "alias".into())
            .unwrap()
            .prepare(FileOperationId::generate().unwrap(), "new.rs".into())
            .unwrap()
    }

    fn finish(ticket: &Ticket) -> Progress {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let progress = ticket.progress();
            if progress.finished {
                return progress;
            }
            assert!(
                Instant::now() < deadline,
                "file-create executor did not finish"
            );
            std::thread::yield_now();
        }
    }

    fn wait_idle(coordinator: &Coordinator) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if coordinator.is_idle() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "file-create owner did not release admission"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn withdrawal_before_dispatch_prevents_execute_and_consumption_cannot_be_reused() {
        let coordinator = Coordinator::default();
        let withdrawn = Admission::default();
        assert!(withdrawn.withdraw());
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        assert!(
            coordinator
                .create_with(backend(), withdrawn, move || {
                    seen.fetch_add(1, Ordering::SeqCst);
                    unreachable!()
                })
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let peer = peer(move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let request: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            let WireFileCreateAction::Capture { scope, .. } = request.action else {
                panic!("withdrawn original executed")
            };
            Some(capture_reply(scope))
        });
        let original = prepared(&peer);
        let gate = Admission::default();
        let admitted = gate.clone();
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let ticket = coordinator
            .create_with(backend(), gate, move || {
                entered.send(()).unwrap();
                released.recv().unwrap();
                Ok((original, None))
            })
            .unwrap();
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(admitted.withdraw());
        release.send(()).unwrap();
        assert_eq!(
            finish(&ticket).error.unwrap().code,
            ErrorCode::StaleRevision
        );
    }

    #[test]
    fn lost_reply_can_only_inspect_the_exact_in_memory_original() {
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let executes = Arc::new(AtomicUsize::new(0));
        let count = executes.clone();
        let peer = peer(move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let request: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            Some(match request.action {
                WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
                WireFileCreateAction::Execute { intent, .. } => {
                    count.fetch_add(1, Ordering::SeqCst);
                    let receipt = receipt(intent.to_api().unwrap());
                    entered.send(receipt.clone()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                    original_reply(&receipt)
                }
                _ => panic!("original lane must neither inspect nor replay"),
            })
        });
        let prepared = prepared(&peer);
        let coordinator = Coordinator::default();
        let ticket = coordinator
            .create_with(backend(), Admission::default(), move || {
                Ok((prepared, None))
            })
            .unwrap();
        let receipt = waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        peer.disconnect("lost original reply");
        release.send(()).unwrap();
        let progress = finish(&ticket);
        assert!(
            progress.error.is_none(),
            "Unknown is a durably recorded observation, not a forged refusal"
        );
        let intent = progress.original.unwrap();
        assert_eq!(intent, receipt.intent);
        assert!(matches!(
            progress.observation,
            Some(FileCreateObservation::Unknown { .. })
        ));
        drop((ticket, peer));

        let key = receipt.intent.key.clone();
        let inspections = Arc::new(AtomicUsize::new(0));
        let count = inspections.clone();
        let replacement = self::peer(move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let request: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            let WireFileCreateAction::Inspect { key: found } = request.action else {
                panic!("restart can only Inspect")
            };
            assert_eq!(found.to_api().unwrap(), key);
            count.fetch_add(1, Ordering::SeqCst);
            Some(original_reply(&receipt))
        });
        for _ in 0..2 {
            let requests = replacement.requests.clone();
            let ticket = coordinator
                .inspect(intent.clone(), move |original| {
                    original.inspect_on(&requests)
                })
                .unwrap();
            let progress = finish(&ticket);
            assert!(progress.error.is_none());
            assert!(matches!(
                progress.observation,
                Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. })
            ));
        }
        assert_eq!(inspections.load(Ordering::SeqCst), 2);
        assert_eq!(executes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn bounds_are_fail_closed_and_an_executor_panic_settles_without_leaking_admission() {
        let coordinator = Coordinator::default();
        let mut permits = vec![];
        for index in 0..MAX_ACTIVE {
            permits.push(
                coordinator
                    .hold_execution_slot(BackendId::parse(format!("b-{index}")).unwrap())
                    .unwrap(),
            );
        }
        assert!(
            matches!(coordinator.hold_execution_slot(BackendId::parse("b-0").unwrap()), Err(failure) if failure.code == ErrorCode::Busy)
        );
        assert!(
            matches!(coordinator.hold_execution_slot(BackendId::parse("ninth").unwrap()), Err(failure) if failure.code == ErrorCode::Busy)
        );
        drop(permits);
        let ticket = coordinator
            .create_with(
                BackendId::parse("b-0").unwrap(),
                Admission::default(),
                || panic!("scripted executor loss"),
            )
            .unwrap();
        let progress = finish(&ticket);
        assert_eq!(progress.error.unwrap().code, ErrorCode::UnknownOutcome);
        wait_idle(&coordinator);
        drop(
            coordinator
                .hold_execution_slot(BackendId::parse("b-0").unwrap())
                .unwrap(),
        );
    }

    #[test]
    fn admitted_creation_retains_the_acquired_workspace_and_outlives_ui_owners() {
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let releases = Arc::new(AtomicUsize::new(0));
        let peer = peer(move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let request: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            Some(match request.action {
                WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
                WireFileCreateAction::Execute { intent, .. } => {
                    entered.send(()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                    original_reply(&receipt(intent.to_api().unwrap()))
                }
                _ => panic!("unexpected recovery"),
            })
        });
        let (acquired, lease) = peer.acquired(workspace(), releases.clone());
        let weak = Arc::downgrade(&lease);
        let coordinator = Coordinator::default();
        let admission = Admission::default();
        let ticket = coordinator
            .create(
                acquired,
                service(7),
                "alias".into(),
                "new.rs".into(),
                admission.clone(),
            )
            .unwrap();
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            !admission.withdraw(),
            "withdrawal cannot cancel accepted original custody"
        );
        drop((lease, coordinator));
        assert!(
            weak.upgrade().is_some(),
            "acquired owner must survive the UI owner"
        );
        assert_eq!(releases.load(Ordering::SeqCst), 0);
        release.send(()).unwrap();
        let progress = finish(&ticket);
        assert!(
            matches!(progress.observation, Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. }))
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while weak.upgrade().is_some() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }
}
