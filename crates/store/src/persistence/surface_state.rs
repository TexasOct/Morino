//! Atomic persistence for daemon-owned multi-client tab, focus, and
//! form-factor layout state (`<data>/surface/surface-state-v1.json`).

use std::{
    fmt,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use octarium_domain::{
    SessionId,
    workspace::{
        MAX_SURFACE_STATE_BYTES, SURFACE_STATE_SCHEMA_VERSION, SurfaceStateDocument, SyncedTabKey,
        SyncedTabPayload,
    },
};

use crate::persistence::BackendState;

pub const SURFACE_DIR_NAME: &str = "surface";
pub const SURFACE_STATE_FILE_NAME: &str = "surface-state-v1.json";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn surface_state_path(root: &Path) -> PathBuf {
    root.join(SURFACE_DIR_NAME).join(SURFACE_STATE_FILE_NAME)
}

#[derive(Debug)]
pub enum SurfaceStoreError {
    Io(io::Error),
    Json(serde_json::Error),
    UnsupportedVersion(u32),
    BackendMismatch { expected: String, actual: String },
    Oversized { bytes: usize, limit: usize },
}

impl fmt::Display for SurfaceStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "surface state I/O failed: {error}"),
            Self::Json(error) => write!(f, "surface state JSON failed: {error}"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported surface state schema version {version}")
            }
            Self::BackendMismatch { expected, actual } => {
                write!(
                    f,
                    "surface state backend mismatch: expected {expected}, got {actual}"
                )
            }
            Self::Oversized { bytes, limit } => {
                write!(
                    f,
                    "surface state exceeds byte limit ({bytes} > {limit} bytes)"
                )
            }
        }
    }
}

impl std::error::Error for SurfaceStoreError {}

impl From<io::Error> for SurfaceStoreError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for SurfaceStoreError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

pub fn load_surface_state(
    path: &Path,
    expected_backend_id: &str,
) -> Result<Option<SurfaceStateDocument>, SurfaceStoreError> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(SurfaceStoreError::Io(error)),
    };
    let len = meta.len();
    if len > MAX_SURFACE_STATE_BYTES as u64 {
        return Err(SurfaceStoreError::Oversized {
            bytes: usize::try_from(len).unwrap_or(usize::MAX),
            limit: MAX_SURFACE_STATE_BYTES,
        });
    }
    let bytes = fs::read(path)?;
    if bytes.len() > MAX_SURFACE_STATE_BYTES {
        return Err(SurfaceStoreError::Oversized {
            bytes: bytes.len(),
            limit: MAX_SURFACE_STATE_BYTES,
        });
    }
    let mut doc: SurfaceStateDocument = serde_json::from_slice(&bytes)?;
    if doc.schema_version != SURFACE_STATE_SCHEMA_VERSION {
        return Err(SurfaceStoreError::UnsupportedVersion(doc.schema_version));
    }
    if doc.backend_id != expected_backend_id {
        return Err(SurfaceStoreError::BackendMismatch {
            expected: expected_backend_id.to_owned(),
            actual: doc.backend_id,
        });
    }
    doc.sanitize();
    Ok(Some(doc))
}

pub fn save_surface_state_atomic(
    path: &Path,
    doc: &SurfaceStateDocument,
) -> Result<(), SurfaceStoreError> {
    let bytes = serde_json::to_vec(doc)?;
    if bytes.len() > MAX_SURFACE_STATE_BYTES {
        return Err(SurfaceStoreError::Oversized {
            bytes: bytes.len(),
            limit: MAX_SURFACE_STATE_BYTES,
        });
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        "{SURFACE_STATE_FILE_NAME}.tmp.{}.{seq}",
        std::process::id()
    ));
    let write_result = (|| -> Result<(), SurfaceStoreError> {
        let mut file = File::create(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_result
}

/// Seed an initial [`SurfaceStateDocument`] from persisted `open_sessions` so
/// upgrading from a pre-surface-state store preserves open sessions.
pub fn seed_surface_state(backend_state: &BackendState) -> SurfaceStateDocument {
    let mut doc = SurfaceStateDocument::new(backend_state.backend_id.as_str().to_owned());
    let mut workspace_ids: Vec<_> = backend_state.workspaces.keys().cloned().collect();
    workspace_ids.sort();
    for workspace_id in workspace_ids {
        let mut sessions: Vec<SessionId> = backend_state
            .open_sessions
            .iter()
            .filter(|id| backend_state.session_owner(id) == Some(&workspace_id))
            .cloned()
            .collect();
        sessions.sort();
        if sessions.is_empty() {
            continue;
        }
        let ws_state = doc.workspaces.entry(workspace_id).or_default();
        for session in sessions {
            let _ = ws_state.open_tab(
                SyncedTabKey::Session { session },
                String::new(),
                SyncedTabPayload::Session,
                false,
            );
        }
        if ws_state.revision > 0 {
            doc.revision = doc.revision.saturating_add(1);
        }
    }
    doc
}

#[cfg(test)]
mod tests {
    use super::*;
    use octarium_api::BackendId;
    use octarium_domain::workspace::{ProjectMetadata, WorkspaceDefinition, WorkspaceId};

    #[test]
    fn load_missing_save_atomic_and_validate_guards() {
        let dir = tempfile::tempdir().unwrap();
        let path = surface_state_path(dir.path());
        assert_eq!(load_surface_state(&path, "b1").unwrap(), None);

        let mut doc = SurfaceStateDocument::new("b1".into());
        let ws = WorkspaceId::new();
        doc.workspaces
            .entry(ws)
            .or_default()
            .open_tab(SyncedTabKey::Git, "Git".into(), SyncedTabPayload::Git, true)
            .unwrap();
        save_surface_state_atomic(&path, &doc).unwrap();
        assert_eq!(load_surface_state(&path, "b1").unwrap(), Some(doc.clone()));

        assert!(matches!(
            load_surface_state(&path, "wrong-backend"),
            Err(SurfaceStoreError::BackendMismatch { .. })
        ));

        let mut bad_ver = doc;
        bad_ver.schema_version = SURFACE_STATE_SCHEMA_VERSION + 1;
        save_surface_state_atomic(&path, &bad_ver).unwrap();
        assert!(matches!(
            load_surface_state(&path, "b1"),
            Err(SurfaceStoreError::UnsupportedVersion(_))
        ));

        let oversized = vec![b' '; MAX_SURFACE_STATE_BYTES + 1];
        fs::write(&path, oversized).unwrap();
        assert!(matches!(
            load_surface_state(&path, "b1"),
            Err(SurfaceStoreError::Oversized { .. })
        ));
    }

    #[test]
    fn seed_surface_state_imports_open_sessions_per_workspace() {
        let backend = BackendId::parse("seed-backend").unwrap();
        let mut state = BackendState::new("gen-1".into(), backend);
        let project = ProjectMetadata {
            id: octarium_domain::workspace::ProjectId::from_persisted_path(Path::new(
                "/tmp/project",
            ))
            .unwrap(),
            display_name: "Project".into(),
            description: None,
        };
        let s1 = SessionId::new("s-open");
        let s2 = SessionId::new("s-closed");
        let ws = WorkspaceDefinition {
            id: WorkspaceId::new(),
            project_id: project.id.clone(),
            checkout: None,
            name: "Main".into(),
            session_ids: vec![s1.clone(), s2.clone()],
        };
        state.projects.insert(project.id.clone(), project);
        state.workspaces.insert(ws.id.clone(), ws.clone());
        state.open_sessions.insert(s1.clone());

        let doc = seed_surface_state(&state);
        let ws_state = doc.workspaces.get(&ws.id).expect("seeded workspace");
        assert!(ws_state.contains(&SyncedTabKey::Session {
            session: s1.clone()
        }));
        assert!(!ws_state.contains(&SyncedTabKey::Session { session: s2 }));
        assert_eq!(
            ws_state.focus.active_tab,
            Some(SyncedTabKey::Session { session: s1 })
        );
    }
}
