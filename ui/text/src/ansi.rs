//! Safe, source-preserving terminal projection, never a terminal emulator.
use std::{borrow::Cow, collections::HashMap, ops::Range, sync::Arc};

use nsh_core::{color::rgb, element::SharedString};
mod contrast;
pub use contrast::Appearance;

#[derive(Clone, Debug, PartialEq)]
pub struct ForegroundStyle {
    pub color: Option<nsh_core::color::Hsla>,
}
type ForegroundHighlights = Arc<[(Range<usize>, ForegroundStyle)]>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Style {
    pub(crate) foreground: Option<u32>,
    pub(crate) dim: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Span {
    pub(crate) range: Range<usize>,
    pub(crate) style: Style,
}

#[derive(Clone, Debug)]
pub struct Projection {
    pub visible: SharedString,
    pub(crate) spans: Vec<Span>,
}

/// Plain display text for summaries. Strip controls before whitespace folding
/// or truncation; ordinary brackets and textual `\\x1b` escapes are unchanged.
pub fn visible_text(source: &str) -> Cow<'_, str> {
    match project(source) {
        Some(projection) => Cow::Owned(projection.visible.to_string()),
        None => Cow::Borrowed(source),
    }
}

fn needs_projection(source: &str) -> bool {
    source
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'))
}

pub fn project(source: &str) -> Option<Projection> {
    if !needs_projection(source) {
        return None;
    }
    let mut visible = String::with_capacity(source.len());
    let mut spans: Vec<Span> = Vec::new();
    let mut style = Style::default();
    let mut pos = 0;
    while pos < source.len() {
        let ch = source[pos..].chars().next().expect("source boundary");
        pos += ch.len_utf8();
        match ch {
            '\x1b' => {
                let Some(&next) = source.as_bytes().get(pos) else {
                    break;
                };
                pos += 1;
                match next {
                    b'[' => pos = csi(source, pos, &mut style),
                    b']' => pos = control_string(source, pos, true),
                    b'P' | b'X' | b'^' | b'_' => pos = control_string(source, pos, false),
                    // ESC intermediate bytes followed by one final byte.
                    0x20..=0x2f => {
                        while source
                            .as_bytes()
                            .get(pos)
                            .is_some_and(|b| (0x20..=0x2f).contains(b))
                        {
                            pos += 1;
                        }
                        if source
                            .as_bytes()
                            .get(pos)
                            .is_some_and(|b| (0x30..=0x7e).contains(b))
                        {
                            pos += 1;
                        }
                    }
                    0x30..=0x7e => {}
                    // Do not eat the first byte of a Unicode scalar or newline.
                    _ => pos -= 1,
                }
            }
            '\u{9b}' => pos = csi(source, pos, &mut style),
            '\u{9d}' => pos = control_string(source, pos, true),
            '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => pos = control_string(source, pos, false),
            '\r' => {
                if source.as_bytes().get(pos) != Some(&b'\n') {
                    append(&mut visible, &mut spans, '\n', style);
                }
            }
            '\n' | '\t' => append(&mut visible, &mut spans, ch, style),
            ch if ch.is_control() => {}
            ch => append(&mut visible, &mut spans, ch, style),
        }
    }
    Some(Projection {
        visible: visible.into(),
        spans,
    })
}

fn append(visible: &mut String, spans: &mut Vec<Span>, ch: char, style: Style) {
    let start = visible.len();
    visible.push(ch);
    if style == Style::default() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.range.end == start
        && last.style == style
    {
        last.range.end = visible.len();
    } else {
        spans.push(Span {
            range: start..visible.len(),
            style,
        });
    }
}

fn control_string(source: &str, mut pos: usize, osc: bool) -> usize {
    while pos < source.len() {
        let ch = source[pos..].chars().next().expect("source boundary");
        pos += ch.len_utf8();
        if ch == '\u{9c}' || (osc && ch == '\x07') {
            break;
        }
        if ch == '\x1b' && source.as_bytes().get(pos) == Some(&b'\\') {
            return pos + 1;
        }
    }
    pos
}

fn csi(source: &str, start: usize, style: &mut Style) -> usize {
    let mut pos = start;
    while let Some(&byte) = source.as_bytes().get(pos) {
        match byte {
            0x40..=0x7e => {
                // Bound parameter work/memory even for hostile numeric sequences.
                if byte == b'm' && pos - start <= 256 {
                    sgr(&source[start..pos], style);
                }
                return pos + 1;
            }
            0x20..=0x3f => pos += 1,
            // A malformed sequence ends before the next visible Unicode scalar.
            _ => return pos,
        }
    }
    pos
}

fn sgr(params: &str, style: &mut Style) {
    // Colon subparameters, private commands and intermediate bytes are not SGR
    // in this subset. Never interpret their numeric tail as independent codes.
    if !params.bytes().all(|b| b.is_ascii_digit() || b == b';') {
        return;
    }
    let Some(values) = params
        .split(';')
        .map(|p| {
            if p.is_empty() {
                Some(0)
            } else {
                p.parse::<u16>().ok()
            }
        })
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    let mut codes = values.iter().copied();
    while let Some(code) = codes.next() {
        match code {
            0 => *style = Style::default(),
            2 => style.dim = true,
            22 => style.dim = false,
            30..=37 => style.foreground = Some(palette((code - 30) as u8)),
            90..=97 => style.foreground = Some(palette((code - 90 + 8) as u8)),
            39 => style.foreground = None,
            // Consume background/underline colors too, without treating their
            // parameters as foreground/reset/dim instructions.
            38 | 48 | 58 => {
                let color = match codes.next() {
                    Some(5) => codes.next().filter(|v| *v <= 255).map(|v| palette(v as u8)),
                    Some(2) => {
                        let rgb = (codes.next(), codes.next(), codes.next());
                        match rgb {
                            (Some(r), Some(g), Some(b)) if r <= 255 && g <= 255 && b <= 255 => {
                                Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
                            }
                            _ => None,
                        }
                    }
                    _ => return,
                };
                if code == 38
                    && let Some(color) = color
                {
                    style.foreground = Some(color);
                }
            }
            _ => {}
        }
    }
}

// Xterm's conventional 16-color data palette, 6³ cube and grayscale ramp.
// These are payload colors, not semantic UI status/theme tokens.
fn palette(index: u8) -> u32 {
    const BASIC: [u32; 16] = [
        0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xc0c0c0, 0x808080,
        0xff0000, 0x00ff00, 0xffff00, 0x0000ff, 0xff00ff, 0x00ffff, 0xffffff,
    ];
    match index {
        0..=15 => BASIC[index as usize],
        16..=231 => {
            let value = u32::from(index - 16);
            let level = |v| if v == 0 { 0 } else { 55 + v * 40 };
            (level(value / 36) << 16) | (level(value / 6 % 6) << 8) | level(value % 6)
        }
        _ => u32::from(8 + (index - 232) * 10) * 0x010101,
    }
}

impl Projection {
    pub fn highlights(&self, appearance: Appearance) -> ForegroundHighlights {
        let mut resolved = HashMap::new();
        self.spans
            .iter()
            .map(|span| {
                let color = *resolved.entry(span.style).or_insert_with(|| {
                    appearance.foreground(
                        span.style
                            .foreground
                            .map(|value| rgb(value).into())
                            .unwrap_or(appearance.default),
                        span.style.dim,
                    )
                });
                (span.range.clone(), ForegroundStyle { color: Some(color) })
            })
            .collect::<Vec<_>>()
            .into()
    }
}

/// Exact-source cache; palette/surface changes recolor without reparsing.
#[derive(Default)]
pub struct Cache {
    source: Option<SharedString>,
    projection: Option<Projection>,
    colors: Option<(Appearance, ForegroundHighlights)>,
    #[cfg(test)]
    parses: usize,
}
impl Cache {
    pub fn update(
        &mut self,
        source: SharedString,
        appearance: Appearance,
    ) -> Option<(SharedString, ForegroundHighlights)> {
        if self.source.as_ref().is_none_or(|old| {
            (old.as_ptr() != source.as_ptr() || old.len() != source.len()) && old != &source
        }) {
            self.projection = project(&source);
            self.colors = None;
            #[cfg(test)]
            {
                self.parses += 1;
            }
        }
        self.source = Some(source);
        let projection = self.projection.as_ref()?;
        let colors = self
            .colors
            .get_or_insert_with(|| (appearance, projection.highlights(appearance)));
        if colors.0 != appearance {
            *colors = (appearance, projection.highlights(appearance));
        }
        Some((projection.visible.clone(), colors.1.clone()))
    }
}

#[cfg(test)]
mod tests;
