//! Text validation, logical-line limits and line-ending conversion.

pub(crate) use octarium_domain::files::text::encode_line_endings;
#[allow(unused_imports)]
pub(crate) use octarium_domain::files::text::{
    collapse_to_logical_newlines, detect_line_ending, logical_line_count, validate_editable_bytes,
    validate_text_for_save,
};
