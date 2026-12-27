//! Source-preserving encoded images for native painting.
//! Raster decoding and mounted image resources belong to the native adapter.
use std::{
    fmt::{Debug, Formatter},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Svg,
    Bmp,
    Tiff,
    Ico,
    Pnm,
}
impl ImageFormat {
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
            Self::Svg => "image/svg+xml",
            Self::Bmp => "image/bmp",
            Self::Tiff => "image/tiff",
            Self::Ico => "image/ico",
            Self::Pnm => "image/x-portable-anymap",
        }
    }
    pub(super) fn from_mime_type(mime: &str) -> Option<Self> {
        Some(match mime {
            "image/png" => Self::Png,
            "image/jpeg" | "image/jpg" => Self::Jpeg,
            "image/webp" => Self::Webp,
            "image/gif" => Self::Gif,
            "image/svg+xml" => Self::Svg,
            "image/bmp" => Self::Bmp,
            "image/tiff" | "image/tif" => Self::Tiff,
            "image/ico" => Self::Ico,
            "image/x-portable-anymap" => Self::Pnm,
            _ => return None,
        })
    }
}

#[derive(Clone, PartialEq)]
pub struct PreparedImage {
    format: ImageFormat,
    bytes: Arc<[u8]>,
}
impl PreparedImage {
    pub(super) fn from_bytes(format: ImageFormat, bytes: Vec<u8>) -> Self {
        Self {
            format,
            bytes: bytes.into(),
        }
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn shared_bytes(&self) -> Arc<[u8]> {
        self.bytes.clone()
    }
    pub fn format(&self) -> ImageFormat {
        self.format
    }
}
impl Debug for PreparedImage {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedImage")
            .field("format", &self.format)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}
