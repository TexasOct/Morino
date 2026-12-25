//! Disposable `redb`-backed append-only indexed store for confirmed runtime
//! history.
//!
//! Each `(SessionId, NativeSessionRef)` owns one `<digest>.redb` database with
//! three tables:
//! - `meta`: serialized [`DurableHistoryMeta`] under `"meta"`
//! - `entries`: monotonic `u64` sequence key -> serialized entry record
//! - `id_index`: native entry ID `&str` -> `u64` sequence key
//!
//! Pure appends preserve `epoch` in O(k log N), same-epoch rewinds remove
//! `seq >= retire_from_seq` while keeping `epoch`, and full replacements bump
//! `epoch` inside one write transaction so older cursors fail cleanly with
//! [`DurablePageOutcome::ResetRequired`].

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::SystemTime,
};

use morino_agent_protocol::{HistoryPageLimits, NativeSessionRef};
use morino_api::{BackendError, ErrorCode};
use morino_domain::{
    HistoryCursor, SessionId,
    session::{
        history::{CanonicalEntryKind, EntryMeta, HistoryRaw},
        reading::{HistoryPageBudgetMode, HistoryPageDirection},
    },
};
use redb::{ReadableDatabase, ReadableTable, TableDefinition, TableError};
use serde::{Deserialize, Serialize};

use super::SplitStorePaths;

pub const DURABLE_HISTORY_DIR_NAME: &str = "runtime-history-store";
pub const DURABLE_HISTORY_SCHEMA_VERSION: u32 = 1;
pub const MAX_DURABLE_HISTORY_ENTRIES: usize = 256_000;
pub const MAX_DURABLE_HISTORY_FILES: usize = 64;
pub const DEFAULT_SOFT_PAGE_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_SINGLE_ENTRY_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_WHOLE_TURN_EXTRA_ENTRIES: usize = 64;

const META_KEY: &str = "meta";
const META_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");
const ENTRIES_TABLE: TableDefinition<u64, &[u8]> = TableDefinition::new("entries");
const ID_INDEX_TABLE: TableDefinition<&str, u64> = TableDefinition::new("id_index");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DurableHistoryMeta {
    pub version: u32,
    pub session_id: SessionId,
    pub locator: NativeSessionRef,
    pub epoch: u64,
    pub source_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaf_id: Option<String>,
    pub first_seq: u64,
    pub through_seq: u64,
    pub entry_count: usize,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub struct DurablePageQuery {
    pub expected_epoch: Option<u64>,
    pub direction: HistoryPageDirection,
    pub cursor_seq: Option<u64>,
    pub max_entries: usize,
    pub budget_mode: HistoryPageBudgetMode,
    pub max_source_bytes: usize,
    pub max_scanned_bytes: usize,
    pub whole_turns: bool,
}

impl DurablePageQuery {
    pub fn tail(max_entries: usize) -> Self {
        Self {
            expected_epoch: None,
            direction: HistoryPageDirection::Tail,
            cursor_seq: None,
            max_entries,
            budget_mode: HistoryPageBudgetMode::SoftScroll,
            max_source_bytes: DEFAULT_SOFT_PAGE_BYTES,
            max_scanned_bytes: DEFAULT_SINGLE_ENTRY_MAX_BYTES,
            whole_turns: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DurablePageResult {
    pub epoch: u64,
    pub entries: Vec<EntryMeta>,
    pub first_seq: Option<u64>,
    pub last_seq: Option<u64>,
    pub has_older: bool,
    pub has_newer: bool,
    pub source_bytes: usize,
    pub scanned_bytes: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DurablePageOutcome {
    Page(DurablePageResult),
    Missing,
    ResetRequired,
    AnchorNotFound,
    OversizedEntry,
    ScanLimit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DurableTailWindow {
    pub meta: DurableHistoryMeta,
    pub entries: Vec<EntryMeta>,
    pub first_seq: Option<u64>,
    pub omitted_entries: usize,
}

#[derive(Serialize, Deserialize)]
struct StoredEntryRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timestamp: Option<String>,
    raw: HistoryRaw,
    #[serde(default)]
    canonical_kind: CanonicalEntryKind,
    #[serde(default)]
    turn_start: bool,
    #[serde(default)]
    source_bytes: usize,
}

fn entry_is_turn_start(meta: &EntryMeta) -> bool {
    let raw = meta.raw.value();
    raw.get("role").and_then(|v| v.as_str()) == Some("user")
        || raw
            .get("message")
            .and_then(|m| m.get("role"))
            .and_then(|v| v.as_str())
            == Some("user")
}

impl StoredEntryRecord {
    fn from_meta(meta: &EntryMeta) -> (Self, Vec<u8>) {
        let source_bytes = meta.raw.value().to_string().len();
        let record = Self {
            id: meta.id.clone(),
            parent_id: meta.parent_id.clone(),
            timestamp: meta.timestamp.clone(),
            raw: meta.raw.clone(),
            canonical_kind: meta.canonical_kind,
            turn_start: entry_is_turn_start(meta),
            source_bytes,
        };
        let encoded = serde_json::to_vec(&record).unwrap_or_default();
        (record, encoded)
    }

    fn into_meta(self) -> EntryMeta {
        let mut meta = EntryMeta::new(self.id, self.parent_id, self.timestamp, self.raw);
        meta.canonical_kind = self.canonical_kind;
        meta
    }
}

#[derive(Clone, Debug)]
pub struct DurableHistoryStore {
    root: PathBuf,
    max_files: usize,
}

impl DurableHistoryStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_max_files(root, MAX_DURABLE_HISTORY_FILES)
    }

    fn with_max_files(root: impl Into<PathBuf>, max_files: usize) -> Self {
        Self {
            root: root.into(),
            max_files,
        }
    }

    pub fn for_split_store(paths: &SplitStorePaths) -> Self {
        Self::new(
            paths
                .durable_history_dir()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| paths.root().join(DURABLE_HISTORY_DIR_NAME)),
        )
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn entry_path(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
    ) -> Result<PathBuf, BackendError> {
        let key_bytes = serde_json::to_vec(&(&session_id.0, locator))
            .map_err(|error| BackendError::new(ErrorCode::InvalidInput, error.to_string()))?;
        let digest = super::hex_digest(&key_bytes);
        Ok(self.root.join(format!("{digest}.redb")))
    }

    pub fn exists(&self, session_id: &SessionId, locator: &NativeSessionRef) -> bool {
        self.entry_path(session_id, locator)
            .is_ok_and(|path| path.is_file())
    }

    pub fn remove(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
    ) -> Result<(), BackendError> {
        let path = self.entry_path(session_id, locator)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BackendError::new(ErrorCode::WriteFailed, error.to_string())),
        }
    }

    /// Best-effort advisory metadata read. Corrupt or mismatched files are
    /// treated as absent (`Ok(None)`).
    pub fn read_meta(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
    ) -> Result<Option<DurableHistoryMeta>, BackendError> {
        let path = self.entry_path(session_id, locator)?;
        let Ok(Some(db)) = super::base::kv::open_existing(&path) else {
            return Ok(None);
        };
        let Ok(read_txn) = db.begin_read() else {
            return Ok(None);
        };
        Ok(read_checked_meta(&read_txn, session_id, locator))
    }

    /// Replace the entire stored history in one write transaction, bumping
    /// `epoch` so older cursors fail cleanly with `ResetRequired`.
    pub fn replace_full(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
        source_epoch: u64,
        leaf_id: Option<String>,
        entries: &[EntryMeta],
        truncated: bool,
    ) -> Result<DurableHistoryMeta, BackendError> {
        super::base::private_directory(&self.root)
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        super::base::verify_private_directory(&self.root)
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        let path = self.entry_path(session_id, locator)?;

        let db = match super::base::kv::open_or_create(&path) {
            Ok(db) => db,
            Err(_) => {
                // Disposable store: recover from corrupt file by recreating once.
                let _ = fs::remove_file(&path);
                super::base::kv::open_or_create(&path)
                    .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?
            }
        };

        let start = entries.len().saturating_sub(MAX_DURABLE_HISTORY_ENTRIES);
        let slice = &entries[start..];
        let final_truncated =
            truncated || start > 0 || slice.first().is_some_and(|meta| meta.parent_id.is_some());

        let write_txn = db
            .begin_write()
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        let prev_epoch = read_existing_epoch(&write_txn);
        let new_epoch = prev_epoch.saturating_add(1);

        let _ = write_txn.delete_table(ENTRIES_TABLE);
        let _ = write_txn.delete_table(ID_INDEX_TABLE);

        let mut first_seq = 0u64;
        let mut through_seq = 0u64;
        {
            let mut entries_table = write_txn
                .open_table(ENTRIES_TABLE)
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
            let mut id_table = write_txn
                .open_table(ID_INDEX_TABLE)
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
            for (offset, meta) in slice.iter().enumerate() {
                let seq = (offset as u64).saturating_add(1);
                if first_seq == 0 {
                    first_seq = seq;
                }
                through_seq = seq;
                let (_, encoded) = StoredEntryRecord::from_meta(meta);
                entries_table
                    .insert(seq, encoded.as_slice())
                    .map_err(|error| {
                        BackendError::new(ErrorCode::WriteFailed, error.to_string())
                    })?;
                if let Some(id) = meta.id.as_deref().filter(|id| !id.is_empty()) {
                    id_table.insert(id, seq).map_err(|error| {
                        BackendError::new(ErrorCode::WriteFailed, error.to_string())
                    })?;
                }
            }
        }

        let meta = DurableHistoryMeta {
            version: DURABLE_HISTORY_SCHEMA_VERSION,
            session_id: session_id.clone(),
            locator: locator.clone(),
            epoch: new_epoch,
            source_epoch,
            leaf_id,
            first_seq,
            through_seq,
            entry_count: slice.len(),
            truncated: final_truncated,
        };
        let meta_bytes = serde_json::to_vec(&meta)
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        {
            let mut meta_table = write_txn
                .open_table(META_TABLE)
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
            meta_table
                .insert(META_KEY, meta_bytes.as_slice())
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        }
        write_txn
            .commit()
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        drop(db);
        prune_oldest(&self.root, self.max_files, &path);
        Ok(meta)
    }

    /// Append confirmed suffix entries in O(k log N), preserving `epoch`.
    /// Returns `Ok(None)` if the database is absent or `expected_epoch` does
    /// not match so the caller can fall back to `replace_full`.
    pub fn append_committed(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
        expected_epoch: Option<u64>,
        source_epoch: u64,
        leaf_id: Option<String>,
        entries: &[EntryMeta],
    ) -> Result<Option<DurableHistoryMeta>, BackendError> {
        let path = self.entry_path(session_id, locator)?;
        let Ok(Some(db)) = super::base::kv::open_existing(&path) else {
            return Ok(None);
        };
        let write_txn = db
            .begin_write()
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        let mut meta = match read_meta_in_write_txn(&write_txn, session_id, locator) {
            Some(meta) => meta,
            None => {
                let _ = write_txn.abort();
                return Ok(None);
            }
        };
        if let Some(expected) = expected_epoch
            && meta.epoch != expected
        {
            let _ = write_txn.abort();
            return Ok(None);
        }
        if meta.entry_count.saturating_add(entries.len()) > MAX_DURABLE_HISTORY_ENTRIES {
            let _ = write_txn.abort();
            return Ok(None);
        }
        {
            let mut entries_table = write_txn
                .open_table(ENTRIES_TABLE)
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
            let mut id_table = write_txn
                .open_table(ID_INDEX_TABLE)
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
            for entry in entries {
                if let Some(id) = entry.id.as_deref().filter(|id| !id.is_empty())
                    && id_table
                        .get(id)
                        .map_err(|error| {
                            BackendError::new(ErrorCode::WriteFailed, error.to_string())
                        })?
                        .is_some()
                {
                    continue;
                }
                let seq = meta.through_seq.saturating_add(1);
                if meta.first_seq == 0 {
                    meta.first_seq = seq;
                }
                meta.through_seq = seq;
                meta.entry_count = meta.entry_count.saturating_add(1);
                let (_, encoded) = StoredEntryRecord::from_meta(entry);
                entries_table
                    .insert(seq, encoded.as_slice())
                    .map_err(|error| {
                        BackendError::new(ErrorCode::WriteFailed, error.to_string())
                    })?;
                if let Some(id) = entry.id.as_deref().filter(|id| !id.is_empty()) {
                    id_table.insert(id, seq).map_err(|error| {
                        BackendError::new(ErrorCode::WriteFailed, error.to_string())
                    })?;
                }
            }
        }
        if source_epoch > meta.source_epoch {
            meta.source_epoch = source_epoch;
        }
        if leaf_id.is_some() {
            meta.leaf_id = leaf_id;
        }
        let meta_bytes = serde_json::to_vec(&meta)
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        {
            let mut meta_table = write_txn
                .open_table(META_TABLE)
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
            meta_table
                .insert(META_KEY, meta_bytes.as_slice())
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        }
        write_txn
            .commit()
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        Ok(Some(meta))
    }

    /// Same-epoch rewind: delete entries with `seq >= retire_from_seq` while
    /// preserving `epoch`.
    pub fn rewind(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
        expected_epoch: u64,
        retire_from_seq: u64,
        leaf_id: Option<String>,
    ) -> Result<Option<DurableHistoryMeta>, BackendError> {
        let path = self.entry_path(session_id, locator)?;
        let Ok(Some(db)) = super::base::kv::open_existing(&path) else {
            return Ok(None);
        };
        let write_txn = db
            .begin_write()
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        let mut meta = match read_meta_in_write_txn(&write_txn, session_id, locator) {
            Some(meta) if meta.epoch == expected_epoch => meta,
            _ => {
                let _ = write_txn.abort();
                return Ok(None);
            }
        };
        {
            let mut entries_table = write_txn
                .open_table(ENTRIES_TABLE)
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
            let mut id_table = write_txn
                .open_table(ID_INDEX_TABLE)
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
            let to_remove: Vec<(u64, Option<String>)> = {
                let iter = entries_table.range(retire_from_seq..).map_err(|error| {
                    BackendError::new(ErrorCode::WriteFailed, error.to_string())
                })?;
                let mut rows = Vec::new();
                for item in iter {
                    let (key, value) = item.map_err(|error| {
                        BackendError::new(ErrorCode::WriteFailed, error.to_string())
                    })?;
                    let id = serde_json::from_slice::<StoredEntryRecord>(value.value())
                        .ok()
                        .and_then(|record| record.id);
                    rows.push((key.value(), id));
                }
                rows
            };
            for (seq, id) in to_remove {
                entries_table.remove(seq).map_err(|error| {
                    BackendError::new(ErrorCode::WriteFailed, error.to_string())
                })?;
                if let Some(id) = id.as_deref().filter(|id| !id.is_empty()) {
                    let _ = id_table.remove(id);
                }
                meta.entry_count = meta.entry_count.saturating_sub(1);
            }
            if let Some(last) = entries_table
                .last()
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?
            {
                meta.through_seq = last.0.value();
                if let Some(first) = entries_table
                    .first()
                    .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?
                {
                    meta.first_seq = first.0.value();
                }
            } else {
                meta.first_seq = 0;
                meta.through_seq = 0;
            }
        }
        meta.leaf_id = leaf_id;
        let meta_bytes = serde_json::to_vec(&meta)
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        {
            let mut meta_table = write_txn
                .open_table(META_TABLE)
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
            meta_table
                .insert(META_KEY, meta_bytes.as_slice())
                .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        }
        write_txn
            .commit()
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        Ok(Some(meta))
    }

    /// Cold-start bounded tail read returning at most `max_entries` newest entries.
    pub fn read_tail_window(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
        max_entries: usize,
    ) -> Result<Option<DurableTailWindow>, BackendError> {
        if max_entries == 0 {
            return Ok(None);
        }
        let path = self.entry_path(session_id, locator)?;
        let Ok(Some(db)) = super::base::kv::open_existing(&path) else {
            return Ok(None);
        };
        let Ok(read_txn) = db.begin_read() else {
            return Ok(None);
        };
        let Some(meta) = read_checked_meta(&read_txn, session_id, locator) else {
            return Ok(None);
        };
        let entries_table = match read_txn.open_table(ENTRIES_TABLE) {
            Ok(table) => table,
            Err(TableError::TableDoesNotExist(_)) => {
                return Ok(Some(DurableTailWindow {
                    meta,
                    entries: Vec::new(),
                    first_seq: None,
                    omitted_entries: 0,
                }));
            }
            Err(_) => return Ok(None),
        };
        let mut rows = Vec::new();
        let mut first_seq = None;
        let Ok(iter) = entries_table.iter() else {
            return Ok(None);
        };
        for item in iter.rev().take(max_entries) {
            let Ok((key, value)) = item else {
                return Ok(None);
            };
            let Ok(record) = serde_json::from_slice::<StoredEntryRecord>(value.value()) else {
                return Ok(None);
            };
            first_seq = Some(key.value());
            rows.push(record.into_meta());
        }
        rows.reverse();
        let omitted_entries = meta.entry_count.saturating_sub(rows.len());
        Ok(Some(DurableTailWindow {
            meta,
            entries: rows,
            first_seq,
            omitted_entries,
        }))
    }

    /// Bounded page read supporting `Tail`, `Before`, `After`, `SoftScroll` vs
    /// `Strict` byte budgets, and `whole_turns` walkback.
    pub fn read_page(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
        query: &DurablePageQuery,
    ) -> Result<DurablePageOutcome, BackendError> {
        if query.max_entries == 0 {
            return Ok(DurablePageOutcome::Missing);
        }
        let path = self.entry_path(session_id, locator)?;
        let Ok(Some(db)) = super::base::kv::open_existing(&path) else {
            return Ok(DurablePageOutcome::Missing);
        };
        let Ok(read_txn) = db.begin_read() else {
            return Ok(DurablePageOutcome::Missing);
        };
        let Some(meta) = read_checked_meta(&read_txn, session_id, locator) else {
            return Ok(DurablePageOutcome::Missing);
        };
        if let Some(expected) = query.expected_epoch
            && meta.epoch != expected
        {
            return Ok(DurablePageOutcome::ResetRequired);
        }
        let entries_table = match read_txn.open_table(ENTRIES_TABLE) {
            Ok(table) => table,
            Err(TableError::TableDoesNotExist(_)) => {
                return Ok(DurablePageOutcome::Page(DurablePageResult {
                    epoch: meta.epoch,
                    entries: Vec::new(),
                    first_seq: None,
                    last_seq: None,
                    has_older: false,
                    has_newer: false,
                    source_bytes: 0,
                    scanned_bytes: 0,
                    truncated: meta.truncated,
                }));
            }
            Err(_) => return Ok(DurablePageOutcome::Missing),
        };
        read_page_from_table(&entries_table, &meta, query)
    }

    /// O(log N) bookmark read anchored on a native entry ID.
    #[allow(clippy::too_many_arguments)]
    pub fn read_bookmark(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
        expected_epoch: Option<u64>,
        entry_id: &str,
        boundary_id: Option<&str>,
        max_entries: usize,
        budget_mode: HistoryPageBudgetMode,
        max_source_bytes: usize,
        max_scanned_bytes: usize,
        whole_turns: bool,
    ) -> Result<DurablePageOutcome, BackendError> {
        if max_entries == 0 {
            return Ok(DurablePageOutcome::Missing);
        }
        let path = self.entry_path(session_id, locator)?;
        let Ok(Some(db)) = super::base::kv::open_existing(&path) else {
            return Ok(DurablePageOutcome::Missing);
        };
        let Ok(read_txn) = db.begin_read() else {
            return Ok(DurablePageOutcome::Missing);
        };
        let Some(meta) = read_checked_meta(&read_txn, session_id, locator) else {
            return Ok(DurablePageOutcome::Missing);
        };
        if let Some(expected) = expected_epoch
            && meta.epoch != expected
        {
            return Ok(DurablePageOutcome::ResetRequired);
        }
        let id_table = match read_txn.open_table(ID_INDEX_TABLE) {
            Ok(table) => table,
            Err(_) => return Ok(DurablePageOutcome::AnchorNotFound),
        };
        let Ok(Some(target_guard)) = id_table.get(entry_id) else {
            return Ok(DurablePageOutcome::AnchorNotFound);
        };
        let target_seq = target_guard.value();
        let cursor_seq = if let Some(boundary) = boundary_id {
            let Ok(Some(boundary_guard)) = id_table.get(boundary) else {
                return Ok(DurablePageOutcome::AnchorNotFound);
            };
            let boundary_seq = boundary_guard.value();
            if target_seq >= boundary_seq {
                return Ok(DurablePageOutcome::AnchorNotFound);
            }
            Some(boundary_seq)
        } else {
            None
        };
        let entries_table = match read_txn.open_table(ENTRIES_TABLE) {
            Ok(table) => table,
            Err(_) => return Ok(DurablePageOutcome::Missing),
        };
        let query = DurablePageQuery {
            expected_epoch: Some(meta.epoch),
            direction: if cursor_seq.is_some() {
                HistoryPageDirection::Before
            } else {
                HistoryPageDirection::Tail
            },
            cursor_seq,
            max_entries,
            budget_mode,
            max_source_bytes,
            max_scanned_bytes,
            whole_turns,
        };
        let outcome = read_page_from_table(&entries_table, &meta, &query)?;
        match outcome {
            DurablePageOutcome::Page(page)
                if page.first_seq.is_some_and(|first| target_seq < first) =>
            {
                // Ensure the target entry itself is included when possible by
                // centering a backward page ending right after `target_seq`.
                let anchored_query = DurablePageQuery {
                    expected_epoch: Some(meta.epoch),
                    direction: HistoryPageDirection::Before,
                    cursor_seq: Some(target_seq.saturating_add(1)),
                    max_entries,
                    budget_mode,
                    max_source_bytes,
                    max_scanned_bytes,
                    whole_turns,
                };
                read_page_from_table(&entries_table, &meta, &anchored_query)
            }
            other => Ok(other),
        }
    }

    /// Resolve an entry ID to its [`HistoryCursor`] in O(log N).
    pub fn locate_entry(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
        entry_id: &str,
    ) -> Result<Option<HistoryCursor>, BackendError> {
        let path = self.entry_path(session_id, locator)?;
        let Ok(Some(db)) = super::base::kv::open_existing(&path) else {
            return Ok(None);
        };
        let Ok(read_txn) = db.begin_read() else {
            return Ok(None);
        };
        let Some(meta) = read_checked_meta(&read_txn, session_id, locator) else {
            return Ok(None);
        };
        let Ok(id_table) = read_txn.open_table(ID_INDEX_TABLE) else {
            return Ok(None);
        };
        let Ok(Some(seq)) = id_table.get(entry_id) else {
            return Ok(None);
        };
        Ok(Some(HistoryCursor::new(meta.epoch, seq.value())))
    }

    /// Return the native entry ID immediately preceding `before_seq` in O(log N).
    pub fn prev_entry_id(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
        before_seq: u64,
    ) -> Result<Option<String>, BackendError> {
        if before_seq <= 1 {
            return Ok(None);
        }
        let path = self.entry_path(session_id, locator)?;
        let Ok(Some(db)) = super::base::kv::open_existing(&path) else {
            return Ok(None);
        };
        let Ok(read_txn) = db.begin_read() else {
            return Ok(None);
        };
        if read_checked_meta(&read_txn, session_id, locator).is_none() {
            return Ok(None);
        }
        let Ok(entries_table) = read_txn.open_table(ENTRIES_TABLE) else {
            return Ok(None);
        };
        let Ok(mut range) = entries_table.range(..before_seq) else {
            return Ok(None);
        };
        let Some(Ok((_, value))) = range.next_back() else {
            return Ok(None);
        };
        Ok(serde_json::from_slice::<StoredEntryRecord>(value.value())
            .ok()
            .and_then(|record| record.id))
    }
}

fn read_page_from_table(
    entries_table: &redb::ReadOnlyTable<u64, &[u8]>,
    meta: &DurableHistoryMeta,
    query: &DurablePageQuery,
) -> Result<DurablePageOutcome, BackendError> {
    let mut source_bytes = 0usize;
    let mut scanned_bytes = 0usize;
    let mut collected: Vec<(u64, StoredEntryRecord)> = Vec::new();
    let hard_cap = match query.budget_mode {
        HistoryPageBudgetMode::SoftScroll => DEFAULT_SINGLE_ENTRY_MAX_BYTES,
        HistoryPageBudgetMode::Strict => query.max_source_bytes,
    };

    match query.direction {
        HistoryPageDirection::Tail | HistoryPageDirection::Before => {
            let iter = match (query.direction, query.cursor_seq) {
                (HistoryPageDirection::Before, Some(end_exclusive)) => {
                    let Ok(range) = entries_table.range(..end_exclusive) else {
                        return Ok(DurablePageOutcome::Missing);
                    };
                    range
                }
                _ => {
                    let Ok(range) = entries_table.range(..) else {
                        return Ok(DurablePageOutcome::Missing);
                    };
                    range
                }
            };
            let mut stopped_on_budget = false;
            for item in iter.rev() {
                if collected.len() >= query.max_entries {
                    break;
                }
                let Ok((key, value)) = item else {
                    return Ok(DurablePageOutcome::Missing);
                };
                let Ok(record) = serde_json::from_slice::<StoredEntryRecord>(value.value()) else {
                    return Ok(DurablePageOutcome::Missing);
                };
                let entry_bytes = record.source_bytes.max(1);
                let next_source = source_bytes.saturating_add(entry_bytes);
                if collected.is_empty() && entry_bytes > hard_cap {
                    return Ok(DurablePageOutcome::OversizedEntry);
                }
                let next_scanned = scanned_bytes.saturating_add(entry_bytes);
                if query.budget_mode == HistoryPageBudgetMode::Strict
                    && next_scanned > query.max_scanned_bytes
                {
                    if collected.is_empty() {
                        return Ok(DurablePageOutcome::ScanLimit);
                    }
                    stopped_on_budget = true;
                    break;
                }
                if !collected.is_empty() && next_source > query.max_source_bytes {
                    stopped_on_budget = true;
                    break;
                }
                source_bytes = next_source;
                scanned_bytes = next_scanned;
                collected.push((key.value(), record));
            }
            // Optional whole-turn walkback when we hit the entry limit before
            // reaching a user turn boundary.
            if query.whole_turns
                && !stopped_on_budget
                && let Some((oldest_seq, oldest_rec)) = collected.last()
                && !oldest_rec.turn_start
            {
                let walkback_seq = *oldest_seq;
                let mut extra = Vec::new();
                let mut extra_source = 0usize;
                let mut extra_scanned = 0usize;
                let walkback_limit = MAX_WHOLE_TURN_EXTRA_ENTRIES
                    .min(HistoryPageLimits::MAX_ENTRIES.saturating_sub(collected.len()));
                if walkback_limit > 0
                    && let Ok(range) = entries_table.range(..walkback_seq)
                {
                    for item in range.rev().take(walkback_limit) {
                        let Ok((key, value)) = item else {
                            break;
                        };
                        let Ok(record) = serde_json::from_slice::<StoredEntryRecord>(value.value())
                        else {
                            break;
                        };
                        let entry_bytes = record.source_bytes.max(1);
                        let next_scanned = scanned_bytes
                            .saturating_add(extra_scanned)
                            .saturating_add(entry_bytes);
                        let next_source = source_bytes
                            .saturating_add(extra_source)
                            .saturating_add(entry_bytes);
                        if (query.budget_mode == HistoryPageBudgetMode::Strict
                            && next_scanned > query.max_scanned_bytes)
                            || next_source > query.max_source_bytes
                        {
                            extra.clear();
                            break;
                        }
                        let is_turn_start = record.turn_start;
                        extra_source = extra_source.saturating_add(entry_bytes);
                        extra_scanned = extra_scanned.saturating_add(entry_bytes);
                        extra.push((key.value(), record));
                        if is_turn_start {
                            source_bytes = source_bytes.saturating_add(extra_source);
                            scanned_bytes = scanned_bytes.saturating_add(extra_scanned);
                            collected.append(&mut extra);
                            break;
                        }
                    }
                }
            }
            collected.reverse();
        }
        HistoryPageDirection::After => {
            let start_inclusive = query.cursor_seq.unwrap_or(0).saturating_add(1);
            let Ok(range) = entries_table.range(start_inclusive..) else {
                return Ok(DurablePageOutcome::Missing);
            };
            for item in range {
                if collected.len() >= query.max_entries {
                    break;
                }
                let Ok((key, value)) = item else {
                    return Ok(DurablePageOutcome::Missing);
                };
                let Ok(record) = serde_json::from_slice::<StoredEntryRecord>(value.value()) else {
                    return Ok(DurablePageOutcome::Missing);
                };
                let entry_bytes = record.source_bytes.max(1);
                let next_scanned = scanned_bytes.saturating_add(entry_bytes);
                if query.budget_mode == HistoryPageBudgetMode::Strict
                    && next_scanned > query.max_scanned_bytes
                {
                    if collected.is_empty() {
                        return Ok(DurablePageOutcome::ScanLimit);
                    }
                    break;
                }
                let next_source = source_bytes.saturating_add(entry_bytes);
                if collected.is_empty() {
                    if entry_bytes > hard_cap {
                        return Ok(DurablePageOutcome::OversizedEntry);
                    }
                } else if next_source > query.max_source_bytes {
                    break;
                }
                source_bytes = next_source;
                scanned_bytes = next_scanned;
                collected.push((key.value(), record));
            }
        }
    }

    let first_seq = collected.first().map(|(seq, _)| *seq);
    let last_seq = collected.last().map(|(seq, _)| *seq);
    let has_older = first_seq.is_some_and(|first| meta.first_seq != 0 && first > meta.first_seq);
    let has_newer = last_seq.is_some_and(|last| last < meta.through_seq);
    let entries = collected
        .into_iter()
        .map(|(_, record)| record.into_meta())
        .collect();
    Ok(DurablePageOutcome::Page(DurablePageResult {
        epoch: meta.epoch,
        entries,
        first_seq,
        last_seq,
        has_older,
        has_newer,
        source_bytes,
        scanned_bytes,
        truncated: meta.truncated,
    }))
}

fn read_checked_meta(
    read_txn: &redb::ReadTransaction,
    session_id: &SessionId,
    locator: &NativeSessionRef,
) -> Option<DurableHistoryMeta> {
    let table = read_txn.open_table(META_TABLE).ok()?;
    let guard = table.get(META_KEY).ok()??;
    let meta: DurableHistoryMeta = serde_json::from_slice(guard.value()).ok()?;
    if meta.version != DURABLE_HISTORY_SCHEMA_VERSION
        || meta.session_id != *session_id
        || meta.locator != *locator
    {
        return None;
    }
    Some(meta)
}

fn read_meta_in_write_txn(
    write_txn: &redb::WriteTransaction,
    session_id: &SessionId,
    locator: &NativeSessionRef,
) -> Option<DurableHistoryMeta> {
    let table = write_txn.open_table(META_TABLE).ok()?;
    let guard = table.get(META_KEY).ok()??;
    let meta: DurableHistoryMeta = serde_json::from_slice(guard.value()).ok()?;
    if meta.version != DURABLE_HISTORY_SCHEMA_VERSION
        || meta.session_id != *session_id
        || meta.locator != *locator
    {
        return None;
    }
    Some(meta)
}

fn read_existing_epoch(write_txn: &redb::WriteTransaction) -> u64 {
    let Ok(table) = write_txn.open_table(META_TABLE) else {
        return 0;
    };
    let Ok(Some(guard)) = table.get(META_KEY) else {
        return 0;
    };
    serde_json::from_slice::<DurableHistoryMeta>(guard.value()).map_or(0, |meta| meta.epoch)
}

fn prune_oldest(root: &Path, max_files: usize, keep: &Path) {
    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = read_dir
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("redb") {
                return None;
            }
            let meta = fs::symlink_metadata(&path).ok()?;
            if !meta.is_file() || meta.file_type().is_symlink() {
                return None;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((modified, path))
        })
        .collect();
    if files.len() <= max_files {
        return;
    }
    files.sort_by_key(|(modified, path)| (*modified, path.clone()));
    let excess = files.len().saturating_sub(max_files);
    let mut removed = 0usize;
    for (_, path) in files {
        if removed >= excess {
            break;
        }
        if path == keep {
            continue;
        }
        if fs::remove_file(path).is_ok() {
            removed += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    fn sample_meta(id: &str, parent: Option<&str>, text: &str) -> EntryMeta {
        let mut meta = EntryMeta::new(
            Some(id.to_owned()),
            parent.map(str::to_owned),
            Some("2026-12-20T00:00:00Z".into()),
            HistoryRaw::compact(json!({"text": text})),
        );
        meta.canonical_kind = CanonicalEntryKind::Message;
        meta
    }

    fn locator(id: &str) -> NativeSessionRef {
        NativeSessionRef::opaque("test-acp", id)
    }

    #[test]
    fn replace_append_rewind_and_epoch_fencing() {
        let dir = tempdir().unwrap();
        let store = DurableHistoryStore::new(dir.path().join("durable"));
        let session = SessionId::new("s-1");
        let loc = locator("n-1");

        let entries: Vec<EntryMeta> = (0..5)
            .map(|i| {
                let parent = (i > 0).then(|| format!("e-{}", i - 1));
                sample_meta(&format!("e-{i}"), parent.as_deref(), "body")
            })
            .collect();
        let meta = store
            .replace_full(&session, &loc, 1, Some("e-4".into()), &entries, false)
            .unwrap();
        assert_eq!(meta.epoch, 1);
        assert_eq!(meta.entry_count, 5);
        assert_eq!((meta.first_seq, meta.through_seq), (1, 5));

        let extra = vec![
            sample_meta("e-4", Some("e-3"), "dup"),
            sample_meta("e-5", Some("e-4"), "new-5"),
            sample_meta("e-6", Some("e-5"), "new-6"),
        ];
        let appended = store
            .append_committed(&session, &loc, Some(1), 2, Some("e-6".into()), &extra)
            .unwrap()
            .unwrap();
        assert_eq!(appended.epoch, 1);
        assert_eq!(appended.entry_count, 7);
        assert_eq!(appended.through_seq, 7);
        assert_eq!(appended.leaf_id.as_deref(), Some("e-6"));

        let after_query = DurablePageQuery {
            expected_epoch: Some(1),
            direction: HistoryPageDirection::After,
            cursor_seq: Some(4),
            max_entries: 10,
            budget_mode: HistoryPageBudgetMode::SoftScroll,
            max_source_bytes: DEFAULT_SOFT_PAGE_BYTES,
            max_scanned_bytes: DEFAULT_SINGLE_ENTRY_MAX_BYTES,
            whole_turns: false,
        };
        match store.read_page(&session, &loc, &after_query).unwrap() {
            DurablePageOutcome::Page(page) => {
                let ids: Vec<_> = page
                    .entries
                    .iter()
                    .filter_map(|e| e.id.as_deref())
                    .collect();
                assert_eq!(ids, vec!["e-4", "e-5", "e-6"]);
                assert!(page.has_older);
                assert!(!page.has_newer);
            }
            other => panic!("expected page, got {other:?}"),
        }

        let rewound = store
            .rewind(&session, &loc, 1, 6, Some("e-4".into()))
            .unwrap()
            .unwrap();
        assert_eq!(rewound.epoch, 1);
        assert_eq!(rewound.entry_count, 5);
        assert_eq!(rewound.through_seq, 5);
        assert_eq!(store.locate_entry(&session, &loc, "e-6").unwrap(), None);

        let replaced = store
            .replace_full(&session, &loc, 3, Some("e-0".into()), &entries[..1], false)
            .unwrap();
        assert_eq!(replaced.epoch, 2);
        assert!(matches!(
            store.read_page(&session, &loc, &after_query).unwrap(),
            DurablePageOutcome::ResetRequired
        ));
    }

    #[test]
    fn whole_turns_soft_scroll_and_strict_budgets() {
        let dir = tempdir().unwrap();
        let store = DurableHistoryStore::new(dir.path().join("durable"));
        let session = SessionId::new("s-2");
        let loc = locator("n-2");

        let user_meta = |id: &str, parent: Option<&str>, text: &str| {
            let mut meta = EntryMeta::new(
                Some(id.to_owned()),
                parent.map(str::to_owned),
                Some("2026-12-20T00:00:00Z".into()),
                HistoryRaw::compact(json!({"role": "user", "text": text})),
            );
            meta.canonical_kind = CanonicalEntryKind::Message;
            meta
        };
        let entries = vec![
            user_meta("e-0", None, "u0"),
            sample_meta("e-1", Some("e-0"), "a0"),
            sample_meta("e-2", Some("e-1"), "t0"),
            user_meta("e-3", Some("e-2"), "u1"),
            sample_meta("e-4", Some("e-3"), "a1"),
        ];
        store
            .replace_full(&session, &loc, 1, Some("e-4".into()), &entries, false)
            .unwrap();

        let tail_query = DurablePageQuery {
            expected_epoch: Some(1),
            direction: HistoryPageDirection::Tail,
            cursor_seq: None,
            max_entries: 1,
            budget_mode: HistoryPageBudgetMode::SoftScroll,
            max_source_bytes: DEFAULT_SOFT_PAGE_BYTES,
            max_scanned_bytes: DEFAULT_SINGLE_ENTRY_MAX_BYTES,
            whole_turns: true,
        };
        match store.read_page(&session, &loc, &tail_query).unwrap() {
            DurablePageOutcome::Page(page) => {
                let ids: Vec<_> = page
                    .entries
                    .iter()
                    .filter_map(|e| e.id.as_deref())
                    .collect();
                assert_eq!(ids, vec!["e-3", "e-4"]);
            }
            other => panic!("expected page, got {other:?}"),
        }

        let big_entry = vec![sample_meta("big", None, &"x".repeat(4096))];
        store
            .replace_full(&session, &loc, 2, Some("big".into()), &big_entry, false)
            .unwrap();
        let strict_query = DurablePageQuery {
            expected_epoch: Some(2),
            direction: HistoryPageDirection::Tail,
            cursor_seq: None,
            max_entries: 10,
            budget_mode: HistoryPageBudgetMode::Strict,
            max_source_bytes: 128,
            max_scanned_bytes: 128,
            whole_turns: false,
        };
        assert!(matches!(
            store.read_page(&session, &loc, &strict_query).unwrap(),
            DurablePageOutcome::OversizedEntry
        ));
        let soft_query = DurablePageQuery {
            budget_mode: HistoryPageBudgetMode::SoftScroll,
            max_source_bytes: 128,
            max_scanned_bytes: 128,
            ..strict_query
        };
        match store.read_page(&session, &loc, &soft_query).unwrap() {
            DurablePageOutcome::Page(page) => assert_eq!(page.entries.len(), 1),
            other => panic!("expected soft scroll page, got {other:?}"),
        }
    }

    #[test]
    fn corrupt_redb_is_ignored_on_read_and_prunes_oldest() {
        let dir = tempdir().unwrap();
        let store = DurableHistoryStore::with_max_files(dir.path().join("durable"), 2);
        let session = SessionId::new("s-corrupt");
        let loc = locator("n-corrupt");
        let path = store.entry_path(&session, &loc).unwrap();
        crate::persistence::base::private_directory(path.parent().unwrap()).unwrap();
        fs::write(&path, b"not a valid redb file").unwrap();

        assert!(store.read_meta(&session, &loc).unwrap().is_none());
        assert!(
            store
                .read_tail_window(&session, &loc, 10)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            store
                .read_page(&session, &loc, &DurablePageQuery::tail(10))
                .unwrap(),
            DurablePageOutcome::Missing
        ));

        for i in 0..3 {
            let s = SessionId::new(format!("s-{i}"));
            let l = locator(&format!("n-{i}"));
            store
                .replace_full(
                    &s,
                    &l,
                    1,
                    Some("e-0".into()),
                    &[sample_meta("e-0", None, "ok")],
                    false,
                )
                .unwrap();
        }
        let count = fs::read_dir(store.root())
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("redb"))
            .count();
        assert_eq!(count, 2);
    }

    #[test]
    fn read_bookmark_and_tail_window() {
        let dir = tempdir().unwrap();
        let store = DurableHistoryStore::new(dir.path().join("durable"));
        let session = SessionId::new("s-bm");
        let loc = locator("n-bm");
        let entries: Vec<EntryMeta> = (0..100)
            .map(|i| {
                let parent = (i > 0).then(|| format!("e-{}", i - 1));
                sample_meta(&format!("e-{i}"), parent.as_deref(), "ok")
            })
            .collect();
        store
            .replace_full(&session, &loc, 1, Some("e-99".into()), &entries, false)
            .unwrap();

        let tail = store.read_tail_window(&session, &loc, 20).unwrap().unwrap();
        assert_eq!(tail.entries.len(), 20);
        assert_eq!(tail.omitted_entries, 80);
        assert_eq!(tail.entries.first().unwrap().id.as_deref(), Some("e-80"));

        match store
            .read_bookmark(
                &session,
                &loc,
                Some(1),
                "e-10",
                Some("e-80"),
                5,
                HistoryPageBudgetMode::SoftScroll,
                DEFAULT_SOFT_PAGE_BYTES,
                DEFAULT_SINGLE_ENTRY_MAX_BYTES,
                false,
            )
            .unwrap()
        {
            DurablePageOutcome::Page(page) => {
                assert!(page.entries.iter().any(|e| e.id.as_deref() == Some("e-10")));
            }
            other => panic!("expected bookmark page, got {other:?}"),
        }
    }
}
