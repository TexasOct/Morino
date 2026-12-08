//! Decoded terminal images (retained for the image overlay): kitty graphics and iTerm2 inline images.
//!
//! Sixel is counted by [`crate::capture`] but not decoded here. A store keeps
//! the most recent images under one byte budget and answers the small
//! placements a frame carries, so frames never serialize pixels.
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use octarium_sync::PoisonExt;
use serde::{Deserialize, Serialize};

/// One image on the grid, in Alacritty coordinates: add the frame's display
/// offset for a viewport row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub(crate) id: u64,
    pub(crate) line: i32,
    pub(crate) column: u16,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

struct Entry {
    placement: Placement,
    rgba: Arc<Vec<u8>>,
}

/// Bounded decoded-image store; the oldest images go first.
#[derive(Default)]
pub struct Store {
    entries: Mutex<Vec<Entry>>,
    next: Mutex<u64>,
    bytes: Mutex<usize>,
}

const MAX_BYTES: usize = 24 * 1024 * 1024;
const MAX_IMAGES: usize = 32;

impl Store {
    pub(crate) fn clear(&self) {
        let mut entries = self.entries.lock_or_recover();
        let mut bytes = self.bytes.lock_or_recover();
        entries.clear();
        *bytes = 0;
    }

    pub(crate) fn insert(
        &self,
        line: i32,
        column: u16,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Option<Placement> {
        if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
            return None;
        }
        let mut next = self.next.lock_or_recover();
        *next = next.wrapping_add(1).max(1);
        let placement = Placement {
            id: *next,
            line,
            column,
            width,
            height,
        };
        let size = rgba.len();
        let mut entries = self.entries.lock_or_recover();
        let mut bytes = self.bytes.lock_or_recover();
        entries.push(Entry {
            placement,
            rgba: Arc::new(rgba),
        });
        *bytes = bytes.saturating_add(size);
        while entries.len() > MAX_IMAGES || *bytes > MAX_BYTES {
            let Some(removed) = entries.first() else {
                break;
            };
            *bytes = bytes.saturating_sub(removed.rgba.len());
            entries.remove(0);
        }
        Some(placement)
    }

    /// The images a viewport of `rows` at `offset` shows.
    pub(crate) fn placements(&self, offset: usize, rows: u16) -> Vec<Placement> {
        let entries = self.entries.lock_or_recover();
        entries
            .iter()
            .filter(|entry| {
                let row = entry.placement.line + offset as i32;
                (0..i32::from(rows)).contains(&row)
            })
            .map(|entry| entry.placement)
            .collect()
    }

    #[allow(dead_code)]
    pub(crate) fn rgba(&self, id: u64) -> Option<Arc<Vec<u8>>> {
        let entries = self.entries.lock_or_recover();
        entries
            .iter()
            .find(|entry| entry.placement.id == id)
            .map(|entry| entry.rgba.clone())
    }
}

/// Decode one captured image sequence into RGBA pixels.
#[allow(dead_code)]
pub(crate) fn decode(
    kind: crate::capture::ImageKind,
    payload: &[u8],
) -> Option<(u32, u32, Vec<u8>)> {
    match kind {
        crate::capture::ImageKind::Iterm2 => iterm2(payload),
        crate::capture::ImageKind::Kitty => kitty(payload),
        crate::capture::ImageKind::Sixel => None,
    }
}

/// `1337;File=<params>:<base64>`; the payload after the colon is the file.
fn iterm2(payload: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let body = payload.strip_prefix(b"1337;File=")?;
    let split = body.iter().position(|byte| *byte == b':')?;
    let encoded = &body[split + 1..];
    let file = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    rgba(&file)
}

/// `G<control>;<payload>` (one chunk): `f=100` is a PNG file, `f=32` raw RGBA
/// with `s=<width>;<height>`. `a=p`/`a=T` display; `a=t` only transmits.
fn kitty(payload: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let body = payload.strip_prefix(b"G")?;
    let control_end = body.iter().position(|byte| *byte == b';')?;
    let mut fields = std::collections::HashMap::new();
    for pair in body[..control_end].split(|byte| *byte == b',') {
        let Some(equal) = pair.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        let key = pair[0];
        let Ok(value) = std::str::from_utf8(&pair[equal + 1..]) else {
            continue;
        };
        fields.insert(key, value);
    }
    let encoded: Vec<u8> = body[control_end + 1..]
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    match fields.get(&b'f').copied().unwrap_or("32") {
        "100" => rgba(&data),
        "32" | "24" => {
            let (width, height) = fields.get(&b's')?.split_once('x')?;
            let (width, height) = (width.parse().ok()?, height.parse().ok()?);
            let rgba = match fields.get(&b'f').copied().unwrap_or("32") {
                "24" => data
                    .chunks(3)
                    .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
                    .collect(),
                _ => data,
            };
            Some((width, height, rgba))
        }
        _ => None,
    }
}

/// Any image file the `image` crate reads, as RGBA.
fn rgba(file: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let image = ::image::load_from_memory(file).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    Some((width, height, image.into_raw()))
}

#[cfg(test)]
mod tests;
