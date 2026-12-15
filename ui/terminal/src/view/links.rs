//! File links use the visible emulator cells, never the client process CWD.
use alacritty_terminal::term::cell::Flags;
use octarium_ui_kit::file_links::{FileTarget, file_token, parse_file_link};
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
    let range = file_token(&text)?;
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
mod tests {
    use alacritty_terminal::{Term, event::VoidListener, term::Config, vte::ansi::Processor};

    use super::*;
    use crate::runtime::TerminalSize;

    fn render(bytes: &[u8], columns: u16) -> Frame {
        let size = TerminalSize {
            rows: 4,
            columns,
            ..TerminalSize::default()
        };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, bytes);
        Frame::capture(&TerminalFrame::capture(&term), 1, 1, 1, Vec::new()).unwrap()
    }

    #[test]
    fn hit_test_follows_soft_wrap_not_hard_breaks() {
        let frame = render(b"(/tmp/main.rs:12:3),\r\nsrc/relative.rs", 12);
        for (row, column) in [(0, 1), (0, 11), (1, 0), (1, 5)] {
            assert!(target(&frame, row, column, false).is_none());
            let target = target(&frame, row, column, true).unwrap();
            assert_eq!(target.path.to_str(), Some("/tmp/main.rs"));
            assert_eq!((target.line, target.column), (Some(12), Some(3)));
        }
        for (row, column) in [(0, 0), (1, 6), (2, 1), (-1, 1), (0, 12)] {
            assert!(target(&frame, row, column, true).is_none());
        }
        let frame = render(b"/tmp/first\r\nsecond", 12);
        assert_eq!(target(&frame, 0, 1, true).unwrap().original, "/tmp/first");
        assert!(target(&frame, 1, 1, true).is_none());
    }

    #[test]
    fn osc8_label_uses_daemon_file_uri_not_the_visible_label() {
        let frame = render(
            b"\x1b]8;;file:///outside/my%20file.rs\x1b\\label here\x1b]8;;\x1b\\ \
              \x1b]8;;file://other-host/tmp/a\x1b\\remote\x1b]8;;\x1b\\",
            40,
        );
        for column in [0, 5, 9] {
            assert_eq!(
                target(&frame, 0, column, false).unwrap().path.to_str(),
                Some("/outside/my file.rs")
            );
        }
        assert!(target(&frame, 0, 10, false).is_none());
        assert!(target(&frame, 0, 11, false).is_none());
    }

    #[test]
    fn pressed_underline_tracks_the_link_span_only_while_it_matches() {
        let frame = render(
            b"  \x1b]8;;file:///tmp/file.rs\x1b\\label\x1b]8;;\x1b\\",
            40,
        );
        let mut click = Click {
            notice: Notice::of(&frame),
            row: 0,
            column: 3,
            allow_plain_path: false,
            original: "file:///tmp/file.rs".into(),
        };
        assert_eq!(pressed_osc_range(&frame, &click), Some(2..7));
        click.original = "file:///tmp/other.rs".into();
        assert!(pressed_osc_range(&frame, &click).is_none());
        click.original = "file:///tmp/file.rs".into();
        click.column = 7;
        assert!(pressed_osc_range(&frame, &click).is_none());
    }

    #[test]
    fn pi_markdown_link_is_clickable_on_each_wrapped_row() {
        // Pi emits OSC 8 around the label, including its styles, not around the URL text.
        let frame = render(
            "\x1b]8;;file:///repo/../%E8%AE%BE%E8%AE%A1%20notes.md\x1b\\\x1b[4m遮罩实现\x1b[24m\x1b]8;;\x1b\\ ".as_bytes(),
            6,
        );
        for (row, column) in [(0, 0), (0, 4), (1, 0)] {
            assert_eq!(
                target(&frame, row, column, false).unwrap().path.to_str(),
                Some("/repo/../设计 notes.md")
            );
        }
        assert!(target(&frame, 1, 2, false).is_none());
    }
}
