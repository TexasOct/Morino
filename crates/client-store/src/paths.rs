//! Generation directory layout and the root activation manifest.
//!
//! New client/backend documents are written into a fresh
//! `generations/<generation>/` directory. They become authoritative only after
//! the root `activation-v1.json` manifest is atomically published, so an
//! interrupted or partial write can never be adopted.

use std::path::{Path, PathBuf};

use octarium_api::BackendId;
use serde::{Deserialize, Serialize};

pub const ACTIVATION_VERSION: u32 = 1;
pub const ACTIVATION_FILE_NAME: &str = "activation-v1.json";
pub const GENERATIONS_DIR_NAME: &str = "generations";
pub const BACKEND_STATE_FILE_NAME: &str = "backend-state-v1.json";
pub const BACKEND_STATE_V6_BACKUP_FILE_NAME: &str = "backend-state-v1.json.v6.bak";
pub const BACKEND_SHARD_SYNC_DIGEST_FILE_NAME: &str = ".backend-shard-sync";
pub const BACKEND_REGISTRY_DIR_NAME: &str = "registry";
pub const BACKEND_REGISTRY_FILE_NAME: &str = "registry.json";
pub const BACKEND_BINDINGS_DIR_NAME: &str = "bindings";
pub const BACKEND_BINDINGS_FILE_NAME: &str = "session_bindings.json";
pub const BACKEND_NAMING_DIR_NAME: &str = "naming";
pub const BACKEND_NAMING_FILE_NAME: &str = "workspace_naming.json";
pub const CLIENT_STATE_FILE_NAME: &str = "client-state-v4.json";
pub const CLIENT_DRAFTS_DIR_NAME: &str = "client-drafts";
pub const MAX_GENERATION_BYTES: usize = 128;
pub const MAX_METADATA_BYTES: usize = 1024 * 1024;
pub const MAX_WORKSPACES: usize = 16;

pub fn valid_text(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= max
        && !value.chars().any(char::is_control)
}

/// A generation name is a single bounded path segment: ASCII letters, digits
/// and hyphens only. It is never absolute and never contains a separator.
pub fn valid_generation_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_GENERATION_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// The published activation manifest. `generation` selects the active
/// directory under the store root; `backend_id` must match the active
/// backend's live identity before hydration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivationV1 {
    pub version: u32,
    pub generation: String,
    pub backend_id: BackendId,
}

impl ActivationV1 {
    pub fn new(generation: String, backend_id: BackendId) -> Self {
        Self {
            version: ACTIVATION_VERSION,
            generation,
            backend_id,
        }
    }

    pub fn validate(&self) -> Result<(), ActivationError> {
        if self.version != ACTIVATION_VERSION {
            return Err(ActivationError::UnsupportedVersion(self.version));
        }
        if !valid_generation_name(&self.generation) {
            return Err(ActivationError::InvalidGeneration);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ActivationError {
    UnsupportedVersion(u32),
    InvalidGeneration,
}

impl std::fmt::Display for ActivationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ActivationError {}

/// Filesystem layout for the split client/backend store.
///
/// `root` is the metadata directory itself (the parent of the legacy
/// `ui-metadata.json`), so `generations/` and the activation manifest sit
/// beside the preserved v3 document and `drafts-v1`.
#[derive(Clone, Debug)]
pub struct SplitStorePaths {
    root: PathBuf,
}

impl SplitStorePaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn activation_path(&self) -> PathBuf {
        self.root.join(ACTIVATION_FILE_NAME)
    }

    pub fn generations_dir(&self) -> PathBuf {
        self.root.join(GENERATIONS_DIR_NAME)
    }

    pub fn generation_dir(&self, generation: &str) -> PathBuf {
        self.generations_dir().join(generation)
    }

    pub fn backend_state_path(&self, generation: &str) -> PathBuf {
        self.generation_dir(generation)
            .join(BACKEND_STATE_FILE_NAME)
    }

    pub fn backend_state_v6_backup_path(&self, generation: &str) -> PathBuf {
        self.generation_dir(generation)
            .join(BACKEND_STATE_V6_BACKUP_FILE_NAME)
    }

    pub fn backend_shard_sync_digest_path(&self, generation: &str) -> PathBuf {
        self.generation_dir(generation)
            .join(BACKEND_SHARD_SYNC_DIGEST_FILE_NAME)
    }

    pub fn backend_registry_path(&self, generation: &str) -> PathBuf {
        self.generation_dir(generation)
            .join(BACKEND_REGISTRY_DIR_NAME)
            .join(BACKEND_REGISTRY_FILE_NAME)
    }

    pub fn backend_bindings_path(&self, generation: &str) -> PathBuf {
        self.generation_dir(generation)
            .join(BACKEND_BINDINGS_DIR_NAME)
            .join(BACKEND_BINDINGS_FILE_NAME)
    }

    pub fn backend_naming_path(&self, generation: &str) -> PathBuf {
        self.generation_dir(generation)
            .join(BACKEND_NAMING_DIR_NAME)
            .join(BACKEND_NAMING_FILE_NAME)
    }

    pub fn client_state_path(&self, generation: &str) -> PathBuf {
        self.generation_dir(generation).join(CLIENT_STATE_FILE_NAME)
    }

    pub fn client_drafts_dir(&self, generation: &str) -> PathBuf {
        self.generation_dir(generation).join(CLIENT_DRAFTS_DIR_NAME)
    }

    /// `client-drafts/<backend-digest>/<workspace-digest>/` for one workspace.
    /// Each digest is lowercase hex SHA-256 of the exact identity UTF-8 bytes,
    /// which bounds every namespace segment to 64 ASCII bytes.
    pub fn client_draft_workspace_dir(
        &self,
        generation: &str,
        backend: &str,
        workspace: &str,
    ) -> PathBuf {
        self.client_drafts_dir(generation)
            .join(hex_digest(backend.as_bytes()))
            .join(hex_digest(workspace.as_bytes()))
    }

    /// `client-drafts/<backend-digest>/<workspace-digest>/<session-digest>/`
    /// for session-owned editor file drafts.
    pub fn client_draft_session_dir(
        &self,
        generation: &str,
        backend: &str,
        workspace: &str,
        session: &str,
    ) -> PathBuf {
        self.client_draft_workspace_dir(generation, backend, workspace)
            .join(hex_digest(session.as_bytes()))
    }
}

/// Lowercase hex SHA-256, matching the existing draft filename digest.
pub fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    use sha2::{Digest, Sha256};
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").expect("hex formatting");
    }
    hex
}
