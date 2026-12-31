//! Immutable original-source requests with native NSH rich text and selection.
pub mod ansi;
mod document;
pub mod image;
pub mod markdown;
pub mod native;
pub mod prose;
mod retained_text;
pub mod selection_shape;
pub mod smooth_selection;
pub use document::TextDocument;

/// Selectable rich-text components exported as `morino-ui-text/native`.
#[nsh_core::prelude::native_module("morino-ui-text/native")]
pub fn native(registry: &mut nsh_core::element::Registry) {
    registry
        .register::<smooth_selection::SmoothText>()
        .register::<smooth_selection::SmoothMarkdown>();
}
