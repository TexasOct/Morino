use std::path::Path;

use octarium_domain::workspace::{IdentityError, ProjectId};

// Canonicalization belongs to this service boundary; persisted decoding is lexical.
pub trait ProjectIdExt {
    fn from_canonical_root(root: &Path) -> Result<ProjectId, IdentityError>;
}

impl ProjectIdExt for ProjectId {
    /// Resolve a live root to its canonical existing directory.
    fn from_canonical_root(root: &Path) -> Result<Self, IdentityError> {
        let root = root
            .canonicalize()
            .map_err(|_| IdentityError::WorkspaceRootNotCanonical)?;
        if !root.is_dir() {
            return Err(IdentityError::WorkspaceRootNotCanonical);
        }
        Self::from_persisted_path(&root)
    }
}
