//! One observation worker between the controller and the retained native grid.
//!
//! This module owns no process, PTY, emulator or AppKit surface: the controller
//! keeps that custody. The worker admits native input, forwards it into the
//! controller, and publishes the controller's latest view back to one mount.
//!
//! The engine thread never acquires the emulator, performs PTY IO or serializes a
//! whole frame. Admission is fenced by the exact native mount, a strictly
//! increasing native sequence and the observation generation (a persistent fact,
//! never reset by an empty poll). A failure captures the atomic admission epoch
//! high-water under one small metadata lock, so every command already admitted
//! before it is cancelled; only an explicit Resume opens a new epoch.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use morino_api::{BackendError, ErrorCode, terminal_agents::TerminalAgentSnapshot};
use morino_sync::PoisonExt;

use self::input::{merge_tail, payload_bytes};
use super::{
    mailbox::{Mailbox, Notice},
    protocol::{
        self, Command, Event, Geometry, GeometryState, MAX_ERROR, RemoteStroke, StrokeReset,
    },
};
use crate::{
    controller::{
        OperationId, PointerClaimError, PointerLease, RemotePointer, TerminalController,
        TerminalReceipt, TerminalState, TerminalView,
    },
    input::Button,
    pty::ProgramStatus,
    runtime::TerminalSize,
};

mod input;
mod pump;

/// Bounded command queue; a saturated queue rejects instead of blocking the UI.
/// Ordinary input cannot consume the final slot: the original pointer release
/// must be admitted behind a burst without bypassing ordering or IO receipts.
const COMMAND_QUEUE: usize = 64;
/// Owned variable-length payloads waiting behind the original operation. One
/// maximum paste may wait, not 63 maximum pastes (plus one in flight).
const QUEUED_INPUT_BYTES: usize = 1 << 20;
/// Daemon write limit for one accepted request.
use tokio::sync::mpsc::{self, error::TrySendError};

const TURN: Duration = Duration::from_millis(16);
/// Ordinary mount handoff should not flash an alarming diagnostic.
const CUSTODY_NOTICE_DELAY: Duration = Duration::from_millis(500);
static NEXT_MOUNT: AtomicU64 = AtomicU64::new(1);

/// One outstanding failure per mount. Input stays paused until an explicit Resume
/// acknowledges this exact identity; everything admitted before it is cancelled
/// by the epoch watermark, so acknowledging can never replay queued input.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Failure {
    id: u64,
    token: u64,
    message: String,
}

/// The observation facts the leaf renders around the grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Status {
    pub(super) state: TerminalState,
    pub(super) title: String,
    pub(super) agent: Option<Arc<TerminalAgentSnapshot>>,
    pub(super) program_status: Option<ProgramStatus>,
    pub(super) detail: Option<String>,
    pub(super) no_process: bool,
    pub(super) input_wait: Option<PointerClaimError>,
    pub(super) exit: Option<u32>,
    pub(super) generation: u64,
    /// Owner value: the controller can accept a new launch/attach observation.
    pub(super) can_start: bool,
    /// Whether this observing connection owns explicit terminal focus and resize custody.
    pub(super) focus_owned: bool,
}

impl Status {
    pub(super) fn of(view: &TerminalView) -> Self {
        Self {
            state: view.state,
            title: view.title.clone(),
            agent: view.agent.clone(),
            program_status: view.program_status.clone(),
            detail: view.detail.clone(),
            no_process: view.no_process,
            input_wait: None,
            exit: view.exit,
            generation: view.generation,
            can_start: view.can_start,
            focus_owned: view.focus_owned,
        }
    }

    pub(super) fn initial_for(controller: &TerminalController) -> Option<Self> {
        let admitted = controller.entry_admitted();
        match controller.latest() {
            Some(view) => {
                let mut status = Self::of(&view);
                if status.state == TerminalState::Idle && admitted {
                    status.state = TerminalState::Launching;
                    status.can_start = false;
                }
                Some(status)
            }
            None if admitted => Some(Self {
                state: TerminalState::Launching,
                title: String::new(),
                agent: None,
                program_status: None,
                detail: None,
                no_process: false,
                input_wait: None,
                exit: None,
                generation: controller.generation(),
                can_start: false,
                focus_owned: true,
            }),
            None => None,
        }
    }
}

/// Admission metadata. Locked only for bookkeeping, never across IO.
#[derive(Debug, Default)]
struct Meta {
    custody_ready: bool,
    /// Commands waiting for the serial worker (not the operation in flight).
    queued: usize,
    queued_bytes: usize,
    /// Only the still-queued tail may absorb compatible wheel deltas or
    /// identical pointer samples. Withdraw it before executing original IO.
    input_tail: Option<(Weak<Mutex<Event>>, u32)>,
    source: (u64, u64),
    stroke: Option<StrokeReset>,
    native_stroke_ack: u64,

    /// One native geometry identity, including known rejection versus unknown IO.
    geometry: Option<Geometry>,
    /// Next admission epoch; strictly increasing, never reused.
    next_epoch: u64,
    /// Every admitted epoch at or below this was cancelled by a failure.
    cancel_through: u64,
    /// Set by a failure token, cleared only by an explicit Resume of that token.
    paused: Option<u64>,
}

#[derive(Default)]
struct Output {
    frame: Option<Notice>,
    status: Option<Status>,
    terminal_receipt: Option<TerminalReceipt>,
    close_receipt: Option<TerminalReceipt>,
    failure: Option<Failure>,
    mode: u32,
    generation: u64,
    next_failure: u64,
    observed: u64,
}

fn bounded(mut text: String) -> String {
    if text.len() > MAX_ERROR {
        let mut end = MAX_ERROR;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

pub(super) struct Update {
    pub(super) stroke: Option<StrokeReset>,
    /// Program-requested clipboard write (serial, bounded text).
    pub(super) clipboard: Option<(u64, String)>,
    pub(super) geometry: Option<Geometry>,
    pub(super) frame: Option<Notice>,
    pub(super) status: Option<Status>,
    pub(super) terminal_receipt: Option<TerminalReceipt>,
    pub(super) close_receipt: Option<TerminalReceipt>,
    pub(super) failure: Option<(u64, String)>,
    pub(super) can_resume: bool,
    /// Ordinary admission has recovered; does not acknowledge an IO failure.
    pub(super) admission_ready: bool,
}

struct Admitted {
    epoch: u64,
    event: Arc<Mutex<Event>>,
}

impl Admitted {
    // The sender drops its strong reference before releasing Meta. Wheel merging
    // also holds Meta, so after withdrawing the tail the worker owns the payload.
    fn into_event(self) -> Event {
        Arc::try_unwrap(self.event)
            .expect("dequeued terminal event has one owner")
            .into_inner()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Retained observation for one native mount. Dropping it releases this view
/// only; the App-owned controller (and the daemon process) keep running.
pub(super) struct Worker {
    sender: mpsc::Sender<Admitted>,
    output: Arc<Mutex<Output>>,
    meta: Arc<Mutex<Meta>>,
    stopped: Arc<AtomicBool>,
    mailbox: Arc<Mailbox>,
    controller: TerminalController,
    display_active: Arc<AtomicBool>,
    refresh_display: Arc<AtomicBool>,
    mount: u64,
    generation: Cell<u64>,
    sequence: Cell<u64>,
    /// Last facts handed to the UI thread, so an idle drain clones nothing.
    /// UI thread only; the worker never reads it.
    polled: RefCell<Option<Polled>>,
}

/// Cheap identity of what [`Worker::poll`] last reported. Compared by reference
/// before cloning a stroke or geometry payload.
#[derive(Clone, Debug, PartialEq)]
struct Polled {
    generation: u64,
    failure: Option<u64>,
    clipboard: Option<u64>,
    stroke: Option<StrokeReset>,
    geometry: Option<Geometry>,
    can_resume: bool,
    admission_ready: bool,
}

pub(super) struct StopGuard(Arc<AtomicBool>, Arc<Mailbox>, TerminalController);

impl StopGuard {
    pub(super) fn stop(&self) {
        self.0.store(true, Ordering::Release);
        self.1.revoke();
        self.2.set_display_active(false);
    }
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Input facts that survive across commands on this view.
struct Admission {
    /// The button whose press this worker reported; its release belongs to it.
    captured: Option<Button>,
    lease: Option<PointerLease>,
    remote: RemoteStroke,
    remote_operation: Option<OperationId>,

    remainder: [f64; 2],
    last_size: Option<TerminalSize>,
}

impl Default for Admission {
    fn default() -> Self {
        Self {
            captured: None,
            lease: None,
            remote: RemoteStroke::Unknown,
            remote_operation: None,
            remainder: [0.0; 2],
            last_size: None,
        }
    }
}

impl Admission {
    fn refresh_remote(&mut self) {
        if let Some(lease) = &self.lease {
            let view = lease.view();
            self.remote = match view.remote {
                RemotePointer::Released => RemoteStroke::Released,
                RemotePointer::Pressed => RemoteStroke::Pressed,
                RemotePointer::Unknown => RemoteStroke::Unknown,
            };
            self.remote_operation = view.operation;
        }
    }
}

impl Worker {
    /// The retained mount identity frames are fenced by.
    pub(super) fn mount(&self) -> u64 {
        self.mount
    }

    pub(super) fn start(controller: TerminalController) -> Result<Rc<Self>, String> {
        let mount = NEXT_MOUNT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                next.checked_add(1)
            })
            .map_err(|_| "Terminal mount identifiers are exhausted")?;
        let mailbox = Mailbox::new(mount);
        let images = controller.images();
        mailbox.set_images(images);
        if let Some(stream) = controller.termini() {
            mailbox.set_termini(stream);
        }
        let frames = mailbox.clone();
        let retained_controller = controller.clone();
        let display_active = Arc::new(AtomicBool::new(true));
        let displaying = display_active.clone();
        let refresh_display = Arc::new(AtomicBool::new(false));
        let refreshing = refresh_display.clone();
        let (sender, receiver) = mpsc::channel::<Admitted>(COMMAND_QUEUE);
        let output = Arc::new(Mutex::new(Output::default()));
        let meta = Arc::new(Mutex::new(Meta::default()));
        let stopped = Arc::new(AtomicBool::new(false));
        let published = output.clone();
        let admission_meta = meta.clone();
        let stop = stopped.clone();
        crate::executor::runtime().spawn(async move {
            pump::run(pump::Parts {
                controller: &controller,
                receiver,
                published: &published,
                meta: &admission_meta,
                mailbox: &frames,
                displaying: &displaying,
                refreshing: &refreshing,
                stopped: &stop,
                mount,
            })
            .await;
        });
        Ok(Rc::new(Self {
            sender,
            output,
            meta,
            stopped,
            mailbox,
            controller: retained_controller,
            display_active,
            refresh_display,
            mount,
            generation: Cell::new(0),
            sequence: Cell::new(0),
            polled: RefCell::new(None),
        }))
    }

    pub(super) fn stop_guard(&self) -> StopGuard {
        StopGuard(
            self.stopped.clone(),
            self.mailbox.clone(),
            self.controller.clone(),
        )
    }

    pub(super) async fn stage_image(
        &self,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<String, BackendError> {
        let rx = self
            .controller
            .stage_image(mime_type, bytes)
            .map_err(|detail| BackendError::new(ErrorCode::Closed, detail))?;
        rx.await.map_err(|_| {
            BackendError::new(
                ErrorCode::UnknownOutcome,
                "image staging task ended before replying",
            )
        })?
    }

    /// Admit one native command under the admission epoch, then send. Only the
    /// metadata lock and a bounded channel send happen here; no IO.
    pub(super) fn submit(&self, event: Event) -> Result<(), String> {
        if self.stopped.load(Ordering::Acquire) {
            return Err("Terminal view is closed".into());
        }
        if event.mount != self.mount {
            // A view from another mount can never feed this observation.
            return Err("Terminal event belongs to another mount".into());
        }
        // The generation is the persistent observation fact learned from a real
        // view; a stale source is dropped without pretending it was applied.
        if event.generation != self.generation.get() {
            return Ok(());
        }
        if let Command::StrokeAck { revision } = event.command {
            let mut meta = self.meta.lock_or_recover();
            if meta.source == (event.mount, event.generation)
                && meta
                    .stroke
                    .as_ref()
                    .is_some_and(|reset| reset.revision == revision)
                && event.stroke_revision == revision
            {
                meta.native_stroke_ack = revision;
            }
            return Ok(()); // Metadata path bypasses paused/full business admission.
        }
        let last = self.sequence.get();
        if event.sequence <= last {
            // Duplicate or reordered native command.
            return Ok(());
        }
        if !event.validate() {
            return Err("Malformed terminal command was not sent".into());
        }
        // Keep output -> metadata lock ordering, including failure publication.
        let mode = self.output.lock_or_recover().mode;
        let mut meta = self.meta.lock_or_recover();
        let resize = matches!(event.command, Command::Resize { .. });
        if event.stroke_revision != meta.stroke_revision() {
            if resize {
                meta.geometry_set(&event, GeometryState::NotAdmitted);
            }
            return Err("Terminal event belongs to an old stroke revision".into());
        }
        if !meta.custody_ready {
            if resize {
                // A newly mounted native view proposes geometry before the
                // preceding owner necessarily settles. Publish the retry fact,
                // not a sticky UI failure; never enqueue this stale resize.
                meta.geometry_set(&event, GeometryState::NotAdmitted);
                return Ok(());
            }
            return Err(
                "Terminal pointer custody is not ready; previous mount may still be settling"
                    .into(),
            );
        }
        if let Some(token) = meta.paused {
            if resize {
                meta.geometry_set(&event, GeometryState::NotAdmitted);
            }
            return Err(format!(
                "Terminal input is paused by failure {token}. Resume is required."
            ));
        }
        if let Some((tail, tail_mode)) = &meta.input_tail
            && *tail_mode == mode
            && let Some(tail) = tail.upgrade()
            && merge_tail(&mut tail.lock_or_recover(), &event)
        {
            self.sequence.set(event.sequence);
            return Ok(());
        }
        let Some(next) = meta.next_epoch.checked_add(1) else {
            return Err("Terminal admission epochs are exhausted".into());
        };
        let release = matches!(
            event.command,
            Command::Mouse {
                kind: protocol::MouseKind::Release,
                ..
            }
        );
        if !release && meta.queued >= COMMAND_QUEUE - 1 {
            if resize {
                meta.geometry_set(&event, GeometryState::NotAdmitted);
            }
            return Err("Terminal input queue is full. Input was not sent.".into());
        }
        let bytes = payload_bytes(&event.command);
        if bytes > QUEUED_INPUT_BYTES - meta.queued_bytes {
            return Err("Terminal input byte budget is full. Input was not sent.".into());
        }
        let sequence = event.sequence;
        let geometry = resize.then(|| event.clone());
        let mergeable = matches!(
            event.command,
            Command::Wheel { .. }
                | Command::Select { .. }
                | Command::Mouse {
                    kind: protocol::MouseKind::Motion,
                    ..
                }
        );
        let event = Arc::new(Mutex::new(event));
        match self.sender.try_send(Admitted {
            epoch: next,
            event: event.clone(),
        }) {
            Ok(()) => {
                meta.queued += 1;
                meta.queued_bytes += bytes;
                meta.input_tail = mergeable.then(|| (Arc::downgrade(&event), mode));
                if let Some(geometry) = &geometry {
                    meta.geometry_set(geometry, GeometryState::InFlight);
                }
            }
            Err(error) => {
                if let Some(geometry) = &geometry {
                    meta.geometry_set(geometry, GeometryState::NotAdmitted);
                }
                drop(meta);
                if release {
                    self.output.lock_or_recover().fail(
                        &self.meta,
                        "Pointer release was not admitted; local stroke reset required".into(),
                    );
                }
                return Err(match error {
                    TrySendError::Full(_) => {
                        "Terminal input queue is full. Input was not sent.".into()
                    }
                    TrySendError::Closed(_) => {
                        "Terminal view worker is unavailable. Input was not sent.".into()
                    }
                });
            }
        }
        // The consumer may take ownership as soon as Meta is released.
        drop(event);
        meta.next_epoch = next;
        self.sequence.set(sequence);
        Ok(())
    }

    /// Submit a resize event, returning `true` only when it was actually
    /// enqueued for the worker. Callers must retry when this returns `false`
    /// (for example while pointer custody is still settling or the queue is full).
    pub(super) fn submit_resize(&self, event: Event) -> bool {
        if !matches!(event.command, Command::Resize { .. }) {
            return false;
        }
        if self.stopped.load(Ordering::Acquire) || event.mount != self.mount {
            return false;
        }
        if event.generation == 0 || event.generation != self.generation.get() {
            return false;
        }
        if event.sequence <= self.sequence.get() || !event.validate() {
            return false;
        }
        // Keep output -> metadata lock ordering, including failure publication.
        let mode = self.output.lock_or_recover().mode;
        let mut meta = self.meta.lock_or_recover();
        if event.stroke_revision != meta.stroke_revision()
            || !meta.custody_ready
            || meta.paused.is_some()
            || meta.queued >= COMMAND_QUEUE - 1
        {
            meta.geometry_set(&event, GeometryState::NotAdmitted);
            return false;
        }
        let Some(next) = meta.next_epoch.checked_add(1) else {
            return false;
        };
        let bytes = payload_bytes(&event.command);
        if bytes > QUEUED_INPUT_BYTES - meta.queued_bytes {
            meta.geometry_set(&event, GeometryState::NotAdmitted);
            return false;
        }
        let sequence = event.sequence;
        let geometry = event.clone();
        let event = Arc::new(Mutex::new(event));
        match self.sender.try_send(Admitted {
            epoch: next,
            event: event.clone(),
        }) {
            Ok(()) => {
                meta.queued += 1;
                meta.queued_bytes += bytes;
                meta.input_tail = None;
                meta.geometry_set(&geometry, GeometryState::InFlight);
                drop(event);
                meta.next_epoch = next;
                self.sequence.set(sequence);
                let _ = mode;
                true
            }
            Err(_) => {
                meta.geometry_set(&geometry, GeometryState::NotAdmitted);
                false
            }
        }
    }

    pub(super) fn is_terminal_settled(&self) -> bool {
        self.controller.latest().is_some_and(|view| {
            matches!(
                view.state,
                TerminalState::Exited
                    | TerminalState::Closed
                    | TerminalState::CloseFailed
                    | TerminalState::Failed
            )
        })
    }

    /// The terminal size the controller last observed from its PTY. A fresh
    /// grid can compare against it before resending an identical resize, which
    /// would make a full-screen TUI repaint its entire transcript.
    pub(super) fn known_size(&self) -> Option<(u16, u16, u16, u16)> {
        let view = self.controller.latest()?;
        let size = view.size;
        Some((size.rows, size.columns, size.cell_width, size.cell_height))
    }

    pub(super) fn resize_in_flight(&self) -> bool {
        self.meta.try_lock().is_ok_and(|meta| {
            meta.geometry
                .as_ref()
                .is_some_and(|geometry| geometry.state == GeometryState::InFlight)
        })
    }

    pub(super) fn request_snapshot(&self) {
        self.controller.request_snapshot();
    }

    pub(super) fn set_display_active(&self, active: bool) {
        if active {
            self.mailbox.set_display_active(true);
            if !self.display_active.load(Ordering::Acquire) {
                // A final read-only frame may outlive the runtime after close.
                // Re-convert it even without a new controller frame sequence.
                self.refresh_display.store(true, Ordering::Release);
            }
            self.display_active.store(true, Ordering::Release);
        } else {
            self.display_active.store(false, Ordering::Release);
            self.mailbox.set_display_active(false);
            self.output.lock_or_recover().frame = None;
        }
        self.controller.set_display_active(active);
    }

    /// Latest observations; never blocks the UI thread. Generation is never reset.
    pub(super) fn poll(&self) -> Option<Update> {
        let mut output = self.output.try_lock().ok()?;
        if output.generation != 0 {
            self.generation.set(output.generation);
        }
        if let Some(failure) = &output.failure {
            output.observed = failure.id;
        }
        // Anything `take`n below is pending work regardless of equality.
        let pending = output.frame.is_some()
            || output.status.is_some()
            || output.terminal_receipt.is_some()
            || output.close_receipt.is_some();
        let generation = output.generation;
        let failure_id = output.failure.as_ref().map(|failure| failure.id);
        // A program's OSC 52 write is published in the same view snapshot as the
        // title; the serial makes it apply exactly once. Only the serial is read
        // on an idle tick, so a retained clipboard text is never cloned per frame.
        let clipboard_serial = self
            .controller
            .latest()
            .and_then(|view| view.clipboard.as_ref().map(|(serial, _)| *serial));
        let meta = self.meta.try_lock().ok();
        let (can_resume, admission_ready) = meta.as_deref().map_or((false, false), |meta| {
            let can_resume = output.failure.as_ref().is_some_and(|failure| {
                output.observed == failure.id
                    && meta.paused == Some(failure.token)
                    && meta.stroke.as_ref().is_some_and(|reset| {
                        reset.worker_ready
                            && reset.revision == meta.native_stroke_ack
                            && reset.remote == RemoteStroke::Released
                    })
            });
            (
                can_resume,
                meta.custody_ready
                    && meta.paused.is_none()
                    && meta.queued < COMMAND_QUEUE - 1
                    && meta.queued_bytes < QUEUED_INPUT_BYTES,
            )
        });
        // An idle drain reports nothing: no payload is pending and no derived
        // fact changed. Comparisons are by reference; only a change clones.
        if !pending
            && let Some(last) = self.polled.borrow().as_ref()
            && last.generation == generation
            && last.failure == failure_id
            && last.clipboard == clipboard_serial
            && last.can_resume == can_resume
            && last.admission_ready == admission_ready
            && last.stroke.as_ref() == meta.as_deref().and_then(|meta| meta.stroke.as_ref())
            && last.geometry.as_ref() == meta.as_deref().and_then(|meta| meta.geometry.as_ref())
        {
            return None;
        }
        let stroke = meta.as_deref().and_then(|meta| meta.stroke.clone());
        let geometry = meta.as_deref().and_then(|meta| meta.geometry.clone());
        drop(meta);
        let clipboard = self
            .controller
            .latest()
            .and_then(|view| view.clipboard.clone());
        *self.polled.borrow_mut() = Some(Polled {
            generation,
            failure: failure_id,
            clipboard: clipboard_serial,
            stroke: stroke.clone(),
            geometry: geometry.clone(),
            can_resume,
            admission_ready,
        });
        let mut failure = output
            .failure
            .as_ref()
            .map(|failure| (failure.id, failure.message.clone()));
        if stroke
            .as_ref()
            .is_some_and(|reset| reset.worker_ready && reset.remote != RemoteStroke::Released)
            && let Some((_, message)) = &mut failure
        {
            message.push_str(". Remote mouse button may remain held; Resume is blocked. Explicitly close this terminal, or reattach only after independently resolving the remote button state. No release bytes were replayed");
        }
        Some(Update {
            stroke,
            clipboard,
            geometry: self
                .meta
                .try_lock()
                .ok()
                .and_then(|meta| meta.geometry.clone()),
            frame: output.frame.take(),
            status: output.status.take(),
            terminal_receipt: output.terminal_receipt.take(),
            close_receipt: output.close_receipt.take(),
            failure,
            can_resume,
            admission_ready,
        })
    }

    /// Explicit Resume: the only way to open a new epoch after a failure. The
    /// failed epoch batch is already cancelled; nothing queued before it can run.
    pub(super) fn resume(&self, id: u64) -> bool {
        let Ok(mut output) = self.output.try_lock() else {
            return false;
        };
        let Some(failure) = output.failure.as_ref() else {
            return false;
        };
        if output.observed != id || failure.id != id {
            return false;
        }
        let token = failure.token;
        // Output -> Meta everywhere; contention changes neither half.
        let Ok(mut meta) = self.meta.try_lock() else {
            return false;
        };
        if meta.paused != Some(token)
            || !meta.stroke.as_ref().is_some_and(|reset| {
                reset.worker_ready
                    && reset.revision == meta.native_stroke_ack
                    && reset.remote == RemoteStroke::Released
            })
        {
            return false;
        }
        meta.cancel_through = meta.next_epoch;
        meta.paused = None;
        if let Some(reset) = &mut meta.stroke {
            reset.input_ready = true;
        }
        output.failure = None;
        meta.geometry_ready(true);
        true
    }
}

impl Meta {
    fn stroke_revision(&self) -> u64 {
        self.stroke.as_ref().map_or(0, |reset| reset.revision)
    }

    fn request_stroke_reset(&mut self) {
        let revision = self
            .stroke_revision()
            .checked_add(1)
            .expect("terminal stroke revision exhausted");
        self.stroke = Some(StrokeReset {
            mount: self.source.0,
            generation: self.source.1,
            revision,
            worker_ready: false,
            input_ready: false,
            remote: RemoteStroke::Unknown,
            operation: None,
        });
    }

    // Called only by the serial worker, after consuming any original IO receipt.
    fn settle_stroke(&mut self, admission: &mut Admission) {
        if admission.lease.is_none() {
            return; // No default remote fact may acknowledge a retained-owner reset.
        }
        if let Some(reset) = &mut self.stroke
            && !reset.worker_ready
        {
            admission.captured = None;
            reset.remote = admission.remote;
            reset.operation = admission.remote_operation.map(|id| (id.epoch, id.sequence));
            reset.worker_ready = true;
        }
    }

    fn geometry_set(&mut self, event: &Event, state: GeometryState) {
        let Command::Resize {
            rows,
            columns,
            width,
            height,
        } = event.command
        else {
            return;
        };
        let revision = self
            .geometry
            .as_ref()
            .map_or(1, |old| old.revision.saturating_add(1));
        self.geometry = Some(Geometry {
            mount: event.mount,
            generation: event.generation,
            sequence: event.sequence,
            revision,
            size: (rows, columns, width, height),
            state,
            retry: false,
        });
    }

    fn geometry_result(&mut self, event: &Event, state: GeometryState) {
        if self.geometry.as_ref().is_some_and(|ack| {
            ack.mount == event.mount
                && ack.generation == event.generation
                && ack.sequence == event.sequence
        }) {
            self.geometry_set(event, state);
        }
    }

    fn geometry_ready(&mut self, ready: bool) {
        if let Some(ack) = &mut self.geometry
            && ack.state == GeometryState::NotAdmitted
            && ack.retry != ready
        {
            ack.retry = ready;
            ack.revision = ack.revision.saturating_add(1);
        }
    }
}

impl Output {
    /// Record the first failure and cancel every epoch admitted so far in one
    /// atomic step (under the caller's output lock, with the epoch high-water
    /// captured by the worker). Later admissions stay blocked by `paused`.
    fn fail(&mut self, admission_meta: &Mutex<Meta>, message: String) {
        if self.failure.is_some() {
            return;
        }
        let Some(id) = self.next_failure.checked_add(1) else {
            return;
        };
        let mut meta = admission_meta.lock_or_recover();
        meta.cancel_through = meta.next_epoch;
        meta.paused = Some(id);
        meta.request_stroke_reset();
        self.next_failure = id;
        self.failure = Some(Failure {
            id,
            token: id,
            // The localized paused-input guidance already explains recovery.
            message: bounded(message),
        });
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.mailbox.revoke();
        // Owner cleanup gates display synchronously. A late Rc drop from a
        // retired native callback must not hide a newly mounted observation.
        self.stopped.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests;
