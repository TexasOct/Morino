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
    vte::ansi::{Color, CursorShape, NamedColor},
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
    if mode.contains(TermMode::ALTERNATE_SCROLL) {
        modes.push_str("\x1b[?1007h");
    }
    if alternate {
        modes.push_str("\x1b[?1049h");
    }
    out.push_str(&modes);
    write_color_overrides(&mut out, term.colors());

    let mut screen = Vec::with_capacity(rows);
    let mut screen_bytes = 0usize;
    for line in 0..rows as i32 {
        let mut encoded = String::new();
        let mut style = None;
        let wrapped = encode_line(&mut encoded, &mut style, grid, Line(line), columns);
        screen_bytes += encoded.len() + 8;
        screen.push((encoded, wrapped));
    }
    // Keep the newest history lines that fit beside the visible screen.
    let mut history_lines = Vec::with_capacity(history);
    let mut history_bytes = 0usize;
    for line in (-(history as i32)..0).rev() {
        let mut encoded = String::new();
        let mut style = None;
        let wrapped = encode_line(&mut encoded, &mut style, grid, Line(line), columns);
        let cost = encoded.len() + 8;
        if screen_bytes + history_bytes + cost > MAX_SNAPSHOT_BYTES {
            break;
        }
        history_bytes += cost;
        history_lines.push((encoded, wrapped));
    }
    history_lines.reverse();
    let lines = history_lines.into_iter().chain(screen);
    let mut prev_wrapped = false;
    for (index, (line, wrapped)) in lines.enumerate() {
        if index != 0 {
            if !prev_wrapped {
                out.push_str("\x1b[0m\r\n");
            }
        } else {
            out.push_str("\x1b[0m");
        }
        out.push_str(&line);
        prev_wrapped = wrapped;
    }
    // Explicit cursor position, shape, and default attributes; the visible screen
    // is already complete even when history was capped.
    out.push_str("\x1b[0m");
    let _ = write!(out, "\x1b[{};{}H", cursor_line + 1, cursor_column + 1);
    match content.cursor.shape {
        CursorShape::Block => out.push_str("\x1b[2 q"),
        CursorShape::Underline => out.push_str("\x1b[4 q"),
        CursorShape::Beam => out.push_str("\x1b[6 q"),
        CursorShape::HollowBlock | CursorShape::Hidden => {}
    }
    out.into_bytes()
}

fn write_color_overrides(out: &mut String, colors: &alacritty_terminal::term::color::Colors) {
    for index in 0..256usize {
        if let Some(rgb) = colors[index] {
            let _ = write!(
                out,
                "\x1b]4;{index};rgb:{:02x}/{:02x}/{:02x}\x1b\\",
                rgb.r, rgb.g, rgb.b
            );
        }
    }
    for (named, osc) in [
        (NamedColor::Foreground, 10),
        (NamedColor::Background, 11),
        (NamedColor::Cursor, 12),
    ] {
        if let Some(rgb) = colors[named] {
            let _ = write!(
                out,
                "\x1b]{osc};rgb:{:02x}/{:02x}/{:02x}\x1b\\",
                rgb.r, rgb.g, rgb.b
            );
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Style {
    fg: Color,
    bg: Color,
    underline_color: Option<Color>,
    flags: Flags,
}

impl Style {
    fn of(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            underline_color: cell.underline_color(),
            flags: cell.flags & STYLE_MASK,
        }
    }

    fn is_default(&self) -> bool {
        self.fg == Color::Named(NamedColor::Foreground)
            && self.bg == Color::Named(NamedColor::Background)
            && self.underline_color.is_none()
            && self.flags.is_empty()
    }
}

fn encode_line(
    out: &mut String,
    current: &mut Option<Style>,
    grid: &alacritty_terminal::grid::Grid<Cell>,
    line: Line,
    columns: usize,
) -> bool {
    let cell_at = |column: usize| &grid[Point::new(line, Column(column))];
    let wrapped = columns > 0 && cell_at(columns - 1).flags.contains(Flags::WRAPLINE);
    let last = if wrapped {
        Some(columns - 1)
    } else {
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
        last
    };
    let Some(last) = last else {
        return false;
    };
    for column in 0..=last {
        let cell = cell_at(column);
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
            if wrapped {
                let style = Style::of(cell);
                if *current != Some(style) {
                    write_sgr(out, style);
                    *current = Some(style);
                }
                out.push(' ');
            }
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
    wrapped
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
    if flags.contains(Flags::DOUBLE_UNDERLINE) {
        out.push_str(";4:2");
    } else if flags.contains(Flags::UNDERCURL) {
        out.push_str(";4:3");
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        out.push_str(";4:4");
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        out.push_str(";4:5");
    } else if flags.contains(Flags::UNDERLINE) {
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
    if let Some(underline) = style.underline_color {
        match underline {
            Color::Spec(rgb) => {
                let _ = write!(out, ";58:2::{}:{}:{}", rgb.r, rgb.g, rgb.b);
            }
            Color::Indexed(index) => {
                let _ = write!(out, ";58:5:{index}");
            }
            Color::Named(named) => {
                if let Some(index) = named_index(named) {
                    let _ = write!(out, ";58:5:{index}");
                }
            }
        }
    }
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

    #[test]
    fn snapshot_preserves_wrapline_and_reflows_after_resize() {
        let mut source = term(5, 10, 100);
        feed(&mut source, b"0123456789abcdefghij12345\r\nend");
        let encoded = encode(&source);
        let mut target = term(5, 10, 100);
        feed(&mut target, &encoded);
        assert_eq!(visible(&target), visible(&source));
        let wrapped_at_source = source.grid()[Point::new(Line(0), Column(9))]
            .flags
            .contains(Flags::WRAPLINE);
        let wrapped_at_target = target.grid()[Point::new(Line(0), Column(9))]
            .flags
            .contains(Flags::WRAPLINE);
        assert!(wrapped_at_source);
        assert!(wrapped_at_target);

        let wider = TerminalSize {
            rows: 5,
            columns: 20,
            cell_width: 8,
            cell_height: 18,
        };
        source.resize(wider);
        target.resize(wider);
        assert_eq!(visible(&target), visible(&source));
    }

    #[test]
    fn snapshot_preserves_underline_styles_colors_cursor_shape_and_osc_palette() {
        use alacritty_terminal::vte::ansi::Rgb;

        let mut source = term(4, 20, 100);
        feed(
            &mut source,
            b"\x1b[?1007h\x1b]11;rgb:11/22/33\x1b\\\x1b[4:3;58:2::200:100:50mcur\x1b[0m \x1b[4:2mdbl\x1b[0m\x1b[6 q",
        );
        let encoded = encode(&source);
        let mut target = term(4, 20, 100);
        feed(&mut target, &encoded);
        assert!(target.mode().contains(TermMode::ALTERNATE_SCROLL));
        assert_eq!(
            target.colors()[NamedColor::Background],
            Some(Rgb {
                r: 0x11,
                g: 0x22,
                b: 0x33
            })
        );
        assert_eq!(target.renderable_content().cursor.shape, CursorShape::Beam);
        let cur = &target.grid()[Point::new(Line(0), Column(0))];
        assert!(cur.flags.contains(Flags::UNDERCURL));
        assert_eq!(
            cur.underline_color(),
            Some(Color::Spec(Rgb {
                r: 200,
                g: 100,
                b: 50
            }))
        );
        let dbl = &target.grid()[Point::new(Line(0), Column(4))];
        assert!(dbl.flags.contains(Flags::DOUBLE_UNDERLINE));
    }
}
