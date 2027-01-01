//! The alacritty-backed emulator NSH's `Terminal` renders.
//!
//! NSH owns the keyboard, IME, selection, cursor drawing and resize settle; this
//! adapter only turns the bytes the daemon produced into the lines, cursor and
//! modes that component expects. Replies stay with the controller, which already
//! answers the program: this adapter never writes back.
use std::{
    cell::RefCell,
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

use crate::runtime::TerminalSize;

/// Bytes parsed while no listener cares: title and bell only.
#[derive(Clone, Default)]
struct Events(Rc<RefCell<Vec<Event>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }
}

/// What OSC 7 and OSC 133 tell the view about the shell in this terminal.
#[derive(Default)]
pub(super) struct ShellState {
    pub(super) cwd: Option<String>,
    running: Option<Instant>,
    /// One finished command the view has not announced yet.
    pub(super) finished: Option<Finished>,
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
}

pub(super) struct AlacrittyEmulator {
    term: Term<Events>,
    parser: Processor,
    events: Events,
    scrollback: usize,
    /// OSC 9/777 desktop notifications seen in the byte stream.
    notifications: u64,
    osc: OscScan,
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
            notifications: 0,
            osc: OscScan::default(),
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
        RenderedRow { cells }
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
    fn feed(&mut self, bytes: &[u8], mut emit: impl FnMut(&str)) {
        for &byte in bytes {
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
                continue;
            }
            if self.escaped {
                self.escaped = false;
                if byte == b'\\' {
                    self.finish(&mut emit);
                    continue;
                }
                self.push(0x1b);
            }
            match byte {
                0x07 => self.finish(&mut emit),
                0x1b => self.escaped = true,
                other => self.push(other),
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

    fn finish(&mut self, emit: &mut impl FnMut(&str)) {
        self.open = false;
        self.escaped = false;
        if !self.overflow && !self.buffer.is_empty() {
            emit(&String::from_utf8_lossy(&self.buffer));
        }
        self.buffer.clear();
    }
}

/// OSC 7's `file://host/path`, percent-decoded.
fn cwd_of(payload: &str) -> Option<String> {
    let rest = payload.strip_prefix("7;file://")?;
    let path = rest.split_once('/').map(|(_, path)| format!("/{path}"))?;
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&path[index + 1..index + 3], 16)
        {
            out.push(byte);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

enum ShellMark {
    Prompt,
    CommandStarted,
    Finished(Option<i32>),
}

/// OSC 133's `A` (prompt start), `C` (command started) and `D[;code]`.
fn shell_mark(payload: &str) -> Option<ShellMark> {
    let rest = payload.strip_prefix("133;")?;
    let mut parts = rest.split(';');
    match parts.next()? {
        "A" | "B" => Some(ShellMark::Prompt),
        "C" => Some(ShellMark::CommandStarted),
        "D" => Some(ShellMark::Finished(
            parts.next().and_then(|c| c.parse().ok()),
        )),
        _ => None,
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

/// OSC 9 (growl/iTerm2 body) or OSC 777 (`notify;title;body`), as (title, body).
fn notification_of(payload: &str) -> Option<(String, String)> {
    if let Some(body) = payload.strip_prefix("9;") {
        let body = body.trim();
        (!body.is_empty()).then(|| ("Terminal".to_owned(), body.to_owned()))
    } else if let Some(rest) = payload.strip_prefix("777;notify;") {
        let mut parts = rest.splitn(2, ';');
        let title = parts.next().unwrap_or_default().trim();
        let body = parts.next().unwrap_or_default().trim();
        (!title.is_empty() || !body.is_empty()).then(|| {
            (
                if title.is_empty() { "Terminal" } else { title }.to_owned(),
                body.to_owned(),
            )
        })
    } else {
        None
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
        } else if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.parser.stop_sync(&mut self.term);
        }
        // Sniff the same bytes for desktop notifications, then parse normally.
        let mut shown = Vec::new();
        self.osc.feed(bytes, |payload| {
            if let Some(notification) = notification_of(payload) {
                shown.push(notification);
                return;
            }
            let mut shell = self.shell.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(cwd) = cwd_of(payload) {
                shell.cwd = Some(cwd);
            } else if let Some(mark) = shell_mark(payload) {
                match mark {
                    ShellMark::CommandStarted => shell.command_started(),
                    ShellMark::Finished(code) => shell.command_finished(code),
                    ShellMark::Prompt => {}
                }
            }
        });
        for (title, body) in shown {
            self.notifications = self.notifications.wrapping_add(1);
            let id = format!("morino-terminal-{}", self.notifications);
            drop(nsh_core::element::show_notification(
                nsh_core::notifications::Notification::new(id, title, body),
            ));
        }
        self.parser.advance(&mut self.term, bytes);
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
            cwd_of("7;file://host/Users/texas/My%20Project").as_deref(),
            Some("/Users/texas/My Project")
        );
        assert_eq!(cwd_of("7;file://host/"), Some("/".to_owned()));
        assert_eq!(cwd_of("9;not a cwd"), None);
    }

    #[test]
    fn osc133_marks_command_boundaries() {
        assert!(matches!(shell_mark("133;A"), Some(ShellMark::Prompt)));
        assert!(matches!(
            shell_mark("133;C"),
            Some(ShellMark::CommandStarted)
        ));
        assert!(matches!(
            shell_mark("133;D;2"),
            Some(ShellMark::Finished(Some(2)))
        ));
        assert!(matches!(
            shell_mark("133;D"),
            Some(ShellMark::Finished(None))
        ));
        assert!(shell_mark("7;file:///x").is_none());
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
            notification_of(&payloads[0]),
            Some(("Terminal".to_owned(), "build done".to_owned()))
        );
    }

    #[test]
    fn osc777_splits_title_and_body_and_st_ends_the_string() {
        assert_eq!(
            notification_of("777;notify;Build;done;ok"),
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
