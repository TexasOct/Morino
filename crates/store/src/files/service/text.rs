//! Text validation, logical-line limits and line-ending conversion.

pub(crate) use octarium_domain::files::text::{
    encode_line_endings, validate_editable_bytes, validate_text_for_save,
};
