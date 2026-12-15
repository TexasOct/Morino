use std::path::PathBuf;

use octarium_client_store::dock::{
    RestoredTabDescriptor, WorkspaceRestoreError, WorkspaceSnapshot,
};
use octarium_domain::{
    SessionId,
    workspace::{WorkspaceId, WorkspaceRestoreResolver},
};

use super::restore::validate_restore;

/// Scoped, validated resources prepared off the GPUI thread. The UI consumes
/// this to create FilesSurface, DockArea, and the session controller. It holds
/// no window, panel entity, or second live layout representation.
#[derive(Clone, Debug)]
pub struct WorkspaceMount<R> {
    pub workspace_id: WorkspaceId,
    pub canonical_root: PathBuf,
    pub resolver: R,
    pub tabs: Vec<RestoredTabDescriptor>,
}

impl<R: WorkspaceRestoreResolver> WorkspaceMount<R> {
    pub fn prepare(
        resolver: R,
        snapshot: Option<&WorkspaceSnapshot>,
        session_available: impl Fn(&SessionId) -> bool,
    ) -> Result<Self, WorkspaceRestoreError> {
        let tabs = match snapshot {
            Some(snapshot) => validate_restore(snapshot, &resolver, session_available)?
                .tabs()
                .to_vec(),
            None => Vec::new(),
        };
        Self::from_validated(resolver, tabs)
            .map_err(|_| WorkspaceRestoreError::WorkspaceIdentityMismatch)
    }

    /// Use when an upstream store has already validated the complete snapshot.
    pub fn from_validated(
        resolver: R,
        tabs: Vec<RestoredTabDescriptor>,
    ) -> Result<Self, octarium_domain::workspace::IdentityError> {
        let workspace_id = resolver.workspace_identity()?;
        let canonical_root = resolver.workspace_root().to_path_buf();
        Ok(Self {
            workspace_id,
            canonical_root,
            resolver,
            tabs,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use octarium_domain::workspace::{
        IdentityError, RestorePathError, RestoredPathStatus, WorkspaceFileId,
    };

    use super::*;

    #[derive(Clone, Debug)]
    struct Resolver {
        id: WorkspaceId,
        root: PathBuf,
    }

    impl WorkspaceRestoreResolver for Resolver {
        fn workspace_root(&self) -> &Path {
            &self.root
        }

        fn workspace_identity(&self) -> Result<WorkspaceId, IdentityError> {
            Ok(self.id.clone())
        }

        fn canonical_file_identity(
            &self,
            path: &WorkspaceFileId,
        ) -> Result<WorkspaceFileId, RestorePathError> {
            Ok(path.clone())
        }

        fn restored_path_status(
            &self,
            _: &WorkspaceFileId,
        ) -> Result<RestoredPathStatus, RestorePathError> {
            Ok(RestoredPathStatus::Missing)
        }
    }

    #[test]
    fn prepare_requires_matching_snapshot_and_carries_scoped_resolver() {
        let root = tempfile::tempdir().unwrap();
        let resolver = Resolver {
            id: WorkspaceId::parse("workset").unwrap(),
            root: root.path().canonicalize().unwrap(),
        };
        let mut snapshot = WorkspaceSnapshot::empty(&resolver).unwrap();
        let mount = WorkspaceMount::prepare(resolver.clone(), Some(&snapshot), |_| true).unwrap();
        assert_eq!(mount.workspace_id, resolver.id);
        assert_eq!(mount.canonical_root, resolver.root);
        assert_eq!(mount.resolver.workspace_root(), resolver.root);
        assert!(mount.tabs.is_empty());

        snapshot.workspace_id = WorkspaceId::parse("other").unwrap();
        assert!(matches!(
            WorkspaceMount::prepare(resolver, Some(&snapshot), |_| true),
            Err(WorkspaceRestoreError::WorkspaceIdentityMismatch)
        ));
    }
}
