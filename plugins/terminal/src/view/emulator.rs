//! The alacritty-backed emulator NSH's `Terminal` renders.
//!
//! NSH owns the keyboard, IME, selection, cursor drawing and resize settle; this
//! adapter only turns the bytes the daemon produced into the lines, cursor and
//! modes that component expects. Replies stay with the controller, which already
//! answers the program: this adapter never writes back.
use std::{
    cell::RefCell,
    collections::VecDeque,
    fmt::{Debug, Formatter},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Instant,
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    grid::Dimensions,
    term::{
        Config, TermMode,
        cell::{Cell, Flags},
    },
    vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb},
};
use nsh_base::{
    TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent, TerminalLine,
    TerminalModes, TerminalRun, TerminalStyle,
};
use nsh_core::Cursor;

use super::osc::{
    KittyNotifications, PointerStack, ShellMark, TerminalNotification, TerminalProgress, parse_cwd,
    parse_legacy_notification, parse_progress, parse_shell_mark,
};
use crate::runtime::TerminalSize;

/// Bytes parsed while no listener cares: title and bell only.
#[derive(Clone, Default)]
struct Events(Rc<RefCell<Vec<Event>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }
}

const MAX_COMMAND_BLOCKS: usize = 512;
const MAX_PENDING_NOTIFICATIONS: usize = 32;

/// One semantic command tracked from `OSC 133` marks in absolute line coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CommandBlock {
    pub(super) prompt_line: usize,
    pub(super) input_start: Option<(usize, u16)>,
    pub(super) output_start_line: Option<usize>,
    pub(super) output_end_line: Option<usize>,
    pub(super) exit_code: Option<i32>,
}

/// What OSC 7, 9/9;4/9;9, 22, 99, 133 and 777 tell the view about this terminal.
pub(super) struct ShellState {
    pub(super) cwd: Option<String>,
    pub(super) progress: Option<TerminalProgress>,
    pub(super) pointer: Cursor,
    pub(super) notifications: VecDeque<TerminalNotification>,
    pub(super) commands: Vec<CommandBlock>,
    running: Option<Instant>,
    /// One finished command the view has not announced yet.
    pub(super) finished: Option<Finished>,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            cwd: None,
            progress: None,
            pointer: Cursor::Auto,
            notifications: VecDeque::new(),
            commands: Vec::new(),
            running: None,
            finished: None,
        }
    }
}

pub(super) struct Finished {
    pub(super) serial: u64,
    pub(super) code: Option<i32>,
    pub(super) seconds: u64,
}

impl ShellState {
    fn command_started(&mut self) {
        self.running = Some(Instant::now());
        self.finished = None;
    }

    fn command_finished(&mut self, code: Option<i32>) {
        let seconds = self
            .running
            .take()
            .map_or(0, |started| started.elapsed().as_secs());
        let serial = self
            .finished
            .as_ref()
            .map_or(1, |finished| finished.serial + 1);
        self.finished = Some(Finished {
            serial,
            code,
            seconds,
        });
    }

    fn push_notification(&mut self, notification: TerminalNotification) {
        if self.notifications.len() >= MAX_PENDING_NOTIFICATIONS {
            self.notifications.pop_front();
        }
        self.notifications.push_back(notification);
    }

    fn push_prompt(&mut self, line: usize) {
        self.progress = None;
        if self.commands.len() >= MAX_COMMAND_BLOCKS {
            self.commands.remove(0);
        }
        self.commands.push(CommandBlock {
            prompt_line: line,
            input_start: None,
            output_start_line: None,
            output_end_line: None,
            exit_code: None,
        });
    }

    fn mark_input_start(&mut self, line: usize, col: u16) {
        if let Some(last) = self.commands.last_mut()
            && last.output_end_line.is_none()
            && last.output_start_line.is_none()
        {
            last.input_start = Some((line, col));
            return;
        }
        self.push_prompt(line);
        if let Some(last) = self.commands.last_mut() {
            last.input_start = Some((line, col));
        }
    }

    fn mark_output_start(&mut self, line: usize) {
        self.command_started();
        if let Some(last) = self.commands.last_mut()
            && last.output_end_line.is_none()
        {
            last.output_start_line = Some(line);
        }
    }

    fn mark_command_finished(&mut self, line: usize, code: Option<i32>, replaying: bool) {
        if !replaying {
            self.command_finished(code);
        } else {
            self.running = None;
        }
        if let Some(last) = self.commands.last_mut()
            && last.output_end_line.is_none()
        {
            last.output_end_line = Some(line);
            last.exit_code = code;
        }
    }
}

pub(super) struct AlacrittyEmulator {
    term: Term<Events>,
    parser: Processor,
    events: Events,
    scrollback: usize,
    osc: OscScan,
    kitty_notifications: KittyNotifications,
    pointer_stack: PointerStack,
    replaying: bool,
    shell: Arc<Mutex<ShellState>>,
}

impl AlacrittyEmulator {
    pub(super) fn new(size: nsh_base::TerminalSize, scrollback: usize) -> Self {
        let dimensions = TerminalSize {
            rows: size.rows.max(2),
            columns: size.cols.max(2),
            cell_width: 8,
            cell_height: 18,
        };
        let events = Events::default();
        let config = Config {
            scrolling_history: scrollback,
            ..Config::default()
        };
        let term = Term::new(config, &dimensions, events.clone());
        Self {
            term,
            parser: Processor::new(),
            events,
            scrollback,
            osc: OscScan::default(),
            kitty_notifications: KittyNotifications::default(),
            pointer_stack: PointerStack::default(),
            replaying: false,
            shell: Arc::default(),
        }
    }

    /// An emulator whose shell state a view reads (cwd, command boundaries).
    pub(super) fn with_shell(
        size: nsh_base::TerminalSize,
        scrollback: usize,
        shell: Arc<Mutex<ShellState>>,
    ) -> Self {
        let mut emulator = Self::new(size, scrollback);
        emulator.shell = shell;
        emulator
    }

    fn dimensions(&self) -> TerminalSize {
        TerminalSize {
            rows: self.term.screen_lines() as u16,
            columns: self.term.columns() as u16,
            cell_width: 8,
            cell_height: 18,
        }
    }
}

/// Underline variant preserved from Alacritty cell flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum UnderlineStyle {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// Complete style snapshot for the in-tree NSH grid renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) struct RenderedStyle {
    pub fg: Option<TerminalColor>,
    pub bg: Option<TerminalColor>,
    pub underline_color: Option<TerminalColor>,
    pub underline: UnderlineStyle,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub inverse: bool,
    pub hidden: bool,
}

/// One cell on a rendered row, excluding wide-character spacers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RenderedCell {
    pub col: u16,
    pub width: u8,
    pub c: char,
    pub zerowidth: Option<Box<[char]>>,
    pub style: RenderedStyle,
}

/// Visible cells for one row, preserving trailing styled/background cells.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(super) struct RenderedRow {
    pub columns: u16,
    pub cells: Vec<RenderedCell>,
}

/// Cursor geometry and DECSCUSR shape snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RenderedCursor {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    pub wide: bool,
}

impl AlacrittyEmulator {
    pub(super) fn clear_local(&mut self) {
        self.parser.stop_sync(&mut self.term);
        crate::clear::primary(&mut self.term);
        let mut shell = self.shell.lock().unwrap_or_else(|p| p.into_inner());
        shell.commands.clear();
    }

    pub(super) fn set_replaying(&mut self, replaying: bool) {
        self.replaying = replaying;
    }

    pub(super) fn extract_lines(&self, start: usize, end: usize) -> String {
        let total = self.term.grid().total_lines();
        if total == 0 || start >= total || end < start {
            return String::new();
        }
        let end = end.min(total - 1);
        let mut lines: Vec<String> = (start..=end)
            .map(|idx| self.line(idx).text().trim_end().to_owned())
            .collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines.join("\n")
    }

    pub(super) fn color_overrides(&self) -> [Option<[u8; 3]>; 269] {
        let colors = self.term.colors();
        std::array::from_fn(|index| colors[index].map(|rgb| [rgb.r, rgb.g, rgb.b]))
    }

    pub(super) fn is_cell_wide(&self, row: u16, col: u16) -> bool {
        let grid = self.term.grid();
        if usize::from(row) >= grid.screen_lines() || usize::from(col) >= grid.columns() {
            return false;
        }
        let line = alacritty_terminal::index::Line(i32::from(row));
        let column = alacritty_terminal::index::Column(usize::from(col));
        grid[line][column].flags.contains(Flags::WIDE_CHAR)
    }

    pub(super) fn rendered_cursor(&self) -> Option<RenderedCursor> {
        let cursor = self.term.renderable_content().cursor;
        if matches!(cursor.shape, CursorShape::Hidden) {
            return None;
        }
        let row = cursor.point.line.0.max(0) as u16;
        let col = cursor.point.column.0 as u16;
        Some(RenderedCursor {
            col,
            row,
            shape: cursor.shape,
            wide: self.is_cell_wide(row, col),
        })
    }

    pub(super) fn rendered_row(&self, index: usize) -> RenderedRow {
        let grid = self.term.grid();
        if index >= grid.total_lines() {
            return RenderedRow::default();
        }
        let line = alacritty_terminal::index::Line(index as i32 - grid.history_size() as i32);
        let columns = grid.columns();
        let row = &grid[line];
        let visible = |cell: &Cell| {
            let flags = cell.flags;
            cell.c != ' '
                || flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT | Flags::INVERSE)
                || background(cell.bg).is_some()
        };
        let last = (0..columns)
            .rev()
            .find(|column| visible(&row[alacritty_terminal::index::Column(*column)]))
            .map_or(0, |column| column + 1);
        let mut cells = Vec::with_capacity(last);
        for column in 0..last {
            let cell = &row[alacritty_terminal::index::Column(column)];
            let flags = cell.flags;
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let zerowidth = cell.zerowidth().filter(|zw| !zw.is_empty()).map(Box::from);
            cells.push(RenderedCell {
                col: column as u16,
                width: if flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                },
                c: cell.c,
                zerowidth,
                style: rendered_style(cell),
            });
        }
        RenderedRow {
            columns: columns as u16,
            cells,
        }
    }
}

fn underline_style(flags: Flags) -> UnderlineStyle {
    if flags.contains(Flags::UNDERCURL) {
        UnderlineStyle::Curly
    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
        UnderlineStyle::Double
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        UnderlineStyle::Dotted
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        UnderlineStyle::Dashed
    } else if flags.contains(Flags::UNDERLINE) {
        UnderlineStyle::Single
    } else {
        UnderlineStyle::None
    }
}

fn rendered_style(cell: &Cell) -> RenderedStyle {
    let flags = cell.flags;
    let mut fg = foreground(cell.fg);
    // Bold text uses the bright half of the palette for explicit indexed 0..8.
    if flags.contains(Flags::BOLD)
        && let Some(TerminalColor::Indexed(index)) = fg
        && index < 8
    {
        fg = Some(TerminalColor::Indexed(index + 8));
    }
    RenderedStyle {
        fg,
        bg: background(cell.bg),
        underline_color: cell.underline_color().and_then(mapped),
        underline: underline_style(flags),
        bold: flags.contains(Flags::BOLD),
        dim: flags.contains(Flags::DIM),
        italic: flags.contains(Flags::ITALIC),
        strikethrough: flags.contains(Flags::STRIKEOUT),
        inverse: flags.contains(Flags::INVERSE),
        hidden: flags.contains(Flags::HIDDEN),
    }
}

fn style(cell: &Cell) -> TerminalStyle {
    let flags = cell.flags;
    let mut style = TerminalStyle::default();
    let mut fg = foreground(cell.fg);
    let bg = background(cell.bg);
    // Bold text uses the bright half of the palette, as xterm/iTerm2 do.
    if flags.contains(Flags::BOLD)
        && let Some(TerminalColor::Indexed(index)) = fg
        && index < 8
    {
        fg = Some(TerminalColor::Indexed(index + 8));
    }
    style.fg = fg;
    style.bg = bg;
    style.bold = flags.contains(Flags::BOLD);
    style.dim = flags.contains(Flags::DIM);
    style.italic = flags.contains(Flags::ITALIC);
    style.underline = flags.intersects(Flags::ALL_UNDERLINES);
    style.strikethrough = flags.contains(Flags::STRIKEOUT);
    style.inverse = flags.contains(Flags::INVERSE);
    style
}

/// The 16 base named colors are the palette's first entries; every other named
/// color means "the terminal's default", which `TerminalStyle` spells `None`.
fn palette(named: NamedColor) -> Option<u8> {
    Some(match named {
        NamedColor::Black => 0,
        NamedColor::Red => 1,
        NamedColor::Green => 2,
        NamedColor::Yellow => 3,
        NamedColor::Blue => 4,
        NamedColor::Magenta => 5,
        NamedColor::Cyan => 6,
        NamedColor::White => 7,
        NamedColor::BrightBlack => 8,
        NamedColor::BrightRed => 9,
        NamedColor::BrightGreen => 10,
        NamedColor::BrightYellow => 11,
        NamedColor::BrightBlue => 12,
        NamedColor::BrightMagenta => 13,
        NamedColor::BrightCyan => 14,
        NamedColor::BrightWhite => 15,
        _ => return None,
    })
}

fn mapped(color: Color) -> Option<TerminalColor> {
    match color {
        Color::Named(named) => palette(named).map(TerminalColor::Indexed),
        Color::Indexed(index) => Some(TerminalColor::Indexed(index)),
        Color::Spec(Rgb { r, g, b }) => Some(TerminalColor::Rgb(r, g, b)),
    }
}

fn foreground(color: Color) -> Option<TerminalColor> {
    mapped(color)
}

fn background(color: Color) -> Option<TerminalColor> {
    match color {
        Color::Named(named) if palette(named).is_none() => None,
        other => mapped(other),
    }
}

/// One OSC string, scanned beside the parser: image protocols already take
/// the OSC copy in `capture`, this reads the small ones a program shows.
#[derive(Default)]
struct OscScan {
    open: bool,
    escaped: bool,
    overflow: bool,
    buffer: Vec<u8>,
}

impl OscScan {
    #[cfg(test)]
    fn feed(&mut self, bytes: &[u8], mut emit: impl FnMut(&str)) {
        for &byte in bytes {
            if let Some(payload) = self.feed_byte(byte) {
                emit(&payload);
            }
        }
    }

    fn feed_byte(&mut self, byte: u8) -> Option<String> {
        if !self.open {
            if byte == 0x1b {
                self.escaped = true;
            } else if self.escaped {
                self.escaped = false;
                if byte == b']' {
                    self.open = true;
                    self.buffer.clear();
                    self.overflow = false;
                }
            }
            return None;
        }
        if self.escaped {
            self.escaped = false;
            if byte == b'\\' {
                return self.finish();
            }
            if byte == 0x18 || byte == 0x1a {
                self.open = false;
                self.buffer.clear();
                self.overflow = false;
                return None;
            }
            self.push(0x1b);
        }
        match byte {
            0x07 => self.finish(),
            0x18 | 0x1a => {
                self.open = false;
                self.buffer.clear();
                self.overflow = false;
                None
            }
            0x1b => {
                self.escaped = true;
                None
            }
            other => {
                self.push(other);
                None
            }
        }
    }

    fn push(&mut self, byte: u8) {
        if self.overflow {
            return;
        }
        if self.buffer.len() >= 4096 {
            self.overflow = true;
            self.buffer.clear();
            return;
        }
        self.buffer.push(byte);
    }

    fn finish(&mut self) -> Option<String> {
        self.open = false;
        self.escaped = false;
        let result = (!self.overflow && !self.buffer.is_empty())
            .then(|| String::from_utf8_lossy(&self.buffer).into_owned());
        self.buffer.clear();
        result
    }
}

/// Whether a finished command deserves a desktop notification.
pub(super) fn completion_notice(
    code: Option<i32>,
    seconds: u64,
    focused: bool,
    cwd: Option<&str>,
) -> Option<(String, String)> {
    const THRESHOLD: u64 = 10;
    if focused || seconds < THRESHOLD {
        return None;
    }
    let exit = code.map_or_else(
        || "Command finished".to_owned(),
        |code| format!("Command finished with exit {code}"),
    );
    let place = cwd
        .and_then(|cwd| cwd.rsplit('/').find(|part| !part.is_empty()))
        .map_or_else(String::new, |name| format!(" in {name}"));
    Some(("Terminal".to_owned(), format!("{exit}{place} · {seconds}s")))
}

impl AlacrittyEmulator {
    fn handle_osc(&mut self, payload: &str) {
        let grid = self.term.grid();
        let abs_line = grid.history_size() + grid.cursor.point.line.0.max(0) as usize;
        let col = grid.cursor.point.column.0 as u16;
        if let Some(progress) = parse_progress(payload) {
            self.shell
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .progress = progress;
            return;
        }
        if let Some(cwd) = parse_cwd(payload) {
            self.shell.lock().unwrap_or_else(|p| p.into_inner()).cwd = Some(cwd);
            return;
        }
        if let Some(cursor) = self.pointer_stack.apply(payload) {
            self.shell.lock().unwrap_or_else(|p| p.into_inner()).pointer = cursor;
            return;
        }
        if let Some(mark) = parse_shell_mark(payload) {
            let mut shell = self.shell.lock().unwrap_or_else(|p| p.into_inner());
            match mark {
                ShellMark::PromptStart => shell.push_prompt(abs_line),
                ShellMark::InputStart => shell.mark_input_start(abs_line, col),
                ShellMark::OutputStart => shell.mark_output_start(abs_line),
                ShellMark::Finished(code) => {
                    shell.mark_command_finished(abs_line, code, self.replaying);
                }
            }
            return;
        }
        let notification = self
            .kitty_notifications
            .feed(payload)
            .or_else(|| parse_legacy_notification(payload));
        if let Some(notification) = notification
            && !self.replaying
        {
            self.shell
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push_notification(notification);
        }
    }
}

impl TerminalEmulator for AlacrittyEmulator {
    fn feed(&mut self, bytes: &[u8]) {
        // Flush an expired synchronized update before advancing, or an active
        // one when `TerminalApi::reset` (`ESC c`) resets the emulator.
        if bytes == b"\x1bc" {
            if self.parser.sync_timeout().sync_timeout().is_some() {
                self.parser.stop_sync(&mut self.term);
            }
            self.osc = OscScan::default();
            self.kitty_notifications.reset();
            self.pointer_stack.reset();
            let mut shell = self.shell.lock().unwrap_or_else(|p| p.into_inner());
            shell.progress = None;
            shell.pointer = Cursor::Auto;
            shell.commands.clear();
        } else if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.parser.stop_sync(&mut self.term);
        }
        let mut start = 0;
        for (idx, &byte) in bytes.iter().enumerate() {
            if let Some(payload) = self.osc.feed_byte(byte) {
                self.parser.advance(&mut self.term, &bytes[start..=idx]);
                self.handle_osc(&payload);
                start = idx + 1;
            }
        }
        if start < bytes.len() {
            self.parser.advance(&mut self.term, &bytes[start..]);
        }
    }

    fn resize(&mut self, size: nsh_base::TerminalSize) {
        // NSH reports one cell for a collapsed viewport. Keep parsing at the
        // last usable size instead of discarding cells from the active screen.
        if size.rows < 2 || size.cols < 2 {
            return;
        }
        // Commit any pre-resize synchronized frame against the grid geometry
        // it was formatted for before reflowing to the new dimensions.
        if self.parser.sync_timeout().sync_timeout().is_some() {
            self.parser.stop_sync(&mut self.term);
        }
        let dimensions = TerminalSize {
            rows: size.rows,
            columns: size.cols,
            cell_width: 8,
            cell_height: 18,
        };
        self.term.resize(dimensions);
    }

    fn line_count(&self) -> usize {
        self.term.grid().total_lines()
    }

    fn screen_size(&self) -> Option<nsh_base::TerminalSize> {
        Some(nsh_base::TerminalSize::new(
            self.term.columns() as u16,
            self.term.screen_lines() as u16,
        ))
    }

    fn line(&self, index: usize) -> TerminalLine {
        let grid = self.term.grid();
        // A retained NSH row can recompute once before a resize removes it.
        if index >= grid.total_lines() {
            return TerminalLine::default();
        }
        let line = alacritty_terminal::index::Line(index as i32 - grid.history_size() as i32);
        let columns = grid.columns();
        let row = &grid[line];
        // A full-width background a program painted (a TUI's status bar, a
        // highlighted candidate) is drawn in cells whose text is a space: the
        // line ends at the last such cell, not at its last glyph.
        let visible = |cell: &Cell| {
            let flags = cell.flags;
            cell.c != ' '
                || flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT | Flags::INVERSE)
                || background(cell.bg).is_some()
        };
        let last = (0..columns)
            .rev()
            .find(|column| visible(&row[alacritty_terminal::index::Column(*column)]))
            .map_or(0, |column| column + 1);
        let mut runs: Vec<TerminalRun> = Vec::new();
        let mut text = String::new();
        let mut current = TerminalStyle::default();
        let mut started = false;
        for column in 0..last {
            let cell = &row[alacritty_terminal::index::Column(column)];
            let flags = cell.flags;
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let next = style(cell);
            if !started {
                current = next;
                started = true;
            } else if next != current {
                runs.push(TerminalRun::new(std::mem::take(&mut text), current));
                current = next;
            }
            if flags.contains(Flags::HIDDEN) {
                // NSH measures the run's text. Replace a wide glyph and its
                // skipped spacer with two blanks to preserve the grid width.
                text.push_str(if flags.contains(Flags::WIDE_CHAR) {
                    "  "
                } else {
                    " "
                });
                continue;
            }
            text.push(cell.c);
            if let Some(extra) = cell.zerowidth() {
                for character in extra {
                    text.push(*character);
                }
            }
        }
        if started && !text.is_empty() {
            runs.push(TerminalRun::new(text, current));
        }
        TerminalLine::new(runs)
    }

    fn cursor(&self) -> Option<TerminalCursor> {
        if !self.term.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let point = self.term.grid().cursor.point;
        let mut at = TerminalCursor::default();
        at.col = point.column.0 as u16;
        at.row = point.line.0.max(0) as u16;
        Some(at)
    }

    /// Where composition and the hidden input go, shown or hidden. A TUI that
    /// paints its own caret clears `SHOW_CURSOR`; the component's default would
    /// then fall back to the first cell, putting IME candidates in the corner.
    fn cursor_position(&self) -> TerminalCursor {
        let point = self.term.grid().cursor.point;
        let mut at = TerminalCursor::default();
        at.col = point.column.0 as u16;
        at.row = point.line.0.max(0) as u16;
        at
    }

    fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
        let mut out = Vec::new();
        for event in self.events.0.borrow_mut().drain(..) {
            match event {
                Event::Title(title) => out.push(TerminalEmulatorEvent::Title(title)),
                Event::ResetTitle => out.push(TerminalEmulatorEvent::Title(String::new())),
                Event::Bell => out.push(TerminalEmulatorEvent::Bell),
                // Replies belong to the controller's parser, which already
                // answered the program; answering twice would corrupt it.
                _ => {}
            }
        }
        out
    }

    fn modes(&self) -> TerminalModes {
        let mode = self.term.mode();
        let mut modes = TerminalModes::default();
        modes.application_cursor = mode.contains(TermMode::APP_CURSOR);
        modes.bracketed_paste = mode.contains(TermMode::BRACKETED_PASTE);
        modes
    }
}

impl Debug for AlacrittyEmulator {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AlacrittyEmulator")
            .field("scrollback", &self.scrollback)
            .field("size", &self.dimensions())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use morino_ui_kit::file_links::LinkTarget;
    use nsh_base::TerminalSize;

    use super::*;

    mod replay {
        use nsh_base::TerminalSize;

        use super::super::{AlacrittyEmulator, TerminalEmulator};

        fn size(cols: u16, rows: u16) -> TerminalSize {
            let mut size = TerminalSize::default();
            size.cols = cols;
            size.rows = rows;
            size
        }

        fn replay(initial: TerminalSize, case: impl Fn(&mut AlacrittyEmulator, usize)) {
            // Run each scenario both as complete frames and with every byte on a
            // separate read, including bytes inside UTF-8 and escape sequences.
            for chunk_size in [usize::MAX, 1] {
                case(&mut AlacrittyEmulator::new(initial, 100), chunk_size);
            }
        }

        fn feed(emulator: &mut AlacrittyEmulator, bytes: &[u8], chunk_size: usize) {
            for chunk in bytes.chunks(chunk_size) {
                emulator.feed(chunk);
            }
        }

        fn assert_screen(
            emulator: &AlacrittyEmulator,
            expected_rows: &[&str],
            expected_cursor: (u16, u16),
            phase: &str,
            chunk_size: usize,
        ) {
            let context = format!("{phase}, max chunk size {chunk_size} bytes");
            let rows = usize::from(emulator.dimensions().rows);
            assert_eq!(rows, expected_rows.len(), "{context}");
            let history = emulator.line_count() - rows;
            for (row, expected) in expected_rows.iter().enumerate() {
                assert_eq!(
                    emulator.line(history + row).text(),
                    *expected,
                    "{context}, screen row {row}"
                );
            }
            assert_eq!(
                emulator.cursor().map(|cursor| (cursor.row, cursor.col)),
                Some(expected_cursor),
                "{context}, cursor (row, col)"
            );
        }

        #[test]
        fn libvterm_carriage_return() {
            // Termless corpus: libvterm/11state_movecursor/0004-carriage-return.
            // Check the upstream cursor expectation and Morino's rendered text.
            replay(size(80, 25), |emulator, chunk_size| {
                feed(emulator, b"ABC\x08\t\r", chunk_size);
                let mut rows = [""; 25];
                rows[0] = "ABC";
                assert_screen(emulator, &rows, (0, 0), "carriage return", chunk_size);
            });
        }

        #[test]
        fn erase_to_right_clears_a_shorter_redraw_after_resize() {
            replay(size(12, 3), |emulator, chunk_size| {
                feed(emulator, b"working...\r\nnext", chunk_size);
                assert_screen(
                    emulator,
                    &["working...", "next", ""],
                    (1, 4),
                    "before resize",
                    chunk_size,
                );

                emulator.resize(size(16, 3));
                assert_eq!(emulator.dimensions().columns, 16);
                feed(emulator, b"\x1b[Hdone\x1b[K", chunk_size);
                assert_screen(
                    emulator,
                    &["done", "next", ""],
                    (0, 4),
                    "after redraw",
                    chunk_size,
                );
            });
        }

        #[test]
        fn concealed_wide_text_preserves_the_following_column() {
            replay(size(10, 2), |emulator, chunk_size| {
                // Conceal a two-cell glyph, then resume visible text at column 3.
                feed(emulator, "a\x1b[8m界\x1b[28mb".as_bytes(), chunk_size);
                assert_screen(emulator, &["a  b", ""], (0, 4), "after conceal", chunk_size);
            });
        }

        #[test]
        fn wide_and_combining_text_wraps_at_the_cell_boundary() {
            replay(size(6, 3), |emulator, chunk_size| {
                // The ideograph occupies two cells; the combining accent occupies none.
                feed(emulator, "ab界e\u{301}Z!".as_bytes(), chunk_size);
                assert_screen(
                    emulator,
                    &["ab界e\u{301}Z", "!", ""],
                    (1, 1),
                    "after wrap",
                    chunk_size,
                );
            });
        }

        #[test]
        fn reset_clears_an_active_synchronized_update() {
            replay(size(12, 3), |emulator, chunk_size| {
                feed(emulator, b"\x1b[?2026hstale", chunk_size);
                emulator.feed(b"\x1bc");
                feed(emulator, b"fresh", chunk_size);
                assert_screen(
                    emulator,
                    &["fresh", "", ""],
                    (0, 5),
                    "after ESC c reset during sync update",
                    chunk_size,
                );
            });
        }

        #[test]
        fn resize_flushes_pending_synchronized_update_before_reflow() {
            replay(size(12, 4), |emulator, chunk_size| {
                feed(emulator, b"1234567890\r\nnext", chunk_size);
                // Start a synchronized update targeting column 8 of the 12-column
                // screen, then shrink to 6 columns before ESU arrives.
                feed(emulator, b"\x1b[?2026h\x1b[1;8HXYZ", chunk_size);
                emulator.resize(size(6, 4));
                feed(emulator, b"\x1b[?2026l", chunk_size);
                assert_eq!(emulator.line(0).text(), "123456");
                assert_screen(
                    emulator,
                    &["7XYZ", "next", "", ""],
                    (0, 4),
                    "after resize mid-sync",
                    chunk_size,
                );
            });
        }
    }

    #[test]
    fn default_named_colors_are_defaults_not_palette_entries() {
        // The regression that painted every cell red: `NamedColor::Background`
        // cast to u8 is not palette index 1.
        assert_eq!(background(Color::Named(NamedColor::Background)), None);
        assert_eq!(foreground(Color::Named(NamedColor::Foreground)), None);
        assert_eq!(
            background(Color::Named(NamedColor::Background)),
            None,
            "a default cell keeps the component's background"
        );
    }

    #[test]
    fn bold_uses_the_bright_palette_and_inverse_swaps_the_cell_colors() {
        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        // Bold red (SGR 1;31) becomes bright red on the palette's upper half.
        emulator.feed(b"\x1b[1;31mX");
        let first = emulator.line_count() - 24;
        let style = emulator.line(first).runs[0].style;
        assert_eq!(style.fg, Some(TerminalColor::Indexed(9)));
        assert!(style.bold);
    }

    #[test]
    fn inverse_swaps_foreground_and_background() {
        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        emulator.feed(b"\x1b[7;31;44mY");
        let first = emulator.line_count() - 24;
        let style = emulator.line(first).runs[0].style;
        assert!(style.inverse);
        assert_eq!(style.fg, Some(TerminalColor::Indexed(1)));
        assert_eq!(style.bg, Some(TerminalColor::Indexed(4)));

        // Reversed default colors leave both fields `None` so the renderer
        // swaps the resolved theme foreground and background.
        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        emulator.feed(b"\x1b[7mZ");
        let first = emulator.line_count() - 24;
        let style = emulator.line(first).runs[0].style;
        assert!(style.inverse);
        assert_eq!(style.fg, None);
        assert_eq!(style.bg, None);
    }

    #[test]
    fn rendered_row_preserves_wide_underline_and_cursor_shapes() {
        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        emulator.feed("界\x1b[4:3;58;2;255;0;128m\u{E0B4}\x1b[0m".as_bytes());
        let first = emulator.line_count() - 24;
        let row = emulator.rendered_row(first);
        assert_eq!(row.cells.len(), 2);
        assert_eq!(
            (row.cells[0].col, row.cells[0].width, row.cells[0].c),
            (0, 2, '界')
        );
        assert_eq!(
            (row.cells[1].col, row.cells[1].width, row.cells[1].c),
            (2, 1, '\u{E0B4}')
        );
        assert_eq!(row.cells[1].style.underline, UnderlineStyle::Curly);
        assert_eq!(
            row.cells[1].style.underline_color,
            Some(TerminalColor::Rgb(255, 0, 128))
        );

        emulator.feed(b"\x1b[5 q");
        assert_eq!(emulator.rendered_cursor().unwrap().shape, CursorShape::Beam);
        emulator.feed(b"\x1b[3 q");
        assert_eq!(
            emulator.rendered_cursor().unwrap().shape,
            CursorShape::Underline
        );
        emulator.feed(b"\x1b[2 q");
        assert_eq!(
            emulator.rendered_cursor().unwrap().shape,
            CursorShape::Block
        );
    }

    #[test]
    fn a_hidden_cursor_still_reports_where_the_caret_is() {
        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        // Move to row 5, column 10, then hide the hardware cursor as TUIs do.
        emulator.feed(b"\x1b[6;11H\x1b[?25l");
        assert_eq!(emulator.cursor(), None, "hidden, so nothing is drawn");
        let at = emulator.cursor_position();
        assert_eq!(
            (at.col, at.row),
            (10, 5),
            "but composition stays at the caret"
        );
    }

    #[test]
    fn osc7_reports_and_decodes_the_working_directory() {
        assert_eq!(
            parse_cwd("7;file://host/Users/texas/My%20Project").as_deref(),
            Some("/Users/texas/My Project")
        );
        assert_eq!(parse_cwd("7;file://host/"), Some("/".to_owned()));
        assert_eq!(parse_cwd("9;not a cwd"), None);
    }

    #[test]
    fn osc133_marks_command_boundaries() {
        assert!(matches!(
            parse_shell_mark("133;A"),
            Some(ShellMark::PromptStart)
        ));
        assert!(matches!(
            parse_shell_mark("133;B"),
            Some(ShellMark::InputStart)
        ));
        assert!(matches!(
            parse_shell_mark("133;C"),
            Some(ShellMark::OutputStart)
        ));
        assert!(matches!(
            parse_shell_mark("133;D;2"),
            Some(ShellMark::Finished(Some(2)))
        ));
        assert!(matches!(
            parse_shell_mark("133;D"),
            Some(ShellMark::Finished(None))
        ));
        assert!(parse_shell_mark("7;file:///x").is_none());
    }

    #[test]
    fn only_a_slow_unfocused_command_notifies() {
        assert_eq!(completion_notice(Some(0), 4, false, Some("/w/repo")), None);
        assert_eq!(completion_notice(Some(0), 30, true, Some("/w/repo")), None);
        assert_eq!(
            completion_notice(Some(1), 42, false, Some("/w/repo")),
            Some((
                "Terminal".to_owned(),
                "Command finished with exit 1 in repo · 42s".to_owned()
            ))
        );
    }

    #[test]
    fn osc9_notifications_survive_chunk_boundaries() {
        let mut scan = OscScan::default();
        let mut payloads = Vec::new();
        scan.feed(b"\x1b]9;build ", |p| payloads.push(p.to_owned()));
        scan.feed(b"done\x07", |p| payloads.push(p.to_owned()));
        assert_eq!(payloads, vec!["9;build done"]);
        assert_eq!(
            parse_legacy_notification(&payloads[0]).map(|n| (n.title, n.body)),
            Some(("Terminal".to_owned(), "build done".to_owned()))
        );
    }

    #[test]
    fn osc777_splits_title_and_body_and_st_ends_the_string() {
        assert_eq!(
            parse_legacy_notification("777;notify;Build;done;ok").map(|n| (n.title, n.body)),
            Some(("Build".to_owned(), "done;ok".to_owned()))
        );
        let mut scan = OscScan::default();
        let mut payloads = Vec::new();
        scan.feed(b"\x1b]777;notify;Deploy;ready\x1b\\", |p| {
            payloads.push(p.to_owned())
        });
        assert_eq!(payloads, vec!["777;notify;Deploy;ready"]);
    }

    #[test]
    fn emulator_tracks_progress_pointer_notifications_and_command_blocks() {
        let shell = Arc::new(Mutex::new(ShellState::default()));
        let mut emu = AlacrittyEmulator::with_shell(TerminalSize::new(80, 24), 100, shell.clone());

        // Replaying history suppresses desktop alerts and completion notices.
        emu.set_replaying(true);
        emu.feed(b"\x1b]9;stale\x07\x1b]9;4;1;55\x07\x1b]9;9;/tmp/demo\x07\x1b]22;pointer\x07");
        {
            let state = shell.lock().unwrap();
            assert!(state.notifications.is_empty());
            assert_eq!(state.progress, Some(TerminalProgress::Normal(55)));
            assert_eq!(state.cwd.as_deref(), Some("/tmp/demo"));
            assert_eq!(state.pointer, Cursor::Pointer);
        }

        // Live notifications queue without firing on OSC 9;4 or OSC 9;9.
        emu.set_replaying(false);
        emu.feed(b"\x1b]99;i=job:p=title:d=0;CI\x07\x1b]99;i=job:p=body:d=1;Green\x07");
        assert_eq!(shell.lock().unwrap().notifications.len(), 1);

        // OSC 133 tracks prompt line, input start column, output block and exit code.
        emu.feed(
            b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07alpha\r\nbeta\r\n\x1b]133;D;0\x07",
        );
        let block = shell
            .lock()
            .unwrap()
            .commands
            .last()
            .cloned()
            .expect("block");
        assert_eq!(block.prompt_line, 0);
        assert_eq!(block.input_start, Some((0, 2)));
        assert_eq!(block.output_start_line, Some(1));
        assert_eq!(block.output_end_line, Some(3));
        assert_eq!(block.exit_code, Some(0));
        assert_eq!(shell.lock().unwrap().progress, None);
        assert_eq!(emu.extract_lines(1, 2), "alpha\nbeta");

        // Full reset clears progress, pointer and command history.
        emu.feed(b"\x1bc");
        let state = shell.lock().unwrap();
        assert_eq!(state.progress, None);
        assert_eq!(state.pointer, Cursor::Auto);
        assert!(state.commands.is_empty());
    }

    #[test]
    fn an_oversized_osc_is_ignored() {
        let mut scan = OscScan::default();
        let mut payloads = Vec::new();
        scan.feed(b"\x1b]9;", |p| payloads.push(p.to_owned()));
        for _ in 0..5000 {
            scan.feed(b"x", |p| payloads.push(p.to_owned()));
        }
        scan.feed(b"\x07", |p| payloads.push(p.to_owned()));
        assert!(payloads.is_empty());
    }

    #[test]
    fn plain_trailing_cells_are_left_out_of_the_line() {
        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        emulator.feed(b"hi");
        let first = emulator.line_count() - 24;
        let line = emulator.line(first);
        assert_eq!(line.text(), "hi");
    }

    #[test]
    fn a_row_from_the_old_viewport_is_empty_after_shrinking() {
        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        let old_last_row = emulator.line_count() - 1;
        let mut smaller = TerminalSize::default();
        smaller.rows = 2;
        emulator.resize(smaller);
        assert!(old_last_row >= emulator.line_count());
        assert_eq!(emulator.line(old_last_row), TerminalLine::default());
    }

    #[test]
    fn a_painted_background_keeps_the_cells_it_covers() {
        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        // Red background over two spaces: a TUI's status bar/highlight.
        emulator.feed(b"hi\x1b[41m  ");
        let first = emulator.line_count() - 24;
        let line = emulator.line(first);
        assert_eq!(line.text(), "hi  ");
        let last = line.runs.last().expect("styled run");
        assert_eq!(last.style.bg, Some(TerminalColor::Indexed(1)));
    }

    #[test]
    fn base_named_colors_map_to_their_palette_index() {
        assert_eq!(
            background(Color::Named(NamedColor::Red)),
            Some(TerminalColor::Indexed(1))
        );
        assert_eq!(
            foreground(Color::Named(NamedColor::BrightWhite)),
            Some(TerminalColor::Indexed(15))
        );
        assert_eq!(
            background(Color::Spec(Rgb { r: 1, g: 2, b: 3 })),
            Some(TerminalColor::Rgb(1, 2, 3))
        );
    }

    #[test]
    fn hidden_cells_keep_their_column_positions() {
        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        emulator.feed(b"ab\x1b[8mcd\x1b[28mef");
        let first = emulator.line_count() - 24;
        let line = emulator.line(first);
        // Concealed characters are represented by blanks, even to text consumers.
        assert_eq!(line.text(), "ab  ef");
    }

    #[test]
    fn frame_link_hit_resolves_explicit_file_uri_and_relative_token() {
        use crate::{
            frame::TerminalFrame,
            view::{links, protocol::Frame},
        };

        let mut emulator = AlacrittyEmulator::new(TerminalSize::default(), 100);
        emulator.feed(b"\x1b]7;file://host/Users/texas/repo\x07see src/main.rs:42:5\r\n");
        emulator.feed(b"\x1b]8;;file:///Users/texas/repo/Cargo.toml\x07manifest\x1b]8;;\x07");
        let frame =
            Frame::capture(&TerminalFrame::capture(&emulator.term), 1, 1, 1, Vec::new()).unwrap();
        let LinkTarget::File(relative) =
            links::target(&frame, 0, 6, true).expect("relative path token")
        else {
            panic!("expected file target");
        };
        assert_eq!(relative.path, std::path::PathBuf::from("src/main.rs"));
        assert_eq!((relative.line, relative.column), (Some(42), Some(5)));
        let osc8 = links::target(&frame, 1, 2, false).expect("osc8 link");
        let LinkTarget::File(osc8) = osc8 else {
            panic!("expected file target");
        };
        assert_eq!(
            osc8.path,
            std::path::PathBuf::from("/Users/texas/repo/Cargo.toml")
        );
    }

    #[test]
    fn last_viewport_row_remains_live_after_scrolling_and_resizing() {
        let viewport = TerminalSize::new(80, 24);
        let mut emulator = AlacrittyEmulator::new(viewport, 100);
        assert_eq!(emulator.dimensions().rows, 24);
        assert_eq!(emulator.screen_size(), Some(viewport));

        emulator.feed(b"\x1b[24;1Hstatus");
        assert_eq!(emulator.line(23).text(), "status");
        let cursor = emulator.cursor().expect("cursor visible");
        assert_eq!((cursor.row, cursor.col), (23, 6));

        for i in 0..30 {
            emulator.feed(format!("\r\nline-{i}").as_bytes());
        }
        let history = emulator.term.grid().history_size();
        assert!(history > 0);
        assert_eq!(emulator.line_count(), history + 24);
        assert_eq!(emulator.line(emulator.line_count() - 1).text(), "line-29");

        for rows in [2, 10] {
            let size = TerminalSize::new(80, rows);
            emulator.resize(size);
            assert_eq!(emulator.dimensions().rows, rows);
            assert_eq!(emulator.screen_size(), Some(size));
        }
    }
}
