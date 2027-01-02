//! Worker-owned VT emulator and daemon PTY observation for one terminal.
//!
//! The daemon owns the process. This module owns the client parser only: a view
//! that stops observing detaches, and a close is attempted exactly once with its
//! outcome retained verbatim. No read is retried, no input is replayed, and no
//! parser work runs on the UI thread.
use std::{
    panic::AssertUnwindSafe,
    path::Path,
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::Config,
    vte::ansi::Rgb,
};
use morino_api::terminal_agents::TerminalAgentSnapshot;
use morino_domain::workspace::WorkspaceTerminalId;
use morino_sync::PoisonExt;
use tokio::sync::mpsc::{self, Sender, error::TrySendError};

use super::{TerminalScope, operation::Completion, wait};
use crate::{
    images::Store,
    palette::{default_color, is_dark_rgb},
    perf::Counter,
    pty::{ProgramStatus, Pty, PtyOpener},
    runtime::{TerminalFactory, TerminalRuntime, TerminalSize, TerminalStartError},
};

mod color_scheme;
mod control;
mod observe;

use self::control::{Input, InputSender, control_worker};

/// Bounded input queue. A saturated queue rejects input instead of blocking.
const INPUT_QUEUE: usize = 8;
/// Bounded parser reply buffer; drained between bounded parse turns.
const REPLY_LIMIT: usize = 64 << 10;
/// Daemon write limit for one accepted request.
const WRITE_LIMIT: usize = 16 << 10;
/// Daemon response limit for one read.
const READ_LIMIT: usize = 64 << 10;
/// Bounded readiness turn; every turn rechecks close/detach deadlines.
const TURN: Duration = Duration::from_millis(20);
/// An exited process still accepts an explicit close receipt, so poll slowly.
const EXITED_TURN: Duration = Duration::from_millis(200);

pub(super) fn terminal_config() -> Config {
    Config {
        kitty_keyboard: true,
        ..Config::default()
    }
}

struct State {
    images: Arc<Store>,
    termini: Option<Arc<crate::termini::Stream>>,
    dirty: AtomicBool,
    sync_pending: AtomicUsize,
    parser_present: AtomicBool,
    closing: AtomicBool,
    exited: AtomicBool,
    focus_owned: AtomicBool,
    color_scheme_reporting: AtomicBool,
    last_queried_dark: Mutex<Option<bool>>,
    title: Mutex<String>,
    agent: Mutex<Option<Arc<TerminalAgentSnapshot>>>,
    program_status: Mutex<Option<ProgramStatus>>,
    resume_selection: Mutex<Option<Option<String>>>,
    error: Mutex<Option<String>>,
    exit_code: Mutex<Option<u32>>,
    size: Mutex<TerminalSize>,
    colors: Mutex<[Rgb; 2]>,
    close_receipt: Mutex<Option<Result<(), String>>>,
    control_error: Mutex<Option<String>>,
    replies_drained: AtomicBool,
    /// Latest program-requested clipboard write: monotonic serial and text.
    clipboard: Mutex<Option<(u64, String)>>,
    clipboard_serial: AtomicU64,
}

impl State {
    fn observe_agent(
        &self,
        agent: Option<TerminalAgentSnapshot>,
        terminal: &WorkspaceTerminalId,
    ) -> Result<(), String> {
        if agent
            .as_ref()
            .is_some_and(|agent| &agent.run.terminal != terminal)
        {
            return Err("Terminal agent evidence belongs to another terminal".into());
        }
        if let Some(agent) = agent.as_ref().filter(|agent| agent.resume_observed) {
            *self.resume_selection.lock_or_recover() = Some(agent.resume_locator.clone());
        }
        *self.agent.lock_or_recover() = agent.map(Arc::new);
        Ok(())
    }
}

/// Parser replies are buffered; the parser never feeds its own input channel.
#[derive(Clone)]
struct ReplySink(Arc<Mutex<Vec<u8>>>);

impl ReplySink {
    fn send(&self, reply: String) -> Result<(), String> {
        let mut buffer = self.0.lock_or_recover();
        if buffer.len().saturating_add(reply.len()) > REPLY_LIMIT {
            return Err("Terminal reply buffer is full".into());
        }
        buffer.extend_from_slice(reply.as_bytes());
        Ok(())
    }
}

/// Largest program-requested clipboard write this terminal accepts. It is text,
/// not a file: anything larger is truncated at a character boundary, never
/// buffered unbounded and never split mid-scalar.
const MAX_CLIPBOARD: usize = 256 << 10;

fn bounded_clipboard(mut text: String) -> String {
    if text.len() <= MAX_CLIPBOARD {
        return text;
    }
    let mut end = MAX_CLIPBOARD;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

/// Alacritty's event boundary has no toolkit dependency.
///
/// Match the GPUI baseline: format color replies immediately from renderer
/// defaults, then queue the formatted bytes with every other parser reply.
/// The handler never locks the emulator or retains a color-query callback.
pub(super) struct TerminalEvents {
    state: Arc<State>,
    replies: ReplySink,
}

impl EventListener for TerminalEvents {
    fn send_event(&self, event: Event) {
        let reply = match event {
            // `alacritty_terminal` reports DEC Mode 2031 as unrecognized (`0`);
            // `color_scheme::ColorSchemeScanner` emits the authoritative reply.
            Event::PtyWrite(text) if text == "\x1b[?2031;0$y" => None,
            Event::PtyWrite(text) => Some(text),
            Event::Title(title) => {
                *self.state.title.lock_or_recover() = bounded(title);
                None
            }
            Event::ResetTitle => {
                self.state.title.lock_or_recover().clear();
                None
            }
            Event::ColorRequest(index, format) => {
                let defaults = *self.state.colors.lock_or_recover();
                if self.state.focus_owned.load(Ordering::Acquire)
                    && (index == alacritty_terminal::vte::ansi::NamedColor::Foreground as usize
                        || index == alacritty_terminal::vte::ansi::NamedColor::Background as usize)
                {
                    *self.state.last_queried_dark.lock_or_recover() =
                        Some(is_dark_rgb(defaults[1]));
                }
                Some(format(default_color(index, defaults)))
            }
            // OSC 52 write: a program asks the system clipboard to take text.
            // Only the bounded payload crosses the thread boundary; the UI side
            // writes the pasteboard and never blocks this parser.
            Event::ClipboardStore(_, text) => {
                let text = bounded_clipboard(text);
                if !text.is_empty() {
                    let serial = self
                        .state
                        .clipboard_serial
                        .fetch_add(1, Ordering::AcqRel)
                        .saturating_add(1);
                    *self.state.clipboard.lock_or_recover() = Some((serial, text));
                    crate::perf::count(Counter::ClipboardStore);
                }
                None
            }
            // OSC 52 read: refusing is the private default. The empty reply is
            // what this terminal already advertised, so nothing changes for a
            // program that asked.
            Event::ClipboardLoad(_, format) => {
                crate::perf::count(Counter::ClipboardLoadDenied);
                Some(format(""))
            }
            Event::TextAreaSizeRequest(format) => {
                let size = *self.state.size.lock_or_recover();
                Some(format(WindowSize {
                    num_lines: size.rows,
                    num_cols: size.columns,
                    cell_width: size.cell_width,
                    cell_height: size.cell_height,
                }))
            }
            _ => None,
        };
        if let Some(reply) = reply
            && let Err(error) = self.replies.send(reply)
        {
            *self.state.error.lock_or_recover() = Some(error);
        }
        self.state.dirty.store(true, Ordering::Release);
    }
}

/// One observation of a daemon-owned terminal. Dropping this stops reading; only
/// an explicit shutdown closes the process.
pub(super) struct Runtime {
    clear: Sender<Completion>,
    term: Arc<Mutex<Term<TerminalEvents>>>,
    state: Arc<State>,
    replies: ReplySink,
    input: InputSender,
    worker: Mutex<Option<JoinHandle<()>>>,
    control: Mutex<Option<tokio::task::JoinHandle<()>>>,
    detached: Arc<AtomicBool>,
}

impl Runtime {
    pub(super) fn resume_selection(&self) -> Option<Option<String>> {
        self.state.resume_selection.lock_or_recover().clone()
    }

    pub(super) fn focus_owned(&self) -> bool {
        self.state.focus_owned.load(Ordering::Acquire)
    }

    pub(super) fn parser_present(&self) -> bool {
        self.state.parser_present.load(Ordering::Relaxed)
    }

    pub(super) fn sync_pending_bytes(&self) -> usize {
        self.state.sync_pending.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn observe(
        remote: Box<dyn Pty>,
        terminal: WorkspaceTerminalId,
    ) -> Result<Arc<Self>, TerminalStartError> {
        Self::observe_with(
            remote,
            terminal,
            TerminalSize::default(),
            Arc::new(Store::default()),
            None,
            None,
        )
    }

    /// Called on the launch executor, never on the UI thread.
    fn observe_with(
        remote: Box<dyn Pty>,
        terminal: WorkspaceTerminalId,
        size: TerminalSize,
        images: Arc<Store>,
        termini: Option<Arc<crate::termini::Stream>>,
        initial_colors: Option<[Rgb; 2]>,
    ) -> Result<Arc<Self>, TerminalStartError> {
        let size = remote.initial_size().unwrap_or(size);
        let (queue, receive) = mpsc::channel(INPUT_QUEUE);
        let (clear, clear_receive) = mpsc::channel(INPUT_QUEUE);
        let (wake, readiness) = wait::channel();
        let output_wake = wake.clone();
        remote.set_wake(Arc::new(move || {
            let _ = output_wake.notify();
        }));
        let input = InputSender { queue, wake };
        let initial_focus_owned = remote.initial_focus_owned();
        let state = Arc::new(State {
            images,
            termini,
            dirty: AtomicBool::new(true),
            sync_pending: AtomicUsize::new(0),
            parser_present: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            focus_owned: AtomicBool::new(initial_focus_owned),
            color_scheme_reporting: AtomicBool::new(false),
            last_queried_dark: Mutex::new(None),
            title: Mutex::new(String::new()),
            agent: Mutex::new(None),
            program_status: Mutex::new(None),
            resume_selection: Mutex::new(None),
            error: Mutex::new(None),
            exit_code: Mutex::new(None),
            size: Mutex::new(size),
            colors: Mutex::new(initial_colors.unwrap_or([
                Rgb {
                    r: 220,
                    g: 220,
                    b: 220,
                },
                Rgb {
                    r: 20,
                    g: 20,
                    b: 20,
                },
            ])),
            close_receipt: Mutex::new(None),
            control_error: Mutex::new(None),
            replies_drained: AtomicBool::new(false),
            clipboard: Mutex::new(None),
            clipboard_serial: AtomicU64::new(0),
        });
        let replies = Arc::new(Mutex::new(Vec::new()));
        let events = || TerminalEvents {
            state: state.clone(),
            replies: ReplySink(replies.clone()),
        };
        let term = Arc::new(Mutex::new(Term::new(terminal_config(), &size, events())));
        let detached = Arc::new(AtomicBool::new(false));
        let worker_state = state.clone();
        let worker_term = term.clone();
        let worker_replies = replies.clone();
        let worker_detached = detached.clone();
        let split = remote.split_control();
        if remote.event_driven() && split.is_none() {
            return Err(TerminalStartError::new(
                "writer",
                "unsupported",
                "event-driven PTY requires an isolated control handle".into(),
            ));
        }
        let mut parser_receive = Some(receive);
        let mut control_worker_handle = None;
        if let Some(control) = split {
            let receive = parser_receive.take().expect("control receiver");
            let state = state.clone();
            let term = term.clone();
            let detached = detached.clone();
            let wake = input.wake.clone();
            control_worker_handle = Some(crate::executor::runtime().spawn(async move {
                let result = tokio::spawn(control_worker(
                    control,
                    receive,
                    state.clone(),
                    term,
                    detached,
                    wake.clone(),
                ))
                .await;
                if result.is_err() {
                    *state.control_error.lock_or_recover() =
                        Some("Terminal control worker panicked".into());
                    *state.close_receipt.lock_or_recover() = Some(Err(
                        "Terminal control worker panicked; close outcome unknown".into(),
                    ));
                    let _ = wake.notify();
                }
            }));
        }
        let worker_queue = if parser_receive.is_none() {
            Some(input.queue.clone())
        } else {
            None
        };
        let worker = thread::Builder::new()
            .name(format!("terminal-observer-{}", remote.id()))
            .spawn(move || {
                let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    observe::run(
                        remote.as_ref(),
                        observe::Parts {
                            state: &worker_state,
                            terminal: &terminal,
                            term: &worker_term,
                            replies: &worker_replies,
                            detached: &worker_detached,
                            readiness,
                            clear: clear_receive,
                            receive: parser_receive,
                            writer: worker_queue,
                        },
                    )
                }))
                .unwrap_or_else(|_| Err("Terminal observer panicked".to_owned()));
                if let Err(error) = result {
                    *worker_state.agent.lock_or_recover() = None;
                    *worker_state.program_status.lock_or_recover() = None;
                    *worker_state.error.lock_or_recover() = Some(error);
                    worker_state.dirty.store(true, Ordering::Release);
                }
            })
            .map_err(|error| {
                detached.store(true, Ordering::Release);
                let _ = input.wake.notify();
                TerminalStartError::new("reader", "io", error.to_string())
            })?;
        Ok(Arc::new(Self {
            clear,
            term,
            state,
            replies: ReplySink(replies),
            input,
            worker: Mutex::new(Some(worker)),
            control: Mutex::new(control_worker_handle),
            detached,
        }))
    }

    /// Completion travels with the original input to the actual remote call.
    pub(super) fn write_applied(&self, bytes: Vec<u8>, completion: Completion) {
        if self.exited() || self.state.closing.load(Ordering::Acquire) {
            completion.finish(Err("Terminal is closed".into()));
        } else if bytes.is_empty() || bytes.len() > WRITE_LIMIT {
            completion.finish(Err(format!(
                "Terminal input requires 1..={WRITE_LIMIT} bytes"
            )));
        } else {
            let _ = self.input.try_send(Input::Write(bytes, Some(completion)));
        }
    }

    pub(super) fn resize_applied(&self, size: TerminalSize, completion: Completion) {
        if size.rows < 2
            || size.columns < 2
            || self.exited()
            || self.state.closing.load(Ordering::Acquire)
        {
            completion.finish(Err("Terminal resize is unavailable or invalid".into()));
        } else {
            let _ = self.input.try_send(Input::Resize(size, Some(completion)));
        }
    }

    pub(super) fn focus_applied(&self, size: Option<TerminalSize>, completion: Completion) {
        if self.exited() || self.state.closing.load(Ordering::Acquire) {
            completion.finish(Err("Terminal focus is unavailable".into()));
        } else if size.is_some_and(|s| s.rows < 2 || s.columns < 2) {
            completion.finish(Err("Terminal resize is unavailable or invalid".into()));
        } else {
            let _ = self.input.try_send(Input::Focus(size, Some(completion)));
        }
    }

    pub(super) fn close_receipt(&self) -> Option<Result<(), String>> {
        self.state.close_receipt.lock_or_recover().clone()
    }

    pub(super) fn exit_code(&self) -> Option<u32> {
        *self.state.exit_code.lock_or_recover()
    }

    pub(super) fn size(&self) -> TerminalSize {
        *self.state.size.lock_or_recover()
    }

    /// Default foreground and background the emulator reports for cells that name
    /// them; frame capture resolves the whole palette against this pair.
    pub(super) fn defaults(&self) -> [Rgb; 2] {
        *self.state.colors.lock_or_recover()
    }

    /// Selection lives in the emulator; the view only reports cell endpoints.
    pub(super) fn select(&self, start: (i32, u16), end: (i32, u16), block: bool) {
        let point =
            |(line, column): (i32, u16)| Point::new(Line(line), Column(usize::from(column)));
        let kind = if block {
            SelectionType::Block
        } else {
            SelectionType::Simple
        };
        let mut selection = Selection::new(kind, point(start), Side::Left);
        selection.update(point(end), Side::Right);
        self.term.lock_or_recover().selection = Some(selection);
        self.state.dirty.store(true, Ordering::Release);
    }

    /// Wake the parser/observer thread so it can service a pending snapshot.
    pub(super) fn wake_observation(&self) {
        let _ = self.input.wake.notify();
    }

    pub(super) fn clear_applied(&self, completion: Completion) {
        match self.clear.try_send(completion) {
            Ok(()) => {
                let _ = self.input.wake.notify();
            }
            Err(TrySendError::Full(completion)) => {
                completion.finish(Err("Terminal clear queue is full".into()))
            }
            Err(TrySendError::Closed(completion)) => {
                completion.finish(Err("Terminal observer stopped".into()))
            }
        }
    }

    pub(super) fn scroll(&self, delta: i32) {
        if delta == 0 {
            return;
        }
        self.term
            .lock_or_recover()
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(delta));
        self.state.dirty.store(true, Ordering::Release);
    }
}

impl Runtime {
    /// Latest program-requested clipboard write, if any. Inherent: it is read by
    /// the concrete runtime, not by the generic settlement shape.
    pub(super) fn clipboard(&self) -> Option<(u64, String)> {
        self.state.clipboard.lock_or_recover().clone()
    }
}

impl Runtime {
    pub(super) fn program_status(&self) -> Option<ProgramStatus> {
        self.state.program_status.lock_or_recover().clone()
    }
}

impl TerminalRuntime for Runtime {
    type Events = TerminalEvents;

    fn with_term<T>(&self, read: impl FnOnce(&mut Term<Self::Events>) -> T) -> T {
        read(&mut self.term.lock_or_recover())
    }

    fn take_changed(&self) -> bool {
        self.state.dirty.swap(false, Ordering::AcqRel)
    }

    fn title(&self) -> String {
        self.state.title.lock_or_recover().clone()
    }

    fn set_default_colors(&self, foreground: Rgb, background: Rgb) {
        let prev = {
            let mut colors = self.state.colors.lock_or_recover();
            let prev = *colors;
            *colors = [foreground, background];
            prev
        };
        if prev != [foreground, background] {
            self.state.dirty.store(true, Ordering::Release);
            let prev_dark = is_dark_rgb(prev[1]);
            let next_dark = is_dark_rgb(background);
            if prev_dark != next_dark
                && self.state.color_scheme_reporting.load(Ordering::Acquire)
                && self.state.focus_owned.load(Ordering::Acquire)
            {
                match self
                    .replies
                    .send(color_scheme::scheme_report(next_dark).into())
                {
                    Ok(()) => *self.state.last_queried_dark.lock_or_recover() = Some(next_dark),
                    Err(error) => *self.state.error.lock_or_recover() = Some(error),
                }
            }
            self.wake_observation();
        }
    }

    fn default_color(index: usize, defaults: [Rgb; 2]) -> Rgb {
        default_color(index, defaults)
    }

    fn agent_snapshot(&self) -> Option<Arc<TerminalAgentSnapshot>> {
        self.state.agent.lock_or_recover().clone()
    }

    fn error(&self) -> Option<String> {
        self.state.error.lock_or_recover().clone()
    }

    fn exited(&self) -> bool {
        self.state.exited.load(Ordering::Acquire)
    }

    fn cleanup_finished(&self) -> bool {
        self.worker
            .try_lock()
            .is_ok_and(|worker| worker.as_ref().is_none_or(JoinHandle::is_finished))
            && self.control.try_lock().is_ok_and(|worker| {
                worker
                    .as_ref()
                    .is_none_or(tokio::task::JoinHandle::is_finished)
            })
    }

    fn write(&self, bytes: Vec<u8>) -> Result<(), String> {
        if self.exited() || self.state.closing.load(Ordering::Acquire) {
            return Err("Terminal is closed".into());
        }
        if bytes.is_empty() || bytes.len() > WRITE_LIMIT {
            return Err(format!("Terminal input requires 1..={WRITE_LIMIT} bytes"));
        }
        self.input.try_send(Input::Write(bytes, None))
    }

    fn resize(&self, size: TerminalSize) -> Result<(), String> {
        if size.rows < 2 || size.columns < 2 || self.exited() {
            return Ok(());
        }
        self.input.try_send(Input::Resize(size, None))
    }

    fn request_shutdown(&self) {
        self.state.closing.store(true, Ordering::Release);
        let _ = self.input.wake.notify();
    }

    fn shutdown_until(&self, deadline: Instant) -> Result<(), String> {
        match self.close_until(deadline) {
            CloseSettlement::JoinPending => {
                Err("Terminal did not stop before the close deadline".into())
            }
            CloseSettlement::Settled(result) => result,
        }
    }
}

/// Only a real join can settle close; remote error text is never control flow.
pub(super) enum CloseSettlement {
    JoinPending,
    Settled(Result<(), String>),
}

impl Runtime {
    pub(super) fn close_until(&self, deadline: Instant) -> CloseSettlement {
        self.request_shutdown();
        let mut worker = loop {
            match self.worker.try_lock() {
                Ok(worker) => break worker,
                Err(TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return CloseSettlement::JoinPending;
                    }
                    thread::sleep(
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(5)),
                    );
                }
            }
        };
        while worker.as_ref().is_some_and(|worker| !worker.is_finished()) {
            if Instant::now() >= deadline {
                return CloseSettlement::JoinPending;
            }
            thread::sleep(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(5)),
            );
        }
        if let Some(worker) = worker.take()
            && worker.join().is_err()
        {
            return CloseSettlement::Settled(Err("Terminal observer join panicked".into()));
        }
        let Ok(mut control) = self.control.try_lock() else {
            return CloseSettlement::JoinPending;
        };
        while control.as_ref().is_some_and(|worker| !worker.is_finished()) {
            if Instant::now() >= deadline {
                return CloseSettlement::JoinPending;
            }
            thread::sleep(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(5)),
            );
        }
        // The completion flag is set only after the task and its owned lane have exited.
        control.take();
        CloseSettlement::Settled(match self.close_receipt() {
            Some(receipt) => receipt,
            // A process the daemon already reported exited has nothing left to close.
            None if self.exited() => Ok(()),
            None => Err("Terminal observation ended without a close receipt".into()),
        })
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Releasing the view is not a process close: detach stops reading only.
        self.detached.store(true, Ordering::Release);
        let _ = self.input.wake.notify();
    }
}

/// One admitted launch or attach, resolved to the daemon PTY on its own thread.
pub(super) struct ScopedFactory {
    opener: PtyOpener,
    scope: TerminalScope,
    attached: Option<u64>,
    initial_size: TerminalSize,
    initial_colors: Option<[Rgb; 2]>,
    images: Option<Arc<Store>>,
    termini: Option<Arc<crate::termini::Stream>>,
}

impl ScopedFactory {
    pub(super) fn launch(opener: PtyOpener, scope: TerminalScope) -> Self {
        Self {
            opener,
            scope,
            attached: None,
            initial_size: TerminalSize::default(),
            initial_colors: None,
            images: None,
            termini: None,
        }
    }

    pub(super) fn attach(opener: PtyOpener, scope: TerminalScope, terminal: u64) -> Self {
        Self {
            opener,
            scope,
            attached: Some(terminal),
            initial_size: TerminalSize::default(),
            initial_colors: None,
            images: None,
            termini: None,
        }
    }

    pub(super) fn with_initial_size(mut self, size: TerminalSize) -> Self {
        if size.rows >= 2 && size.columns >= 2 {
            self.initial_size = size;
        }
        self
    }

    pub(super) fn with_initial_colors(mut self, colors: Option<[Rgb; 2]>) -> Self {
        self.initial_colors = colors;
        self
    }

    pub(super) fn with_images(mut self, images: Option<Arc<Store>>) -> Self {
        self.images = images;
        self
    }

    pub(super) fn with_termini(mut self, stream: Option<Arc<crate::termini::Stream>>) -> Self {
        self.termini = stream;
        self
    }
}

impl TerminalFactory for ScopedFactory {
    type Runtime = Runtime;

    fn spawn(self, root: &Path) -> Result<Arc<Self::Runtime>, String> {
        self.spawn_classified(root)
            .map_err(|error| error.into_detail())
    }

    fn spawn_classified(self, root: &Path) -> Result<Arc<Self::Runtime>, TerminalStartError> {
        if root != self.scope.root() {
            return Err(TerminalStartError::new(
                "admission",
                "rejected",
                "terminal root disagrees with the admitted workspace".into(),
            ));
        }
        let size = self.initial_size;
        let remote = match self.attached {
            Some(terminal) => self
                .opener
                .attach(terminal)
                .map_err(|error| TerminalStartError::new("openpty", "unavailable", error)),
            None => self.opener.open_classified(size, self.scope.terminal()),
        }?;
        Runtime::observe_with(
            remote,
            self.scope.terminal().clone(),
            size,
            self.images.unwrap_or_else(|| Arc::new(Store::default())),
            self.termini,
            self.initial_colors,
        )
    }
}

fn bounded(mut text: String) -> String {
    const LIMIT: usize = 4096;
    if text.len() > LIMIT {
        let mut end = LIMIT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

#[cfg(test)]
mod tests;
