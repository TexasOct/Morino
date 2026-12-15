//! Bounded, toolkit-neutral first-frame raster decoding.
//!
//! Synchronous entrypoints must run off the UI thread. Mounted native views use
//! owner-scoped asynchronous admission; requests retain only original bytes.
use std::{
    io::Cursor,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use image::ImageDecoder as _;

pub(crate) mod native;
pub use native::viewer::{ImageOverlayHost, mount_viewer};
pub use native::{
    ImageLabels, compact_preview, mount, mount_compact, mount_document_image, mount_tab_image,
    mount_transcript_thumbnail, mount_with_labels,
};

pub(crate) const MAX_ENCODED_BYTES: usize = 32 * 1024 * 1024;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_DIMENSION: u32 = 32_768;
const THUMBNAIL_EDGE: u32 = 512;
// Independent pools prevent history thumbnails from starving the viewer.
// These bound resident RGBA pixels, not codec scratch, PNG/URI or platform caches.
const RESIDENT_BUDGET: usize = 128 * 1024 * 1024;
const MAX_DECODERS: usize = 2;

/// Immutable original payload; never retains full decoded pixels in a transcript.
#[derive(Clone)]
pub struct ImageRequest {
    bytes: Arc<[u8]>,
    mime: Arc<str>,
    label: Arc<str>,
}

impl ImageRequest {
    /// MIME is display metadata only. Admission always sniffs the original bytes.
    pub fn new(bytes: Arc<[u8]>, mime: impl Into<Arc<str>>, label: impl Into<Arc<str>>) -> Self {
        Self {
            bytes,
            mime: mime.into(),
            label: label.into(),
        }
    }

    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    pub fn mime(&self) -> &str {
        &self.mime
    }

    pub fn label(&self) -> &str {
        &self.label
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Resolution {
    Thumbnail,
    Full,
}

impl Resolution {
    fn reservation(self) -> usize {
        match self {
            Self::Thumbnail => THUMBNAIL_EDGE as usize * THUMBNAIL_EDGE as usize * 4,
            Self::Full => MAX_PIXELS as usize * 4,
        }
    }
}

struct Budget {
    bytes: AtomicUsize,
    limit: usize,
}

impl Budget {
    fn reserve(self: &Arc<Self>, bytes: usize) -> Option<Reservation> {
        self.bytes
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|next| *next <= self.limit)
            })
            .ok()?;
        Some(Reservation {
            budget: self.clone(),
            bytes,
        })
    }
}

pub(crate) struct Reservation {
    budget: Arc<Budget>,
    bytes: usize,
}

impl Reservation {
    fn shrink(&mut self, bytes: usize) {
        assert!(bytes <= self.bytes);
        self.budget
            .bytes
            .fetch_sub(self.bytes - bytes, Ordering::AcqRel);
        self.bytes = bytes;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.bytes.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

#[cfg(test)]
pub(crate) fn test_empty_reservation() -> Reservation {
    Reservation {
        budget: Arc::new(Budget {
            bytes: AtomicUsize::new(0),
            limit: 0,
        }),
        bytes: 0,
    }
}

// One counter across BOTH resolutions, not two permits per resident pool.
static DECODERS: AtomicUsize = AtomicUsize::new(0);
struct DecoderPermit;

impl DecoderPermit {
    fn acquire() -> Option<Self> {
        DECODERS
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |used| {
                (used < MAX_DECODERS).then_some(used + 1)
            })
            .ok()?;
        Some(Self)
    }
}

impl Drop for DecoderPermit {
    fn drop(&mut self) {
        DECODERS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn budget(resolution: Resolution) -> Arc<Budget> {
    static THUMBNAILS: OnceLock<Arc<Budget>> = OnceLock::new();
    static VIEWERS: OnceLock<Arc<Budget>> = OnceLock::new();
    let pool = match resolution {
        Resolution::Thumbnail => &THUMBNAILS,
        Resolution::Full => &VIEWERS,
    };
    pool.get_or_init(|| {
        Arc::new(Budget {
            bytes: AtomicUsize::new(0),
            limit: RESIDENT_BUDGET,
        })
    })
    .clone()
}

struct Decoded {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    bytes: usize,
    format: &'static str,
    reservation: Reservation,
}

/// Oriented static RGBA pixels. Clones share the resident reservation; the last
/// clone's drop releases it. There is no GPUI or platform resource in this type.
#[derive(Clone)]
pub struct PreparedImage(Arc<Decoded>);

impl PreparedImage {
    pub fn pixels(&self) -> &[u8] {
        &self.0.pixels
    }

    pub fn width(&self) -> u32 {
        self.0.width
    }

    pub fn height(&self) -> u32 {
        self.0.height
    }

    pub fn bytes(&self) -> usize {
        self.0.bytes
    }

    pub fn format(&self) -> &'static str {
        self.0.format
    }

    pub fn metadata(&self) -> String {
        metadata(self.width(), self.height(), self.bytes(), self.format())
    }
}

fn metadata(width: u32, height: u32, bytes: usize, format: &str) -> String {
    format!(
        "{width} × {height} · {:.1} MiB · {format}",
        bytes as f64 / (1024. * 1024.)
    )
}

/// Full resolution, with the same admission as the mounted viewer. A busy
/// decoder returns a readable error; native mounting instead waits asynchronously.
pub fn decode(bytes: &[u8]) -> Result<PreparedImage, String> {
    prepare(bytes, Resolution::Full)
}

pub fn prepare(bytes: &[u8], resolution: Resolution) -> Result<PreparedImage, String> {
    let permit = DecoderPermit::acquire().ok_or("Image decoders are busy")?;
    decode_admitted(bytes, resolution, &permit).map(|decoded| PreparedImage(Arc::new(decoded)))
}

fn decode_admitted(
    bytes: &[u8],
    resolution: Resolution,
    _permit: &DecoderPermit,
) -> Result<Decoded, String> {
    let (_, width, height) = dimensions(bytes)?;
    let bytes_needed = (u64::from(width) * u64::from(height) * 4) as usize;
    let reservation = budget(resolution)
        .reserve(bytes_needed.min(resolution.reservation()))
        .ok_or_else(|| "Image memory budget exhausted".to_owned())?;
    decode_reserved(bytes, resolution, reservation)
}

fn dimensions(bytes: &[u8]) -> Result<(image::ImageFormat, u32, u32), String> {
    if bytes.len() > MAX_ENCODED_BYTES {
        return Err("Image exceeds the 32 MiB encoded byte limit".into());
    }
    let format = image::guess_format(bytes).map_err(|error| error.to_string())?;
    if !matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif
            | image::ImageFormat::Bmp
            | image::ImageFormat::Tiff
    ) {
        return Err("Unsupported raster format".into());
    }
    let (width, height) = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|error| error.to_string())?;
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err("Image exceeds the decoded pixel limit (16 megapixels, 32768 per edge)".into());
    }
    Ok((format, width, height))
}

fn decode_reserved(
    bytes: &[u8],
    resolution: Resolution,
    mut reservation: Reservation,
) -> Result<Decoded, String> {
    let (format, _, _) = dimensions(bytes)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|error| error.to_string())?;
    let orientation = decoder.orientation().map_err(|error| error.to_string())?;
    // Original algorithm: one frame, orient before thumbnailing; no animation list.
    let mut raster =
        image::DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?;
    raster.apply_orientation(orientation);
    if matches!(resolution, Resolution::Thumbnail)
        && (raster.width() > THUMBNAIL_EDGE || raster.height() > THUMBNAIL_EDGE)
    {
        raster = raster.thumbnail(THUMBNAIL_EDGE, THUMBNAIL_EDGE);
    }
    let pixels = raster.into_rgba8();
    reservation.shrink(pixels.as_raw().len());
    Ok(Decoded {
        width: pixels.width(),
        height: pixels.height(),
        pixels: pixels.into_raw(),
        bytes: bytes.len(),
        format: format.to_mime_type(),
        reservation,
    })
}

#[cfg(test)]
mod tests;
