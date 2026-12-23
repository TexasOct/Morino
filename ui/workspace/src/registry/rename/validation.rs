//! Display-name rules shared by project and workspace rename.
use std::fmt::{Display, Formatter};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    Invalid,
    Duplicate,
    Unavailable,
}

impl Display for NameError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "Use a trimmed name of 1–256 bytes without control characters",
            Self::Duplicate => "A workspace in this project already has that name",
            Self::Unavailable => "Workspace unavailable",
        })
    }
}

pub fn validate_registry_name(name: &str) -> Result<(), NameError> {
    if name.trim().is_empty()
        || name.trim() != name
        || name.len() > 256
        || name.chars().any(char::is_control)
    {
        return Err(NameError::Invalid);
    }
    Ok(())
}
