//! Workspace-scoped editor drafts, stored separately from GUI metadata and project files.
//!
//! This module is the draft namespace root: it owns the persisted draft records
//! and exposes the scope keys and the split-generation file-draft adapter.

pub(super) mod file_drafts;
mod redb_drafts;

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use octarium_domain::files::{DraftAdapterError, FileDraft};
use octarium_domain::{
    SessionId,
    workspace::{WorkspaceFileId, WorkspaceId},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) use self::file_drafts::FilesClientPersistence;
pub use self::file_drafts::{
    GenerationDraftStore, copy_workspace_drafts, migrate_workspace_file_drafts_to_session,
    prepare_client_draft_dir, prepare_client_draft_session_dir,
};
use super::base::atomic::write_atomic_with_names;
use crate::{files::service::MAX_EDITABLE_BYTES, persistence::UiMetadataStore};
use octarium_api::DraftScope;

const VERSION: u32 = 1;
// JSON can escape each byte in both the editor and baseline text as six bytes.
const MAX_RECORD_BYTES: u64 = MAX_EDITABLE_BYTES * 12 + 16384;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    draft: FileDraft,
}

#[derive(Clone, Debug)]
pub struct DraftStore {
    root: PathBuf,
}

impl DraftStore {
    pub fn default_store() -> Self {
        Self::for_metadata_path(&UiMetadataStore::default_path())
    }

    pub fn for_metadata_path(path: &Path) -> Self {
        Self::new(path.with_file_name("drafts-v1"))
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The directory this store owns. The desktop uses it to place the legacy
    /// `drafts-v1` tree beside the metadata document and to keep it intact as
    /// the migration rollback input.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn workspace_dir(&self, workspace: &WorkspaceId) -> PathBuf {
        self.root.join(hex_digest(workspace.as_str().as_bytes()))
    }

    fn path(&self, workspace: &WorkspaceId, file: &WorkspaceFileId) -> PathBuf {
        self.workspace_dir(workspace)
            .join(format!("{}.json", hex_digest(file.to_string().as_bytes())))
    }

    pub fn save(&self, draft: &FileDraft) -> Result<()> {
        let path = self.path(&draft.workspace_id, &draft.file_id);
        let bytes = encode_record(draft)?;
        fs::create_dir_all(path.parent().expect("draft directory"))?;
        // Reuse the metadata store's synced temporary-file and atomic rename protocol.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        write_atomic_with_names(&path, &bytes, || {
            path.with_extension(format!(
                "{}.{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ))
        })
    }

    pub fn load(
        &self,
        workspace: &WorkspaceId,
        file: &WorkspaceFileId,
    ) -> Result<Option<FileDraft>> {
        let path = self.path(workspace, file);
        let mut handle = match File::open(&path) {
            Ok(handle) => handle,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if handle.metadata()?.len() > MAX_RECORD_BYTES {
            bail!("draft record is oversized: {}", path.display());
        }
        let mut bytes = Vec::new();
        handle
            .by_ref()
            .take(MAX_RECORD_BYTES + 1)
            .read_to_end(&mut bytes)?;
        decode_record_checked(workspace, &bytes, |id| id == file)
            .with_context(|| format!("invalid draft record at {}", path.display()))
            .map(Some)
    }

    /// Invalid records do not block mounting the remaining tabs.
    pub fn load_workspace(&self, workspace: &WorkspaceId) -> (Vec<FileDraft>, Vec<String>) {
        let mut drafts = Vec::new();
        let mut errors = Vec::new();
        let entries = match fs::read_dir(self.workspace_dir(workspace)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (drafts, errors),
            Err(error) => return (drafts, vec![error.to_string()]),
        };
        for entry in entries {
            match entry {
                Ok(entry) if entry.path().extension().is_some_and(|ext| ext == "json") => {
                    let path = entry.path();
                    match self.load_path(workspace, &path) {
                        Ok(draft) => drafts.push(draft),
                        Err(error) => errors.push(format!("{}: {error}", path.display())),
                    }
                }
                Ok(_) => {}
                Err(error) => errors.push(error.to_string()),
            }
        }
        (drafts, errors)
    }

    fn load_path(&self, workspace: &WorkspaceId, path: &Path) -> Result<FileDraft> {
        let name = path
            .file_stem()
            .and_then(|name| name.to_str())
            .context("invalid draft name")?;
        let mut file = File::open(path)?;
        if file.metadata()?.len() > MAX_RECORD_BYTES {
            bail!("oversized draft");
        }
        let mut bytes = Vec::new();
        file.by_ref()
            .take(MAX_RECORD_BYTES + 1)
            .read_to_end(&mut bytes)?;
        decode_record_checked(workspace, &bytes, |file_id| {
            hex_digest(file_id.to_string().as_bytes()) == name
        })
    }

    /// A clean save may include edits made after the last persisted snapshot.
    /// Never delete a snapshot written for a newer editor revision.
    pub fn remove_through_revision(
        &self,
        workspace: &WorkspaceId,
        file: &WorkspaceFileId,
        revision: u64,
    ) -> Result<()> {
        if self
            .load(workspace, file)?
            .is_some_and(|draft| draft.revision <= revision)
        {
            let path = self.path(workspace, file);
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

pub(super) fn encode_record(draft: &FileDraft) -> Result<Vec<u8>> {
    encode_record_in_session(draft, None)
}

pub(super) fn encode_record_in_session(
    draft: &FileDraft,
    session: Option<&SessionId>,
) -> Result<Vec<u8>> {
    draft
        .validate_in_session(&draft.workspace_id, session)
        .map_err(anyhow::Error::msg)?;
    let bytes = serde_json::to_vec(&Record {
        version: VERSION,
        draft: draft.clone(),
    })?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        bail!("draft record exceeds {MAX_RECORD_BYTES} bytes");
    }
    Ok(bytes)
}

pub(super) fn decode_record_checked(
    workspace: &WorkspaceId,
    bytes: &[u8],
    key_matches: impl FnOnce(&WorkspaceFileId) -> bool,
) -> Result<FileDraft> {
    decode_record_checked_in_session(workspace, None, bytes, key_matches)
}

pub(super) fn decode_record_checked_in_session(
    workspace: &WorkspaceId,
    session: Option<&SessionId>,
    bytes: &[u8],
    key_matches: impl FnOnce(&WorkspaceFileId) -> bool,
) -> Result<FileDraft> {
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        bail!("draft record is oversized");
    }
    let record: Record = serde_json::from_slice(bytes).context("invalid draft record")?;
    if record.version != VERSION {
        bail!("unsupported draft version");
    }
    let draft = record.draft;
    draft
        .validate_in_session(workspace, session)
        .map_err(anyhow::Error::msg)?;
    if !key_matches(&draft.file_id) {
        bail!("draft file identity mismatch");
    }
    Ok(draft)
}

fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").expect("hex formatting");
    }
    hex
}

#[cfg(test)]
mod tests;
