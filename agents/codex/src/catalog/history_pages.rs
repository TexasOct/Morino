//! Read-only backward paging over Codex's public thread item index.
use std::{
    collections::HashSet,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use morino_agent_protocol::{
    AgentCatalogError, HistoryContinuation, HistoryCursorScope, HistoryOpenLimits, HistoryPage,
    HistoryPageError, HistoryPageLimits, HistoryPageSource, NativeSessionIdentity,
};
use morino_domain::{
    SessionId,
    session::history::{HistoryPageContinuity, SessionEntry},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{CatalogConnection, Projection, corrupt, unavailable, validate_thread};
use crate::{CodexConfig, protocol::MAX_FRAME};

const NATIVE_LIMIT: usize = 32;
const MAX_BATCHES: usize = 64;
const MAX_SCAN_BYTES: usize = 16 * 1024 * 1024;

/// Position before the next normalized entry, in a descending native page.
/// Page hashes prevent cursor reuse against a rewritten/reordered overlap.
#[derive(Default)]
struct Position {
    cursor: Option<String>,
    offset: usize,
    part: usize,
    digest: Option<[u8; 32]>,
}

struct Batch {
    data: Vec<Value>,
    next: Option<String>,
    digest: [u8; 32],
}

pub(super) struct CodexHistoryPages {
    connection: CatalogConnection,
    thread: SessionId,
    stamp: Value,
    rollout: PathBuf,
    rollout_stamp: RolloutStamp,
    head: Option<[u8; 32]>,
    scope: HistoryCursorScope,
}

impl CodexHistoryPages {
    pub(super) fn open(
        config: CodexConfig,
        workspace: &Path,
        identity: &NativeSessionIdentity,
        limits: HistoryOpenLimits,
    ) -> Result<Self, HistoryPageError> {
        let mut connection =
            CatalogConnection::open(config, workspace, identity.authority.as_deref())
                .map_err(unavailable)?;
        let result = connection
            .request(
                "thread/read",
                json!({"threadId":identity.session_id.0,"includeTurns":false}),
            )
            .map_err(unavailable)?;
        if json_size(&result)? > limits.max_read_bytes() {
            return Err(HistoryPageError::ScanLimit);
        }
        let thread = &result["thread"];
        validate_thread(thread, workspace, Some(&identity.session_id))?;
        let stamp = stamp(thread)?;
        // Only stat the public path under the captured authority; all entries
        // are read through the App Server, never from rollout contents.
        let home = connection.home.canonicalize().map_err(unavailable)?;
        let rollout = thread["path"]
            .as_str()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or(AgentCatalogError::Unsupported)?
            .canonicalize()
            .map_err(unavailable)?;
        if !rollout.starts_with(home) {
            return Err(corrupt("native Codex rollout is outside its captured authority").into());
        }
        let rollout_stamp = rollout_stamp(&rollout).ok_or(HistoryPageError::ResetRequired)?;
        Ok(Self {
            connection,
            thread: identity.session_id.clone(),
            stamp,
            rollout,
            rollout_stamp,
            head: None,
            scope: HistoryCursorScope::new(),
        })
    }

    fn check_stamp(&mut self) -> Result<(), HistoryPageError> {
        let reply = self
            .connection
            .request(
                "thread/read",
                json!({"threadId":self.thread.0,"includeTurns":false}),
            )
            .map_err(unavailable)?;
        if reply["thread"]["id"] != self.thread.0
            || stamp(&reply["thread"])? != self.stamp
            || rollout_stamp(&self.rollout) != Some(self.rollout_stamp)
        {
            return Err(HistoryPageError::ResetRequired);
        }
        Ok(())
    }

    fn batch(
        &mut self,
        cursor: Option<&str>,
        scanned: &mut usize,
        scan_budget: usize,
    ) -> Result<Batch, HistoryPageError> {
        let mut params =
            json!({"threadId":self.thread.0,"sortDirection":"desc","limit":NATIVE_LIMIT});
        if let Some(cursor) = cursor {
            params["cursor"] = json!(cursor);
        }
        let mut reply = self
            .connection
            .request("thread/items/list", params)
            .map_err(unavailable)?;
        let encoded = serde_json::to_vec(&reply).map_err(corrupt)?;
        *scanned = scanned.saturating_add(encoded.len());
        if *scanned > scan_budget {
            return Err(HistoryPageError::ScanLimit);
        }
        let next = match reply.get("nextCursor") {
            Some(Value::Null) => None,
            Some(Value::String(next))
                if !next.is_empty() && next.len() <= 2048 && Some(next.as_str()) != cursor =>
            {
                Some(next.clone())
            }
            _ => return Err(corrupt("invalid native Codex item cursor").into()),
        };
        let data = match reply["data"].take() {
            Value::Array(data)
                if data.len() <= NATIVE_LIMIT && (!data.is_empty() || next.is_none()) =>
            {
                data
            }
            _ => return Err(corrupt("invalid native Codex item page").into()),
        };
        Ok(Batch {
            data,
            next,
            digest: Sha256::digest(&encoded).into(),
        })
    }

    fn read_page(
        &mut self,
        mut pos: Position,
        boundary: Option<&str>,
        target: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let (soft_target, single_max, scan_budget) =
            match (limits.byte_budget(), limits.soft_byte_budget()) {
                (Some((returned, scanned)), _) => (returned, returned, scanned.min(MAX_SCAN_BYTES)),
                (None, Some((target, single_max))) => (target, single_max, MAX_SCAN_BYTES),
                (None, None) => (usize::MAX, usize::MAX, MAX_SCAN_BYTES),
            };
        self.check_stamp()?;
        let mut scanned = 0;
        let head = self.batch(None, &mut scanned, scan_budget)?;
        if self.head.is_some_and(|digest| digest != head.digest) {
            return Err(HistoryPageError::ResetRequired);
        }
        let head_digest = head.digest;
        let mut batch = if pos.cursor.is_none() {
            head
        } else {
            self.batch(pos.cursor.as_deref(), &mut scanned, scan_budget)?
        };
        let mut seen = HashSet::from([pos.cursor.clone()]);
        let mut items = HashSet::new();
        let mut seeking_boundary = boundary.is_some();
        let mut seeking_target = target.is_some();
        let mut entries = Vec::<SessionEntry>::new();
        let mut source_bytes = 0usize;
        for batch_index in 0..MAX_BATCHES {
            if pos.digest.is_some_and(|digest| digest != batch.digest) {
                return Err(HistoryPageError::ResetRequired);
            }
            pos.digest = Some(batch.digest);
            if pos.offset > batch.data.len() {
                return Err(HistoryPageError::InvalidContinuation);
            }
            for (offset, record) in batch.data.iter().enumerate().skip(pos.offset) {
                let mut projection = Projection::from_saved_thread(&json!({"id": self.thread.0}))
                    .map_err(corrupt)?;
                projection.hydrate_page_record(record).map_err(corrupt)?;
                let projected = projection.history(None).map_err(corrupt)?.entries;
                let id = projected
                    .first()
                    .and_then(|entry| entry.meta.id.as_ref())
                    .ok_or_else(|| corrupt("native Codex item did not produce a history entry"))?;
                if !items.insert(id.clone()) {
                    return Err(corrupt("repeated native Codex item while paging").into());
                }
                if pos.part >= projected.len() {
                    return Err(HistoryPageError::InvalidContinuation);
                }
                let record_bytes = json_size(record)?;
                let mut record_counted = false;
                for (part, entry) in projected.into_iter().rev().enumerate().skip(pos.part) {
                    if seeking_boundary {
                        seeking_boundary = entry.meta.id.as_deref() != boundary;
                        continue;
                    }
                    if seeking_target {
                        if entry.meta.id.as_deref() != target {
                            continue;
                        }
                        seeking_target = false;
                    }
                    if let Some(newer) = entries.last_mut() {
                        newer.meta.parent_id = entry.meta.id.clone();
                    }
                    let next_bytes = if record_counted {
                        source_bytes
                    } else {
                        source_bytes.saturating_add(record_bytes)
                    };
                    if next_bytes > single_max && entries.is_empty() {
                        return Err(HistoryPageError::OversizedEntry);
                    }
                    // Keep one lookahead entry for the exact parent across the
                    // boundary. Return a short page before exhausting budgets.
                    if entries.len() == limits.max_entries()
                        || (!entries.is_empty()
                            && (next_bytes > soft_target
                                || batch_index == MAX_BATCHES - 1
                                || scanned > MAX_SCAN_BYTES - MAX_FRAME))
                    {
                        let next = Position {
                            offset,
                            part,
                            ..pos
                        };
                        let payload =
                            serde_json::to_vec(&(next.cursor, next.offset, next.part, next.digest))
                                .map_err(corrupt)?;
                        let continuation = self.scope.continuation(&payload)?;
                        self.check_stamp()?;
                        self.head = Some(head_digest);
                        entries.reverse();
                        let continuity =
                            HistoryPageContinuity::from_mask(&vec![true; entries.len()]);
                        return Ok(HistoryPage::new(
                            entries,
                            Some(continuation),
                            source_bytes,
                            scanned,
                        )
                        .with_continuity(continuity));
                    }
                    if !record_counted {
                        source_bytes = next_bytes;
                        record_counted = true;
                    }
                    entries.push(entry);
                }
                pos.part = 0;
            }
            let Some(next) = batch.next else {
                if seeking_boundary || seeking_target {
                    return Err(HistoryPageError::AnchorNotFound);
                }
                self.check_stamp()?;
                self.head = Some(head_digest);
                entries.reverse();
                let continuity = HistoryPageContinuity::from_mask(&vec![true; entries.len()]);
                return Ok(HistoryPage::new(entries, None, source_bytes, scanned)
                    .with_continuity(continuity));
            };
            pos = Position {
                cursor: Some(next),
                ..Default::default()
            };
            if !seen.insert(pos.cursor.clone()) {
                return Err(corrupt("repeated native Codex continuation").into());
            }
            batch = self.batch(pos.cursor.as_deref(), &mut scanned, scan_budget)?;
        }
        Err(HistoryPageError::ScanLimit)
    }
}

impl HistoryPageSource for CodexHistoryPages {
    fn read(
        &mut self,
        before: Option<&HistoryContinuation>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let pos = match before {
            Some(cursor) => {
                let (cursor, offset, part, digest) =
                    serde_json::from_slice(self.scope.resolve(cursor)?)
                        .map_err(|_| HistoryPageError::InvalidContinuation)?;
                Position {
                    cursor,
                    offset,
                    part,
                    digest,
                }
            }
            None => Position::default(),
        };
        self.read_page(pos, None, None, limits)
    }

    fn read_bookmark(
        &mut self,
        entry: &str,
        boundary: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        self.read_page(Position::default(), boundary, Some(entry), limits)
    }

    fn read_tail_before(
        &mut self,
        anchor: &str,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        self.read_page(Position::default(), Some(anchor), None, limits)
    }
}

fn stamp(thread: &Value) -> Result<Value, HistoryPageError> {
    if thread["updatedAt"].as_i64().is_none() {
        return Err(corrupt("native Codex thread has no update timestamp").into());
    }
    Ok(json!([
        thread["updatedAt"],
        thread["cwd"],
        thread["ephemeral"],
        thread["status"],
        thread["path"]
    ]))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RolloutStamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn rollout_stamp(path: &Path) -> Option<RolloutStamp> {
    let meta = path.symlink_metadata().ok()?;
    meta.is_file().then(|| RolloutStamp {
        device: meta.dev(),
        inode: meta.ino(),
        size: meta.len(),
        modified: (meta.mtime(), meta.mtime_nsec()),
        changed: (meta.ctime(), meta.ctime_nsec()),
    })
}

fn json_size(value: &Value) -> Result<usize, HistoryPageError> {
    Ok(serde_json::to_vec(value).map_err(corrupt)?.len())
}
