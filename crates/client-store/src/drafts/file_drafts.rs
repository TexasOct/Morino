//! File draft adapter contract and its generation-scoped redb implementation.
//!
//! File drafts belong to a session when one is captured, or to the workspace
//! when no session is available. Both are scoped by backend and workspace;
//! workspace-owned drafts use `workspace-drafts.redb` beside the session directories.

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex, MutexGuard},
};

use octarium_api::{DraftScope, files::FilesClientPersistence};
use octarium_domain::{
    SessionId,
    files::{DraftAdapterError, FileDraft},
    workspace::WorkspaceFileId,
};

use super::redb_drafts::RedbDraftStore;
use crate::paths::SplitStorePaths;

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, WorkspaceKey, identity::FileKey};
    use octarium_domain::{
        SessionId,
        files::{DraftSourceState, LineEnding},
    };

    use super::*;
    use crate::preferences::ClientPreferenceStore;

    #[test]
    fn detached_client_drafts_restore_in_the_same_scoped_namespace_and_reject_foreign_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let backend = BackendId::parse("editor-store").unwrap();
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        };
        let session = SessionId::new("sess-1");
        let preferences = ClientPreferenceStore::remote(
            directory.path().join("client-state-v4.json"),
            backend.clone(),
            || {
                Ok(octarium_api::snapshots::RegistrySnapshot {
                    version: None,
                    archived_projects: Default::default(),
                    host_name: None,
                    projects: vec![],
                    workspaces: vec![],
                    workspace_naming: Default::default(),
                })
            },
        )
        .unwrap();
        let file = WorkspaceFileId::new("deleted.rs").unwrap();
        let key = FileKey {
            workspace: workspace.clone(),
            file: file.clone(),
        };
        let draft = FileDraft {
            workspace_id: workspace.workspace.clone(),
            session_id: Some(session.clone()),
            file_id: file,
            revision: 7,
            text: "retained 中文".into(),
            baseline_text: None,
            baseline_fingerprint: None,
            line_ending: LineEnding::CrLf,
            source_state: DraftSourceState::Deleted,
        };
        let adapter = preferences.file_drafts(DraftScope::for_session(
            backend.clone(),
            workspace.workspace.clone(),
            session.clone(),
        ));
        adapter.store_file(&key, draft).unwrap();
        let fresh_adapter = preferences.file_drafts(DraftScope::for_session(
            backend.clone(),
            workspace.workspace.clone(),
            session.clone(),
        ));
        let (restored, warnings) = fresh_adapter.load_workspace(&workspace).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].text, "retained 中文");
        assert_eq!(restored[0].session_id.as_ref(), Some(&session));
        // A second session in the same workspace is isolated from the first session.
        let other_session = preferences.file_drafts(DraftScope::for_session(
            backend,
            workspace.workspace.clone(),
            SessionId::new("sess-2"),
        ));
        assert!(other_session.load_file(&key).unwrap().is_none());

        let mut foreign = workspace;
        foreign.workspace = octarium_domain::workspace::WorkspaceId::new();
        assert!(matches!(
            fresh_adapter.load_workspace(&foreign),
            Err(DraftAdapterError::WrongWorkspace)
        ));
        fresh_adapter.remove_file(&key, 6).unwrap();
        assert!(fresh_adapter.load_file(&key).unwrap().is_some());
        fresh_adapter.remove_file(&key, 7).unwrap();
        assert!(fresh_adapter.load_file(&key).unwrap().is_none());
    }

    #[test]
    fn workspace_owned_draft_survives_a_fresh_editor_with_a_session() {
        let directory = tempfile::tempdir().unwrap();
        let backend = BackendId::parse("editor-store").unwrap();
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        };
        let key = FileKey {
            workspace: workspace.clone(),
            file: WorkspaceFileId::new("draft.rs").unwrap(),
        };
        let workspace_store = |workspace: &WorkspaceKey| {
            GenerationDraftStore::new(
                SplitStorePaths::new(directory.path()),
                "gen-1",
                DraftScope::new(workspace.backend.clone(), workspace.workspace.clone()),
            )
        };
        let adapter = workspace_store(&workspace);
        let mut draft = FileDraft {
            workspace_id: workspace.workspace.clone(),
            session_id: None,
            file_id: key.file.clone(),
            revision: 7,
            text: "unsaved".into(),
            baseline_text: None,
            baseline_fingerprint: None,
            line_ending: LineEnding::Lf,
            source_state: DraftSourceState::Dirty,
        };
        assert_eq!(adapter.store_file(&key, draft.clone()).unwrap(), 7);
        assert_eq!(
            workspace_store(&workspace)
                .load_file(&key)
                .unwrap()
                .unwrap()
                .text,
            "unsaved"
        );

        let foreign = WorkspaceKey {
            backend: backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        };
        assert!(
            workspace_store(&foreign)
                .load_workspace(&foreign)
                .unwrap()
                .0
                .is_empty()
        );
        assert!(matches!(
            workspace_store(&foreign).load_file(&key),
            Err(DraftAdapterError::WrongWorkspace)
        ));

        let session = SessionId::new("first-session");
        let reopened = GenerationDraftStore::new(
            SplitStorePaths::new(directory.path()),
            "gen-1",
            DraftScope::for_session(backend, workspace.workspace.clone(), session.clone()),
        );
        let (restored, warnings) = reopened.load_workspace(&workspace).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].text, "unsaved");
        assert_eq!(restored[0].session_id, None);
        assert_eq!(reopened.load_file(&key).unwrap().unwrap().revision, 7);

        // The editor supplies its captured session when writing a recovered file;
        // that must not move the existing draft out of the workspace lane.
        draft.session_id = Some(session);
        draft.revision = 8;
        draft.text = "continued after first session".into();
        reopened.store_file(&key, draft).unwrap();
        reopened.remove_file(&key, 7).unwrap();
        let saved = adapter.load_file(&key).unwrap().unwrap();
        assert_eq!(saved.text, "continued after first session");
        assert_eq!(saved.session_id, None);
        reopened.remove_file(&key, 8).unwrap();
        assert!(adapter.load_file(&key).unwrap().is_none());
        assert!(reopened.load_file(&key).unwrap().is_none());
    }
}

/// A generation-scoped file draft adapter. Existing workspace-owned drafts
/// remain in that namespace even when a later editor is bound to a session.
#[derive(Clone, Debug)]
pub struct GenerationDraftStore {
    paths: SplitStorePaths,
    generation: String,
    scope: DraftScope,
    // An open editor must keep using the recovered draft's lane, even after
    // deleting that record. A repeated cleanup must not switch owners.
    routes: Arc<Mutex<HashMap<WorkspaceFileId, DraftOwner>>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DraftOwner {
    Workspace,
    Session,
}

impl GenerationDraftStore {
    pub fn new(paths: SplitStorePaths, generation: impl Into<String>, scope: DraftScope) -> Self {
        Self {
            paths,
            generation: generation.into(),
            scope,
            routes: Default::default(),
        }
    }

    pub fn scope(&self) -> &DraftScope {
        &self.scope
    }

    fn workspace_dir(&self) -> std::path::PathBuf {
        self.paths.client_draft_workspace_dir(
            &self.generation,
            self.scope.backend().as_str(),
            self.scope.workspace().as_str(),
        )
    }

    fn session_dir(&self, session: &SessionId) -> std::path::PathBuf {
        self.paths.client_draft_session_dir(
            &self.generation,
            self.scope.backend().as_str(),
            self.scope.workspace().as_str(),
            session.0.as_str(),
        )
    }

    fn workspace_store(&self) -> RedbDraftStore {
        RedbDraftStore::new(self.workspace_dir().join("workspace-drafts.redb"))
    }

    fn load_workspace_owned_file(
        &self,
        key: &octarium_api::identity::FileKey,
    ) -> Result<Option<FileDraft>, DraftAdapterError> {
        self.workspace_store()
            .load(&key.workspace.workspace, None, &key.file)
            .map_err(|error| DraftAdapterError::Storage(format!("{error:#}")))
    }

    fn routes(
        &self,
    ) -> Result<MutexGuard<'_, HashMap<WorkspaceFileId, DraftOwner>>, DraftAdapterError> {
        self.routes
            .lock()
            .map_err(|error| DraftAdapterError::Storage(error.to_string()))
    }

    fn active_store(
        &self,
        key: &octarium_api::identity::FileKey,
    ) -> Result<(RedbDraftStore, Option<&SessionId>), DraftAdapterError> {
        let Some(session) = self.scope.session() else {
            return Ok((self.workspace_store(), None));
        };
        let store = self.session_store(session);
        let mut routes = self.routes()?;
        let owner = match routes.entry(key.file.clone()) {
            Entry::Occupied(route) => *route.get(),
            Entry::Vacant(route) => {
                let owner = if store
                    .load(&key.workspace.workspace, Some(session), &key.file)
                    .map_err(|error| DraftAdapterError::Storage(error.to_string()))?
                    .is_some()
                    || self.load_workspace_owned_file(key)?.is_none()
                {
                    DraftOwner::Session
                } else {
                    DraftOwner::Workspace
                };
                *route.insert(owner)
            }
        };
        match owner {
            DraftOwner::Session => Ok((store, Some(session))),
            DraftOwner::Workspace => Ok((self.workspace_store(), None)),
        }
    }

    fn session_store(&self, session: &SessionId) -> RedbDraftStore {
        RedbDraftStore::new(self.session_dir(session).join("drafts.redb"))
    }
}

impl FilesClientPersistence for GenerationDraftStore {
    fn draft_session(&self) -> Option<SessionId> {
        self.scope.session().cloned()
    }

    fn load_workspace(
        &self,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Result<(Vec<FileDraft>, Vec<String>), DraftAdapterError> {
        self.scope.validate_workspace_key(workspace)?;
        let (mut workspace_drafts, mut warnings) = self
            .workspace_store()
            .load_workspace(&workspace.workspace, None);
        if let Some(session) = self.scope.session() {
            let (mut session_drafts, mut session_warnings) = self
                .session_store(session)
                .load_workspace(&workspace.workspace, Some(session));
            let mut routes = self.routes()?;
            session_drafts.retain(|draft| {
                *routes
                    .entry(draft.file_id.clone())
                    .or_insert(DraftOwner::Session)
                    == DraftOwner::Session
            });
            session_drafts.extend(workspace_drafts.into_iter().filter(|draft| {
                *routes
                    .entry(draft.file_id.clone())
                    .or_insert(DraftOwner::Workspace)
                    == DraftOwner::Workspace
            }));
            warnings.append(&mut session_warnings);
            return Ok((session_drafts, warnings));
        }
        workspace_drafts.shrink_to_fit();
        Ok((workspace_drafts, warnings))
    }

    fn load_file(
        &self,
        key: &octarium_api::identity::FileKey,
    ) -> Result<Option<FileDraft>, DraftAdapterError> {
        self.scope.validate_file_key(key)?;
        if self.scope.session().is_some() {
            let (store, owner) = self.active_store(key)?;
            return store
                .load(&key.workspace.workspace, owner, &key.file)
                .map_err(|error| DraftAdapterError::Storage(error.to_string()));
        }
        self.load_workspace_owned_file(key)
    }

    fn store_file(
        &self,
        key: &octarium_api::identity::FileKey,
        mut draft: FileDraft,
    ) -> Result<u64, DraftAdapterError> {
        self.scope.validate_file_key(key)?;
        if draft.workspace_id != key.workspace.workspace || draft.file_id != key.file {
            return Err(DraftAdapterError::IdentityMismatch);
        }
        if draft.session_id.is_some() && draft.session_id.as_ref() != self.scope.session() {
            return Err(DraftAdapterError::IdentityMismatch);
        }
        let (store, session) = self.active_store(key)?;
        draft.session_id = session.cloned();
        store
            .save(&draft, session)
            .map_err(|error| DraftAdapterError::Storage(error.to_string()))?;
        Ok(draft.revision)
    }

    fn remove_file(
        &self,
        key: &octarium_api::identity::FileKey,
        revision: u64,
    ) -> Result<(), DraftAdapterError> {
        self.scope.validate_file_key(key)?;
        let (store, session) = self.active_store(key)?;
        store
            .remove_through_revision(&key.workspace.workspace, session, &key.file, revision)
            .map_err(|error| DraftAdapterError::Storage(error.to_string()))
    }
}
