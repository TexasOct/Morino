//! Renderer-neutral capture of the emulator's current visible grid.
//!
//! Call [`TerminalFrame::capture`] inside [`crate::runtime::TerminalRuntime::with_term`],
//! then release that lock before resolving fonts, styles, shaping or painting.
//! Indexed points remain in Alacritty grid coordinates: add [`TerminalFrame::display_offset`]
//! to a point's line to obtain its viewport row. Cells retain all flags and zero-width
//! characters; this module neither flattens text nor copies the full scrollback.

use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::{Dimensions, Indexed},
    selection::SelectionRange,
    term::{RenderableCursor, TermMode, cell::Cell, color::Colors},
};

/// An owned, style-neutral visible-grid snapshot from the existing VT emulator.
///
/// Colors are emulator palette overrides, not resolved theme colors. Dimensions
/// are cell counts, not pixels. Capture does not mutate the emulator or own a PTY.
pub struct TerminalFrame {
    cells: Vec<Indexed<Cell>>,
    cursor: RenderableCursor,
    selection: Option<SelectionRange>,
    display_offset: usize,
    colors: Colors,
    mode: TermMode,
    rows: usize,
    columns: usize,
}

impl TerminalFrame {
    /// Clone only the visible cells and associated emulator rendering metadata.
    pub fn capture<T: EventListener>(term: &Term<T>) -> Self {
        let content = term.renderable_content();
        Self {
            cursor: content.cursor,
            selection: content.selection,
            display_offset: content.display_offset,
            colors: *content.colors,
            mode: content.mode,
            rows: term.screen_lines(),
            columns: term.columns(),
            cells: content
                .display_iter
                .map(|indexed| Indexed {
                    point: indexed.point,
                    cell: indexed.cell.clone(),
                })
                .collect(),
        }
    }

    /// Actual Rust Vec capacity times element size, not total retained heap:
    /// shared CellExtra/combining/hyperlink allocations and allocator overhead excluded.
    pub(crate) fn capacity_bytes(&self) -> usize {
        self.cells.capacity() * std::mem::size_of::<Indexed<Cell>>()
    }

    pub fn cells(&self) -> &[Indexed<Cell>] {
        &self.cells
    }

    pub fn cursor(&self) -> &RenderableCursor {
        &self.cursor
    }

    pub fn selection(&self) -> Option<&SelectionRange> {
        self.selection.as_ref()
    }

    pub fn display_offset(&self) -> usize {
        self.display_offset
    }

    pub fn colors(&self) -> &Colors {
        &self.colors
    }

    pub fn mode(&self) -> TermMode {
        self.mode
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn columns(&self) -> usize {
        self.columns
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::{
        Term,
        event::VoidListener,
        grid::Scroll,
        index::{Column, Line, Point, Side},
        selection::{Selection, SelectionType},
        term::{Config, TermMode, cell::Flags},
        vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb},
    };

    use super::TerminalFrame;
    use crate::{
        runtime::{TerminalRuntime, TerminalSize},
        test_support::Fixture,
    };

    fn terminal() -> Term<VoidListener> {
        Term::new(
            Config::default(),
            &TerminalSize {
                rows: 3,
                columns: 8,
                ..TerminalSize::default()
            },
            VoidListener,
        )
    }

    fn feed(term: &mut Term<VoidListener>, text: &str) {
        let mut parser: Processor = Default::default();
        parser.advance(term, text.as_bytes());
    }

    #[test]
    fn visible_grid_is_owned_and_retains_indexed_wide_combining_and_style_cells() {
        let mut term = terminal();
        feed(&mut term, "\x1b[1;3;4;7m界e\u{301}\x1b[0m");
        let frame = TerminalFrame::capture(&term);
        assert_eq!((frame.rows(), frame.columns()), (3, 8));
        assert_eq!(frame.cells().len(), 24);
        assert_eq!(frame.cells()[0].point, Point::new(Line(0), Column(0)));
        let wide = &frame.cells()[0].cell;
        assert_eq!(wide.c, '界');
        assert!(wide.flags.contains(
            Flags::WIDE_CHAR | Flags::BOLD | Flags::ITALIC | Flags::UNDERLINE | Flags::INVERSE
        ));
        assert!(
            frame.cells()[1]
                .cell
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
        );
        assert_eq!(frame.cells()[2].cell.c, 'e');
        assert_eq!(
            frame.cells()[2].cell.zerowidth(),
            Some(['\u{301}'].as_slice())
        );
        feed(&mut term, "\x1b[2J");
        assert_eq!(frame.cells()[0].cell.c, '界');
        assert_eq!(TerminalFrame::capture(&term).cells()[0].cell.c, ' ');
    }

    #[test]
    fn wrapped_wide_cells_match_the_emulators_visible_iterator_exactly() {
        let mut term = terminal();
        feed(&mut term, "1234567界\u{301}");
        let frame = TerminalFrame::capture(&term);
        assert!(
            frame.cells()[7]
                .cell
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER)
        );
        assert!(frame.cells()[8].cell.flags.contains(Flags::WIDE_CHAR));
        assert!(
            frame.cells()[9]
                .cell
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
        );
        let mut expected = term.renderable_content().display_iter;
        for actual in frame.cells() {
            let indexed = expected.next().unwrap();
            assert_eq!(actual.point, indexed.point);
            assert_eq!(&actual.cell, indexed.cell);
        }
        assert!(expected.next().is_none());
    }

    #[test]
    fn scrollback_capture_is_visible_only_with_original_grid_coordinates() {
        let mut term = terminal();
        feed(&mut term, "0\r\n1\r\n2\r\n3\r\n4\r\n5");
        term.scroll_display(Scroll::Delta(2));
        let frame = TerminalFrame::capture(&term);
        assert_eq!(frame.display_offset(), 2);
        assert_eq!(frame.cells().len(), 24);
        assert_eq!(frame.cells()[0].point, Point::new(Line(-2), Column(0)));
        assert_eq!(frame.cells()[0].cell.c, '1');
        assert_eq!(frame.cells()[16].cell.c, '3');
        assert_eq!(frame.cursor().point, Point::new(Line(2), Column(1)));
        for indexed in frame.cells() {
            let row = indexed.point.line.0 + frame.display_offset() as i32;
            assert!((0..frame.rows() as i32).contains(&row));
        }
    }

    #[test]
    fn capture_retains_selection_cursor_palette_and_input_modes() {
        let mut term = terminal();
        feed(
            &mut term,
            "\x1b]10;#112233\x07\x1b]4;1;#445566\x07\x1b[38;2;7;8;9;48;5;2mabc\x1b[?1h\x1b[?2004h\x1b[?1006h\x1b[5 q",
        );
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        selection.update(Point::new(Line(0), Column(2)), Side::Right);
        term.selection = Some(selection);
        let frame = TerminalFrame::capture(&term);
        let expected = term.renderable_content();
        assert_eq!(frame.selection(), expected.selection.as_ref());
        assert!(
            frame
                .selection()
                .unwrap()
                .contains(Point::new(Line(0), Column(1)))
        );
        assert_eq!(frame.cursor().point, Point::new(Line(0), Column(3)));
        assert_eq!(frame.cursor().shape, CursorShape::Beam);
        assert_eq!(
            frame.colors()[NamedColor::Foreground],
            Some(Rgb {
                r: 17,
                g: 34,
                b: 51
            })
        );
        assert_eq!(
            frame.colors()[1],
            Some(Rgb {
                r: 68,
                g: 85,
                b: 102
            })
        );
        assert_eq!(
            frame.cells()[0].cell.fg,
            Color::Spec(Rgb { r: 7, g: 8, b: 9 })
        );
        assert_eq!(frame.cells()[0].cell.bg, Color::Indexed(2));
        assert!(
            frame
                .mode()
                .contains(TermMode::APP_CURSOR | TermMode::BRACKETED_PASTE | TermMode::SGR_MOUSE)
        );
        feed(&mut term, "\x1b[?25l");
        assert_eq!(
            TerminalFrame::capture(&term).cursor().shape,
            CursorShape::Hidden
        );
    }

    #[test]
    fn alternate_screen_uses_same_capture_and_restores_primary_grid() {
        let mut term = terminal();
        feed(&mut term, "primary");
        feed(&mut term, "\x1b[?1049h\x1b[Halt");
        let alternate = TerminalFrame::capture(&term);
        assert!(alternate.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(alternate.cells()[0].cell.c, 'a');
        assert_eq!(alternate.display_offset(), 0);
        feed(&mut term, "\x1b[?1049l");
        let primary = TerminalFrame::capture(&term);
        assert!(!primary.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(primary.cells()[0].cell.c, 'p');
        assert_eq!(primary.cursor().point, Point::new(Line(0), Column(7)));
    }

    #[test]
    fn runtime_capture_can_be_consumed_after_lock_release() {
        let runtime = Fixture::new();
        let frame = runtime.with_term(|term| TerminalFrame::capture(term));
        runtime.with_term(|term| {
            let mut parser: Processor = Default::default();
            parser.advance(term, b"changed");
        });
        assert_eq!(frame.cells()[0].cell.c, ' ');
        assert_eq!(
            runtime
                .with_term(|term| TerminalFrame::capture(term))
                .cells()[0]
                .cell
                .c,
            'c'
        );
    }
}
