//! File draft adapter contract and its split-generation implementation.
//!
//! File drafts belong to a session when one is captured, or to the workspace
//! when no session is available. Both are scoped by backend and workspace;
//! workspace-owned drafts use `workspace-drafts.redb` beside the session directories.
//! Legacy workspace-scoped drafts under `<workspace-digest>/drafts.redb` are
//! migrated once to the workspace's active/recent session when available, or
//! preserved read-only with a diagnostic warning when no owning session exists.

use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    fs,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

use octarium_domain::{
    SessionId,
    workspace::{WorkspaceFileId, WorkspaceId},
};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, WorkspaceKey, identity::FileKey};
    use octarium_domain::SessionId;
    use octarium_domain::files::DraftSourceState;

    use super::*;
    use crate::preferences::ClientPreferenceStore;
    use octarium_domain::files::LineEnding;

    #[test]
    fn detached_client_drafts_restore_in_the_same_scoped_namespace_and_reject_foreign_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let backend = BackendId::parse("editor-store").unwrap();
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let session = SessionId::new("sess-1");
        let preferences = ClientPreferenceStore::remote(
            directory.path().join("client-state-v4.json"),
            backend.clone(),
            None,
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
        foreign.workspace = WorkspaceId::new();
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
            workspace: WorkspaceId::new(),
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
            workspace: WorkspaceId::new(),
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

    #[test]
    fn legacy_workspace_drafts_migrate_to_active_session_or_stay_read_only_without_session() {
        let directory = tempfile::tempdir().unwrap();
        let paths = SplitStorePaths::new(directory.path());
        let backend = BackendId::parse("editor-store").unwrap();
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let file = WorkspaceFileId::new("legacy.rs").unwrap();
        let key = FileKey {
            workspace: workspace.clone(),
            file: file.clone(),
        };
        let legacy_draft = FileDraft {
            workspace_id: workspace.workspace.clone(),
            session_id: None,
            file_id: file.clone(),
            revision: 3,
            text: "legacy unsaved".into(),
            baseline_text: None,
            baseline_fingerprint: None,
            line_ending: LineEnding::Lf,
            source_state: DraftSourceState::Dirty,
        };

        // Write a legacy workspace-scoped record directly into `<workspace>/drafts.redb`.
        let legacy_adapter = GenerationDraftStore::new(
            paths.clone(),
            "gen-legacy",
            DraftScope::new(backend.clone(), workspace.workspace.clone()),
        );
        legacy_adapter.import_draft(&legacy_draft).unwrap();

        // Unattributed legacy rows still surface a read-only diagnostic. Store
        // and retirement for the same path change only the new workspace lane.
        let (read_only, warnings) = legacy_adapter.load_workspace(&workspace).unwrap();
        assert_eq!(read_only.len(), 1);
        assert_eq!(read_only[0].text, "legacy unsaved");
        assert!(warnings.iter().any(|w| w.contains("read-only")));
        let current = FileDraft {
            text: "new workspace edit".into(),
            revision: 4,
            ..legacy_draft
        };
        legacy_adapter.store_file(&key, current).unwrap();
        assert_eq!(
            legacy_adapter.load_file(&key).unwrap().unwrap().text,
            "new workspace edit"
        );
        legacy_adapter.remove_file(&key, 4).unwrap();
        assert_eq!(
            legacy_adapter.load_file(&key).unwrap().unwrap().text,
            "legacy unsaved"
        );

        // Binding a session attributes the legacy workspace drafts once, preserving legacy intact.
        let sess_1 = SessionId::new("sess-1");
        let s1_adapter = GenerationDraftStore::new(
            paths.clone(),
            "gen-legacy",
            DraftScope::for_session(backend.clone(), workspace.workspace.clone(), sess_1.clone()),
        );
        let (migrated, mig_warnings) = s1_adapter.load_workspace(&workspace).unwrap();
        assert!(mig_warnings.is_empty());
        assert_eq!(migrated.len(), 1);
        assert_eq!(migrated[0].text, "legacy unsaved");
        assert_eq!(migrated[0].session_id.as_ref(), Some(&sess_1));

        // A later second session does not re-claim already migrated legacy drafts.
        let s2_adapter = GenerationDraftStore::new(
            paths,
            "gen-legacy",
            DraftScope::for_session(
                backend,
                workspace.workspace.clone(),
                SessionId::new("sess-2"),
            ),
        );
        let (s2_loaded, _) = s2_adapter.load_workspace(&workspace).unwrap();
        assert!(s2_loaded.is_empty());
    }
}

use super::{DraftAdapterError, DraftScope, DraftStore, FileDraft, redb_drafts::RedbDraftStore};
use crate::{base::atomic::write_atomic, paths::SplitStorePaths};

use octarium_api::files::FilesClientPersistence;

const LEGACY_MIGRATION_MARKER: &str = "migrated-to-session.json";
const LEGACY_MIGRATION_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyWorkspaceDraftMigration {
    version: u32,
    session_id: SessionId,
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

    fn legacy_workspace_store(&self) -> RedbDraftStore {
        RedbDraftStore::new(self.workspace_dir().join("drafts.redb"))
    }

    fn session_store(&self, session: &SessionId) -> RedbDraftStore {
        RedbDraftStore::new(self.session_dir(session).join("drafts.redb"))
    }

    fn legacy_migration_marker_path(&self) -> std::path::PathBuf {
        self.workspace_dir().join(LEGACY_MIGRATION_MARKER)
    }

    /// Migrate any legacy workspace-scoped `drafts.redb` records into `session`
    /// once without deleting or modifying the legacy rollback file.
    pub fn migrate_legacy_workspace_drafts_to_session(
        &self,
        session: &SessionId,
    ) -> Result<(usize, Vec<String>), DraftAdapterError> {
        let marker_path = self.legacy_migration_marker_path();
        if marker_path.exists() {
            return Ok((0, Vec::new()));
        }
        let legacy_db_path = self.workspace_dir().join("drafts.redb");
        let legacy_json_dir = self.workspace_dir();
        let legacy_store = self.legacy_workspace_store();
        let (mut legacy_drafts, mut warnings) = if legacy_db_path.exists() {
            legacy_store.load_workspace(self.scope.workspace(), None)
        } else {
            (Vec::new(), Vec::new())
        };
        let (json_drafts, json_warnings) =
            DraftStore::new(legacy_json_dir).load_workspace(self.scope.workspace());
        warnings.extend(json_warnings);
        for draft in json_drafts {
            if !legacy_drafts
                .iter()
                .any(|existing| existing.file_id == draft.file_id)
            {
                legacy_drafts.push(draft);
            }
        }
        if !legacy_db_path.exists() && legacy_drafts.is_empty() && warnings.is_empty() {
            return Ok((0, Vec::new()));
        }
        let attributed: Vec<FileDraft> = legacy_drafts
            .into_iter()
            .filter(|draft| {
                draft
                    .session_id
                    .as_ref()
                    .is_none_or(|existing| existing == session)
            })
            .map(|mut draft| {
                draft.session_id = Some(session.clone());
                draft
            })
            .collect();
        let count = attributed.len();
        if !attributed.is_empty() {
            self.session_store(session)
                .import_batch_if_absent(&attributed, Some(session))
                .map_err(|error| DraftAdapterError::Storage(error.to_string()))?;
        }
        let marker = serde_json::to_vec_pretty(&LegacyWorkspaceDraftMigration {
            version: LEGACY_MIGRATION_VERSION,
            session_id: session.clone(),
        })
        .map_err(|error| DraftAdapterError::Storage(error.to_string()))?;
        write_atomic(&marker_path, &marker)
            .map_err(|error| DraftAdapterError::Storage(error.to_string()))?;
        Ok((count, warnings))
    }

    /// Copy one validated draft from a legacy draft store into the generation
    /// namespace without touching the source. Existing destination records are
    /// preserved, so repeated activation is idempotent.
    pub fn import_draft(&self, draft: &FileDraft) -> Result<(), DraftAdapterError> {
        self.import_drafts(std::slice::from_ref(draft))
    }

    /// Copy multiple validated drafts in one database write transaction.
    pub fn import_drafts(&self, drafts: &[FileDraft]) -> Result<(), DraftAdapterError> {
        for draft in drafts {
            if &draft.workspace_id != self.scope.workspace() {
                return Err(DraftAdapterError::WrongWorkspace);
            }
            if let Some(expected_session) = self.scope.session()
                && draft
                    .session_id
                    .as_ref()
                    .is_some_and(|existing| existing != expected_session)
            {
                return Err(DraftAdapterError::IdentityMismatch);
            }
        }
        match self.scope.session() {
            Some(session) => {
                let attributed: Vec<FileDraft> = drafts
                    .iter()
                    .cloned()
                    .map(|mut draft| {
                        draft.session_id = Some(session.clone());
                        draft
                    })
                    .collect();
                self.session_store(session)
                    .import_batch_if_absent(&attributed, Some(session))
                    .map_err(|error| DraftAdapterError::Storage(error.to_string()))
            }
            None => self
                .legacy_workspace_store()
                .import_batch_if_absent(drafts, None)
                .map_err(|error| DraftAdapterError::Storage(error.to_string())),
        }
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
        let (mut other, mut other_warnings) = match self.scope.session() {
            Some(session) => {
                let (_, mut migration_warnings) =
                    self.migrate_legacy_workspace_drafts_to_session(session)?;
                let (session_drafts, mut session_warnings) = self
                    .session_store(session)
                    .load_workspace(&workspace.workspace, Some(session));
                migration_warnings.append(&mut session_warnings);
                (session_drafts, migration_warnings)
            }
            None => {
                let (legacy, mut legacy_warnings) = self
                    .legacy_workspace_store()
                    .load_workspace(&workspace.workspace, None);
                if !legacy.is_empty() {
                    legacy_warnings.push(
                        "Legacy workspace file drafts have no owning session and remain read-only"
                            .into(),
                    );
                }
                (legacy, legacy_warnings)
            }
        };
        let drafts = if self.scope.session().is_some() {
            let mut routes = self.routes()?;
            other.retain(|draft| {
                *routes
                    .entry(draft.file_id.clone())
                    .or_insert(DraftOwner::Session)
                    == DraftOwner::Session
            });
            other.extend(workspace_drafts.into_iter().filter(|draft| {
                *routes
                    .entry(draft.file_id.clone())
                    .or_insert(DraftOwner::Workspace)
                    == DraftOwner::Workspace
            }));
            other
        } else {
            let active_files: HashSet<_> = workspace_drafts
                .iter()
                .map(|draft| draft.file_id.clone())
                .collect();
            workspace_drafts.extend(
                other
                    .into_iter()
                    .filter(|draft| !active_files.contains(&draft.file_id)),
            );
            workspace_drafts
        };
        warnings.append(&mut other_warnings);
        Ok((drafts, warnings))
    }

    fn load_file(
        &self,
        key: &octarium_api::identity::FileKey,
    ) -> Result<Option<FileDraft>, DraftAdapterError> {
        self.scope.validate_file_key(key)?;
        if let Some(session) = self.scope.session() {
            let _ = self.migrate_legacy_workspace_drafts_to_session(session)?;
            let (store, owner) = self.active_store(key)?;
            return store
                .load(&key.workspace.workspace, owner, &key.file)
                .map_err(|error| DraftAdapterError::Storage(error.to_string()));
        }
        if let Some(draft) = self.load_workspace_owned_file(key)? {
            return Ok(Some(draft));
        }
        self.legacy_workspace_store()
            .load(&key.workspace.workspace, None, &key.file)
            .map_err(|error| DraftAdapterError::Storage(error.to_string()))
    }

    fn store_file(
        &self,
        key: &octarium_api::identity::FileKey,
        mut draft: FileDraft,
    ) -> Result<u64, DraftAdapterError> {
        self.scope.validate_file_key(key)?;
        if draft.workspace_id != key.workspace.workspace || draft.file_id != file_from_key(key) {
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
            .remove_through_revision(
                &key.workspace.workspace,
                session,
                &file_from_key(key),
                revision,
            )
            .map_err(|error| DraftAdapterError::Storage(error.to_string()))
    }
}

fn file_from_key(key: &octarium_api::identity::FileKey) -> WorkspaceFileId {
    key.file.clone()
}

/// Copy every readable legacy draft for one workspace into the generation
/// namespace. Unreadable legacy records are reported, and unattributed drafts
/// without an owning session carry a read-only diagnostic notice.
pub fn copy_workspace_drafts(
    source: &DraftStore,
    destination: &GenerationDraftStore,
    workspace: &WorkspaceId,
) -> Result<Vec<String>, DraftAdapterError> {
    let (drafts, mut errors) = source.load_workspace(workspace);
    destination.import_drafts(&drafts)?;
    if destination.scope().session().is_none() && !drafts.is_empty() {
        errors.push(format!(
            "legacy file drafts for workspace {} could not be attributed to a session and are preserved read-only",
            workspace
        ));
    }
    Ok(errors)
}

/// Explicitly migrate existing workspace-scoped `client-drafts` into `session`'s
/// `(backend, workspace, session, file)` namespace while keeping legacy data
/// read-only.
pub fn migrate_workspace_file_drafts_to_session(
    paths: SplitStorePaths,
    generation: impl Into<String>,
    backend: octarium_api::BackendId,
    workspace: WorkspaceId,
    session: SessionId,
) -> Result<(usize, Vec<String>), DraftAdapterError> {
    let store = GenerationDraftStore::new(
        paths,
        generation,
        DraftScope::for_session(backend, workspace, session.clone()),
    );
    store.migrate_legacy_workspace_drafts_to_session(&session)
}

/// Ensure the generation's client-draft directory for a workspace exists and is
/// synced, so copied drafts are durable before activation is published.
pub fn prepare_client_draft_dir(
    paths: &SplitStorePaths,
    generation: &str,
    backend: &str,
    workspace: &str,
) -> Result<(), DraftAdapterError> {
    let dir = paths.client_draft_workspace_dir(generation, backend, workspace);
    fs::create_dir_all(&dir).map_err(|error| DraftAdapterError::Storage(error.to_string()))?;
    sync_dir(&dir).map_err(|error| DraftAdapterError::Storage(error.to_string()))?;
    Ok(())
}

/// Ensure the generation's session-scoped client-draft directory exists and is
/// synced before activation is published.
pub fn prepare_client_draft_session_dir(
    paths: &SplitStorePaths,
    generation: &str,
    backend: &str,
    workspace: &str,
    session: &str,
) -> Result<(), DraftAdapterError> {
    let dir = paths.client_draft_session_dir(generation, backend, workspace, session);
    fs::create_dir_all(&dir).map_err(|error| DraftAdapterError::Storage(error.to_string()))?;
    sync_dir(&dir).map_err(|error| DraftAdapterError::Storage(error.to_string()))?;
    Ok(())
}

fn sync_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
