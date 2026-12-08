//! Immutable original-source requests with native NSH rich text and selection.
pub mod ansi;
mod document;
pub mod image;
pub mod markdown;
pub mod native;
pub mod prose;
mod retained_text;
pub use document::TextDocument;
pub use retained_text::render as render_plain;
