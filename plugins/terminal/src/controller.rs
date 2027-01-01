//! Explicit launch/attach custody for one NSH terminal observation.
//!
//! The worker owns the parser, the daemon PTY handle and every blocking call. A
//! mounted view owns an observation, never the daemon process: releasing it
//! detaches, while Close is the only operation that asks the daemon to end it.
//! Launch, attach and close publish the original outcome verbatim, and every
//! request is fenced by the generation of the source it was admitted for.
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use morino_api::{BackendError, WorkspaceKey, terminal_agents::TerminalAgentSnapshot};
use morino_domain::workspace::WorkspaceTerminalId;

use crate::termini::Stream;
use crate::{
    frame::TerminalFrame,
    images::Store,
    memory::{ControllerMemory, GridMemory},
    pty::{ProgramStatus, PtyOpener},
    runtime::{TerminalRuntime, TerminalSize},
    settlement::StartSettlement,
};

mod control;
mod lifecycle;
mod observation;
mod operation;
mod pointer;
pub use pointer::{PointerClaimError, PointerEffect, PointerLease, RemotePointer};
mod runtime;
#[cfg(test)]
mod tests;
mod wait;

use morino_sync::PoisonExt;
use operation::Completion;
pub use operation::{AppliedResult, OperationId};
use runtime::Runtime;
use tokio::sync::mpsc::{self, error::TrySendError};

use self::lifecycle::ClosePending;

/// Bounded command queue; a saturated queue rejects instead of blocking the UI.
const COMMAND_QUEUE: usize = 16;
/// One coalescing publication turn.
const TURN: Duration = Duration::from_millis(16);
/// Bounded off-thread close settlement; the original handle survives a timeout.
const CLOSE_GRACE: Duration = Duration::from_secs(5);

/// One terminal's identity inside an acquired workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalScope {
    workspace: WorkspaceKey,
    root: PathBuf,
    terminal: WorkspaceTerminalId,
}

impl TerminalScope {
    pub fn new(workspace: WorkspaceKey, root: PathBuf, terminal: WorkspaceTerminalId) -> Self {
        Self {
            workspace,
            root,
            terminal,
        }
    }

    pub fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn terminal(&self) -> &WorkspaceTerminalId {
        &self.terminal
    }
}

/// The observation state of one terminal, never the daemon process state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalState {
    /// No launch or attach was requested.
    Idle,
    /// Custody exists and the admitted factory is still running.
    Launching,
    /// The parser observes daemon output.
    Running,
    /// The daemon reported the process exited; the observation is still held.
    Exited,
    /// An explicit close is settling.
    Closing,
    /// The explicit close settled and the daemon process was confirmed closed.
    Closed,
    /// A close was attempted but its real outcome is a failure or unknown; the
    /// daemon process may still run, so this is never reported as `Closed`.
    CloseFailed,
    /// Launch, observation or close failed.
    Failed,
}

/// An admitted launch, attach or close whose receipt is retained verbatim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalReceiptKind {
    Launch,
    Attach,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalReceipt {
    pub kind: TerminalReceiptKind,
    pub request: u64,
    pub generation: u64,
    pub result: Result<(), String>,
}

/// The latest immutable observation published to the native view.
#[derive(Clone)]
pub struct TerminalView {
    pub generation: u64,
    /// Advances once per captured frame; the view applies newer frames only.
    pub sequence: u64,
    pub state: TerminalState,
    pub detail: Option<String>,
    pub no_process: bool,
    pub title: String,
    pub agent: Option<Arc<TerminalAgentSnapshot>>,
    pub program_status: Option<ProgramStatus>,
    /// Last observed native selection, independent of live agent metadata.
    /// `None` is unobserved; `Some(None)` is an explicit clear.
    pub resume_selection: Option<Option<String>>,
    pub size: TerminalSize,
    pub exit: Option<u32>,
    pub frame: Option<Arc<TerminalFrame>>,
    /// Requested `[foreground, background]` the frame palette resolves against.
    pub colors: [[u8; 3]; 2],
    /// Latest OSC 52 write: serial (never reused) and bounded text.
    pub clipboard: Option<(u64, String)>,
    /// Owner value: a new launch/attach observation is admissible right now.
    pub can_start: bool,
    /// Whether this observing connection owns explicit terminal focus and resize custody.
    pub focus_owned: bool,
}

enum Command {
    Launch {
        request: u64,
        scope: TerminalScope,
        opener: PtyOpener,
        initial_size: TerminalSize,
    },
    Attach {
        request: u64,
        scope: TerminalScope,
        opener: PtyOpener,
        terminal: u64,
    },
    Write {
        generation: u64,
        bytes: Vec<u8>,
        /// Real apply outcome, reported after the runtime actually accepted it.
        applied: Completion,
    },
    Resize {
        generation: u64,
        size: TerminalSize,
        applied: Completion,
    },
    Focus {
        generation: u64,
        size: Option<TerminalSize>,
        applied: Completion,
    },
    Select {
        generation: u64,
        start: (i32, u16),
        end: (i32, u16),
        block: bool,
        applied: Completion,
    },
    Clear {
        generation: u64,
        applied: Completion,
    },
    Scroll {
        generation: u64,
        delta: i32,
        applied: Completion,
    },
    Close {
        request: u64,
        generation: u64,
    },
    Snapshot,
    Dispose,
}

/// A non-blocking handle. Cloned handles share one worker; dropping all of them
/// detaches without closing the daemon process.
pub struct TerminalController {
    inner: Arc<Inner>,
}

/// Admission metadata shared by the controller and its worker. Locked only for
/// bookkeeping; `try_send` inside the same critical section linearizes admission
/// with dispose without ever blocking on IO or on the queue being full.
#[derive(Debug, Default)]
struct Admission {
    /// No new command is admitted; commands already accepted still run in FIFO.
    stopped: bool,
    /// The single launch/attach entry was consumed; a second one is refused.
    entry_used: bool,
}

struct Inner {
    images: Arc<Store>,
    termini: Option<Arc<Stream>>,
    pointer: Arc<Mutex<pointer::Custody>>,
    commands: mpsc::Sender<Command>,
    view: Arc<Mutex<Option<Arc<TerminalView>>>>,
    receipts: Arc<Mutex<TerminalReceipts>>,
    generation: Arc<AtomicU64>,
    admission: Arc<Mutex<Admission>>,
    /// A completed explicit close is final; a later request cannot overwrite it.
    closed: Arc<AtomicBool>,
    display_active: Arc<AtomicBool>,
    recapture: Arc<AtomicBool>,
    latest_opener: Arc<Mutex<Option<PtyOpener>>>,

    colors: Arc<Mutex<Option<[[u8; 3]; 2]>>>,
}

/// The original launch/attach result and the close result are separate slots, so
/// a close admitted in the same turn can never overwrite an unobserved launch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalReceipts {
    pub terminal: Option<TerminalReceipt>,
    pub close: Option<TerminalReceipt>,
}

impl Clone for TerminalController {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Owner release stops admission only. The worker keeps any accepted launch
        // or close custody alive until it really settles, then detaches.
        let mut admission = self.admission.lock_or_recover();
        admission.stopped = true;
        // Independent of queue capacity: the worker reads the shared flag each turn.
        let _ = self.commands.try_send(Command::Dispose);
    }
}

impl TerminalController {
    pub fn start() -> std::io::Result<Self> {
        let (commands, queue) = mpsc::channel(COMMAND_QUEUE);
        let view = Arc::new(Mutex::new(None));
        let receipts = Arc::new(Mutex::new(TerminalReceipts::default()));
        let generation = Arc::new(AtomicU64::new(0));
        let admission = Arc::new(Mutex::new(Admission::default()));
        let closed = Arc::new(AtomicBool::new(false));
        let display_active = Arc::new(AtomicBool::new(true));
        let worker_display = display_active.clone();
        let recapture = Arc::new(AtomicBool::new(false));
        let worker_recapture = recapture.clone();
        let colors = Arc::new(Mutex::new(None));
        let worker_colors = colors.clone();
        let pointer = Arc::new(Mutex::new(pointer::Custody::default()));
        let worker_pointer = pointer.clone();
        let images = Arc::new(Store::default());
        let worker_images = images.clone();
        // The view's byte feed, independent of the Termini projection.
        let termini = Some(Arc::new(Stream::default()));
        let worker_termini = termini.clone();
        let memory = crate::memory::register();
        let worker_memory = memory.clone();
        let worker_view = view.clone();
        let worker_receipts = receipts.clone();
        let worker_generation = generation.clone();
        let worker_admission = admission.clone();
        let worker_closed = closed.clone();
        crate::executor::runtime().spawn(async move {
            Worker {
                images: worker_images,
                pointer: worker_pointer,
                termini: worker_termini,
                commands: queue,
                view: worker_view,
                receipts: worker_receipts,
                generation: worker_generation,
                admission: worker_admission,
                closed: worker_closed,
                display_active: worker_display,
                recapture: worker_recapture,
                memory: worker_memory,
                requested_colors: worker_colors,
                capture_pending: false,
                state: TerminalState::Idle,
                focus_owned: true,
                detail: None,
                no_process: false,
                title: String::new(),
                clipboard: None,
                agent: None,
                program_status: None,
                resume_selection: None,
                size: TerminalSize::default(),
                exit: None,
                sequence: 0,
                frame: None,
                colors: [[0xdc, 0xdc, 0xdc], [0x14, 0x14, 0x14]],
                settlement: None,
                runtime: None,
                generation_value: 0,
                pending: None,
                closing: None,
                released: false,
                dirty: true,
            }
            .run()
            .await;
        });
        Ok(Self {
            inner: Arc::new(Inner {
                images,
                pointer,
                termini,
                commands,
                view,
                receipts,
                generation,
                admission,
                closed,
                display_active,
                recapture,
                latest_opener: Arc::new(Mutex::new(None)),
                colors,
            }),
        })
    }

    /// Explicit launch: ensure the named terminal exists and observe it. Opening
    /// a panel never launches; only this call does.
    pub fn launch(
        &self,
        request: u64,
        scope: TerminalScope,
        opener: PtyOpener,
    ) -> Result<(), String> {
        self.launch_with_size(request, scope, opener, TerminalSize::default())
    }

    pub fn launch_with_size(
        &self,
        request: u64,
        scope: TerminalScope,
        opener: PtyOpener,
        initial_size: TerminalSize,
    ) -> Result<(), String> {
        *self.inner.latest_opener.lock_or_recover() = Some(opener.clone());
        self.send(Command::Launch {
            request,
            scope,
            opener,
            initial_size,
        })
    }

    /// Admit a logical open/restore once, even before the worker publishes its
    /// first view. An existing entry (including an uncertain receipt) is retained,
    /// never retried or replaced.
    pub fn launch_once(
        &self,
        request: u64,
        scope: TerminalScope,
        opener: PtyOpener,
    ) -> Result<(), String> {
        self.launch_once_with_size(request, scope, opener, TerminalSize::default())
    }

    pub fn launch_once_with_size(
        &self,
        request: u64,
        scope: TerminalScope,
        opener: PtyOpener,
        initial_size: TerminalSize,
    ) -> Result<(), String> {
        *self.inner.latest_opener.lock_or_recover() = Some(opener.clone());
        self.send_entry(
            Command::Launch {
                request,
                scope,
                opener,
                initial_size,
            },
            true,
        )
    }

    /// Refresh the observation of an existing daemon terminal without spawning.
    pub fn attach(
        &self,
        request: u64,
        scope: TerminalScope,
        opener: PtyOpener,
        terminal: u64,
    ) -> Result<(), String> {
        *self.inner.latest_opener.lock_or_recover() = Some(opener.clone());
        self.send(Command::Attach {
            request,
            scope,
            opener,
            terminal,
        })
    }

    /// Stage an encoded clipboard image via the latest admitted PTY opener.
    pub(crate) fn stage_image(
        &self,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<String, BackendError>>, String> {
        let opener = self
            .inner
            .latest_opener
            .lock_or_recover()
            .clone()
            .ok_or_else(|| "Terminal opener is unavailable".to_owned())?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        crate::executor::runtime().spawn_blocking(move || {
            let _ = tx.send(opener.stage_image(&mime_type, &bytes));
        });
        Ok(rx)
    }

    /// Wake the observer thread to re-check its stream without altering input.
    pub fn wake_observation(&self) {
        let _ = self.send(Command::Snapshot);
    }

    /// Gate display capture only. Parsing, metadata and original operation
    /// receipts continue while hidden. The next visible turn captures fresh state.
    pub fn set_display_active(&self, active: bool) {
        if active && !self.inner.display_active.load(Ordering::Acquire) {
            // A hide/show can complete between worker turns. Set the request
            // before revealing demand so a worker cannot capture twice merely
            // because it observed demand before this invalidation.
            self.inner.recapture.store(true, Ordering::Release);
        }
        self.inner.display_active.store(active, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn display_active(&self) -> bool {
        self.inner.display_active.load(Ordering::Acquire)
    }

    /// Update OSC default-color replies independently of terminal output.
    pub fn set_default_colors(&self, foreground: [u8; 3], background: [u8; 3]) {
        let changed = {
            let mut slot = self.inner.colors.lock_or_recover();
            let next = Some([foreground, background]);
            if *slot == next {
                false
            } else {
                *slot = next;
                true
            }
        };
        if changed {
            self.wake_observation();
        }
    }

    /// Current observation generation; input fenced by another one is refused.
    /// Decoded images shared by the parser and every retained frame.
    pub(crate) fn images(&self) -> Arc<Store> {
        self.inner.images.clone()
    }

    pub(crate) fn termini(&self) -> Option<Arc<Stream>> {
        self.inner.termini.clone()
    }

    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Acquire)
    }

    /// Whether the single launch/attach entry was already admitted.
    pub fn entry_admitted(&self) -> bool {
        self.inner
            .admission
            .try_lock()
            .is_ok_and(|admission| admission.entry_used)
    }

    pub fn write(&self, id: OperationId, bytes: Vec<u8>) -> Result<AppliedResult, String> {
        let generation = id.generation;
        self.fence(generation)?;
        let (applied, result) = Completion::channel(id);
        self.send(Command::Write {
            generation,
            bytes,
            applied,
        })?;
        Ok(result)
    }

    /// Typed admission result for observation diagnostics; never steals a lease.
    pub fn try_claim_pointer(
        &self,
        generation: u64,
        mount: u64,
    ) -> Result<PointerLease, PointerClaimError> {
        self.fence(generation)
            .map_err(|_| PointerClaimError::GenerationChanged)?;
        self.inner
            .pointer
            .lock_or_recover()
            .claim(generation, mount)?;
        Ok(PointerLease {
            custody: self.inner.pointer.clone(),
            generation,
            mount,
        })
    }

    /// Bind the real Completion to retained generation custody before publication.
    pub fn write_pointer(
        &self,
        id: OperationId,
        effect: PointerEffect,
        bytes: Vec<u8>,
    ) -> Result<AppliedResult, String> {
        self.fence(id.generation)?;
        let admission = self.inner.admission.lock_or_recover();
        if admission.stopped {
            return Err("Terminal observation is closed".into());
        }
        let mut custody = self.inner.pointer.lock_or_recover();
        custody.admit(id, effect)?;
        let (completion, result) = Completion::channel(id);
        let applied = completion.with_pointer(pointer::Settlement {
            custody: self.inner.pointer.clone(),
            id,
        });
        let sent = self.inner.commands.try_send(Command::Write {
            generation: id.generation,
            bytes,
            applied,
        });
        if sent.is_err() {
            custody.rollback(id);
        }
        drop(custody);
        drop(admission);
        // A refused command's Completion drops only after locks are released; its
        // rolled-back identity cannot overwrite retained remote state.
        sent.map_err(|error| match error {
            TrySendError::Full(_) => "Terminal command queue is full".to_owned(),
            TrySendError::Closed(_) => "Terminal worker is unavailable".to_owned(),
        })?;
        Ok(result)
    }

    pub fn resize(&self, id: OperationId, size: TerminalSize) -> Result<AppliedResult, String> {
        let generation = id.generation;
        self.fence(generation)?;
        let (applied, result) = Completion::channel(id);
        self.send(Command::Resize {
            generation,
            size,
            applied,
        })?;
        Ok(result)
    }

    /// Explicitly claim focus/resize custody for this terminal observation.
    pub fn claim_focus(
        &self,
        generation: u64,
        size: Option<TerminalSize>,
    ) -> Result<AppliedResult, String> {
        self.fence(generation)?;
        let id = OperationId {
            mount: 0,
            generation,
            epoch: 0,
            sequence: 0,
        };
        let (applied, result) = Completion::channel(id);
        self.send(Command::Focus {
            generation,
            size,
            applied,
        })?;
        Ok(result)
    }

    pub fn select(
        &self,
        id: OperationId,
        start: (i32, u16),
        end: (i32, u16),
        block: bool,
    ) -> Result<AppliedResult, String> {
        let generation = id.generation;
        self.fence(generation)?;
        let (applied, result) = Completion::channel(id);
        self.send(Command::Select {
            generation,
            start,
            end,
            block,
            applied,
        })?;
        Ok(result)
    }

    pub fn clear(&self, id: OperationId) -> Result<AppliedResult, String> {
        let generation = id.generation;
        self.fence(generation)?;
        let (applied, result) = Completion::channel(id);
        self.send(Command::Clear {
            generation,
            applied,
        })?;
        Ok(result)
    }

    pub fn scroll(&self, id: OperationId, delta: i32) -> Result<AppliedResult, String> {
        let generation = id.generation;
        self.fence(generation)?;
        let (applied, result) = Completion::channel(id);
        self.send(Command::Scroll {
            generation,
            delta,
            applied,
        })?;
        Ok(result)
    }

    /// Explicit process close with its real receipt; never issued by unmounting.
    pub fn close(&self, request: u64, generation: u64) -> Result<(), String> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err("Terminal is already closed".into());
        }
        self.send(Command::Close {
            request,
            generation,
        })
    }

    /// Best-effort wake so the emulator owner compacts its replay journal to
    /// a current-screen snapshot. Ignored when observation is already stopped.
    pub fn request_snapshot(&self) {
        let _ = self.inner.commands.try_send(Command::Snapshot);
    }

    /// Release the observation only: the daemon process keeps running.
    pub fn dispose(&self) {
        let mut admission = self.inner.admission.lock_or_recover();
        admission.stopped = true;
        // A full queue must not lose the stop: the worker reads the shared flag.
        let _ = self.inner.commands.try_send(Command::Dispose);
    }

    /// Latest observation; never blocks the UI thread.
    pub fn latest(&self) -> Option<Arc<TerminalView>> {
        self.inner.view.try_lock().ok()?.clone()
    }

    /// Latest launch/attach and close receipts; never blocks the UI thread.
    pub fn receipts(&self) -> TerminalReceipts {
        self.inner
            .receipts
            .try_lock()
            .map(|receipts| receipts.clone())
            .unwrap_or_default()
    }

    fn fence(&self, generation: u64) -> Result<(), String> {
        if generation == 0 || generation != self.generation() {
            return Err("Terminal input belongs to another observation".into());
        }
        Ok(())
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.send_entry(command, false)
    }

    fn send_entry(&self, command: Command, retain_entry: bool) -> Result<(), String> {
        let mut admission = self.inner.admission.lock_or_recover();
        if admission.stopped {
            return Err("Terminal observation is closed".into());
        }
        let entry = matches!(command, Command::Launch { .. } | Command::Attach { .. });
        if entry && admission.entry_used {
            if retain_entry {
                return Ok(());
            }
            // Single-use: the original launch/attach receipt is never overwritten.
            return Err("Terminal controller is single-use; a new controller is required".into());
        }
        // Nonblocking send inside the same critical section: admission and dispose
        // are linearized, and a full queue never leaves a half-admitted entry.
        self.inner
            .commands
            .try_send(command)
            .map_err(|error| match error {
                TrySendError::Full(_) => "Terminal command queue is full".to_owned(),
                TrySendError::Closed(_) => "Terminal worker is unavailable".to_owned(),
            })?;
        if entry {
            admission.entry_used = true;
        }
        Ok(())
    }
}

/// An explicit close whose real settlement may outlive the 5 second deadline.
struct Worker {
    images: Arc<Store>,
    termini: Option<Arc<Stream>>,
    pointer: Arc<Mutex<pointer::Custody>>,
    commands: mpsc::Receiver<Command>,
    view: Arc<Mutex<Option<Arc<TerminalView>>>>,
    receipts: Arc<Mutex<TerminalReceipts>>,
    generation: Arc<AtomicU64>,
    admission: Arc<Mutex<Admission>>,
    closed: Arc<AtomicBool>,
    display_active: Arc<AtomicBool>,
    recapture: Arc<AtomicBool>,
    memory: Option<Arc<Mutex<ControllerMemory>>>,
    capture_pending: bool,
    requested_colors: Arc<Mutex<Option<[[u8; 3]; 2]>>>,
    state: TerminalState,
    focus_owned: bool,
    detail: Option<String>,
    no_process: bool,
    title: String,
    clipboard: Option<(u64, String)>,
    agent: Option<Arc<TerminalAgentSnapshot>>,
    program_status: Option<ProgramStatus>,
    resume_selection: Option<Option<String>>,
    size: TerminalSize,
    exit: Option<u32>,
    sequence: u64,
    frame: Option<Arc<TerminalFrame>>,
    colors: [[u8; 3]; 2],
    settlement: Option<StartSettlement<Runtime>>,
    runtime: Option<Arc<Runtime>>,
    generation_value: u64,
    /// The launch/attach receipt kind still owed by the current settlement.
    pending: Option<(TerminalReceiptKind, u64)>,
    /// The one admitted close; duplicates never replace its receipt.
    closing: Option<ClosePending>,
    /// The owner released the view: stop admitting, keep accepted custody.
    released: bool,
    dirty: bool,
}

impl Worker {
    async fn run(mut self) {
        loop {
            let stopped = self.admission.lock_or_recover().stopped;
            if stopped {
                // Drain every command admitted before the stop, FIFO, before release:
                // a Close that already returned Ok must still be handled.
                while let Ok(command) = self.commands.try_recv() {
                    if !matches!(command, Command::Dispose) {
                        self.handle(command);
                    }
                }
                if !self.released {
                    self.release();
                }
            } else {
                match tokio::time::timeout(TURN, self.commands.recv()).await {
                    Ok(Some(Command::Dispose) | None) => self.release(),
                    Ok(Some(command)) => self.handle(command),
                    Err(_) => {}
                }
            }
            self.adopt();
            self.advance_close();
            self.poll();
            if let Some(memory) = &self.memory {
                let mut stats = memory.lock_or_recover();
                if stats.sampled_at.elapsed() >= Duration::from_secs(5) {
                    stats.sampled_at = Instant::now();
                    stats.display_active = self.display_active.load(Ordering::Acquire);
                    stats.capture_vec_capacity_bytes = self
                        .frame
                        .as_ref()
                        .map_or(0, |frame| frame.capacity_bytes());
                    if let Some(runtime) = &self.runtime {
                        stats.grid = runtime.with_term(|term| GridMemory::of(term));
                        stats.parser_sync_pending_bytes = runtime.sync_pending_bytes();
                        stats.parser_present = runtime.parser_present();
                    } else {
                        stats.grid = GridMemory::default();
                        stats.parser_sync_pending_bytes = 0;
                        stats.parser_present = false;
                    }
                }
            }
            if std::mem::take(&mut self.dirty) {
                self.publish();
            }
            // With no accepted close, a released owner only detaches: the runtime
            // is dropped (observation release) and the daemon process keeps running.
            if self.released && self.closing.is_none() && self.settlement.is_none() {
                break;
            }
            // Released pending custody has no command producer to wait on. Sleep
            // a bounded readiness turn instead of spinning until launch settles.
            if stopped {
                tokio::time::sleep(TURN).await;
            }
            // An accepted close keeps its custody until the real settlement.
            if self.released && self.custody_idle() {
                break;
            }
        }
        // Dropping the runtime detaches the parser; it never closes the process.
        self.runtime = None;
        self.settlement = None;
    }

    fn release(&mut self) {
        self.released = true;
    }

    fn custody_idle(&self) -> bool {
        self.settlement.is_none() && self.runtime.is_none() && self.closing.is_none()
    }
}
