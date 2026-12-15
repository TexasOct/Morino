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

    pub(crate) fn rgba(&self, id: u64) -> Option<Arc<Vec<u8>>> {
        let entries = self.entries.lock_or_recover();
        entries
            .iter()
            .find(|entry| entry.placement.id == id)
            .map(|entry| entry.rgba.clone())
    }
}

/// Decode one captured image sequence into RGBA pixels.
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
mod tests {
    use super::*;
    use crate::capture::ImageKind;

    /// A 1×1 opaque red PNG.
    const RED_PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn base64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[test]
    fn iterm2_inline_png_decodes_to_rgba() {
        let mut payload = b"1337;File=inline=1:".to_vec();
        payload.extend_from_slice(base64(RED_PNG).as_bytes());
        let (width, height, rgba) = decode(ImageKind::Iterm2, &payload).expect("png");
        assert_eq!((width, height), (1, 1));
        assert_eq!(rgba.len(), 4);
        assert!(rgba[3] > 0);
    }

    #[test]
    fn kitty_png_and_raw_rgba_decode() {
        let mut png = b"Gf=100,a=T;".to_vec();
        png.extend_from_slice(base64(RED_PNG).as_bytes());
        assert_eq!(
            decode(ImageKind::Kitty, &png).map(|(w, h, _)| (w, h)),
            Some((1, 1))
        );

        let mut raw = b"Ga=T,f=32,s=2x1;".to_vec();
        raw.extend_from_slice(base64(&[1, 2, 3, 255, 4, 5, 6, 255]).as_bytes());
        let (width, height, rgba) = decode(ImageKind::Kitty, &raw).expect("raw");
        assert_eq!((width, height), (2, 1));
        assert_eq!(rgba, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn sixel_is_counted_but_not_decoded() {
        assert!(decode(ImageKind::Sixel, b"q#0;2;0;0;0").is_none());
    }

    #[test]
    fn the_store_bounds_images_and_filters_the_viewport() {
        let store = Store::default();
        let visible = store
            .insert(2, 0, 1, 1, vec![0, 0, 0, 255])
            .expect("insert");
        assert_eq!(store.placements(0, 4), vec![visible]);
        assert!(store.placements(8, 4).is_empty());
        assert!(store.rgba(visible.id).is_some());
        assert!(store.insert(0, 0, 0, 1, vec![]).is_none());
    }
}
