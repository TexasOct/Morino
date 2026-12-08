//! File links use the visible emulator cells, never the client process CWD.
use alacritty_terminal::term::cell::Flags;
use octarium_ui_text::markdown::{FileTarget, parse_file_link};
use serde::{Deserialize, Serialize};

use super::{mailbox::Notice, protocol::Frame};
use crate::frame::TerminalFrame;

const MAX_OSC_BYTES: usize = 64 * 1024;
const MAX_OSC_LINKS: usize = 512;
const MAX_LINK_BYTES: usize = 12_288;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OscLink {
    start: usize,
    end: usize,
    pub uri: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Click {
    pub notice: Notice,
    pub row: i64,
    pub column: u16,
    pub allow_plain_path: bool,
    pub original: String,
}

pub fn capture(frame: &TerminalFrame) -> Vec<OscLink> {
    let mut links: Vec<OscLink> = Vec::new();
    let mut bytes = 0;
    for (index, cell) in frame.cells().iter().enumerate() {
        let Some(link) = cell.cell.hyperlink() else {
            continue;
        };
        let uri = link.uri();
        if uri.len() > MAX_LINK_BYTES || !uri.starts_with("file://") {
            continue;
        }
        if let Some(last) = links.last_mut()
            && last.end == index
            && last.uri == uri
        {
            last.end += 1;
        } else if links.len() < MAX_OSC_LINKS && bytes + uri.len() <= MAX_OSC_BYTES {
            bytes += uri.len();
            links.push(OscLink {
                start: index,
                end: index + 1,
                uri: uri.to_owned(),
            });
        }
    }
    links
}

pub fn validate(links: &[OscLink], cells: usize) -> Result<(), String> {
    let mut end = 0;
    let mut bytes = 0usize;
    if links.len() > MAX_OSC_LINKS
        || links.iter().any(|link| {
            bytes = bytes.saturating_add(link.uri.len());
            let valid = end <= link.start
                && link.start < link.end
                && link.end <= cells
                && link.uri.len() <= MAX_LINK_BYTES
                && bytes <= MAX_OSC_BYTES;
            end = link.end;
            !valid
        })
    {
        return Err("Invalid terminal link ranges".into());
    }
    Ok(())
}

/// Paint only the same OSC span that was pressed, not a stale or moved link.
pub fn pressed_osc_range(frame: &Frame, click: &Click) -> Option<std::ops::Range<usize>> {
    if !click.notice.same_generation(Notice::of(frame)) {
        return None;
    }
    let index = cell_index(frame, click.row, click.column)?;
    let link = osc_link(frame, index)?;
    (link.uri == click.original).then_some(link.start..link.end)
}

fn cell_index(frame: &Frame, row: i64, column: u16) -> Option<usize> {
    ((0..i64::from(frame.rows)).contains(&row) && column < frame.columns)
        .then(|| row as usize * usize::from(frame.columns) + usize::from(column))
}

fn osc_link(frame: &Frame, index: usize) -> Option<&OscLink> {
    let span = frame.links.partition_point(|link| link.end <= index);
    frame.links.get(span).filter(|link| link.start <= index)
}

pub fn target(frame: &Frame, row: i64, column: u16, allow_plain_path: bool) -> Option<FileTarget> {
    let columns = usize::from(frame.columns);
    let index = cell_index(frame, row, column)?;
    if let Some(link) = osc_link(frame, index) {
        return parse_absolute(&link.uri);
    }
    if !allow_plain_path {
        return None;
    }
    // A soft wrap is part of the same token; a hard row boundary is not.
    // Omit emulator padding used for wide characters, not actual spaces.
    let flag =
        |i: usize, mask: Flags| Flags::from_bits_retain(frame.cells[i].flags).intersects(mask);
    let joins = |left: usize| !(left + 1).is_multiple_of(columns) || flag(left, Flags::WRAPLINE);
    let token = |i: usize| {
        !frame.cells[i].text.chars().any(char::is_whitespace)
            || flag(i, Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
    };
    if !token(index) {
        return None;
    }
    let mut start = index;
    let mut end = index + 1;
    while start > 0 && joins(start - 1) && token(start - 1) {
        start -= 1;
        if end - start > MAX_LINK_BYTES {
            return None;
        }
    }
    while end < frame.cells.len() && joins(end - 1) && token(end) {
        end += 1;
        if end - start > MAX_LINK_BYTES {
            return None;
        }
    }
    if end == frame.cells.len() && joins(end - 1) {
        return None;
    }
    let mut text = String::new();
    let mut hit = 0;
    for (offset, cell) in frame.cells[start..end].iter().enumerate() {
        let i = start + offset;
        if i == index {
            hit = text.len();
        }
        if !flag(i, Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            text.push_str(&cell.text);
            if text.len() > MAX_LINK_BYTES {
                return None;
            }
        }
    }
    let range = octarium_ui_text::markdown::file_token(&text)?;
    // For the padding half of a wide glyph the byte position follows its text.
    if flag(index, Flags::WIDE_CHAR_SPACER) {
        hit = hit.saturating_sub(1);
    }
    range
        .contains(&hit)
        .then(|| parse_absolute(&text[range]))
        .flatten()
}

fn parse_absolute(raw: &str) -> Option<FileTarget> {
    let target = parse_file_link(raw)?;
    target.path.is_absolute().then_some(target)
}

#[cfg(test)]
mod tests;
