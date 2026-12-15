//! Compact VT replay image of the controller's visible screen.
//!
//! The replay journal is a historical byte stream: replaying it into a fresh
//! renderer paints every intermediate TUI frame. A snapshot is the current
//! state instead: history lines plus the visible grid, styles and cursor. A
//! renderer can start from it directly and then consume only live bytes.

use std::fmt::Write as _;

use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{
        TermMode,
        cell::{Cell, Flags},
    },
    vte::ansi::{Color, NamedColor},
};

/// NSH's in-tree grid keeps at most this many scrollback lines.
const MAX_SCROLLBACK: usize = 5_000;
/// Bound one snapshot below the replay journal's 8 MiB limit.
const MAX_SNAPSHOT_BYTES: usize = 6 << 20;

const STYLE_MASK: Flags = Flags::from_bits_truncate(
    Flags::INVERSE.bits()
        | Flags::BOLD.bits()
        | Flags::ITALIC.bits()
        | Flags::UNDERLINE.bits()
        | Flags::DIM.bits()
        | Flags::HIDDEN.bits()
        | Flags::STRIKEOUT.bits()
        | Flags::DOUBLE_UNDERLINE.bits()
        | Flags::UNDERCURL.bits()
        | Flags::DOTTED_UNDERLINE.bits()
        | Flags::DASHED_UNDERLINE.bits(),
);

/// Encode the emulator's history (bounded) and visible grid as VT bytes that
/// recreate the same screen in a fresh emulator. No query sequences are
/// emitted, so replaying a snapshot never writes replies back to the PTY.
pub(crate) fn encode<E: EventListener>(term: &Term<E>) -> Vec<u8> {
    let grid = term.grid();
    let columns = grid.columns();
    let rows = grid.screen_lines();
    let mode = *term.mode();
    let content = term.renderable_content();
    let alternate = mode.contains(TermMode::ALT_SCREEN);
    let history = if alternate {
        0
    } else {
        grid.history_size().min(MAX_SCROLLBACK)
    };
    let cursor_line = content
        .cursor
        .point
        .line
        .0
        .clamp(0, rows.saturating_sub(1) as i32);
    let cursor_column = content.cursor.point.column.0.min(columns.saturating_sub(1));

    let mut out = String::new();
    // RIS resets parser state, modes, attributes and scrollback.
    out.push_str("\x1bc");
    let mut modes = String::new();
    if !mode.contains(TermMode::SHOW_CURSOR) {
        modes.push_str("\x1b[?25l");
    }
    if mode.contains(TermMode::APP_CURSOR) {
        modes.push_str("\x1b[?1h");
    }
    if !mode.contains(TermMode::LINE_WRAP) {
        modes.push_str("\x1b[?7l");
    }
    if mode.contains(TermMode::BRACKETED_PASTE) {
        modes.push_str("\x1b[?2004h");
    }
    if alternate {
        modes.push_str("\x1b[?1049h");
    }
    out.push_str(&modes);

    let mut screen = Vec::with_capacity(rows);
    let mut screen_bytes = 0usize;
    for line in 0..rows as i32 {
        let mut encoded = String::new();
        let mut style = None;
        encode_line(&mut encoded, &mut style, grid, Line(line), columns);
        screen_bytes += encoded.len() + 8;
        screen.push(encoded);
    }
    // Keep the newest history lines that fit beside the visible screen.
    let mut history_lines = Vec::with_capacity(history);
    let mut history_bytes = 0usize;
    for line in (-(history as i32)..0).rev() {
        let mut encoded = String::new();
        let mut style = None;
        encode_line(&mut encoded, &mut style, grid, Line(line), columns);
        let cost = encoded.len() + 8;
        if screen_bytes + history_bytes + cost > MAX_SNAPSHOT_BYTES {
            break;
        }
        history_bytes += cost;
        history_lines.push(encoded);
    }
    history_lines.reverse();
    let lines = history_lines.into_iter().chain(screen);
    for (index, line) in lines.enumerate() {
        if index != 0 {
            out.push_str("\x1b[0m\r\n");
        } else {
            out.push_str("\x1b[0m");
        }
        out.push_str(&line);
    }
    // Explicit cursor position and default attributes; the visible screen is
    // already complete even when history was capped.
    out.push_str("\x1b[0m");
    let _ = write!(out, "\x1b[{};{}H", cursor_line + 1, cursor_column + 1);
    out.into_bytes()
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Style {
    fg: Color,
    bg: Color,
    flags: Flags,
}

impl Style {
    fn of(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags & STYLE_MASK,
        }
    }

    fn is_default(&self) -> bool {
        self.fg == Color::Named(NamedColor::Foreground)
            && self.bg == Color::Named(NamedColor::Background)
            && self.flags.is_empty()
    }
}

fn encode_line(
    out: &mut String,
    current: &mut Option<Style>,
    grid: &alacritty_terminal::grid::Grid<Cell>,
    line: Line,
    columns: usize,
) {
    let cell_at = |column: usize| &grid[Point::new(line, Column(column))];
    let mut last = None;
    for column in 0..columns {
        let cell = cell_at(column);
        if is_spacer(cell) {
            continue;
        }
        if cell.c != ' ' || cell.zerowidth().is_some() || !Style::of(cell).is_default() {
            last = Some(column);
        }
    }
    let Some(last) = last else {
        return;
    };
    for column in 0..=last {
        let cell = cell_at(column);
        if is_spacer(cell) {
            continue;
        }
        let style = Style::of(cell);
        if *current != Some(style) {
            write_sgr(out, style);
            *current = Some(style);
        }
        out.push(cell.c);
        if let Some(combining) = cell.zerowidth() {
            for character in combining {
                out.push(*character);
            }
        }
    }
}

fn is_spacer(cell: &Cell) -> bool {
    cell.flags.contains(Flags::WIDE_CHAR_SPACER)
        || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
}

/// Emit a full SGR only when the style changed.
fn write_sgr(out: &mut String, style: Style) {
    out.push_str("\x1b[0");
    let flags = style.flags;
    if flags.contains(Flags::BOLD) {
        out.push_str(";1");
    }
    if flags.contains(Flags::DIM) {
        out.push_str(";2");
    }
    if flags.contains(Flags::ITALIC) {
        out.push_str(";3");
    }
    if flags.intersects(Flags::ALL_UNDERLINES) {
        out.push_str(";4");
    }
    if flags.contains(Flags::INVERSE) {
        out.push_str(";7");
    }
    if flags.contains(Flags::HIDDEN) {
        out.push_str(";8");
    }
    if flags.contains(Flags::STRIKEOUT) {
        out.push_str(";9");
    }
    push_color(out, style.fg, true);
    push_color(out, style.bg, false);
    out.push('m');
}

fn push_color(out: &mut String, color: Color, foreground: bool) {
    match color {
        Color::Named(named) => {
            if let Some(index) = named_index(named) {
                if foreground {
                    if index < 8 {
                        let _ = write!(out, ";{}", 30 + index);
                    } else {
                        let _ = write!(out, ";{}", 90 + index - 8);
                    }
                } else if index < 8 {
                    let _ = write!(out, ";{}", 40 + index);
                } else {
                    let _ = write!(out, ";{}", 100 + index - 8);
                }
            } else {
                out.push_str(if foreground { ";39" } else { ";49" });
            }
        }
        Color::Indexed(index) => {
            if index < 8 {
                let _ = write!(out, ";{}", if foreground { 30 + index } else { 40 + index });
            } else if index < 16 {
                let _ = write!(
                    out,
                    ";{}",
                    if foreground {
                        90 + index - 8
                    } else {
                        100 + index - 8
                    }
                );
            } else {
                let _ = write!(out, ";{};5;{index}", if foreground { 38 } else { 48 });
            }
        }
        Color::Spec(rgb) => {
            let _ = write!(
                out,
                ";{};2;{};{};{}",
                if foreground { 38 } else { 48 },
                rgb.r,
                rgb.g,
                rgb.b
            );
        }
    }
}

fn named_index(named: NamedColor) -> Option<u8> {
    use NamedColor::*;
    Some(match named {
        Black => 0,
        Red => 1,
        Green => 2,
        Yellow => 3,
        Blue => 4,
        Magenta => 5,
        Cyan => 6,
        White => 7,
        BrightBlack => 8,
        BrightRed => 9,
        BrightGreen => 10,
        BrightYellow => 11,
        BrightBlue => 12,
        BrightMagenta => 13,
        BrightCyan => 14,
        BrightWhite => 15,
        DimBlack => 0,
        DimRed => 1,
        DimGreen => 2,
        DimYellow => 3,
        DimBlue => 4,
        DimMagenta => 5,
        DimCyan => 6,
        DimWhite => 7,
        Foreground | Background | Cursor | DimForeground | BrightForeground => return None,
    })
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::{
        event::EventListener,
        grid::Dimensions,
        term::{Config, TermMode},
        vte::ansi::Processor,
    };

    use super::*;
    use crate::runtime::TerminalSize;

    #[derive(Clone)]
    struct Noop;
    impl EventListener for Noop {
        fn send_event(&self, _: alacritty_terminal::event::Event) {}
    }

    fn term(rows: u16, columns: u16, history: usize) -> Term<Noop> {
        Term::new(
            Config {
                scrolling_history: history,
                ..Config::default()
            },
            &TerminalSize {
                rows,
                columns,
                cell_width: 8,
                cell_height: 18,
            },
            Noop,
        )
    }

    fn feed(term: &mut Term<Noop>, bytes: &[u8]) {
        let mut parser: Processor = Processor::new();
        parser.advance(term, bytes);
    }

    fn visible(term: &Term<Noop>) -> Vec<String> {
        let rows = term.screen_lines();
        let offset = term.grid().display_offset() as i32;
        let mut lines = vec![String::new(); rows];
        for indexed in term.grid().display_iter() {
            let row = indexed.point.line.0 + offset;
            if let Some(line) = usize::try_from(row).ok().and_then(|r| lines.get_mut(r)) {
                let cell = indexed.cell;
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                line.push(cell.c);
                if let Some(combining) = cell.zerowidth() {
                    for character in combining {
                        line.push(*character);
                    }
                }
            }
        }
        lines
    }

    #[test]
    fn snapshot_restores_styled_screen_cursor_and_modes() {
        let mut source = term(4, 12, 100);
        feed(
            &mut source,
            b"\x1b[?25l\x1b[?1h\x1b[?2004h\x1b[1;31mred\x1b[0m \x1b[38;2;1;2;3mrgb\x1b[0m\r\n\x1b[2;4Hpro\x1b[K",
        );
        let encoded = encode(&source);
        let mut target = term(4, 12, 100);
        feed(&mut target, &encoded);
        assert_eq!(visible(&target), visible(&source));
        let want = source.renderable_content().cursor.point;
        let got = target.renderable_content().cursor.point;
        assert_eq!((got.line.0, got.column.0), (want.line.0, want.column.0));
        assert!(!target.mode().contains(TermMode::SHOW_CURSOR));
        assert!(target.mode().contains(TermMode::APP_CURSOR));
        assert!(target.mode().contains(TermMode::BRACKETED_PASTE));
    }

    #[test]
    fn snapshot_restores_history_and_recent_screen() {
        let mut source = term(3, 8, 100);
        feed(&mut source, b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
        let encoded = encode(&source);
        let mut target = term(3, 8, 100);
        feed(&mut target, &encoded);
        assert_eq!(visible(&target), visible(&source));
        assert!(target.grid().history_size() >= 2);
        assert_eq!(target.grid().history_size(), source.grid().history_size());
    }

    #[test]
    fn snapshot_restores_alternate_screen_without_history() {
        let mut source = term(3, 10, 100);
        feed(&mut source, b"shell\r\nprompt");
        feed(&mut source, b"\x1b[?1049h\x1b[2J\x1b[H\x1b[1mTUI\x1b[0m");
        let encoded = encode(&source);
        let mut target = term(3, 10, 100);
        feed(&mut target, &encoded);
        assert!(target.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(visible(&target), visible(&source));
        assert_eq!(target.grid().history_size(), 0);
    }
}
