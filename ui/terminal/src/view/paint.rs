//! Bounded, content-independent paint decisions. Coordinates stay in cell units
//! until the native grid applies its current font metrics and backing scale.
use alacritty_terminal::{term::cell::Flags, vte::ansi::NamedColor};

use super::{
    presentation::Theme,
    protocol::{Cell, Frame, Ink, Selection},
};

#[cfg(any(target_os = "macos", test))]
pub mod reuse;
#[cfg(any(target_os = "macos", test))]
pub use reuse::Reuse;
#[cfg(test)]
mod tests;

pub fn resolve(ink: Ink, theme: Theme, frame: &Frame) -> [u8; 3] {
    match ink {
        Ink::Rgb(rgb) => rgb,
        Ink::Named(index) => theme.color(usize::from(index), &frame.overrides),
        Ink::Indexed(index) => theme.color(usize::from(index), &frame.overrides),
    }
}

/// Block and linear selections hit different cells for the same endpoints.
pub fn selected(selection: Option<&Selection>, line: i32, column: u16) -> bool {
    let Some(selection) = selection else {
        return false;
    };
    let column = usize::from(column);
    if selection.block {
        let rows = selection.start.0.min(selection.end.0)..=selection.start.0.max(selection.end.0);
        let columns =
            selection.start.1.min(selection.end.1)..=selection.start.1.max(selection.end.1);
        rows.contains(&line) && columns.contains(&column)
    } else {
        (line, column) >= selection.start && (line, column) <= selection.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackgroundRun {
    pub line: i32,
    pub column: u16,
    pub end: u32,
    pub rgb: [u8; 3],
    pub default_background: bool,
}

/// Merge only consecutive, same-color, exactly adjacent rectangles on one
/// row. Overlapping wide/spacer and selection fills must keep their original
/// order/count: even opaque fills accumulate coverage at antialiased clip edges.
/// The native caller also requires backing-pixel-aligned origins/cell metrics;
/// otherwise the original rectangles are emitted. One pending run, no plan Vec.
pub fn backgrounds(
    frame: &Frame,
    theme: Theme,
    coalesce: bool,
    rows: Rows,
) -> impl Iterator<Item = BackgroundRun> + '_ {
    let mut cells = frame
        .cells
        .iter()
        .filter(move |cell| rows.contains(cell.line, frame.offset))
        .flat_map(move |cell| {
            let flags = Flags::from_bits_retain(cell.flags);
            let run = BackgroundRun {
                line: cell.line,
                column: cell.column,
                end: u32::from(cell.column)
                    + if flags.contains(Flags::WIDE_CHAR) {
                        2
                    } else {
                        1
                    },
                rgb: resolve(
                    if flags.contains(Flags::INVERSE) {
                        cell.foreground
                    } else {
                        cell.background
                    },
                    theme,
                    frame,
                ),
                default_background: !flags.contains(Flags::INVERSE)
                    && cell.background == Ink::Named(NamedColor::Background as u16),
            };
            [
                Some(run),
                selected(frame.selection.as_ref(), cell.line, cell.column).then_some(
                    BackgroundRun {
                        rgb: theme.selection,
                        default_background: false,
                        ..run
                    },
                ),
            ]
            .into_iter()
            .flatten()
        });
    let mut pending: Option<BackgroundRun> = None;
    std::iter::from_fn(move || {
        let mut current = pending.take().or_else(|| cells.next())?;
        for next in cells.by_ref() {
            if !coalesce
                || next.line != current.line
                || u32::from(next.column) != current.end
                || next.rgb != current.rgb
                || next.default_background != current.default_background
            {
                pending = Some(next);
                break;
            }
            current.end = current.end.max(next.end);
        }
        Some(current)
    })
}

/// Exact integer checks deliberately favor a conservative fallback over seams.
pub fn aligned(x: f64, y: f64, width: f64, height: f64) -> bool {
    width > 0.0
        && height > 0.0
        && [x, y, width, height]
            .into_iter()
            .all(|value| value.is_finite() && value.fract() == 0.0)
}

pub fn foreground(cell: &Cell) -> Ink {
    if Flags::from_bits_retain(cell.flags).contains(Flags::INVERSE) {
        cell.background
    } else {
        cell.foreground
    }
}

pub fn decorated(flags: Flags) -> bool {
    flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
}

/// Only an empty string is font-independently inkless. Even an ASCII space
/// must retain NSString shaping: an arbitrary installed font can give it ink.
pub fn glyph(text: &str) -> bool {
    !text.is_empty()
}

/// Stateless draw-region culling, not frame damage. A draw culls to the dirty
/// rectangle the view was given; [`damage`] decides what that rectangle is.
#[derive(Clone, Copy)]
pub struct Rows {
    first: f64,
    last: f64,
}

impl Rows {
    pub fn all() -> Self {
        Self {
            first: f64::NEG_INFINITY,
            last: f64::INFINITY,
        }
    }

    pub fn new(y: f64, height: f64, origin: f64, cell_height: f64) -> Self {
        if ![y, height, origin, cell_height]
            .into_iter()
            .all(f64::is_finite)
            || height < 0.0
            || cell_height < 1.0
        {
            return Self::all();
        }
        // Decorations are outside the glyph's cell clip (double underline can
        // extend upward with very short metrics). Keep a two-point guard for
        // their ink and antialiased edges. Do not snap fractional dirty edges.
        let first = ((y - origin - 2.0) / cell_height).floor();
        let last = ((y + height - origin + 2.0) / cell_height).floor();
        if !first.is_finite() || !last.is_finite() {
            return Self::all();
        }
        Self { first, last }
    }

    pub fn contains(self, line: i32, offset: usize) -> bool {
        let row = f64::from(line) + offset as f64;
        row >= self.first && row <= self.last
    }
}

/// What one retained frame changed relative to the frame it replaced.
///
/// Exact and allocation-free: both frames must cover the same viewport in the
/// same cell order, otherwise the caller invalidates everything. Rows are
/// inclusive viewport rows (`cell.line + frame.offset`), which is the space
/// [`Rows`] culls in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damage {
    All,
    None,
    Rows([i32; 2]),
}

pub fn damage(old: &Frame, new: &Frame) -> Damage {
    // A different viewport, palette projection or selection is not a row diff:
    // selection is painted from this field, not from cell background ink.
    if old.rows != new.rows
        || old.columns != new.columns
        || old.offset != new.offset
        || old.selection != new.selection
        || old.overrides != new.overrides
        || old.cells.len() != new.cells.len()
    {
        return Damage::All;
    }
    let mut first = i32::MAX;
    let mut last = i32::MIN;
    let mut rows = |row: i32| {
        first = first.min(row);
        last = last.max(row);
    };
    for (before, after) in old.cells.iter().zip(new.cells.iter()) {
        // Same-viewport cells that moved mean the frame is not comparable by row.
        if before.line != after.line || before.column != after.column {
            return Damage::All;
        }
        if before != after {
            rows(after.line + new.offset as i32);
        }
    }
    if old.cursor != new.cursor {
        rows(old.cursor.line + old.offset as i32);
        rows(new.cursor.line + new.offset as i32);
    }
    if first > last {
        return Damage::None;
    }
    Damage::Rows([first, last])
}
