//! Morino's NSH-native terminal grid fed from the daemon PTY.
//!
//! Renders terminal rows directly with `nsh_core` primitives: a per-row vector
//! `canvas` (only on rows carrying explicit backgrounds, geometric glyphs,
//! decorations, or the cursor) layered underneath selectable text runs. This
//! gives seamless full-cell Powerline/shade/block/box-drawing rendering,
//! pixel-snapped coalesced backgrounds, DECSCUSR cursor shapes, SGR 58
//! underline styles/colors, and preset-aware palettes across all platforms.
use std::{
    cell::{Cell, RefCell},
    fmt::Display,
    fs::OpenOptions,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use morino_ui_kit::file_links::{FileOpenSink, LinkTarget};
#[cfg(test)]
use nsh_base::{TerminalAnsi, TerminalPalette};
use nsh_base::{TerminalEmulator, TerminalSize, input};

use super::{
    PanelFocus, TerminalFont,
    emulator::{AlacrittyEmulator, ShellState},
    links, mailbox,
    observation::Worker,
    osc::TerminalProgress,
    presentation::GRID_INSET,
    protocol::{self, Button, Command, Event, Frame, MouseKind},
};
use crate::termini::Stream;
#[cfg(test)]
use crate::view::presentation::Theme;

mod keys;
mod paste;
mod row;
mod sink;
mod touch_keys;

use alacritty_terminal::term::TermMode;
use nsh_core::{
    Cursor, NodeId,
    element::{ImageSrc, image},
    prelude::*,
};

const SCROLLBACK_LINES: usize = 5_000;
const RESIZE_SETTLE: Duration = Duration::from_millis(80);

pub(super) fn grid_inset_for_width(width: f32) -> f32 {
    if width.is_finite() && width > 0.0 && width <= morino_ui_kit::design::breakpoint::COMPACT {
        morino_ui_kit::style::space::XS
    } else {
        GRID_INSET
    }
}

pub(super) fn grid_container() -> View {
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .p(move || {
            px(if morino_ui_kit::style::is_mobile_layout() {
                morino_ui_kit::style::space::XS
            } else {
                GRID_INSET
            })
        })
        .font_feature_settings("'liga' 0, 'calt' 0")
}

/// How long a fresh grid waits for a compact snapshot before replaying raw
/// journal bytes (for example when the emulator owner is already gone).
const SNAPSHOT_WAIT: Duration = Duration::from_millis(750);
/// Raw journal size small enough to replay directly on first mount without
/// waiting for a compact snapshot round-trip.
const DIRECT_REPLAY_MAX_BYTES: usize = 64 * 1024;
/// Upper bound for one replay turn; the journal itself is capped at 8 MiB.
const CATCH_UP_BYTES: usize = 8 * 1024 * 1024;
/// Upper bound for coalescing live output bursts into one emulator feed.
const LIVE_CATCH_UP_BYTES: usize = 256 * 1024;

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

#[cfg(test)]
fn nsh_terminal_palette(is_dark: bool) -> TerminalPalette {
    let theme = Theme::new(is_dark);
    let colors = if is_dark {
        crate::palette::DARK_ANSI
    } else {
        crate::palette::LIGHT_ANSI
    };
    let mut palette = TerminalPalette::default();
    palette.foreground = Some(row::to_hsla(theme.foreground));
    palette.background = None;
    palette.ansi = Some(TerminalAnsi::from(
        colors.map(|hex| row::to_hsla(row::to_rgb(hex))),
    ));
    palette
}

fn css(font: &TerminalFont) -> String {
    let default_stack = morino_ui_kit::fonts::DEFAULT_MONO_FONT_STACK;
    let family = font
        .family
        .clone()
        .unwrap_or_else(|| default_stack.to_owned());
    let families = nsh_core::css_font_families(&family);
    format!(
        "{}px {}",
        font.effective_size(),
        if families.is_empty() {
            default_stack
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
        // Keep the fractional advance and snap shared cell boundaries at paint
        // time so text runs and canvas fills never accumulate drift.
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

/// Estimates initial PTY dimensions from a pane's outer bounds and mono font.
/// Falls back to `TerminalSize::default()` if the bounds are unusable.
pub(crate) fn estimate_terminal_size(
    bounds: [f32; 4],
    font: &TerminalFont,
) -> crate::runtime::TerminalSize {
    let inset = grid_inset_for_width(bounds[2]);
    let width = bounds[2] - 2.0 * inset;
    let height = bounds[3] - 2.0 * inset;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return crate::runtime::TerminalSize::default();
    }
    let m = metrics(font);
    let (columns, rows) = m.cells(nsh_core::Size::new(px(width), px(height)));
    if columns < 2 || rows < 2 {
        return crate::runtime::TerminalSize::default();
    }
    crate::runtime::TerminalSize {
        rows: rows.min(u32::from(u16::MAX)) as u16,
        columns: columns.min(u32::from(u16::MAX)) as u16,
        cell_width: m.cell_width.ceil().clamp(1.0, 512.0) as u16,
        cell_height: m.line_height.ceil().clamp(1.0, 512.0) as u16,
    }
}

/// Estimates initial PTY dimensions from a body pane's exact bounds using the
/// same inset rule as [`grid_container`] and optionally reserving the mobile
/// touch-keys accessory bar height.
pub(crate) fn estimate_terminal_size_for_body(
    pane: nsh_core::Size<Points>,
    touch_keys_visible: bool,
    font: &TerminalFont,
) -> crate::runtime::TerminalSize {
    let inset = if morino_ui_kit::style::is_mobile_layout() {
        morino_ui_kit::style::space::XS
    } else {
        GRID_INSET
    };
    let bar_h = if touch_keys_visible {
        touch_keys::estimated_bar_height()
    } else {
        0.0
    };
    let width = pane.width.0 - 2.0 * inset;
    let height = pane.height.0 - bar_h - 2.0 * inset;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return crate::runtime::TerminalSize::default();
    }
    let m = metrics(font);
    let (columns, rows) = m.cells(nsh_core::Size::new(px(width), px(height)));
    if columns < 2 || rows < 2 {
        return crate::runtime::TerminalSize::default();
    }
    crate::runtime::TerminalSize {
        rows: rows.min(u32::from(u16::MAX)) as u16,
        columns: columns.min(u32::from(u16::MAX)) as u16,
        cell_width: m.cell_width.ceil().clamp(1.0, 512.0) as u16,
        cell_height: m.line_height.ceil().clamp(1.0, 512.0) as u16,
    }
}

fn debug_line(message: impl Display) {
    if std::env::var_os("MORINO_TERMINAL_DEBUG").is_none() {
        return;
    }
    eprintln!("{message}");
    if let Some(path) = std::env::var_os("MORINO_TERMINAL_DEBUG_LOG") {
        use std::io::Write as _;
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{message}");
        }
    }
}

/// Everything one mounted terminal binds at construction.
pub(super) struct Inputs {
    pub notice: Signal<Option<mailbox::Notice>>,
    pub worker: Rc<Worker>,
    pub font: Option<Rc<dyn Fn() -> TerminalFont>>,
    pub focus: Option<PanelFocus>,
    pub clipboard: Signal<Option<(u64, String)>>,
    pub blocked: Rc<dyn Fn() -> bool>,
    pub active: Rc<dyn Fn() -> bool>,
    pub file_open: Option<FileOpenSink>,
    pub shell_cwd: Option<Signal<Option<String>>>,
    pub shell_progress: Option<Signal<Option<TerminalProgress>>>,
    pub auto_focus: bool,
}

pub(super) struct Grid {
    notice: Signal<Option<mailbox::Notice>>,
    worker: Rc<Worker>,
    font: Option<Rc<dyn Fn() -> TerminalFont>>,
    focus: Option<PanelFocus>,
    clipboard: Signal<Option<(u64, String)>>,
    blocked: Rc<dyn Fn() -> bool>,
    active: Rc<dyn Fn() -> bool>,
    file_open: Option<FileOpenSink>,
    shell_cwd_out: Option<Signal<Option<String>>>,
    shell_progress_out: Option<Signal<Option<TerminalProgress>>>,
    progress: Signal<Option<TerminalProgress>>,
    pointer_cursor: Signal<Cursor>,
    jump_index: Cell<Option<usize>>,
    notification_serial: Cell<u64>,
    list: ElementRef,
    sink: ElementRef,
    owner: Owner,
    emu: Rc<RefCell<AlacrittyEmulator>>,
    rev: Signal<u64>,
    rows_frame: Signal<Bounds<Points>>,
    emu_size: Cell<Option<TerminalSize>>,
    pending_resize: Cell<Option<(TerminalSize, nsh_core::time::Instant)>>,
    sink_focused: Signal<bool>,
    sink_ready: Cell<bool>,
    pending_focus: Cell<bool>,
    sink_text: RefCell<sink::SinkText>,
    composition: Signal<Option<String>>,
    input_rev: Signal<u64>,
    stream: Option<Arc<Stream>>,
    epoch: Cell<u64>,
    offset: Cell<usize>,
    consumed_clear: Cell<bool>,
    clipboard_serial: Cell<u64>,
    setup: Cell<bool>,
    metrics: Cell<Metrics>,
    top_offset: Cell<f32>,
    settled_cells: Cell<Option<(u32, u32)>>,
    sent: Cell<Option<Size>>,
    /// A resize measured before the first frame arrived from the worker;
    /// flushed as soon as a frame is available.
    deferred: Cell<Option<Size>>,
    sequence: Cell<u64>,
    /// A press reported to a mouse-tracking program; its motion follows.
    captured: Cell<bool>,
    /// The list instance the journal was replayed into; a remount starts fresh.
    node: Cell<Option<NodeId>>,
    /// Whether the journal replay for the mounted grid is still waiting on its
    /// settled geometry.
    pending_replay: Cell<bool>,
    /// The list node whose resize settled `settled_cells`.
    settled_node: Cell<Option<NodeId>>,
    /// Waiting for a compact snapshot epoch: (epoch before the request, time).
    awaiting_snapshot: Cell<Option<(u64, Instant)>>,
    /// A raw epoch permitted to replay when no snapshot owner is available.
    replay_fallback: Cell<Option<u64>>,
    /// A modified Enter was sent as a key; a matching text commit from the
    /// hidden input within a few ticks is its echo, not a second newline.
    suppress_enter: Cell<u8>,
    /// Shell metadata from OSC 7/133 (cwd, command boundaries).
    shell: Arc<Mutex<ShellState>>,
    finished_serial: Cell<u64>,
    /// Fractional wheel steps carried between events (alt-screen arrows).
    wheel_leftover: Cell<f64>,
    /// The cursor is in its on phase (a ~530ms blink while focused).
    cursor_on: Signal<bool>,
    /// Sticky mobile touch modifiers consumed by the next key or typed input.
    touch_ctrl: Signal<bool>,
    touch_alt: Signal<bool>,
    blink_ticks: Cell<u8>,
    /// One-shot focus transfer requested when the confirm overlay mounts this grid.
    auto_focus: Cell<bool>,
    /// Coalesces reactive pump wakeups outside effect execution.
    pump_scheduled: Cell<bool>,
}

impl Grid {
    pub(super) fn new(inputs: Inputs) -> Rc<Self> {
        let initial = metrics(&inputs.font.as_ref().map(|font| font()).unwrap_or_default());
        let stream = mailbox::termini(inputs.worker.mount());
        let shell = Arc::default();
        let emu = Rc::new(RefCell::new(AlacrittyEmulator::with_shell(
            TerminalSize::default(),
            SCROLLBACK_LINES,
            Arc::clone(&shell),
        )));
        Rc::new(Self {
            notice: inputs.notice,
            worker: inputs.worker,
            font: inputs.font,
            focus: inputs.focus,
            clipboard: inputs.clipboard,
            blocked: inputs.blocked,
            active: inputs.active,
            file_open: inputs.file_open,
            shell_cwd_out: inputs.shell_cwd,
            shell_progress_out: inputs.shell_progress,
            progress: signal(None),
            pointer_cursor: signal(Cursor::Auto),
            jump_index: Cell::new(None),
            notification_serial: Cell::new(0),
            list: element_ref(),
            sink: element_ref(),
            owner: Owner::current(),
            emu,
            rev: signal(0),
            rows_frame: signal(Bounds::default()),
            emu_size: Cell::new(None),
            pending_resize: Cell::new(None),
            sink_focused: signal(false),
            sink_ready: Cell::new(false),
            pending_focus: Cell::new(false),
            sink_text: RefCell::default(),
            composition: signal(None),
            input_rev: signal(0),
            stream,
            epoch: Cell::new(0),
            offset: Cell::new(0),
            consumed_clear: Cell::new(false),
            clipboard_serial: Cell::new(0),
            setup: Cell::new(false),
            metrics: Cell::new(initial),
            top_offset: Cell::new(0.0),
            settled_cells: Cell::new(None),
            sent: Cell::new(None),
            deferred: Cell::new(None),
            sequence: Cell::new(0),
            captured: Cell::new(false),
            node: Cell::new(None),
            pending_replay: Cell::new(false),
            settled_node: Cell::new(None),
            awaiting_snapshot: Cell::new(None),
            replay_fallback: Cell::new(None),
            suppress_enter: Cell::new(0),
            shell,
            finished_serial: Cell::new(0),
            wheel_leftover: Cell::new(0.0),
            cursor_on: signal(true),
            touch_ctrl: signal(false),
            touch_alt: signal(false),
            blink_ticks: Cell::new(33),
            auto_focus: Cell::new(inputs.auto_focus),
            pump_scheduled: Cell::new(false),
        })
    }

    fn font(&self) -> TerminalFont {
        self.font.as_ref().map(|font| font()).unwrap_or_default()
    }

    fn screen_size(&self, emu: &AlacrittyEmulator) -> TerminalSize {
        emu.screen_size()
            .or(self.emu_size.get())
            .unwrap_or_default()
    }

    fn feed_emu_with_replay(&self, bytes: &[u8], replaying: bool) {
        let mut emu = self.emu.borrow_mut();
        emu.set_replaying(replaying);
        emu.feed(bytes);
        emu.set_replaying(false);
        let _ = emu.take_events();
        drop(emu);
        self.rev.update(|r| *r += 1);
    }

    fn schedule_pump(self: &Rc<Self>) {
        if self.pump_scheduled.replace(true) {
            return;
        }
        let grid = Rc::downgrade(self);
        self.owner.run(|| {
            set_timeout(Duration::ZERO, move || {
                let Some(grid) = grid.upgrade() else { return };
                grid.pump_scheduled.set(false);
                grid.pump();
            });
        });
    }

    fn focus_sink(&self) {
        self.pending_focus.set(true);
        self.focus_if_ready();
    }

    fn focus_if_ready(&self) {
        let frame = self.rows_frame.get_untracked();
        if self.pending_focus.get()
            && self.sink_ready.get()
            && self.sink.node().is_some()
            && frame.size.width.0 > 0.0
            && frame.size.height.0 > 0.0
        {
            self.pending_focus.set(false);
            self.sink.focus();
        }
    }

    fn dismiss_keyboard(&self) {
        self.pending_focus.set(false);
        self.touch_ctrl.set(false);
        self.touch_alt.set(false);
        self.sink.blur();
    }

    fn take_touch_modifiers(&self) -> (bool, bool) {
        let ctrl = self.touch_ctrl.get_untracked();
        let alt = self.touch_alt.get_untracked();
        if ctrl {
            self.touch_ctrl.set(false);
        }
        if alt {
            self.touch_alt.set(false);
        }
        (ctrl, alt)
    }

    fn clear_input(&self) {
        let typed = self.sink_text.borrow().sent.encode_utf16().count() as u32;
        if typed > 0 {
            self.sink_text.borrow_mut().clearing = true;
            self.sink.set_selection(0, typed);
            self.sink.insert_text("");
        }
    }

    fn send_typed(&self, data: &str) {
        if data.is_empty() {
            return;
        }
        self.jump_index.set(None);
        self.input_rev.update(|r| *r += 1);
        self.cursor_on.set(true);
        self.blink_ticks.set(33);
        self.list.scroll_to_end(false);
        self.send(Command::Text(data.to_owned()));
    }

    fn typed(&self, data: &str) {
        if data.is_empty() {
            return;
        }
        let (ctrl, alt) = self.take_touch_modifiers();
        let modified = ctrl || alt;
        let payload = apply_touch_modifiers(data, ctrl, alt);
        self.send_typed(&payload);
        if modified {
            self.clear_input();
        }
    }

    fn sink_changed(&self, text: &str) {
        let typed = self.sink_text.borrow_mut().changed(text);
        if typed == "\r" && self.suppress_enter.get() > 0 {
            debug_line("nsh-terminal drop enter echo");
            return;
        }
        self.typed(&typed);
    }

    fn sink_composed(&self, composition: &Composition) {
        self.composition
            .set(composition.composing.then(|| composition.text.clone()));
        if composition.composing && !composition.text.is_empty() {
            self.list.scroll_to_end(false);
        }
        let typed = self.sink_text.borrow_mut().composed(composition.composing);
        self.typed(&typed);
    }

    fn sink_key(&self, key: &str) {
        let empty = {
            let sink = self.sink_text.borrow();
            sink.sent.is_empty() && !sink.composing
        };
        if key == "Backspace" && empty {
            self.typed(&sink::BACKSPACE.to_string());
        }
    }

    fn paste_text(&self, text: &str) {
        let bracketed = self.emu.borrow().modes().bracketed_paste;
        self.send_typed(&keys::encode_paste(text, bracketed));
    }

    fn fit_cells(self: &Rc<Self>, frame: Bounds<Points>, metrics: Metrics) {
        if metrics.cell_width <= 0.0
            || metrics.line_height <= 0.0
            || frame.size.width.0 < metrics.cell_width
            || frame.size.height.0 < metrics.line_height
        {
            return;
        }
        let (cols, rows) = metrics.cells(frame.size);
        if cols < 2 || rows < 2 {
            return;
        }
        let size = TerminalSize::new(cols as u16, rows as u16);
        if self.emu_size.get().is_none() {
            self.apply_emu_size(size);
            return;
        }
        if self.emu_size.get() == Some(size) {
            self.pending_resize.set(None);
            return;
        }
        let at = nsh_core::time::now() + RESIZE_SETTLE;
        if self.pending_resize.replace(Some((size, at))).is_none() {
            self.resize_after(RESIZE_SETTLE);
        }
    }

    fn resize_after(self: &Rc<Self>, delay: Duration) {
        let grid = Rc::downgrade(self);
        self.owner.run(|| {
            set_timeout(delay, move || {
                let Some(grid) = grid.upgrade() else { return };
                let Some((size, at)) = grid.pending_resize.get() else {
                    return;
                };
                let left = at.saturating_duration_since(nsh_core::time::now());
                if left.is_zero() {
                    grid.pending_resize.set(None);
                    grid.apply_emu_size(size);
                } else {
                    grid.resize_after(left);
                }
            });
        });
    }

    fn apply_emu_size(&self, size: TerminalSize) {
        if self.emu_size.get() == Some(size) {
            return;
        }
        self.emu_size.set(Some(size));
        self.emu.borrow_mut().resize(size);
        self.rev.update(|r| *r += 1);
        let cols = u32::from(size.cols);
        let rows = u32::from(size.rows);
        self.settled_cells.set(Some((cols, rows)));
        self.settled_node.set(self.list.node());
        self.resize_from(cols, rows);
    }

    /// Route a click on a visible link region. The current frame is resolved
    /// again so a stale rectangle cannot open a moved target.
    fn activate_link(&self, row: u16, column: u16, allow_plain: bool, original: &str) {
        let Some(frame) = self.frame() else { return };
        let Some(target) = links::target(&frame, i64::from(row), column, allow_plain) else {
            return;
        };
        if links::original(&target) != original {
            return;
        }
        match target {
            LinkTarget::External(url) => {
                drop(nsh_core::element::open_url(url));
            }
            LinkTarget::File(file) => {
                let cwd = self
                    .shell
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .cwd
                    .clone();
                let file = links::resolve_terminal_file(file, cwd.as_deref());
                if let Some(open) = &self.file_open {
                    open(&file);
                }
            }
            _ => {}
        }
    }

    fn frame(&self) -> Option<Arc<Frame>> {
        let notice = self.notice.get_untracked()?;
        mailbox::resolve(notice)
    }

    fn send(&self, command: Command) {
        let Some(frame) = self.frame() else { return };
        let sequence = self.sequence.get().wrapping_add(1).max(1);
        self.sequence.set(sequence);
        let event = Event {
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

    /// Paste an image, file URLs, or plain text from the system clipboard.
    fn paste_clipboard(self: &Rc<Self>) {
        let Some(frame) = self.frame() else { return };
        let target = (frame.mount, frame.generation);
        let worker = self.worker.clone();
        let grid = Rc::downgrade(self);
        spawn(async move {
            let Some(text) = paste::read_clipboard_paste(move |mime, bytes| {
                let worker = worker.clone();
                Box::pin(async move { worker.stage_image(mime, bytes).await })
            })
            .await
            else {
                return;
            };
            let Some(grid) = grid.upgrade() else { return };
            if !(grid.active)() || (grid.blocked)() || !grid.terminal_focused() {
                return;
            }
            if !grid
                .frame()
                .is_some_and(|frame| (frame.mount, frame.generation) == target)
            {
                return;
            }
            grid.send(Command::Paste(text));
        });
    }

    /// Whether this terminal holds the keyboard, as the window tracks it.
    fn terminal_focused(&self) -> bool {
        self.focus.as_ref().is_none_or(PanelFocus::has_keyboard)
    }

    fn send_resize(&self, size: Size) -> bool {
        let Some(frame) = self.frame() else {
            return false;
        };
        let sequence = self.sequence.get().wrapping_add(1).max(1);
        let event = Event {
            mount: frame.mount,
            sequence,
            generation: frame.generation,
            stroke_revision: 0,
            command: Command::Resize {
                rows: size.0,
                columns: size.1,
                width: size.2,
                height: size.3,
            },
        };
        if !event.validate() {
            return false;
        }
        if self.worker.submit_resize(event) {
            self.sequence.set(sequence);
            true
        } else {
            false
        }
    }

    /// Moves the journal's new bytes into the emulator, resetting its parser on
    /// a gap so no suffix is fed into stale modes.
    fn pump(&self) {
        self.flush_resize();
        let Some(stream) = self.stream.as_ref() else {
            return;
        };
        let node = self.list.node();
        if let Some(node) = node {
            let previous = self.node.replace(Some(node));
            if previous != Some(node) {
                self.epoch.set(0);
                self.offset.set(0);
                self.consumed_clear.set(false);
                self.awaiting_snapshot.set(None);
                self.replay_fallback.set(None);
                self.pending_replay.set(true);
                if previous.is_some() {
                    self.sent.set(None);
                    self.deferred.set(None);
                    debug_line("nsh-terminal remount replay");
                }
            }
            if self.pending_replay.get() {
                let settled = self.worker.is_terminal_settled();
                let usable_settled = self.settled_node.get() == Some(node)
                    && self
                        .settled_cells
                        .get()
                        .is_some_and(|(columns, rows)| columns >= 2 && rows >= 2);
                let matched_geometry = replay_geometry(
                    node,
                    self.settled_node.get(),
                    self.settled_cells.get(),
                    self.worker.known_size(),
                );
                if !settled && matched_geometry.is_none() {
                    if usable_settled
                        && self.deferred.get().is_none()
                        && !self.worker.resize_in_flight()
                    {
                        self.sent.set(None);
                        self.resend_resize();
                    }
                    return;
                }
                if settled && !usable_settled {
                    return;
                }
                self.pending_replay.set(false);
                if previous.is_some() && !settled {
                    self.resend_resize();
                }
                let target_size = if settled {
                    self.settled_cells.get()
                } else {
                    matched_geometry
                };
                let marker = stream.marker();
                let snapshot_mismatch = target_size.is_some_and(|(cols, rows)| {
                    marker
                        .snapshot_size
                        .is_some_and(|(sr, sc)| u32::from(sr) != rows || u32::from(sc) != cols)
                });
                let needs_snapshot = if marker.snapshot {
                    snapshot_mismatch
                } else {
                    marker.len > DIRECT_REPLAY_MAX_BYTES || marker.resized
                };
                if needs_snapshot {
                    stream.request_snapshot();
                    self.worker.request_snapshot();
                    self.awaiting_snapshot
                        .set(Some((marker.epoch, Instant::now())));
                    self.replay_fallback.set(None);
                    return;
                }
                self.awaiting_snapshot.set(None);
                self.replay_fallback.set(None);
            }
        }
        if let Some((before, since)) = self.awaiting_snapshot.get() {
            let marker = stream.marker();
            let size_ok = marker.snapshot_size.is_none_or(|(r, c)| {
                self.settled_cells
                    .get()
                    .is_none_or(|(sc, sr)| u32::from(r) == sr && u32::from(c) == sc)
            });
            if marker.snapshot && marker.epoch != before && size_ok {
                self.awaiting_snapshot.set(None);
                self.replay_fallback.set(None);
            } else if since.elapsed() >= SNAPSHOT_WAIT {
                self.awaiting_snapshot.set(None);
                self.replay_fallback.set(Some(marker.epoch));
            } else {
                return;
            }
        }
        let mut total = 0usize;
        let mut replaying = false;
        let mut pending = Vec::new();
        loop {
            let read = stream.read(
                self.epoch.get(),
                self.offset.get(),
                self.consumed_clear.get(),
            );
            let epoch = read.epoch;
            let reset = epoch != self.epoch.get() || read.missed;
            if reset {
                let marker = stream.marker();
                let size_ok = marker.snapshot_size.is_none_or(|(r, c)| {
                    self.settled_cells
                        .get()
                        .is_none_or(|(sc, sr)| u32::from(r) == sr && u32::from(c) == sc)
                });
                let allowed = (read.snapshot && size_ok)
                    || self.replay_fallback.get() == Some(epoch)
                    || (!read.missed && !marker.resized && marker.len <= DIRECT_REPLAY_MAX_BYTES);
                if !allowed {
                    if !pending.is_empty() {
                        self.feed_emu_with_replay(&pending, replaying);
                        pending.clear();
                    }
                    stream.request_snapshot();
                    self.worker.request_snapshot();
                    self.awaiting_snapshot.set(Some((epoch, Instant::now())));
                    self.replay_fallback.set(None);
                    return;
                }
                if !pending.is_empty() {
                    self.feed_emu_with_replay(&pending, replaying);
                    pending.clear();
                }
                self.replay_fallback.set(None);
                replaying = true;
                self.epoch.set(epoch);
                self.consumed_clear.set(false);
                self.sent.set(None);
                self.deferred.set(None);
                debug_line(format_args!("nsh-terminal replay epoch {epoch}"));
                self.feed_emu_with_replay(b"\x1bc", true);
            }
            if !read.bytes.is_empty() {
                if total == 0 {
                    debug_line(format_args!(
                        "nsh-terminal pump epoch={epoch} bytes={}",
                        read.bytes.len()
                    ));
                }
                pending.extend_from_slice(&read.bytes);
                self.consumed_clear.set(false);
                total = total.saturating_add(read.bytes.len());
            }
            self.offset.set(read.offset);
            if read.clear_after {
                if !pending.is_empty() {
                    self.feed_emu_with_replay(&pending, replaying);
                    pending.clear();
                }
                self.emu.borrow_mut().clear_local();
                self.rev.update(|r| *r += 1);
                self.consumed_clear.set(true);
                break;
            }
            let budget = if replaying {
                CATCH_UP_BYTES
            } else {
                LIVE_CATCH_UP_BYTES
            };
            if read.bytes.is_empty() || total >= budget || stream.marker().epoch != epoch {
                break;
            }
        }
        if !pending.is_empty() {
            self.feed_emu_with_replay(&pending, replaying);
        }
        if replaying {
            self.list.scroll_to_end(false);
        }
    }

    fn resend_resize(&self) {
        if let Some((columns, rows)) = self.settled_cells.get() {
            self.resize_from(columns, rows);
        } else if let Some(frame) = self.frame() {
            self.resize_from(u32::from(frame.columns), u32::from(frame.rows));
        }
    }

    fn resize_from(&self, columns: u32, rows: u32) {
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
        if debug_line_enabled() {
            debug_line(format_args!("nsh-terminal resize -> {}x{}", size.1, size.0));
        }
        if self.send_resize(size) {
            self.deferred.set(None);
            self.sent.set(Some(size));
        } else {
            self.deferred.set(Some(size));
        }
    }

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

    fn cell_in(&self, position: Point<Points>, columns: u16, rows: u16) -> (u16, u16) {
        cell_at_position(
            position,
            self.metrics.get(),
            self.top_offset.get(),
            columns,
            rows,
        )
    }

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
        self.focus_sink();
        let Some(frame) = self.tracking() else { return };
        let (column, row) = self.cell_in(event.position, frame.columns, frame.rows);
        self.captured.set(true);
        self.send(Command::Mouse {
            column,
            row,
            kind: MouseKind::Press,
            button: Some(Button::Left),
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
            kind: MouseKind::Motion,
            button: Some(Button::Left),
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
            kind: MouseKind::Release,
            button: Some(Button::Left),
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

    fn poll_shell(&self) {
        let (finished, cwd, progress, pointer, notifications) = {
            let mut shell = self.shell.lock().unwrap_or_else(|p| p.into_inner());
            let finished = shell
                .finished
                .as_ref()
                .map(|finished| (finished.serial, finished.code, finished.seconds));
            let notifications: Vec<_> = shell.notifications.drain(..).collect();
            (
                finished,
                shell.cwd.clone(),
                shell.progress,
                shell.pointer,
                notifications,
            )
        };
        let focused = self.terminal_focused();
        if self.progress.get_untracked() != progress {
            self.progress.set(progress);
        }
        if let Some(out) = self.shell_progress_out
            && out.get_untracked() != progress
        {
            out.set(progress);
        }
        if self.pointer_cursor.get_untracked() != pointer {
            self.pointer_cursor.set(pointer);
        }
        if let Some(out) = self.shell_cwd_out
            && out.with_untracked(|current| *current != cwd)
        {
            out.set(cwd.clone());
        }
        for notice in notifications {
            if notice.only_when_unfocused && focused {
                continue;
            }
            let id = match notice.id {
                Some(key) => format!("morino-terminal-osc99-{key}"),
                None => {
                    let serial = self.notification_serial.get().wrapping_add(1);
                    self.notification_serial.set(serial);
                    format!("morino-terminal-notify-{serial}")
                }
            };
            drop(nsh_core::element::show_notification(
                nsh_core::notifications::Notification::new(id, notice.title, notice.body),
            ));
        }
        if let Some((serial, code, seconds)) = finished
            && serial > self.finished_serial.get()
        {
            self.finished_serial.set(serial);
            if debug_line_enabled() {
                debug_line(format_args!(
                    "nsh-terminal command finished code={code:?} {seconds}s cwd={cwd:?}"
                ));
            }
            if let Some((title, body)) =
                super::emulator::completion_notice(code, seconds, focused, cwd.as_deref())
            {
                let id = format!("morino-terminal-command-{serial}");
                drop(nsh_core::element::show_notification(
                    nsh_core::notifications::Notification::new(id, title, body),
                ));
            }
        }
    }

    fn jump_prompt(&self, prev: bool) {
        let prompts: Vec<usize> = {
            let shell = self.shell.lock().unwrap_or_else(|p| p.into_inner());
            shell.commands.iter().map(|b| b.prompt_line).collect()
        };
        if prompts.is_empty() {
            return;
        }
        let animated = !reduce_motion();
        if prev {
            let target = self
                .jump_index
                .get()
                .map_or(prompts.len() - 1, |idx| idx.saturating_sub(1));
            self.jump_index.set(Some(target));
            self.list
                .scroll_to_index(prompts[target] as u32, percentage(0.0), px(0.0), animated);
        } else {
            let Some(current) = self.jump_index.get() else {
                return;
            };
            if current + 1 < prompts.len() {
                let target = current + 1;
                self.jump_index.set(Some(target));
                self.list.scroll_to_index(
                    prompts[target] as u32,
                    percentage(0.0),
                    px(0.0),
                    animated,
                );
            } else {
                self.jump_index.set(None);
                self.list.scroll_to_end(animated);
            }
        }
    }

    fn copy_last_command_output(&self) {
        let range = {
            let shell = self.shell.lock().unwrap_or_else(|p| p.into_inner());
            shell
                .commands
                .iter()
                .rev()
                .find_map(|block| Some((block.output_start_line?, block.output_end_line?)))
        };
        let Some((start, end)) = range else {
            return;
        };
        let text = self.emu.borrow().extract_lines(start, end);
        if !text.is_empty() {
            drop(nsh_core::element::set_clipboard_text(text));
        }
    }

    fn alt_click_move_cursor(&self, event: &PressEvent) -> bool {
        if !event.modifiers.alt
            || event.modifiers.cmd
            || event.modifiers.ctrl
            || self.tracking().is_some()
            || self.alt_screen()
        {
            return false;
        }
        let input_start = {
            let shell = self.shell.lock().unwrap_or_else(|p| p.into_inner());
            shell
                .commands
                .last()
                .filter(|block| block.output_start_line.is_none())
                .and_then(|block| block.input_start)
        };
        let Some((abs_line, start_col)) = input_start else {
            return false;
        };
        let (rows, cols, cursor_col, first_screen) = {
            let emu = self.emu.borrow();
            let size = self.screen_size(&emu);
            let Some(first_screen) = emu.line_count().checked_sub(usize::from(size.rows)) else {
                return false;
            };
            (
                size.rows,
                size.cols,
                emu.cursor_position().col,
                first_screen,
            )
        };
        let Some(prompt_row) = abs_line.checked_sub(first_screen) else {
            return false;
        };
        if prompt_row >= usize::from(rows) {
            return false;
        }
        let (clicked_col, clicked_row) = self.cell_in(event.position, cols, rows);
        if usize::from(clicked_row) != prompt_row || clicked_col < start_col {
            return false;
        }
        let delta = i32::from(clicked_col) - i32::from(cursor_col);
        let steps = delta.unsigned_abs().min(200) as usize;
        if steps > 0 {
            let seq = if delta > 0 { "\x1b[C" } else { "\x1b[D" }.repeat(steps);
            self.send_typed(&seq);
        }
        true
    }

    fn alt_screen(&self) -> bool {
        self.frame().is_some_and(|frame| {
            TermMode::from_bits_retain(frame.mode).contains(TermMode::ALT_SCREEN)
        })
    }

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
            effect(move || {
                if grid.notice.get().is_some() {
                    grid.schedule_pump();
                }
            });
        }
        {
            let grid = self.clone();
            let timer_task: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> =
                Rc::new(RefCell::new(None));
            let cleanup_task = Rc::clone(&timer_task);
            cleanup(move || {
                if let Some(handle) = cleanup_task.borrow_mut().take() {
                    handle.cancel();
                }
            });
            effect(move || {
                if let Some(handle) = timer_task.borrow_mut().take() {
                    handle.cancel();
                }
                let is_active = (grid.active)();
                if is_active {
                    grid.schedule_pump();
                    let grid = grid.clone();
                    let handle = set_interval(Duration::from_millis(16), move || {
                        grid.pump();
                        grid.suppress_enter
                            .set(grid.suppress_enter.get().saturating_sub(1));
                        grid.poll_shell();
                        if grid.terminal_focused() && grid.sink_focused.get() && !reduce_motion() {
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
                    });
                    *timer_task.borrow_mut() = Some(handle);
                } else {
                    grid.blink_ticks.set(33);
                    let weak = Rc::downgrade(&grid);
                    grid.owner.run(|| {
                        set_timeout(Duration::ZERO, move || {
                            let Some(grid) = weak.upgrade() else { return };
                            if !grid.cursor_on.get_untracked() {
                                grid.cursor_on.set(true);
                            }
                        });
                    });
                    let grid = grid.clone();
                    let handle = set_interval(Duration::from_millis(1500), move || {
                        grid.pump();
                        grid.poll_shell();
                    });
                    *timer_task.borrow_mut() = Some(handle);
                }
            });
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
            focus.register(
                || true,
                move || {
                    let Some(grid) = grid.upgrade().filter(|_| alive.get()) else {
                        return false;
                    };
                    grid.focus_sink();
                    true
                },
            );
        }
        if nsh_core::element::untracked(|| {
            (self.auto_focus.replace(false) || self.terminal_focused())
                && (self.active)()
                && !(self.blocked)()
        }) {
            self.focus_sink();
        }
        // Standard xterm keybindings while the hidden input owns keyboard focus.
        {
            let grid = self.clone();
            effect(move || {
                if !(grid.active)() || (grid.blocked)() || !grid.sink_focused.get() {
                    return;
                }
                for (binding, bytes) in keys::bindings(apple_keys()) {
                    let grid = grid.clone();
                    on_key_with(
                        &binding,
                        KeyOptions {
                            when: nsh_core::keymap::When::Always,
                            repeat: true,
                            for_focus: true,
                            ..Default::default()
                        },
                        move |_| {
                            if !(grid.active)() || (grid.blocked)() || !grid.sink_focused.get() {
                                return;
                            }
                            let modes = grid.emu.borrow().modes();
                            let data = bytes.encode(modes);
                            if data == "\r" && grid.suppress_enter.get() > 0 {
                                debug_line("nsh-terminal drop enter echo");
                                return;
                            }
                            grid.typed(&data);
                            if data == "\r" {
                                grid.clear_input();
                            }
                        },
                    );
                }
            });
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
        let grid = self.clone();
        effect(move || {
            if (grid.active)() && !(grid.blocked)() && grid.terminal_focused() {
                let grid = grid.clone();
                on_key_with(
                    "cmd+v",
                    KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| {
                        if (grid.active)() && !(grid.blocked)() && grid.terminal_focused() {
                            grid.paste_clipboard();
                        }
                    },
                );
            }
        });
        for (binding, prev) in [("cmd+up", true), ("cmd+down", false)] {
            let grid = self.clone();
            effect(move || {
                if (grid.active)() && !(grid.blocked)() && grid.terminal_focused() {
                    let grid = grid.clone();
                    on_key_with(
                        binding,
                        KeyOptions {
                            when: nsh_core::keymap::When::Always,
                            for_focus: true,
                            ..Default::default()
                        },
                        move |_| {
                            if (grid.active)() && !(grid.blocked)() && grid.terminal_focused() {
                                grid.jump_prompt(prev);
                            }
                        },
                    );
                }
            });
        }
        let grid = self.clone();
        effect(move || {
            if (grid.active)() && !(grid.blocked)() && grid.terminal_focused() {
                let grid = grid.clone();
                on_key_with(
                    "cmd+shift+c",
                    KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| {
                        if (grid.active)() && !(grid.blocked)() && grid.terminal_focused() {
                            grid.copy_last_command_output();
                        }
                    },
                );
            }
        });
        for (binding, shift, alt) in [("shift+enter", true, false), ("alt+enter", false, true)] {
            let grid = self.clone();
            on_key_with(
                binding,
                KeyOptions {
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
        let grid = self.clone();
        let font = computed(move || grid.font());
        let font_css = computed(move || css(&font.get()));
        let measured = computed(move || metrics(&font.get()));
        let pane = signal(None::<nsh_core::Size<Points>>);
        let top_offset = computed(move || {
            let metrics = measured.get();
            pane.get().map_or(0.0, |size| {
                let (_, rows) = metrics.cells(size);
                top_offset_height(size.height.0, rows, metrics.line_height)
            })
        });
        let offset_grid = self.clone();
        effect(move || {
            offset_grid.top_offset.set(top_offset.get());
        });
        let previous_metrics = Cell::new(measured.get_untracked());
        let resize_grid = self.clone();
        effect(move || {
            let next = measured.get();
            resize_grid.metrics.set(next);
            if previous_metrics.replace(next) != next {
                let grid = Rc::downgrade(&resize_grid);
                resize_grid.owner.run(|| {
                    set_timeout(Duration::ZERO, move || {
                        let Some(grid) = grid.upgrade() else { return };
                        let frame = grid.rows_frame.get_untracked();
                        grid.fit_cells(frame, next);
                        if frame.size.width.0 > 0.0
                            && let Some((columns, rows)) = grid.settled_cells.get()
                            && next.cells(frame.size) == (columns, rows)
                        {
                            grid.resize_from(columns, rows);
                        }
                    });
                });
            }
        });
        // Dynamic OSC color overrides update when `rev` advances.
        let palette = {
            let grid = self.clone();
            computed(move || {
                grid.rev.get();
                let is_dark = dark();
                let overrides = grid.emu.borrow().color_overrides();
                Rc::new(row::ResolvedPalette::new(is_dark, overrides))
            })
        };
        // Track cursor position independently of blink ticks so blinking only
        // invalidates the single row holding the cursor.
        let cursor_state = {
            let grid = self.clone();
            computed(move || {
                grid.rev.get();
                let emu = grid.emu.borrow();
                let rows = grid.screen_size(&emu).rows;
                let first_screen = emu.line_count().checked_sub(usize::from(rows))?;
                let cursor = emu.rendered_cursor()?;
                Some((first_screen + usize::from(cursor.row), cursor))
            })
        };
        let caret_row_col = {
            let grid = self.clone();
            computed(move || {
                grid.rev.get();
                let emu = grid.emu.borrow();
                let rows = grid.screen_size(&emu).rows;
                let first_screen = emu.line_count().checked_sub(usize::from(rows))?;
                let at = emu.cursor_position();
                Some((first_screen + usize::from(at.row), at.col))
            })
        };
        let count = {
            let grid = self.clone();
            move || {
                grid.rev.get();
                grid.emu.borrow().line_count()
            }
        };
        let row_ctx = ListRowContext {
            emu: self.emu.clone(),
            shell: self.shell.clone(),
            rev: self.rev,
            cursor_on: self.cursor_on,
            sink_focused: self.sink_focused,
            composition: self.composition,
            focus: self.focus.clone(),
            cursor_state,
            caret_row_col,
            measured,
            font,
            font_css,
            palette,
        };
        let rows = list(count, move |at: Position| {
            build_list_row(row_ctx.clone(), at)
        })
        .element_ref(&self.list)
        .alignment(ListAlignment::Bottom)
        .estimated_item_size(px(measured.get_untracked().line_height));
        // Decoded images from the byte journal, under the glyphs.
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
            let top = top_offset.get();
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
                    .top(px(top + row as f32 * metrics.line_height))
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
        let sink_el = {
            let grid = self.clone();
            let place = {
                let grid = self.clone();
                computed(move || {
                    grid.rev.get();
                    let emu = grid.emu.borrow();
                    let at = emu.cursor_position();
                    let frame = grid.rows_frame.get();
                    let lh = measured.get().line_height;
                    let cw = measured.get().cell_width;
                    let rows = f32::from(grid.screen_size(&emu).rows);
                    let above = (frame.size.height.0 - lh * rows).max(0.0);
                    point(
                        px(frame.origin.x.0 + cw * f32::from(at.col)),
                        px(frame.origin.y.0 + above + lh * f32::from(at.row)),
                    )
                })
            };
            let layout_grid = self.clone();
            let change_grid = self.clone();
            let compose_grid = self.clone();
            let paste_grid = self.clone();
            let key_grid = self.clone();
            let submit_grid = self.clone();
            let focus_grid = self.clone();
            let blur_grid = self.clone();
            let retire_grid = self.clone();
            cleanup(move || {
                retire_grid.pending_focus.set(false);
                retire_grid.sink_ready.set(false);
            });
            input()
                .on_layout(move |b: &Bounds<Points>| {
                    layout_grid
                        .sink_ready
                        .set(b.size.width.0 > 0.0 && b.size.height.0 > 0.0);
                    layout_grid.focus_if_ready();
                })
                .element_ref(&grid.sink)
                .absolute()
                .left(move || Length::from(place.get().x))
                .top(move || Length::from(place.get().y))
                .w(px(1.0))
                .h(move || Length::from(px(measured.get().line_height)))
                .pointer_events(PointerEvents::None)
                .p_0()
                .border(px(0.0))
                .bg(AdaptiveColor::TRANSPARENT)
                .text_color(AdaptiveColor::TRANSPARENT)
                .opacity(0.02)
                .caret(false)
                .auto_correct(false)
                .auto_capitalize(AutoCapitalize::None)
                .paste_behavior(PasteBehavior::Report)
                .submit_behavior(SubmitBehavior::Submit)
                .value(String::new())
                .label(SharedString::from("Terminal"))
                .on_change(move |text: &str| change_grid.sink_changed(text))
                .on_composition_change(move |c: &Composition| compose_grid.sink_composed(c))
                .on_paste(move |p: &PasteEvent| paste_grid.paste_text(&p.text))
                .on_key_press(move |k: &str| key_grid.sink_key(k))
                .on_submit(move |_: &str| {
                    submit_grid.typed("\r");
                    submit_grid.clear_input();
                })
                .on_focus(move || focus_grid.sink_focused.set(true))
                .on_blur(move || blur_grid.sink_focused.set(false))
        };
        let layout_grid = self.clone();
        let press_grid = self.clone();
        let terminal =
            view()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .overflow_hidden()
                .font_family(move || {
                    SharedString::from(font.get().family.unwrap_or_else(|| {
                        morino_ui_kit::fonts::DEFAULT_MONO_FONT_STACK.to_owned()
                    }))
                })
                .text_size(move || Length::from(px(font.get().effective_size() as f32)))
                .text_color(move || row::to_hsla(palette.get().foreground))
                .on_press(move |event: &PressEvent| {
                    let _ = press_grid.alt_click_move_cursor(event);
                    press_grid.focus_sink();
                })
                .focusable(false)
                .child(rows.selectable(true).flex_1().min_h(px(0.0)).on_layout(
                    move |b: &Bounds<Points>| {
                        if layout_grid.rows_frame.get_untracked() != *b {
                            layout_grid.rows_frame.set(*b);
                        }
                        layout_grid.focus_if_ready();
                        layout_grid.fit_cells(*b, measured.get_untracked());
                    },
                ))
                .child(sink_el);
        // Mouse reporting / OSC 8 + plain file links overlay.
        let tracking = {
            let grid = self.clone();
            computed(move || {
                grid.notice.get();
                grid.tracking().is_some()
            })
        };
        let link_regions = {
            let grid = self.clone();
            computed(move || {
                if tracking.get() {
                    return Vec::new();
                }
                grid.notice.get();
                grid.frame()
                    .map(|frame| links::regions(&frame))
                    .unwrap_or_default()
            })
        };
        let handler = self.clone();
        let overlay_metrics = measured;
        let overlay = dynamic(move || {
            if !tracking.get() {
                let regions = link_regions.get();
                if regions.is_empty() {
                    return view().into_element();
                }
                let metrics = overlay_metrics.get();
                let top = top_offset.get();
                let mut layer = Vec::new();
                for region in regions {
                    let grid = handler.clone();
                    let original = region.original.clone();
                    layer.push(
                        view()
                            .absolute()
                            .left(px(f32::from(region.col_start) * metrics.cell_width))
                            .top(px(top + f32::from(region.row) * metrics.line_height))
                            .w(px(
                                f32::from(region.col_end - region.col_start) * metrics.cell_width
                            ))
                            .h(px(metrics.line_height))
                            .on_press(move |event: &PressEvent| {
                                if region.allow_plain && !event.modifiers.cmd {
                                    return;
                                }
                                grid.activate_link(
                                    region.row,
                                    region.col_start,
                                    region.allow_plain,
                                    &original,
                                );
                            })
                            .into_element(),
                    );
                }
                return view()
                    .absolute()
                    .inset_0()
                    .pointer_events(PointerEvents::BoxNone)
                    .children(layer)
                    .into_element();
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
        let wheel_grid = self.clone();
        let pointer_cursor = self.pointer_cursor;
        let progress_sig = self.progress;
        let progress_bar = when(
            move || progress_sig.get().is_some(),
            move || {
                use morino_ui_kit::design::ColorRole;
                view()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(2.0))
                    .pointer_events(PointerEvents::None)
                    .bg(morino_ui_kit::style::surface_border())
                    .child(
                        view()
                            .h_full()
                            .w(move || match progress_sig.get() {
                                Some(TerminalProgress::Normal(p))
                                | Some(TerminalProgress::Error(Some(p)))
                                | Some(TerminalProgress::Paused(Some(p))) => {
                                    Length::from(percentage(f32::from(p).clamp(4.0, 100.0) / 100.0))
                                }
                                _ => Length::from(percentage(1.0)),
                            })
                            .opacity(move || match progress_sig.get() {
                                Some(TerminalProgress::Indeterminate)
                                | Some(TerminalProgress::Error(None))
                                | Some(TerminalProgress::Paused(None)) => 0.65_f32,
                                _ => 1.0_f32,
                            })
                            .bg(move || match progress_sig.get() {
                                Some(TerminalProgress::Error(_)) => {
                                    morino_ui_kit::style::color(ColorRole::Danger)
                                }
                                Some(TerminalProgress::Paused(_)) => {
                                    morino_ui_kit::style::color(ColorRole::Warning)
                                }
                                _ => morino_ui_kit::style::color(ColorRole::Accent),
                            }),
                    )
            },
        );
        view()
            .relative()
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .cursor(move || pointer_cursor.get())
            .bg(move || {
                palette
                    .get()
                    .explicit_background
                    .map(|rgb| AdaptiveColor::from(row::to_hsla(rgb)))
                    .unwrap_or(AdaptiveColor::TRANSPARENT)
            })
            .on_layout(move |bounds: &Bounds<Points>| {
                if pane.get_untracked() != Some(bounds.size) {
                    pane.set(Some(bounds.size));
                }
            })
            .on_wheel(move |event: &WheelEvent| wheel_grid.wheel_fallback(event))
            .child(pictures)
            .child(terminal)
            .child(overlay)
            .child(progress_bar)
            .into_element()
    }
}

#[derive(Clone)]
struct ListRowContext {
    emu: Rc<RefCell<AlacrittyEmulator>>,
    shell: Arc<Mutex<ShellState>>,
    rev: Signal<u64>,
    cursor_on: Signal<bool>,
    sink_focused: Signal<bool>,
    composition: Signal<Option<String>>,
    focus: Option<PanelFocus>,
    cursor_state: Memo<Option<(usize, super::emulator::RenderedCursor)>>,
    caret_row_col: Memo<Option<(usize, u16)>>,
    measured: Memo<Metrics>,
    font: Memo<TerminalFont>,
    font_css: Memo<String>,
    palette: Memo<Rc<row::ResolvedPalette>>,
}

/// Builds one virtualized row slot subscribing to `at.index()` inside every
/// `computed` so recycled NSH list cells rebind to their new logical row.
fn build_list_row(ctx: ListRowContext, at: Position) -> View {
    let rendered = {
        let emu = ctx.emu;
        let rev = ctx.rev;
        computed(move || {
            rev.get();
            emu.borrow().rendered_row(at.index())
        })
    };
    let row_cursor = {
        let blink = ctx.cursor_on;
        let focused = ctx.sink_focused;
        let composing = ctx.composition;
        let focus_owner = ctx.focus;
        let cursor_state = ctx.cursor_state;
        computed(move || {
            if composing.with(Option::is_some) {
                return None;
            }
            let (row_idx, cursor) = cursor_state.get()?;
            if row_idx != at.index() {
                return None;
            }
            let is_focused =
                focused.get() && focus_owner.as_ref().is_none_or(PanelFocus::has_keyboard);
            let visible = !is_focused || blink.get();
            Some(row::CursorPaint {
                cursor,
                focused: is_focused,
                visible,
            })
        })
    };
    let composing_here = {
        let composition = ctx.composition;
        let caret_row_col = ctx.caret_row_col;
        computed(move || {
            let (row_idx, col) = caret_row_col.get()?;
            if row_idx != at.index() {
                return None;
            }
            composition
                .get()
                .filter(|text| !text.is_empty())
                .map(|text| (col, text))
        })
    };
    let exit_mark = {
        let shell = ctx.shell;
        let rev = ctx.rev;
        computed(move || {
            rev.get();
            let index = at.index();
            let shell = shell.lock().unwrap_or_else(|p| p.into_inner());
            shell
                .commands
                .iter()
                .rev()
                .find(|b| b.prompt_line == index && b.output_end_line.is_some())
                .and_then(|b| b.exit_code.map(|code| code == 0))
        })
    };
    let measured = ctx.measured;
    let font = ctx.font;
    let font_css = ctx.font_css;
    let palette = ctx.palette;
    view()
        .h(move || Length::from(px(measured.get().line_height)))
        .justify_center()
        .child(dynamic(move || {
            let m = measured.get();
            let f = font.get();
            let css = font_css.get();
            let dpr = pixel_ratio();
            let row_data = rendered.get();
            let pal = palette.get();
            let cur = row_cursor.get();
            row::render_row(
                &row_data,
                &css,
                m.cell_width,
                m.line_height,
                f.effective_size() as f32,
                dpr,
                &pal,
                cur,
                exit_mark.get(),
            )
        }))
        .child(when(
            move || composing_here.with(Option::is_some),
            move || {
                let bg = move || row::to_hsla(palette.get().background);
                view()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(move || {
                        let col = composing_here.get().map_or(0, |(col, _)| col);
                        Length::from(px(measured.get().cell_width * f32::from(col)))
                    })
                    .justify_center()
                    .bg(bg)
                    .pointer_events(PointerEvents::None)
                    .child(
                        text(move || {
                            SharedString::from(
                                composing_here
                                    .get()
                                    .map_or_else(String::new, |(_, text)| text),
                            )
                        })
                        .underline(),
                    )
            },
        ))
}

/// Applies sticky mobile `Ctrl`/`Alt` modifiers to text committed by the soft keyboard.
pub(super) fn apply_touch_modifiers(data: &str, ctrl: bool, alt: bool) -> String {
    if !ctrl && !alt {
        return data.to_owned();
    }
    let mut chars = data.chars();
    let transformed = match (ctrl, chars.next(), chars.next()) {
        (true, Some(ch), None) => match ch {
            'a'..='z' | 'A'..='Z' => {
                let byte = ch.to_ascii_lowercase() as u8 - b'a' + 1;
                String::from(byte as char)
            }
            '@' | ' ' => "\x00".to_owned(),
            '[' => "\x1b".to_owned(),
            '\\' => "\x1c".to_owned(),
            ']' => "\x1d".to_owned(),
            '^' => "\x1e".to_owned(),
            '_' | '/' => "\x1f".to_owned(),
            '?' => "\x7f".to_owned(),
            _ => data.to_owned(),
        },
        _ => data.to_owned(),
    };
    if alt {
        format!("\x1b{transformed}")
    } else {
        transformed
    }
}

/// Pointer-to-cell mapping for mouse reports: no scrollback offset, because a
/// program reads the mouse in screen coordinates.
fn cell_at_position(
    position: Point<Points>,
    metrics: Metrics,
    top_offset: f32,
    columns: u16,
    rows: u16,
) -> (u16, u16) {
    let column = if metrics.cell_width > 0.0 {
        (position.x.0 / metrics.cell_width).floor()
    } else {
        0.0
    };
    let row = if metrics.line_height > 0.0 {
        ((position.y.0 - top_offset) / metrics.line_height).floor()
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

/// The grid geometry a fresh grid may replay into: its own settled size,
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

/// Fractional space above the bottom-aligned grid rows.
fn top_offset_height(height: f32, viewport_rows: u32, line_height: f32) -> f32 {
    (height - viewport_rows as f32 * line_height).max(0.0)
}

/// Whole wheel steps and the fraction carried to the next event.
fn wheel_steps(lines: f64, leftover: f64) -> (i32, f64) {
    let total = leftover + lines;
    let steps = total.trunc().clamp(-20.0, 20.0) as i32;
    (steps, total - f64::from(steps))
}

fn debug_line_enabled() -> bool {
    std::env::var_os("MORINO_TERMINAL_DEBUG").is_some()
}

#[cfg(test)]
mod tests;
