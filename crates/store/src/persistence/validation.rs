//! Shared scalar bounds and predicates for durable backend authority documents.

use std::path::Path;

use octarium_domain::{SessionId, workspace::ProjectId};

pub const MAX_METADATA_BYTES: usize = 1024 * 1024;
pub(in crate::persistence) const MAX_PROJECTS: usize = 16;
pub(in crate::persistence) const MAX_WORKSPACES: usize = 16;
pub(in crate::persistence) const MAX_NAME_BYTES: usize = 256;
pub(in crate::persistence) const MAX_DESCRIPTION_BYTES: usize = 4096;
pub(in crate::persistence) const MAX_SESSIONS_PER_WORKSPACE: usize = 512;

pub(in crate::persistence) fn valid_text(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= max
        && !value.chars().any(char::is_control)
}

/// Registry roots are persisted project identities: absolute and normalized.
pub(in crate::persistence) fn valid_project_root(path: &Path) -> bool {
    ProjectId::from_persisted_path(path).is_ok()
}

/// A session identity that may be registered but not necessarily opened.
pub(in crate::persistence) fn valid_session_identity(id: &SessionId) -> bool {
    !id.0.is_empty() && id.0.len() <= 512 && !id.0.chars().any(char::is_control)
}

pub(in crate::persistence) fn normalized_name(value: String) -> Option<String> {
    let value = value.trim().to_owned();
    valid_text(&value, MAX_NAME_BYTES).then_some(value)
}
