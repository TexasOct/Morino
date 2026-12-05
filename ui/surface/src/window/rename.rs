//! Validation errors for feature-owned rename rules.

mod form;

pub use form::{Fields, Form, Receipt};

/// Why a candidate name is refused. The host renders the reason; the crate
/// decides which rule applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameError {
    Empty,
    TooLong,
    Invalid,
    Duplicate,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenamePhase {
    Pending,
    Completed,
    Failed(String),
    Unknown(String),
}
