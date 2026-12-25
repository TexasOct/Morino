//! Syntax resources and incremental parsing off the UI thread.
//!
//! [`SyntaxService`] owns the accepted [`ResourceRegistry`] and the only parser
//! checkpoints, on its worker thread. The UI holds cloneable catalog/status
//! snapshots and typed resource actions; a [`SyntaxBinding`] carries exactly one
//! source and publishes a result only for the newest attempted edit revision, the
//! binding's incarnation, its canonical language and the accepted syntax
//! allocation/revision. Closing cancels the worker's work independently of
//! command admission, and a theme change never reaches the parser:
//! [`SyntaxBinding::paint`] re-projects accepted scopes.
//!
//! Admission is bounded by ownership, not by deltas: every **admitted** source
//! generation carries a lease that stays counted until the last holder (queued
//! command, worker pending/last, checkpoint, accepted update, active parse) drops
//! it; the caller's retry/raw input is caller-owned and outside this quota. Every
//! live binding carries a binding lease held by the foreground binding and the
//! worker state alike. Resource action receipts are reserved before admission,
//! claimed by request ID, and an abnormal worker exit turns unresolved requests
//! into `Unknown`.
//!
//! Attempted intent and admitted parse identity are kept apart: every attempt
//! advances the source fence, but only a successful send takes the admitted
//! revision, so a worker-lost terminal can never describe a parse that was never
//! admitted.
//!
//! The facade below keeps the shared handles and budgets; [`acceptance`] owns
//! identity and fences, [`binding`] one buffer's state machine, [`catalog`] the
//! accepted readers, [`mailbox`] worker results, [`admission`] the quota leases
//! and [`worker`] the worker itself.

mod acceptance;
mod admission;
mod binding;
mod catalog;
mod mailbox;
mod worker;

use std::{
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, TryLockError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
};

pub use acceptance::{
    AcceptanceContext, AcceptedHighlight, AcceptedUpdate, ParseFailure, ParseUpdate, ScopeView,
    SourceKey, StaleAcceptance, SyntaxGeneration, WorkerLost,
};
pub use admission::SyntaxAdmissionError;
pub use binding::SyntaxBinding;
pub use catalog::{CatalogRead, CatalogSnapshot, SyntaxAppearance};
pub use mailbox::{ResourceOutcome, SyntaxDiagnostic};

use self::{
    admission::{BindingTicket, admission_error, reserve_binding},
    mailbox::Mailbox,
    worker::{Command, Worker},
};

/// The resource owner and parser worker handle. Clones share one worker; the
/// worker thread ends only after every sender (service clones, live bindings and
/// registered highlighter factories) is dropped.
#[derive(Clone)]
pub struct SyntaxService {
    commands: SyncSender<Command>,
    output: Arc<Mutex<Mailbox>>,
    alive: Arc<AtomicBool>,
    live: Arc<AtomicUsize>,
    retained_total: Arc<AtomicUsize>,
    next_binding: Arc<AtomicU64>,
    next_request: Arc<AtomicU64>,
}

impl SyntaxService {
    /// Starts the worker, which builds the bundled resources and accepts
    /// `directory` (the production `syntax-resources` child) before any parse.
    /// A missing or invalid directory keeps the bundled assets and reports
    /// diagnostics through [`Self::catalog`].
    pub fn start(directory: PathBuf) -> Result<Self, String> {
        let (commands, receiver) = mpsc::sync_channel(COMMAND_QUEUE);
        let output = Arc::new(Mutex::new(Mailbox::default()));
        let alive = Arc::new(AtomicBool::new(true));
        let worker_output = output.clone();
        let worker_alive = alive.clone();
        thread::Builder::new()
            .name("morino-nsh-syntax".into())
            .spawn(move || Worker::new(directory, receiver, worker_output, worker_alive).run())
            .map_err(|error| format!("syntax worker did not start: {error}"))?;
        Ok(Self {
            commands,
            output,
            alive,
            live: Arc::new(AtomicUsize::new(0)),
            retained_total: Arc::new(AtomicUsize::new(0)),
            next_binding: Arc::new(AtomicU64::new(1)),
            next_request: Arc::new(AtomicU64::new(1)),
        })
    }

    /// The accepted catalog, or why it cannot be read right now. A momentarily
    /// busy mailbox and a not-yet-published bootstrap state are `Pending`, not
    /// terminal: the requested range must not be reported current in that case.
    /// A failed bootstrap **or a worker that died before publishing** is
    /// `Unavailable`, so a first-catalog worker loss can never stay `Pending`.
    pub fn catalog_state(&self) -> CatalogRead {
        let alive = self.alive.load(Ordering::Acquire);
        match self.output.try_lock() {
            Ok(mailbox) => mailbox.catalog_read(alive),
            // A busy (or momentarily poisoned) mailbox is never evidence that no
            // catalog exists: keep it retryable regardless of worker liveness.
            Err(TryLockError::WouldBlock) => CatalogRead::Pending,
            Err(TryLockError::Poisoned(poison)) => poison.into_inner().catalog_read(alive),
        }
    }

    /// Whether the parser worker is still running. A consumer uses this to tell
    /// a transient busy/pending read from a terminal worker loss.
    pub fn worker_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Claims the terminal receipt of exactly `request`. `None` while the action
    /// is still pending (or the mailbox is momentarily busy): retry later. The
    /// alive check, the pending→`Unknown` conversion and the take happen under
    /// one mailbox guard, so an admission rollback cannot leave an orphan
    /// receipt. A receipt is delivered at most once; after an abnormal worker
    /// exit an unresolved request becomes `Unknown` (never a fabricated success,
    /// never an automatic replay).
    pub fn claim(&self, request: u64) -> Option<ResourceOutcome> {
        let mut mailbox = self.output.try_lock().ok()?;
        mailbox.claim(request, &self.alive)
    }

    /// Pops one observable diagnostic, oldest first.
    pub fn diagnostic(&self) -> Option<SyntaxDiagnostic> {
        self.output.try_lock().ok()?.pop_diagnostic()
    }

    /// Records a consumer-side admission failure so a plain fallback is
    /// observable rather than swallowed.
    pub fn note_admission_failure(&self, binding: u64, error: String) {
        self.push_diagnostic(SyntaxDiagnostic::Admission { binding, error });
    }

    /// Why the bundled resources could not be built at all; parsing is then
    /// unavailable and every binding stays plain.
    pub fn bootstrap_error(&self) -> Option<String> {
        self.output.try_lock().ok()?.bootstrap_error()
    }

    /// Live bindings currently holding a binding lease.
    pub fn live_bindings(&self) -> usize {
        self.live.load(Ordering::Relaxed)
    }

    /// Logical source payload currently leased by the service (each submitted
    /// generation counted once until its last holder drops it).
    pub fn retained_source(&self) -> usize {
        self.retained_total.load(Ordering::Relaxed)
    }

    /// Explicit reload of the accepted resource directory, retrying resources
    /// whose last candidate failed. Returns the request ID whose receipt must be
    /// claimed; admission is refused instead of dropping a receipt.
    pub fn reload(&self) -> Result<u64, SyntaxAdmissionError> {
        self.admit_resource(|request| Command::Reload { request })
    }

    /// Imports one `.sublime-syntax`/`.tmTheme` file into the resource directory
    /// on the worker, then reloads. The accepted registry stays intact until the
    /// candidate validates.
    pub fn import(&self, source: PathBuf) -> Result<u64, SyntaxAdmissionError> {
        self.admit_resource(|request| Command::Import { request, source })
    }

    /// Opens one buffer leaf. The binding is admitted off the UI thread and owns
    /// its own cancellation. The worker state holds a clone of the same binding
    /// lease, so a not-yet-processed open cannot inflate `live_bindings`.
    pub fn open(
        &self,
        key: SourceKey,
        language: String,
    ) -> Result<SyntaxBinding, SyntaxAdmissionError> {
        let lease: BindingTicket = reserve_binding(&self.live)?;
        let id = self.next_binding.fetch_add(1, Ordering::Relaxed);
        let latest = Arc::new(AtomicU64::new(0));
        let admitted = Arc::new(AtomicU64::new(0));
        let accepted = Arc::new((Mutex::new(None), Condvar::new()));
        let cancelled = Arc::new(AtomicBool::new(false));
        self.commands
            .try_send(Command::Open {
                id,
                key: key.clone(),
                language: language.clone(),
                latest: latest.clone(),
                accepted: accepted.clone(),
                cancelled: cancelled.clone(),
                lease: lease.clone(),
            })
            .map_err(admission_error)?;
        Ok(SyntaxBinding {
            id,
            key,
            language,
            latest,
            admitted,
            accepted,
            lost: Mutex::new(None),
            cancelled,
            alive: self.alive.clone(),
            lease,
            retained_total: self.retained_total.clone(),
            next_revision: 1,
            commands: self.commands.clone(),
        })
    }

    fn admit_resource(
        &self,
        command: impl FnOnce(u64) -> Command,
    ) -> Result<u64, SyntaxAdmissionError> {
        // One mailbox guard linearizes capacity reservation, pending registration,
        // the alive check and the nonblocking send: a concurrent claim can never
        // convert this reservation before the send outcome is known.
        let mut mailbox = self
            .output
            .try_lock()
            .map_err(|_| SyntaxAdmissionError::Backpressured("syntax mailbox is busy".into()))?;
        if !self.alive.load(Ordering::Acquire) {
            return Err(SyntaxAdmissionError::WorkerUnavailable(
                "syntax worker has stopped".into(),
            ));
        }
        let request =
            mailbox.reserve_receipt(|| self.next_request.fetch_add(1, Ordering::Relaxed))?;
        match self.commands.try_send(command(request)) {
            Ok(()) => Ok(request),
            Err(error) => {
                // Remove exactly this reservation; never touch a published result.
                mailbox.rollback_receipt(request);
                Err(admission_error(error))
            }
        }
    }

    fn push_diagnostic(&self, diagnostic: SyntaxDiagnostic) {
        let mut mailbox = self
            .output
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        mailbox.push_diagnostic(diagnostic);
    }
}

const COMMAND_QUEUE: usize = 32;
/// Live bindings per service. The binding lease returns the slot only when the
/// foreground binding and the worker state have both dropped it.
const LIVE_BINDINGS: usize = 64;
/// Logical source payload leased across all retained generations: at most 16
/// unreleased 1 MiB generations, the 17th is refused; `submit` reserves each
/// generation's full length, not a delta. This is a payload budget, not an RSS
/// claim. A checkpoint keeps the lease of the generation its lines came from,
/// but the original parser reuses `Rc<Line>` checkpoints from earlier
/// generations; those antecedent allocations are not separately metered and
/// this budget does not prove every ancestor holder is tracked. The honest
/// envelope is at most one checkpoint per live binding, its line-text partition
/// bounded by one counted generation, with grammar-dependent scope runs and
/// `ParseState` outside the byte budget.
const RETAINED_SOURCE: usize = 16 * 1024 * 1024;

#[cfg(test)]
mod tests;
