//! Selected viewport text of one retained frame.
//!
//! The emulator owns the selection; the retained frame carries its endpoints and
//! the visible cells, so a copy needs neither the term lock nor a cross-thread
//! read. Only cells a frame contains are copied: text scrolled out of the
//! viewport is not part of a frame and is not reconstructed here.

use alacritty_terminal::term::cell::Flags;

use super::{
    paint,
    protocol::{Cell, Frame},
};

/// The selected text, or `None` when nothing is selected.
///
/// Rows join with `\n` and trailing blanks are trimmed per row. A zero-width
/// spacer or hidden cell never contributes text: its leading cell owns the glyph.
pub fn selected(frame: &Frame) -> Option<String> {
    let selection = frame.selection.as_ref()?;
    let lines = selection.start.0.min(selection.end.0)..=selection.start.0.max(selection.end.0);
    let mut rows: Vec<(i32, Vec<(u16, &Cell)>)> = Vec::new();
    for cell in &frame.cells {
        if !lines.contains(&cell.line) || !paint::selected(Some(selection), cell.line, cell.column)
        {
            continue;
        }
        match rows.last_mut() {
            Some((line, cells)) if *line == cell.line => cells.push((cell.column, cell)),
            _ => rows.push((cell.line, vec![(cell.column, cell)])),
        }
    }
    rows.sort_by_key(|(line, _)| *line);
    let mut text = String::new();
    for (index, (_, mut cells)) in rows.into_iter().enumerate() {
        cells.sort_by_key(|(column, _)| *column);
        if index > 0 {
            text.push('\n');
        }
        let mut row = String::new();
        for (_, cell) in cells {
            let flags = Flags::from_bits_retain(cell.flags);
            if flags.intersects(
                Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN,
            ) {
                continue;
            }
            row.push_str(&cell.text);
        }
        text.push_str(row.trim_end());
    }
    (!text.is_empty()).then_some(text)
}

/// Every visible cell, as one selection in grid coordinates. `offset` maps a
/// viewport row back to the emulator line the frame reports.
pub fn viewport(frame: &Frame) -> Option<((i32, u16), (i32, u16))> {
    if frame.rows == 0 || frame.columns == 0 {
        return None;
    }
    let offset = i32::try_from(frame.offset).ok()?;
    let first = -offset;
    let last = i32::from(frame.rows) - 1 - offset;
    Some(((first, 0), (last, frame.columns - 1)))
}

#[cfg(test)]
mod tests;
