//! Scoped editor file drafts backed by redb databases.

pub(super) mod file_drafts;
mod redb_drafts;

use anyhow::{Context as _, Result, bail};
pub use octarium_api::files::FilesClientPersistence;
use octarium_domain::{
    SessionId,
    files::{FileDraft, MAX_EDITABLE_BYTES},
    workspace::{WorkspaceFileId, WorkspaceId},
};
use serde::{Deserialize, Serialize};

pub use self::file_drafts::GenerationDraftStore;

const VERSION: u32 = 1;
// JSON can escape each byte in both the editor and baseline text as six bytes.
const MAX_RECORD_BYTES: u64 = MAX_EDITABLE_BYTES * 12 + 16384;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    draft: FileDraft,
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
