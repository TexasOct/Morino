//! NSH's own `Terminal` fed from the daemon PTY.
//!
//! The component (nsh-base) owns the hard parts: keyboard bindings, IME
//! composition, selection and copy, cursor drawing, resize settling and the
//! virtualized scrollback. This adapter only moves bytes: the controller's raw
//! journal into `TerminalApi::write_bytes`, and the component's `Data`/`Resize`
//! events back through the worker. A second alacritty parse in the controller
//! still owns status, title and OSC 52; none of that is duplicated here.
mod touch_keys;

use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Instant,
};

use alacritty_terminal::term::TermMode;
use nsh_base::{Terminal, TerminalApi, TerminalEmulatorFactory, TerminalEvent, TerminalProps};
use nsh_core::NodeId;
use nsh_core::element::{ImageSrc, image};
use nsh_core::{
    element::{ComponentRef, Prop, component_ref},
    prelude::*,
};

use super::{
    TerminalFocus, TerminalFont, mailbox,
    protocol::{self, Command, Frame},
};

/// How long a fresh grid waits for a compact snapshot before replaying raw
/// journal bytes (for example when the emulator owner is already gone).
const SNAPSHOT_WAIT: std::time::Duration = std::time::Duration::from_millis(750);
/// Upper bound for one replay turn; the journal itself is capped at 8 MiB.
const CATCH_UP_BYTES: usize = 8 * 1024 * 1024;

/// Cell metrics the component's font gives the grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Metrics {
    pub cell_width: f32,
    pub line_height: f32,
}

/// Canvas descent is a positive magnitude. Exclude the engine's leading.
fn line_height(natural: f32, size: f32, scale: f32, ratio: f32) -> f32 {
    let natural = if natural.is_finite() && natural > 0.0 {
        natural
    } else {
        size
    };
    let ratio = if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        1.0
    };
    (natural.max(1.0) * scale * ratio).ceil() / ratio
}

fn css(font: &TerminalFont) -> String {
    let family = font.family.clone().unwrap_or_else(|| "monospace".into());
    let families = nsh_core::css_font_families(&family);
    format!(
        "{}px {}",
        font.effective_size(),
        if families.is_empty() {
            "monospace"
        } else {
            &families
        }
    )
}

fn metrics(font: &TerminalFont) -> Metrics {
    let text = nsh_core::element::text_metrics(&css(font), "0000000000");
    let width = text.width.0 / 10.0;
    let size = font.effective_size() as f32;
    Metrics {
        // nsh-base uses this same fractional advance and NSH snaps each shared
        // boundary at layout time. Rounding the pitch here alone causes drift.
        cell_width: if width.is_finite() && width > 0.0 {
            width
        } else {
            size * 0.6
        },
        line_height: line_height(
            text.ascent.0 + text.descent.0,
            size,
            font.line_height_scale.scale() as f32,
            pixel_ratio(),
        ),
    }
}

impl Metrics {
    fn cells(self, pane: nsh_core::Size<Points>) -> (u32, u32) {
        let count =
            |span: f32, pitch: f32| (span / pitch).floor().clamp(1.0, f32::from(u16::MAX)) as u32;
        (
            count(pane.width.0, self.cell_width),
            count(pane.height.0, self.line_height),
        )
    }
}

/// Pinned nsh-base resizes its emulator from the list's layout event, not
/// from reactive font metrics. Change the list's *local* origin by two
/// points when its pitch changes, cancelling that inset on the terminal
/// element. This wakes the layout listener without moving the visible grid,
/// losing selection/scrollback, or bypassing the emulator's resize settle.
fn relayout_inset(measured: Memo<Metrics>) -> Signal<f32> {
    let inset = signal(0.0);
    let previous = Cell::new(measured.get_untracked());
    effect(move || {
        let next = measured.get();
        if previous.replace(next) != next {
            inset.set(2.0 - inset.get_untracked());
        }
    });
    inset
}

fn debug_line(message: impl std::fmt::Display) {
    if std::env::var_os("OCTARIUM_TERMINAL_DEBUG").is_none() {
        return;
    }
    eprintln!("{message}");
    if let Some(path) = std::env::var_os("OCTARIUM_TERMINAL_DEBUG_LOG") {
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{message}");
        }
    }
}

/// Everything one mounted terminal binds at construction.
pub(super) struct Inputs {
    pub notice: Signal<Option<mailbox::Notice>>,
    pub worker: Rc<super::observation::Worker>,
    pub font: Option<Rc<dyn Fn() -> TerminalFont>>,
    pub focus: Option<TerminalFocus>,
    pub clipboard: Signal<Option<(u64, String)>>,
    pub blocked: Rc<dyn Fn() -> bool>,
    pub active: Rc<dyn Fn() -> bool>,
    /// The terminal is the window's focused content.
    pub is_focused: Option<Rc<dyn Fn() -> bool>>,
    /// Some content (a composer, another pane) owns the keyboard.
    pub content_focused: Option<Rc<dyn Fn() -> bool>>,
}

pub(super) struct Grid {
    notice: Signal<Option<mailbox::Notice>>,
    worker: Rc<super::observation::Worker>,
    font: Option<Rc<dyn Fn() -> TerminalFont>>,
    focus: Option<TerminalFocus>,
    clipboard: Signal<Option<(u64, String)>>,
    blocked: Rc<dyn Fn() -> bool>,
    active: Rc<dyn Fn() -> bool>,
    is_focused: Option<Rc<dyn Fn() -> bool>>,
    content_focused: Option<Rc<dyn Fn() -> bool>>,
    terminal: ComponentRef<Terminal>,
    stream: Option<Arc<crate::termini::Stream>>,
    epoch: Cell<u64>,
    offset: Cell<usize>,
    consumed_clear: Cell<bool>,
    local_clear: Rc<Cell<bool>>,
    clipboard_serial: Cell<u64>,
    focused_once: Cell<bool>,
    focus_attempts: Cell<u8>,
    setup: Cell<bool>,
    metrics: Cell<Metrics>,
    settled_cells: Cell<Option<(u32, u32)>>,
    sent: Cell<Option<Size>>,
    /// A resize measured before the first frame arrived from the worker;
    /// flushed as soon as a frame is available.
    deferred: Cell<Option<Size>>,
    sequence: Cell<u64>,
    /// A press reported to a mouse-tracking program; its motion follows.
    captured: Cell<bool>,
    /// The component instance the journal was replayed into; a remount (a
    /// workspace switch) starts a fresh emulator that needs the journal again.
    node: Cell<Option<NodeId>>,
    /// Whether the journal replay for the mounted component is still waiting
    /// on its settled geometry. Cleared after the first usable size agrees with
    /// the controller grid; later collapses of a running grid never pause it.
    pending_replay: Cell<bool>,
    /// The component node whose resize event produced `settled_cells`.
    settled_node: Cell<Option<NodeId>>,
    /// The pane's visibility at the last tick, for focus-on-return.
    was_active: Cell<bool>,
    /// Waiting for a compact snapshot epoch: (epoch before the request, time).
    awaiting_snapshot: Cell<Option<(u64, Instant)>>,
    /// A raw epoch permitted to replay when no snapshot owner is available.
    replay_fallback: Cell<Option<u64>>,
    /// A modified Enter was sent as a key; a matching text commit from the
    /// hidden input within a few ticks is its echo, not a second newline.
    suppress_enter: Cell<u8>,
    /// Shell metadata from OSC 7/133 (cwd, command boundaries).
    shell: Arc<Mutex<super::emulator::ShellState>>,
    finished_serial: Cell<u64>,
    /// Fractional wheel steps carried between events (alt-screen arrows).
    wheel_leftover: Cell<f64>,
    /// The cursor is in its on phase (a ~530ms blink while focused).
    cursor_on: Signal<bool>,
    blink_ticks: Cell<u8>,
}

impl Grid {
    pub(super) fn new(inputs: Inputs) -> Rc<Self> {
        let initial = metrics(&inputs.font.as_ref().map(|font| font()).unwrap_or_default());
        let stream = mailbox::termini(inputs.worker.mount());
        Rc::new(Self {
            notice: inputs.notice,
            worker: inputs.worker,
            font: inputs.font,
            focus: inputs.focus,
            clipboard: inputs.clipboard,
            blocked: inputs.blocked,
            active: inputs.active,
            is_focused: inputs.is_focused,
            content_focused: inputs.content_focused,
            terminal: component_ref(),
            stream,
            epoch: Cell::new(0),
            offset: Cell::new(0),
            consumed_clear: Cell::new(false),
            local_clear: Rc::default(),
            clipboard_serial: Cell::new(0),
            focused_once: Cell::new(false),
            focus_attempts: Cell::new(0),
            setup: Cell::new(false),
            metrics: Cell::new(initial),
            settled_cells: Cell::new(None),
            sent: Cell::new(None),
            deferred: Cell::new(None),
            sequence: Cell::new(0),
            captured: Cell::new(false),
            node: Cell::new(None),
            pending_replay: Cell::new(false),
            settled_node: Cell::new(None),
            was_active: Cell::new(false),
            awaiting_snapshot: Cell::new(None),
            replay_fallback: Cell::new(None),
            suppress_enter: Cell::new(0),
            shell: Arc::default(),
            finished_serial: Cell::new(0),
            wheel_leftover: Cell::new(0.0),
            cursor_on: signal(true),
            blink_ticks: Cell::new(33),
        })
    }

    fn font(&self) -> TerminalFont {
        self.font.as_ref().map(|font| font()).unwrap_or_default()
    }

    fn frame(&self) -> Option<Arc<Frame>> {
        let notice = self.notice.get_untracked()?;
        mailbox::resolve(notice)
    }

    fn send(&self, command: Command) {
        let Some(frame) = self.frame() else { return };
        let sequence = self.sequence.get().wrapping_add(1).max(1);
        self.sequence.set(sequence);
        let event = protocol::Event {
            mount: frame.mount,
            sequence,
            generation: frame.generation,
            stroke_revision: 0,
            command,
        };
        if event.validate() {
            let _ = self.worker.submit(event);
        }
    }

    /// Whether this terminal holds the keyboard, as the window tracks it.
    fn terminal_focused(&self) -> bool {
        self.is_focused.as_ref().is_none_or(|focused| focused())
    }

    fn other_content_focused(&self) -> bool {
        self.content_focused
            .as_ref()
            .is_some_and(|focused| focused() && !self.terminal_focused())
    }

    /// The terminal took the keyboard: the window's content focus follows, so
    /// its restore handoff settles instead of asking again every tick.
    fn report_focus(&self) {
        if let Some(focus) = self.focus.as_ref() {
            (focus.focused)();
        }
    }

    fn api(&self) -> Option<Rc<TerminalApi>> {
        self.terminal.api::<TerminalApi>()
    }

    /// Moves the journal's new bytes into the component, resetting its parser on
    /// a gap so no suffix is fed into stale modes.
    fn pump(&self) {
        self.flush_resize();
        let Some(api) = self.api() else { return };
        let Some(stream) = self.stream.as_ref() else {
            return;
        };
        // A remounted component owns a fresh emulator. Start from the current
        // screen snapshot instead of replaying the raw history journal frame
        // by frame; agents paint their whole transcript again otherwise.
        let node = self.terminal.node();
        if let Some(node) = node {
            let previous = self.node.replace(Some(node));
            if previous != Some(node) {
                self.epoch.set(0);
                self.offset.set(0);
                self.consumed_clear.set(false);
                self.focus_attempts.set(0);
                self.focused_once.set(false);
                self.awaiting_snapshot.set(None);
                self.replay_fallback.set(None);
                self.pending_replay.set(true);
                if previous.is_some() {
                    self.sent.set(None);
                    self.deferred.set(None);
                    debug_line("nsh-terminal remount replay");
                }
            }
            // A fresh component's emulator starts at the default 80x24 grid, and
            // a collapsed first layout leaves that default in place (the
            // Alacritty adapter ignores unusable sizes). Replaying a snapshot
            // encoded for the real columns into that grid wraps and loses
            // alternate-screen rows before layout settles the size, and an
            // identical PTY resize is not resent to make the program redraw.
            // Hold the journal until this component settles a usable geometry
            // and the controller grid has taken that same size.
            if self.pending_replay.get() {
                if replay_geometry(
                    node,
                    self.settled_node.get(),
                    self.settled_cells.get(),
                    self.worker.known_size(),
                )
                .is_none()
                {
                    return;
                }
                self.pending_replay.set(false);
                if previous.is_some() {
                    self.resend_resize();
                }
                let (epoch, snapshot, len) = stream.marker();
                if !snapshot && (epoch != 0 || len != 0) {
                    stream.request_snapshot();
                    self.worker.request_snapshot();
                    self.awaiting_snapshot.set(Some((epoch, Instant::now())));
                    self.replay_fallback.set(None);
                    return;
                }
                self.awaiting_snapshot.set(None);
                self.replay_fallback.set(None);
            }
        }
        if let Some((before, since)) = self.awaiting_snapshot.get() {
            let (epoch, snapshot, _) = stream.marker();
            if snapshot && epoch != before {
                self.awaiting_snapshot.set(None);
                self.replay_fallback.set(None);
            } else if since.elapsed() >= SNAPSHOT_WAIT {
                self.awaiting_snapshot.set(None);
                self.replay_fallback.set(Some(epoch));
            } else {
                return;
            }
        }
        let mut total = 0usize;
        let mut replaying = false;
        loop {
            let read = stream.read(
                self.epoch.get(),
                self.offset.get(),
                self.consumed_clear.get(),
            );
            let epoch = read.epoch;
            let reset = epoch != self.epoch.get() || read.missed;
            if reset {
                let allowed = read.snapshot || self.replay_fallback.get() == Some(epoch);
                if !allowed {
                    // A fresh parser epoch is raw history again: request a
                    // compact snapshot and wait instead of painting history.
                    stream.request_snapshot();
                    self.worker.request_snapshot();
                    self.awaiting_snapshot.set(Some((epoch, Instant::now())));
                    self.replay_fallback.set(None);
                    return;
                }
                self.replay_fallback.set(None);
                replaying = true;
                self.epoch.set(epoch);
                self.consumed_clear.set(false);
                self.sent.set(None);
                self.deferred.set(None);
                debug_line(format_args!("nsh-terminal replay epoch {epoch}"));
                api.reset();
            }
            if !read.bytes.is_empty() {
                if total == 0 {
                    debug_line(format_args!(
                        "nsh-terminal pump epoch={epoch} bytes={}",
                        read.bytes.len()
                    ));
                }
                api.write_bytes(&read.bytes);
                self.consumed_clear.set(false);
                total = total.saturating_add(read.bytes.len());
            }
            self.offset.set(read.offset);
            if read.clear_after {
                // The upstream API has no local-mutation entry point. An empty
                // local write invalidates the view; the adapter sees this flag
                // synchronously without feeding anything to its VT parser.
                self.local_clear.set(true);
                api.write_bytes(&[]);
                self.consumed_clear.set(true);
            }
            // Live reads stay one bounded turn; replay epochs (snapshots and
            // rare fallbacks) are drained before returning so the component
            // paints the final screen once instead of animating every chunk.
            if !replaying || read.bytes.is_empty() || total >= CATCH_UP_BYTES {
                break;
            }
            if stream.marker().0 != epoch {
                break;
            }
        }
    }

    /// Tells the program its size again, so a remounted view's emulator is
    /// repainted by the program rather than staying blank.
    fn resend_resize(&self) {
        if let Some((columns, rows)) = self.settled_cells.get() {
            self.resize_from(columns, rows);
        } else if let Some(frame) = self.frame() {
            self.resize_from(u32::from(frame.columns), u32::from(frame.rows));
        }
    }

    fn resize_from(&self, columns: u32, rows: u32) {
        // NSH clamps an unlaid-out or collapsed viewport to one cell. The
        // Alacritty adapter keeps its last real size in that case; do not
        // shrink the controller grid or tell the program to redraw either.
        if columns < 2 || rows < 2 {
            self.deferred.set(None);
            return;
        }
        let metrics = self.metrics.get();
        let cell_width = metrics.cell_width.ceil().clamp(1.0, 512.0) as u16;
        let cell_height = metrics.line_height.ceil().clamp(1.0, 512.0) as u16;
        let size: Size = (
            rows.clamp(1, 65535) as u16,
            columns.clamp(1, 65535) as u16,
            cell_width,
            cell_height,
        );
        if !protocol::valid_size(size.0, size.1, size.2, size.3) {
            return;
        }
        if self.sent.get() == Some(size) {
            self.deferred.set(None);
            return;
        }
        self.apply_resize(size);
    }

    /// Hands the program one PTY resize. NSH already settles layout changes
    /// before resizing its emulator and emitting `TerminalEvent::Resize`, so
    /// the child process must receive the same geometry immediately rather than
    /// lagging behind an already-reflowed display grid.
    fn apply_resize(&self, size: Size) {
        if self.worker.known_size() == Some(size) {
            self.deferred.set(None);
            self.sent.set(Some(size));
            return;
        }
        if self.frame().is_none() {
            self.deferred.set(Some(size));
            return;
        }
        self.deferred.set(None);
        if debug_line_enabled() {
            debug_line(format_args!("nsh-terminal resize -> {}x{}", size.1, size.0));
        }
        self.sent.set(Some(size));
        self.send(Command::Resize {
            rows: size.0,
            columns: size.1,
            width: size.2,
            height: size.3,
        });
    }

    /// Flushes a resize that arrived before the first frame from the worker.
    fn flush_resize(&self) {
        let Some(size) = self.deferred.get() else {
            return;
        };
        if self.sent.get() == Some(size) {
            self.deferred.set(None);
            return;
        }
        if self.frame().is_none() {
            return;
        }
        self.apply_resize(size);
    }

    /// The cell under a pointer position, clamped to the reported grid.
    fn cell_in(&self, position: Point<Points>, columns: u16, rows: u16) -> (u16, u16) {
        cell_at_position(position, self.metrics.get(), columns, rows)
    }

    /// The program asked for the mouse (mode 1000/1002/1003); local selection
    /// and scrolling then belong to it.
    fn tracking(&self) -> Option<Arc<Frame>> {
        let frame = self.frame()?;
        TermMode::from_bits_retain(frame.mode)
            .intersects(TermMode::MOUSE_MODE)
            .then_some(frame)
    }

    fn mouse_press(&self, event: &PressEvent) {
        if (self.blocked)() {
            return;
        }
        if let Some(api) = self.api() {
            api.focus();
        }
        self.report_focus();
        let Some(frame) = self.tracking() else { return };
        let (column, row) = self.cell_in(event.position, frame.columns, frame.rows);
        self.captured.set(true);
        self.send(Command::Mouse {
            column,
            row,
            kind: protocol::MouseKind::Press,
            button: Some(protocol::Button::Left),
            shift: event.modifiers.shift,
            alt: event.modifiers.alt,
            control: event.modifiers.ctrl,
        });
    }

    fn mouse_move(&self, event: &MouseEvent) {
        if !self.captured.get() {
            return;
        }
        let Some(frame) = self.tracking() else {
            return;
        };
        let (column, row) = self.cell_in(event.position, frame.columns, frame.rows);
        self.send(Command::Mouse {
            column,
            row,
            kind: protocol::MouseKind::Motion,
            button: Some(protocol::Button::Left),
            shift: event.modifiers.shift,
            alt: event.modifiers.alt,
            control: event.modifiers.ctrl,
        });
    }

    fn mouse_up(&self, event: &MouseEvent) {
        if !self.captured.replace(false) {
            return;
        }
        let Some(frame) = self.tracking() else {
            return;
        };
        let (column, row) = self.cell_in(event.position, frame.columns, frame.rows);
        self.send(Command::Mouse {
            column,
            row,
            kind: protocol::MouseKind::Release,
            button: Some(protocol::Button::Left),
            shift: event.modifiers.shift,
            alt: event.modifiers.alt,
            control: event.modifiers.ctrl,
        });
    }

    fn mouse_wheel(&self, event: &WheelEvent) {
        let Some(frame) = self.tracking() else {
            return;
        };
        let metrics = self.metrics.get();
        let (dx, dy) = match event.delta {
            WheelDelta::Points(point) => (
                point.x.0 / metrics.cell_width.max(1.0),
                point.y.0 / metrics.line_height.max(1.0),
            ),
            WheelDelta::Lines(point) => (point.x, point.y),
        };
        let (column, row) = self.cell_in(event.position, frame.columns, frame.rows);
        debug_line(format_args!(
            "nsh-terminal wheel at {column},{row} dx={dx} dy={dy}"
        ));
        self.send(Command::Wheel {
            column,
            row,
            dx: f64::from(dx),
            dy: f64::from(dy),
            shift: event.modifiers.shift,
            alt: event.modifiers.alt,
            control: event.modifiers.ctrl,
        });
    }

    /// A command the shell marked finished (OSC 133) over the threshold is a
    /// desktop notification when the terminal is not the focused content.
    fn poll_shell(&self) {
        let (finished, cwd) = {
            let shell = self.shell.lock().unwrap_or_else(|p| p.into_inner());
            let finished = shell
                .finished
                .as_ref()
                .map(|finished| (finished.serial, finished.code, finished.seconds));
            (finished, shell.cwd.clone())
        };
        if let Some((serial, code, seconds)) = finished
            && serial > self.finished_serial.get()
        {
            self.finished_serial.set(serial);
            if debug_line_enabled() {
                debug_line(format_args!(
                    "nsh-terminal command finished code={code:?} {seconds}s cwd={cwd:?}"
                ));
            }
            if let Some((title, body)) = super::emulator::completion_notice(
                code,
                seconds,
                self.terminal_focused(),
                cwd.as_deref(),
            ) {
                let id = format!("octarium-terminal-command-{serial}");
                drop(nsh_core::element::show_notification(
                    nsh_core::notifications::Notification::new(id, title, body),
                ));
            }
        }
    }

    /// Whether the program is on the alternate screen (full-screen TUI).
    fn alt_screen(&self) -> bool {
        self.frame().is_some_and(|frame| {
            TermMode::from_bits_retain(frame.mode).contains(TermMode::ALT_SCREEN)
        })
    }

    /// A full-screen program that asked for no mouse owns its own scrolling:
    /// the wheel becomes arrow keys, as modern terminals do.
    fn wheel_fallback(&self, event: &WheelEvent) {
        if self.tracking().is_some() || !self.alt_screen() {
            return;
        }
        let metrics = self.metrics.get();
        let lines = match event.delta {
            WheelDelta::Points(point) => point.y.0 / metrics.line_height.max(1.0),
            WheelDelta::Lines(point) => point.y,
        };
        let (steps, leftover) = wheel_steps(f64::from(lines), self.wheel_leftover.get());
        self.wheel_leftover.set(leftover);
        if steps == 0 {
            return;
        }
        let key = if steps > 0 { "ArrowUp" } else { "ArrowDown" };
        for _ in 0..steps.unsigned_abs().min(20) {
            self.send(Command::Key {
                key: key.to_owned(),
                shift: event.modifiers.shift,
                alt: event.modifiers.alt,
                control: event.modifiers.ctrl,
                platform: false,
                character: None,
            });
        }
        debug_line(format_args!(
            "nsh-terminal alt wheel->{key} x{}",
            steps.unsigned_abs()
        ));
    }

    pub(super) fn setup(self: &Rc<Self>) {
        if self.setup.replace(true) {
            return;
        }
        {
            let grid = self.clone();
            let timer = set_interval(std::time::Duration::from_millis(16), move || {
                grid.pump();
                grid.suppress_enter
                    .set(grid.suppress_enter.get().saturating_sub(1));
                grid.poll_shell();
                // Blink only while this terminal owns the keyboard.
                if grid.terminal_focused() {
                    let left = grid.blink_ticks.get().saturating_sub(1);
                    grid.blink_ticks.set(left);
                    if left == 0 {
                        grid.blink_ticks.set(33);
                        grid.cursor_on.update(|on| *on = !*on);
                    }
                } else if !grid.cursor_on.get() {
                    grid.cursor_on.set(true);
                    grid.blink_ticks.set(33);
                }
                // Coming back from another workspace takes the keyboard again
                // (a deliberate blur inside this pane does not: the edge is
                // the activation, not the focus).
                let active = (grid.active)();
                if active != grid.was_active.replace(active) && active {
                    grid.focused_once.set(false);
                    grid.focus_attempts.set(0);
                }
                if !grid.focused_once.get()
                    && !grid.other_content_focused()
                    && (grid.active)()
                    && !(grid.blocked)()
                    && let Some(api) = grid.api()
                {
                    let attempt = grid.focus_attempts.get();
                    // A short window only: a composer the user moved to must
                    // not be pulled back to the terminal.
                    if attempt < 5 {
                        debug_line(format_args!("nsh-terminal focus attempt {attempt}"));
                        api.focus();
                        grid.focus_attempts.set(attempt + 1);
                    } else {
                        grid.focused_once.set(true);
                    }
                }
            });
            cleanup(move || timer.cancel());
        }
        {
            let grid = self.clone();
            effect(move || {
                if let Some((serial, text)) = grid.clipboard.get()
                    && serial > grid.clipboard_serial.get()
                {
                    grid.clipboard_serial.set(serial);
                    drop(nsh_core::element::set_clipboard_text(text));
                }
            });
        }
        if let Some(focus) = self.focus.as_ref() {
            let grid = Rc::downgrade(self);
            let alive = Rc::new(Cell::new(true));
            let retire = alive.clone();
            cleanup(move || retire.set(false));
            (focus.register)(Rc::new(move || {
                let Some(grid) = grid.upgrade().filter(|_| alive.get()) else {
                    return;
                };
                if let Some(api) = grid.api() {
                    api.focus();
                }
                grid.report_focus();
            }));
        }
        let grid = self.clone();
        effect(move || {
            if (grid.active)() && !(grid.blocked)() && grid.terminal_focused() {
                let grid = grid.clone();
                on_key_with(
                    "cmd+k",
                    KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| {
                        if (grid.active)() && !(grid.blocked)() && grid.terminal_focused() {
                            grid.send(Command::Clear);
                        }
                    },
                );
            }
        });
        // Enter with a modifier is the terminal's own key: agent input boxes
        // use Shift+Enter for a newline. The controller's encoder decides the
        // bytes from the program's modes (kitty CSI-u when negotiated, else
        // the legacy carriage return).
        for (binding, shift, alt) in [("shift+enter", true, false), ("alt+enter", false, true)] {
            let grid = self.clone();
            on_key_with(
                binding,
                nsh_core::element::KeyOptions {
                    when: nsh_core::keymap::When::Always,
                    repeat: true,
                    for_focus: true,
                    ..Default::default()
                },
                move |_| {
                    debug_line(format_args!("nsh-terminal binding {binding}"));
                    if (grid.blocked)() || !grid.terminal_focused() {
                        return;
                    }
                    grid.suppress_enter.set(20);
                    grid.send(Command::Key {
                        key: "Enter".to_owned(),
                        shift,
                        alt,
                        control: false,
                        platform: false,
                        character: None,
                    });
                },
            );
        }
    }

    pub(super) fn view(self: &Rc<Self>) -> AnyElement {
        let shell = self.shell.clone();
        let local_clear = self.local_clear.clone();
        provide_context(TerminalEmulatorFactory::new(move |size, scrollback| {
            Box::new(
                super::emulator::AlacrittyEmulator::with_shell(size, scrollback, shell.clone())
                    .with_local_clear(local_clear.clone()),
            )
        }));
        let grid = self.clone();
        let font = computed(move || grid.font());
        let measured = computed(move || metrics(&font.get()));
        let pane = signal(None::<nsh_core::Size<Points>>);
        let inset = relayout_inset(measured);
        let previous_metrics = Cell::new(measured.get_untracked());
        let grid = self.clone();
        effect(move || {
            let next = measured.get();
            grid.metrics.set(next);
            // NSH only emits Resize when the settled counts change. A new
            // pitch can still require a PTY update for the same cell counts.
            if previous_metrics.replace(next) != next
                && let (Some(pane), Some((columns, rows))) =
                    (pane.get_untracked(), grid.settled_cells.get())
                && next.cells(pane) == (columns, rows)
            {
                grid.resize_from(columns, rows);
            }
        });
        let events = {
            let grid = self.clone();
            move |event: &TerminalEvent| match event {
                TerminalEvent::Data(data) => {
                    debug_line(format_args!("nsh-terminal data {:?}", data));
                    grid.report_focus();
                    // Shift/Alt+Enter: the input may also commit a newline;
                    // the key bytes were already sent.
                    if data.as_ref() == "\r" && grid.suppress_enter.get() > 0 {
                        // Both the component's Enter binding and the input's
                        // commit may echo the modified Enter: drop them all
                        // until the window closes.
                        debug_line("nsh-terminal drop enter echo");
                        return;
                    }
                    grid.send(Command::Text(data.to_string()));
                }
                TerminalEvent::Resize(columns, rows) => {
                    grid.settled_cells.set(Some((*columns, *rows)));
                    grid.settled_node.set(grid.terminal.node());
                    grid.resize_from(*columns, *rows);
                }
                TerminalEvent::TitleChange(_) | TerminalEvent::Bell => {}
            }
        };
        // Decoded images from the byte journal, under the glyphs. Placement is in
        // screen cells; while the component's local scrollback is scrolled the
        // overlay keeps screen coordinates (documented limitation).
        let pictures = {
            let grid = self.clone();
            computed(move || {
                let Some(frame) = grid.frame() else {
                    return Vec::new();
                };
                let Some(store) = mailbox::images(frame.mount) else {
                    return Vec::new();
                };
                store
                    .placements(frame.offset, frame.rows)
                    .into_iter()
                    .filter_map(|placement| {
                        let row = placement.line + frame.offset as i32;
                        if row < 0 || row >= i32::from(frame.rows) {
                            return None;
                        }
                        let rgba = store.rgba(placement.id)?;
                        Some((row, placement, rgba))
                    })
                    .collect::<Vec<_>>()
            })
        };
        let pictures = dynamic(move || {
            let metrics = measured.get();
            let mut layer = Vec::new();
            for (row, placement, rgba) in pictures.get() {
                layer.push(
                    image(ImageSrc::rgba(
                        placement.width,
                        placement.height,
                        (*rgba).clone(),
                    ))
                    .absolute()
                    .left(px(f32::from(placement.column) * metrics.cell_width))
                    .top(px(row as f32 * metrics.line_height))
                    .w(px(placement.width as f32))
                    .h(px(placement.height as f32))
                    .into_element(),
                );
            }
            view()
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::None)
                .children(layer)
                .into_element()
        });
        let terminal = Terminal::element(TerminalProps {
            scrollback: Prop::new(5_000),
            font_family: Prop::bind(move || {
                Some(
                    font.get()
                        .family
                        .unwrap_or_else(|| "monospace".into())
                        .into(),
                )
            }),
            font_size: Prop::bind(move || px(font.get().effective_size() as f32)),
            line_height: Prop::bind(move || px(measured.get().line_height)),
            accessibility_label: Prop::new(Some(SharedString::from("Terminal"))),
            // The component draws the cursor box with this class; without it
            // the block is transparent.
            cursor_class: {
                let blink = self.cursor_on;
                let focused = self.is_focused.clone();
                Prop::bind(move || {
                    let keep = focused.as_ref().is_none_or(|focused| !focused());
                    (keep || blink.get()).then(|| SharedString::from("bg-foreground/60"))
                })
            },
            cursor_style: Prop::new(nsh_core::element::Style::default()),
            // Committed text only: the desktop input methods compose characters,
            // so sending their letters as they change would send and erase them.
            send_composing: Prop::new(false),
        })
        .component_ref(&self.terminal)
        .on_event(events)
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .pt(move || px(inset.get()))
        .mt(move || px(-inset.get()));
        // While the program tracks the mouse, a transparent layer reports
        // clicks, drags and the wheel; otherwise the component keeps local
        // selection and its own scrollback scrolling.
        let tracking = {
            let grid = self.clone();
            computed(move || {
                // Only mouse reporting owns the pointer; alternate screen
                // alone must leave selection to the terminal component.
                grid.notice.get();
                grid.tracking().is_some()
            })
        };
        let handler = self.clone();
        let overlay = dynamic(move || {
            if !tracking.get() {
                return view().into_element();
            }
            let press = {
                let grid = handler.clone();
                move |event: &PressEvent| grid.mouse_press(event)
            };
            let drag = {
                let grid = handler.clone();
                move |event: &MouseEvent| grid.mouse_move(event)
            };
            let up = {
                let grid = handler.clone();
                move |event: &MouseEvent| grid.mouse_up(event)
            };
            let wheel = {
                let grid = handler.clone();
                move |event: &WheelEvent| grid.mouse_wheel(event)
            };
            view()
                .absolute()
                .inset_0()
                .on_press_down(press)
                .on_mouse_move(drag)
                .on_mouse_up(up)
                .on_wheel(wheel)
                .into_element()
        });
        // Keep the list bottom-aligned for scrollback, but give it a viewport
        // of whole rows. The fractional row belongs below the grid rather
        // than adding to the pane's top inset. Images and mouse reports use
        // the same rectangle as the text.
        let remainder = move || {
            let metrics = measured.get();
            let ratio = pixel_ratio();
            px(pane.get().map_or(0.0, |size| {
                let (_, rows) = metrics.cells(size);
                remainder_height(size.height.0, rows, metrics.line_height, ratio)
            }))
        };
        let grid = self.clone();
        view()
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .on_layout(move |bounds: &Bounds<Points>| {
                if pane.get_untracked() != Some(bounds.size) {
                    pane.set(Some(bounds.size));
                }
            })
            .child(
                view()
                    .relative()
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0))
                    .on_wheel(move |event: &WheelEvent| grid.wheel_fallback(event))
                    .child(pictures)
                    .child(terminal)
                    .child(overlay),
            )
            .child(view().flex_none().h(remainder))
            .into_element()
    }
}

/// Pointer-to-cell mapping for mouse reports: no scrollback offset, because a
/// program reads the mouse in screen coordinates.
fn cell_at_position(
    position: Point<Points>,
    metrics: Metrics,
    columns: u16,
    rows: u16,
) -> (u16, u16) {
    let column = if metrics.cell_width > 0.0 {
        (position.x.0 / metrics.cell_width).floor()
    } else {
        0.0
    };
    let row = if metrics.line_height > 0.0 {
        (position.y.0 / metrics.line_height).floor()
    } else {
        0.0
    };
    (
        column.clamp(0.0, f32::from(columns.saturating_sub(1))) as u16,
        row.clamp(0.0, f32::from(rows.saturating_sub(1))) as u16,
    )
}

/// A pane's PTY geometry: rows, columns, cell width, cell height.
type Size = (u16, u16, u16, u16);

/// The grid geometry a fresh component may replay into: its own settled size,
/// usable (not the collapsed 1-cell viewport), and already matched by the
/// controller grid so a snapshot encoded there fits without wrapping.
fn replay_geometry(
    node: NodeId,
    settled_node: Option<NodeId>,
    settled_cells: Option<(u32, u32)>,
    known_size: Option<Size>,
) -> Option<(u32, u32)> {
    if settled_node != Some(node) {
        return None;
    }
    let (columns, rows) = settled_cells?;
    if columns < 2 || rows < 2 {
        return None;
    }
    let (known_rows, known_columns, _, _) = known_size?;
    if u32::from(known_rows) != rows || u32::from(known_columns) != columns {
        return None;
    }
    Some((columns, rows))
}

/// Fractional space left below the grid's whole rows, floored to the device
/// pixel grid so rounding never steals a pixel from the terminal rows above.
fn remainder_height(height: f32, rows: u32, line_height: f32, ratio: f32) -> f32 {
    let ratio = if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        1.0
    };
    let raw = (height - rows as f32 * line_height).max(0.0);
    (raw * ratio).floor() / ratio
}

/// Whole wheel steps and the fraction carried to the next event.
fn wheel_steps(lines: f64, leftover: f64) -> (i32, f64) {
    let total = leftover + lines;
    let steps = total.trunc().clamp(-20.0, 20.0) as i32;
    (steps, total - f64::from(steps))
}

fn debug_line_enabled() -> bool {
    std::env::var_os("OCTARIUM_TERMINAL_DEBUG").is_some()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn natural_metrics_distinguish_compact_and_roomy_fonts() {
        assert_eq!(line_height(13.8, 13.0, 1.0, 2.0), 14.0);
        assert_eq!(line_height(17.1, 13.0, 1.0, 2.0), 17.5);
        assert_eq!(line_height(20.0, 18.0, 1.25, 2.0), 25.0);
        assert_eq!(line_height(f32::NAN, 8.0, 1.0, 1.0), 8.0);
        let mut font = TerminalFont::default();
        assert_eq!(
            font.effective_size(),
            f64::from(octarium_ui_kit::design::typography::CODE.size)
        );
        font.size = Some(20.0);
        assert_eq!(font.effective_size(), 20.0);
        font.size = Some(100.0);
        assert_eq!(font.effective_size(), 32.0);
    }

    #[test]
    fn font_pitch_change_relayouts_the_retained_nsh_terminal() {
        use nsh_core::{
            ApproxTextEngine, Core,
            element::{JsEvent, Root},
        };

        thread_local! {
            static RESIZES: std::cell::RefCell<Vec<(u32, u32)>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        #[component]
        fn Fixture() -> impl IntoElement {
            let pitch = signal(Metrics {
                cell_width: 8.0,
                line_height: 16.0,
            });
            let measured = computed(move || pitch.get());
            let inset = relayout_inset(measured);
            view()
                .w_full()
                .h_full()
                .label("resize fixture")
                .on_press(move || pitch.update(|pitch| pitch.line_height = 20.0))
                .child(
                    Terminal::element(TerminalProps {
                        scrollback: Prop::new(20),
                        font_family: Prop::new(Some("monospace".into())),
                        font_size: Prop::new(px(13.0)),
                        line_height: Prop::bind(move || px(pitch.get().line_height)),
                        accessibility_label: Prop::new(None),
                        cursor_class: Prop::new(None),
                        cursor_style: Prop::new(Default::default()),
                        send_composing: Prop::new(false),
                    })
                    .on_event(|event: &TerminalEvent| {
                        if let TerminalEvent::Resize(cols, rows) = *event {
                            RESIZES.with(|resizes| resizes.borrow_mut().push((cols, rows)));
                        }
                    })
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0))
                    .pt(move || px(inset.get()))
                    .mt(move || px(-inset.get())),
                )
        }
        fn flush(core: &mut Core<ApproxTextEngine>) {
            for _ in 0..5 {
                core.run_component_tasks();
                core.commit();
                let mut events = Vec::new();
                core.take_events(&mut events);
                for event in events {
                    match event {
                        JsEvent::Event(id, kind, payload) => {
                            core.component_event(id, kind, &payload);
                        }
                        JsEvent::LayoutListener {
                            host,
                            id,
                            listener,
                            frame,
                        } => {
                            core.component_layout(host, id, &listener, frame);
                        }
                        _ => {}
                    }
                }
            }
        }
        let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(320.0), px(160.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let root = core
            .commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                nsh_core::MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("resize fixture") =>
                {
                    Some(id)
                }
                _ => None,
            })
            .expect("fixture root");
        flush(&mut core);
        assert_eq!(
            RESIZES.with(|r| r.borrow().last().map(|size| size.1)),
            Some(10)
        );
        assert!(core.component_event(
            root,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        flush(&mut core);
        std::thread::sleep(Duration::from_millis(100));
        flush(&mut core);
        assert_eq!(
            RESIZES.with(|r| r.borrow().last().map(|size| size.1)),
            Some(8)
        );
    }

    #[test]
    fn remainder_never_steals_a_whole_row() {
        for (height, line_height, ratio) in [
            (310.3_f32, 17.5_f32, 2.0_f32),
            (310.3, 17.5, 1.0),
            (174.1, 17.333_334, 3.0),
        ] {
            let metrics = Metrics {
                cell_width: 8.0,
                line_height,
            };
            let (_, rows) = metrics.cells(nsh_core::Size::new(px(640.0), px(height)));
            let rem = remainder_height(height, rows, line_height, ratio);
            assert!(
                height - rem + 1e-4 >= rows as f32 * line_height,
                "height={height} line_height={line_height} ratio={ratio} rem={rem} rows={rows}"
            );
        }
    }

    #[test]
    fn fractional_wheel_steps_carry_until_one_line() {
        assert_eq!(wheel_steps(0.4, 0.0), (0, 0.4));
        assert_eq!(wheel_steps(0.7, 0.4).0, 1);
        assert_eq!(wheel_steps(-2.9, 0.0).0, -2);
        assert_eq!(wheel_steps(1_000.0, 0.0).0, 20);
    }

    #[test]
    fn a_pointer_maps_to_a_clamped_screen_cell() {
        let metrics = Metrics {
            cell_width: 10.0,
            line_height: 20.0,
        };
        let at = |x: f32, y: f32| cell_at_position(point(px(x), px(y)), metrics, 80, 24);
        assert_eq!(at(0.0, 0.0), (0, 0));
        assert_eq!(at(25.0, 45.0), (2, 2));
        // Past the edges the report stays inside the screen.
        assert_eq!(at(10_000.0, 10_000.0), (79, 23));
        assert_eq!(at(-5.0, -5.0), (0, 0));
        // A degenerate metrics report still yields a valid cell.
        let zero = Metrics {
            cell_width: 0.0,
            line_height: 0.0,
        };
        assert_eq!(
            cell_at_position(point(px(3.0), px(4.0)), zero, 80, 24),
            (0, 0)
        );
    }

    #[test]
    fn a_fresh_grid_replays_only_after_its_geometry_matches_the_controller() {
        let node = 7;
        // The new component has not reported any layout yet.
        assert_eq!(
            replay_geometry(node, None, None, Some((24, 80, 8, 18))),
            None
        );
        // A resize event from the previous node cannot unlock the new one.
        assert_eq!(
            replay_geometry(node, Some(6), Some((100, 30)), Some((30, 100, 8, 18))),
            None
        );
        // A collapsed viewport keeps the emulator at its default 80x24.
        assert_eq!(
            replay_geometry(node, Some(node), Some((1, 1)), Some((30, 100, 8, 18))),
            None
        );
        // The new grid settled, but the controller still holds the old size.
        assert_eq!(
            replay_geometry(node, Some(node), Some((100, 30)), Some((24, 80, 8, 18))),
            None
        );
        assert_eq!(
            replay_geometry(node, Some(node), Some((100, 30)), Some((30, 100, 8, 18))),
            Some((100, 30))
        );
        // Without a published controller size the fresh grid must wait too.
        assert_eq!(
            replay_geometry(node, Some(node), Some((100, 30)), None),
            None
        );
    }
}
