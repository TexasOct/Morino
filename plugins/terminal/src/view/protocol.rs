//! Bounded engine/native transport. Grid coordinates remain emulator coordinates.
//!
//! The frame keeps every renderable fact capture observed: per-cell foreground,
//! background and underline ink, wide/zero-width flags, combining scalars, the
//! custom palette, the cursor shape and the selection range. Nothing is flattened
//! into plain text.
use std::time::{Duration, Instant};

use alacritty_terminal::{
    selection::SelectionRange,
    term::{cell::Flags, color::COUNT},
    vte::ansi::{Color, CursorShape},
};
use octarium_domain::settings::fonts::TerminalLineHeight;
use serde::{Deserialize, Serialize};

use super::links::OscLink;
use crate::{frame::TerminalFrame, images::Placement, memory::DisplayMemory};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{memory::DisplayMemory, runtime::TerminalSize};

    fn valid(command: Command) -> bool {
        Event {
            mount: 1,
            sequence: 1,
            generation: 1,
            stroke_revision: 0,
            command,
        }
        .validate()
    }

    #[test]
    fn ordinary_large_text_and_paste_are_admitted() {
        assert!(valid(Command::Text("中".repeat(16_384))));
        assert!(valid(Command::Paste("a".repeat(512 << 10))));
    }

    #[test]
    fn input_limits_remain_bounded_and_reject_empty_text() {
        assert!(valid(Command::Text("a".repeat(MAX_TEXT))));
        assert!(!valid(Command::Text("a".repeat(MAX_TEXT + 1))));
        assert!(valid(Command::Paste("a".repeat(MAX_PASTE))));
        assert!(!valid(Command::Paste("a".repeat(MAX_PASTE + 1))));
        assert!(!valid(Command::Text(String::new())));
        assert!(!valid(Command::Paste(String::new())));
        assert!(!valid(Command::Error("a".repeat(4097))));
    }

    #[test]
    fn capacity_diagnostic_reports_backing_capacity_without_serializing_content() {
        let term = alacritty_terminal::Term::new(
            alacritty_terminal::term::Config::default(),
            &TerminalSize::default(),
            alacritty_terminal::event::VoidListener,
        );
        let mut frame =
            Frame::capture(&TerminalFrame::capture(&term), 1, 1, 1, Vec::new()).unwrap();
        frame.cells[0].text.reserve(100);
        let mut stats = DisplayMemory::default();
        frame.measure(&mut stats);
        assert!(stats.frame);
        assert_eq!(
            stats.vec_capacity_bytes,
            frame.cells.capacity() * std::mem::size_of::<Cell>()
                + frame.overrides.capacity() * std::mem::size_of::<Option<[u8; 3]>>()
        );
        assert_eq!(
            stats.text_capacity_bytes,
            frame
                .cells
                .iter()
                .map(|cell| cell.text.capacity())
                .sum::<usize>()
        );
        let sample = stats.sampled_at;
        frame.measure(&mut stats);
        assert_eq!(stats.sampled_at, sample, "capacity scans are rate-limited");
    }
}

pub const MAX_CELLS: usize = 32_768;
/// Per-edit UTF-8 byte bounds; host writes are still split into 16 KiB requests.
pub const MAX_TEXT: usize = 1 << 20;
pub const MAX_PASTE: usize = 1 << 20;
pub const MAX_ERROR: usize = 4096;
pub const MAX_FRAME_TEXT: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub mount: u64,
    pub sequence: u64,
    pub generation: u64,
    pub rows: u16,
    pub columns: u16,
    pub offset: usize,
    pub mode: u32,
    pub cells: Vec<Cell>,
    pub links: Vec<OscLink>,
    /// Decoded images the viewport shows; their pixels stay in the store.
    #[serde(default)]
    pub images: Vec<Placement>,
    pub cursor: Cursor,
    pub selection: Option<Selection>,
    /// Preserve dynamic-override provenance across idle theme changes.
    pub overrides: Vec<Option<[u8; 3]>>,
}

/// The resolved terminal font the leaf injects; `None` keeps the measured default.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Font {
    pub family: Option<String>,
    pub size: Option<f64>,
    #[serde(default)]
    pub line_height_scale: TerminalLineHeight,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    pub line: i32,
    pub column: u16,
    pub text: String,
    pub flags: u16,
    pub foreground: Ink,
    pub background: Ink,
    pub underline: Option<Ink>,
}

/// Emulator ink before theme resolution: named/indexed entries use the palette.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Ink {
    Named(u16),
    Indexed(u8),
    Rgb([u8; 3]),
}

impl Ink {
    fn valid(self) -> bool {
        match self {
            Self::Named(index) => usize::from(index) < COUNT,
            Self::Indexed(_) | Self::Rgb(_) => true,
        }
    }
}

impl From<Color> for Ink {
    fn from(color: Color) -> Self {
        match color {
            Color::Named(color) => Self::Named(color as u16),
            Color::Indexed(ix) => Self::Indexed(ix),
            Color::Spec(color) => Self::Rgb([color.r, color.g, color.b]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub line: i32,
    pub column: u16,
    pub shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    Block,
    Underline,
    Beam,
    HollowBlock,
    Hidden,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub start: (i32, usize),
    pub end: (i32, usize),
    pub block: bool,
}

impl Frame {
    /// Convert one captured frame. Bounds are checked before any native prop is set.
    /// Theme defaults are resolved at paint time; dynamic overrides stay explicit.
    pub fn capture(
        frame: &TerminalFrame,
        mount: u64,
        sequence: u64,
        generation: u64,
        images: Vec<Placement>,
    ) -> Result<Self, String> {
        let rows = u16::try_from(frame.rows()).map_err(|_| "Terminal rows exceed limit")?;
        let columns =
            u16::try_from(frame.columns()).map_err(|_| "Terminal columns exceed limit")?;
        if !valid_size(rows, columns, 1, 1) {
            return Err("Terminal grid exceeds renderer limit".into());
        }
        let mut total_text = 0usize;
        let cells = frame
            .cells()
            .iter()
            .map(|indexed| {
                let cell = &indexed.cell;
                let mut text = cell.c.to_string();
                if let Some(combining) = cell.zerowidth() {
                    for character in combining {
                        if text.len() + character.len_utf8() > 1024 {
                            return Err("Terminal combining cell exceeds limit".to_string());
                        }
                        text.push(*character);
                    }
                }
                total_text = total_text
                    .checked_add(text.len())
                    .ok_or("Terminal text size overflow")?;
                if total_text > MAX_FRAME_TEXT {
                    return Err("Terminal frame text exceeds limit".to_string());
                }
                Ok(Cell {
                    line: indexed.point.line.0,
                    column: u16::try_from(indexed.point.column.0)
                        .map_err(|_| "Terminal column exceeds limit")?,
                    text,
                    flags: cell.flags.bits(),
                    foreground: cell.fg.into(),
                    background: cell.bg.into(),
                    underline: cell.underline_color().map(Into::into),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let cursor = frame.cursor();
        let frame = Self {
            mount,
            sequence,
            generation,
            rows,
            columns,
            offset: frame.display_offset(),
            mode: frame.mode().bits(),
            cells,
            links: super::links::capture(frame),
            images,
            cursor: Cursor {
                line: cursor.point.line.0,
                column: u16::try_from(cursor.point.column.0)
                    .map_err(|_| "Invalid cursor column")?,
                shape: match cursor.shape {
                    CursorShape::Block => Shape::Block,
                    CursorShape::Underline => Shape::Underline,
                    CursorShape::Beam => Shape::Beam,
                    CursorShape::HollowBlock => Shape::HollowBlock,
                    CursorShape::Hidden => Shape::Hidden,
                },
            },
            selection: frame
                .selection()
                .map(|selection: &SelectionRange| Selection {
                    start: (selection.start.line.0, selection.start.column.0),
                    end: (selection.end.line.0, selection.end.column.0),
                    block: selection.is_block,
                }),
            overrides: (0..COUNT)
                .map(|index| frame.colors()[index].map(|rgb| [rgb.r, rgb.g, rgb.b]))
                .collect(),
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.mount == 0
            || self.sequence == 0
            || self.generation == 0
            || !valid_size(self.rows, self.columns, 1, 1)
            || self.cells.len() != usize::from(self.rows) * usize::from(self.columns)
            || self.overrides.len() != COUNT
            || self.mode & !((1 << 23) - 1) != 0
            || self.offset > i32::MAX as usize
        {
            return Err("Invalid terminal frame".into());
        }
        if i64::from(self.cursor.line) < -(self.offset as i64)
            || self.cursor.line >= i32::from(self.rows)
            || self.cursor.column >= self.columns
        {
            return Err("Invalid terminal cursor".into());
        }
        if let Some(selection) = &self.selection {
            let valid = |point: (i32, usize)| {
                point.0 < i32::from(self.rows) && point.1 < usize::from(self.columns)
            };
            if !valid(selection.start) || !valid(selection.end) || selection.start > selection.end {
                return Err("Invalid terminal selection".into());
            }
        }
        let mut total_text = 0usize;
        let mut previous = None;
        for cell in &self.cells {
            let row = i64::from(cell.line) + self.offset as i64;
            let point = (cell.line, cell.column);
            total_text = total_text
                .checked_add(cell.text.len())
                .ok_or("Terminal text size overflow")?;
            if total_text > MAX_FRAME_TEXT
                || Flags::from_bits(cell.flags).is_none()
                || !cell.foreground.valid()
                || !cell.background.valid()
                || cell.underline.is_some_and(|ink| !ink.valid())
                || row < 0
                || row >= i64::from(self.rows)
                || cell.column >= self.columns
                || cell.text.is_empty()
                || cell.text.len() > 1024
                || previous.is_some_and(|previous| previous >= point)
            {
                return Err("Invalid terminal cell".into());
            }
            previous = Some(point);
        }
        super::links::validate(&self.links, self.cells.len())?;
        if self.images.len() > 128
            || self.images.iter().any(|image| {
                image.width == 0
                    || image.height == 0
                    || u64::from(image.width) * u64::from(image.height) > 16 * 1024 * 1024
            })
        {
            return Err("Invalid terminal image placements".into());
        }
        // Typed frames are bounded above by MAX_CELLS/MAX_FRAME_TEXT; there is
        // no expanded JSON representation to budget at the native boundary.
        Ok(())
    }

    pub fn measure(&self, stats: &mut DisplayMemory) {
        stats.frame = true;
        if stats
            .sampled_at
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(5))
        {
            stats.sampled_at = Some(Instant::now());
            stats.vec_capacity_bytes = self.cells.capacity() * std::mem::size_of::<Cell>()
                + self.overrides.capacity() * std::mem::size_of::<Option<[u8; 3]>>();
            stats.vec_capacity_bytes += self.links.capacity() * std::mem::size_of::<OscLink>();
            stats.text_capacity_bytes = self
                .cells
                .iter()
                .map(|cell| cell.text.capacity())
                .sum::<usize>()
                + self
                    .links
                    .iter()
                    .map(|link| link.uri.capacity())
                    .sum::<usize>();
        }
    }
}

pub fn valid_size(rows: u16, columns: u16, width: u16, height: u16) -> bool {
    rows > 0
        && columns > 0
        && usize::from(rows) * usize::from(columns) <= MAX_CELLS
        && width > 0
        && height > 0
        && width <= 512
        && height <= 512
}

/// Per-source geometry ACK. Unknown is never permission to retry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Geometry {
    pub mount: u64,
    pub generation: u64,
    pub sequence: u64,
    pub revision: u64,
    pub size: (u16, u16, u16, u16),
    pub state: GeometryState,
    pub retry: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum GeometryState {
    InFlight,
    Confirmed,
    NotAdmitted,
    Unknown,
}

/// Local stroke reconciliation only: never asserts a synthetic remote release.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrokeReset {
    pub mount: u64,
    pub generation: u64,
    pub revision: u64,
    pub worker_ready: bool,
    pub input_ready: bool,
    pub remote: RemoteStroke,
    /// Original pointer operation (epoch, sequence), scoped by mount/generation.
    pub operation: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum RemoteStroke {
    #[default]
    Released,
    Pressed,
    Unknown,
}

/// One engine-side command from the retained native grid.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub mount: u64,
    pub sequence: u64,
    pub generation: u64,
    pub stroke_revision: u64,
    pub command: Command,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Command {
    Clear,
    StrokeAck {
        revision: u64,
    },
    Dispose,
    /// A terminal key (never committed text) encoded by the input protocol.
    Key {
        key: String,
        shift: bool,
        alt: bool,
        control: bool,
        platform: bool,
        character: Option<String>,
    },
    /// Committed Unicode from native text/IME, written verbatim.
    Text(String),
    /// Clipboard text, encoded with the terminal's bracketed-paste mode.
    Paste(String),
    /// A locally staged clipboard image awaiting daemon staging before paste.
    PasteLocalImage {
        mime: String,
        path: String,
    },
    /// A pointer report or a viewport selection, never both for one press.
    Mouse {
        column: u16,
        row: u16,
        kind: MouseKind,
        button: Option<Button>,
        shift: bool,
        alt: bool,
        control: bool,
    },
    Wheel {
        column: u16,
        row: u16,
        /// Raw scrolling points; fractional accumulation happens on admission.
        dx: f64,
        dy: f64,
        shift: bool,
        alt: bool,
        control: bool,
    },
    Select {
        start: (i32, u16),
        end: (i32, u16),
        block: bool,
    },
    Resize {
        rows: u16,
        columns: u16,
        width: u16,
        height: u16,
    },
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum MouseKind {
    Press,
    Motion,
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl Event {
    pub fn validate(&self) -> bool {
        self.mount != 0
            && self.sequence != 0
            && self.generation != 0
            && match &self.command {
                Command::Text(text) => !text.is_empty() && text.len() <= MAX_TEXT,
                Command::Paste(text) => !text.is_empty() && text.len() <= MAX_PASTE,
                Command::PasteLocalImage { mime, path } => {
                    !mime.is_empty() && mime.len() <= 64 && !path.is_empty() && path.len() <= 4096
                }
                Command::Key { key, character, .. } => {
                    key.len() <= 64 && character.as_ref().is_none_or(|text| text.len() <= 64)
                }
                Command::Mouse { column, row, .. } => *column < 4_096 && *row < 4_096,
                Command::Wheel { dx, dy, .. } => {
                    dx.is_finite() && dy.is_finite() && dx.abs() <= 4_096.0 && dy.abs() <= 4_096.0
                }
                Command::Select { start, end, .. } => {
                    start.0.abs() < 1_000_000
                        && end.0.abs() < 1_000_000
                        && start.1 < 4_096
                        && end.1 < 4_096
                }
                Command::Resize {
                    rows,
                    columns,
                    width,
                    height,
                } => valid_size(*rows, *columns, *width, *height),
                Command::Error(error) => error.len() <= MAX_ERROR,
                Command::Clear | Command::Dispose | Command::StrokeAck { .. } => true,
            }
    }
}
