//! Disposable daemon-side cold-start cache for runtime-history sessions.
//!
//! Stores confirmed [`EntryMeta`] metadata snapshots per `(SessionId, NativeSessionRef)`
//! so reopening a saved runtime-history session can display history and page
//! immediately before the runtime attaches and delivers authoritative state.
use std::{
    fs::{self, File},
    io::Read as _,
    path::{Path, PathBuf},
    time::SystemTime,
};

use octarium_agent_protocol::NativeSessionRef;
use octarium_api::{BackendError, ErrorCode};
use octarium_domain::{
    SessionId,
    session::history::{CanonicalEntryKind, EntryMeta, HistoryRaw},
};
use serde::{Deserialize, Serialize};

pub const RUNTIME_HISTORY_CACHE_DIR_NAME: &str = "runtime-history-cache";
pub const HISTORY_CACHE_VERSION: u32 = 1;
pub const MAX_CACHE_ENTRIES: usize = 32_768;
pub const MAX_CACHE_FILE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_CACHE_FILES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct CachedRuntimeHistory {
    pub leaf_id: Option<String>,
    pub entries: Vec<EntryMeta>,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub struct HistoryCacheStore {
    root: PathBuf,
    max_file_bytes: usize,
    max_files: usize,
}

#[derive(Serialize, Deserialize)]
struct CachedEntryMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timestamp: Option<String>,
    raw: HistoryRaw,
    #[serde(default)]
    canonical_kind: CanonicalEntryKind,
}

#[derive(Serialize, Deserialize)]
struct CachedRuntimeHistoryDoc {
    version: u32,
    session_id: SessionId,
    locator: NativeSessionRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    leaf_id: Option<String>,
    entries: Vec<CachedEntryMeta>,
    #[serde(default)]
    truncated: bool,
}

impl HistoryCacheStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_limits(root, MAX_CACHE_FILE_BYTES, MAX_CACHE_FILES)
    }

    fn with_limits(root: impl Into<PathBuf>, max_file_bytes: usize, max_files: usize) -> Self {
        Self {
            root: root.into(),
            max_file_bytes,
            max_files,
        }
    }

    pub fn for_split_store(paths: &super::SplitStorePaths) -> Self {
        Self::new(paths.root().join(RUNTIME_HISTORY_CACHE_DIR_NAME))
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
        Ok(self.root.join(format!("{digest}.json")))
    }

    pub fn exists(&self, session_id: &SessionId, locator: &NativeSessionRef) -> bool {
        self.entry_path(session_id, locator)
            .is_ok_and(|path| path.is_file())
    }

    /// Best-effort advisory read: corrupt, oversized, or identity-mismatched
    /// cache files return `Ok(None)` instead of failing session opening.
    pub fn load(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
    ) -> Result<Option<CachedRuntimeHistory>, BackendError> {
        let path = self.entry_path(session_id, locator)?;
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Ok(None),
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Ok(None);
        }
        let Ok(file) = File::open(&path) else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        if file
            .take((self.max_file_bytes as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() > self.max_file_bytes
        {
            return Ok(None);
        }
        let Ok(doc) = serde_json::from_slice::<CachedRuntimeHistoryDoc>(&bytes) else {
            return Ok(None);
        };
        if doc.version != HISTORY_CACHE_VERSION
            || doc.session_id != *session_id
            || doc.locator != *locator
            || doc.entries.len() > MAX_CACHE_ENTRIES
        {
            return Ok(None);
        }
        let entries: Vec<EntryMeta> = doc
            .entries
            .into_iter()
            .map(|item| {
                let mut meta = EntryMeta::new(item.id, item.parent_id, item.timestamp, item.raw);
                meta.canonical_kind = item.canonical_kind;
                meta
            })
            .collect();
        let truncated =
            doc.truncated || entries.first().is_some_and(|meta| meta.parent_id.is_some());
        Ok(Some(CachedRuntimeHistory {
            leaf_id: doc.leaf_id,
            entries,
            truncated,
        }))
    }

    pub fn save(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
        leaf_id: Option<String>,
        entries: &[EntryMeta],
    ) -> Result<(), BackendError> {
        if entries.is_empty() {
            return Ok(());
        }
        let start = entries.len().saturating_sub(MAX_CACHE_ENTRIES);
        let mut truncated = start > 0;
        let mut slice = &entries[start..];
        let bytes = loop {
            if slice.is_empty() {
                return Ok(());
            }
            let doc = CachedRuntimeHistoryDoc {
                version: HISTORY_CACHE_VERSION,
                session_id: session_id.clone(),
                locator: locator.clone(),
                leaf_id: leaf_id.clone(),
                entries: slice
                    .iter()
                    .map(|meta| CachedEntryMeta {
                        id: meta.id.clone(),
                        parent_id: meta.parent_id.clone(),
                        timestamp: meta.timestamp.clone(),
                        raw: meta.raw.clone(),
                        canonical_kind: meta.canonical_kind,
                    })
                    .collect(),
                truncated,
            };
            let encoded = serde_json::to_vec(&doc)
                .map_err(|error| BackendError::new(ErrorCode::WorkerFailed, error.to_string()))?;
            if encoded.len() <= self.max_file_bytes {
                break encoded;
            }
            if slice.len() == 1 {
                return Ok(());
            }
            let drop_count = (slice.len() / 4).max(1);
            slice = &slice[drop_count..];
            truncated = true;
        };

        super::base::private_directory(&self.root)
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        super::base::verify_private_directory(&self.root)
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        let path = self.entry_path(session_id, locator)?;
        super::base::atomic::write_atomic_private(&path, &bytes)
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        prune_oldest(&self.root, self.max_files, &path);
        Ok(())
    }

    pub fn remove(
        &self,
        session_id: &SessionId,
        locator: &NativeSessionRef,
    ) -> Result<(), BackendError> {
        let path = self.entry_path(session_id, locator)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BackendError::new(ErrorCode::WriteFailed, error.to_string())),
        }
    }
}

fn prune_oldest(root: &Path, max_files: usize, keep: &Path) {
    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = read_dir
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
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
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn sample_meta(id: &str, parent: Option<&str>, payload: &str) -> EntryMeta {
        let mut meta = EntryMeta::new(
            Some(id.to_owned()),
            parent.map(str::to_owned),
            Some("2026-12-14T00:00:00Z".into()),
            HistoryRaw::compact(json!({"text": payload})),
        );
        meta.canonical_kind = CanonicalEntryKind::Message;
        meta
    }

    #[test]
    fn roundtrips_entries_and_verifies_session_and_locator_identity() {
        let dir = tempdir().unwrap();
        let store = HistoryCacheStore::new(dir.path().join("cache"));
        let session = SessionId::new("acp-1");
        let locator = NativeSessionRef::opaque("acp", "remote-1");
        let entries = vec![
            sample_meta("e1", None, "hello"),
            sample_meta("e2", Some("e1"), "world"),
        ];

        store
            .save(&session, &locator, Some("e2".into()), &entries)
            .unwrap();
        assert!(store.exists(&session, &locator));

        let loaded = store.load(&session, &locator).unwrap().unwrap();
        assert_eq!(loaded.leaf_id.as_deref(), Some("e2"));
        assert!(!loaded.truncated);
        assert_eq!(loaded.entries.len(), 2);
        assert_eq!(loaded.entries[0].id.as_deref(), Some("e1"));
        assert_eq!(loaded.entries[1].parent_id.as_deref(), Some("e1"));
        assert_eq!(loaded.entries[1].raw.value()["text"], json!("world"));
        assert_eq!(
            loaded.entries[1].canonical_kind,
            CanonicalEntryKind::Message
        );

        let wrong_session = SessionId::new("acp-other");
        let wrong_locator = NativeSessionRef::opaque("acp", "remote-2");
        assert!(store.load(&wrong_session, &locator).unwrap().is_none());
        assert!(store.load(&session, &wrong_locator).unwrap().is_none());

        store.remove(&session, &locator).unwrap();
        assert!(!store.exists(&session, &locator));
        assert!(store.load(&session, &locator).unwrap().is_none());
    }

    #[test]
    fn corrupt_or_wrong_version_cache_returns_none() {
        let dir = tempdir().unwrap();
        let store = HistoryCacheStore::new(dir.path().join("cache"));
        let session = SessionId::new("acp-corrupt");
        let locator = NativeSessionRef::opaque("acp", "remote-corrupt");
        let path = store.entry_path(&session, &locator).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();

        fs::write(&path, b"{not valid json").unwrap();
        assert!(store.load(&session, &locator).unwrap().is_none());

        let wrong_version = serde_json::to_vec(&json!({
            "version": HISTORY_CACHE_VERSION + 1,
            "session_id": session,
            "locator": locator,
            "leaf_id": null,
            "entries": []
        }))
        .unwrap();
        fs::write(&path, wrong_version).unwrap();
        assert!(store.load(&session, &locator).unwrap().is_none());
    }

    #[test]
    fn oversized_snapshot_trims_oldest_entries_to_fit_byte_budget() {
        let dir = tempdir().unwrap();
        let store = HistoryCacheStore::with_limits(dir.path().join("cache"), 900, MAX_CACHE_FILES);
        let session = SessionId::new("acp-trim");
        let locator = NativeSessionRef::opaque("acp", "remote-trim");
        let entries = vec![
            sample_meta("e1", None, &"a".repeat(250)),
            sample_meta("e2", Some("e1"), &"b".repeat(250)),
            sample_meta("e3", Some("e2"), &"c".repeat(250)),
        ];

        store
            .save(&session, &locator, Some("e3".into()), &entries)
            .unwrap();
        let loaded = store.load(&session, &locator).unwrap().unwrap();
        assert!(loaded.truncated);
        assert!(!loaded.entries.is_empty());
        assert!(loaded.entries.len() < 3);
        assert_eq!(loaded.entries.last().unwrap().id.as_deref(), Some("e3"));
    }

    #[test]
    fn prunes_oldest_cache_files_beyond_max_files_limit() {
        let dir = tempdir().unwrap();
        let store = HistoryCacheStore::with_limits(dir.path().join("cache"), 64 * 1024, 3);
        for index in 0..5 {
            let session = SessionId::new(format!("acp-{index}"));
            let locator = NativeSessionRef::opaque("acp", format!("remote-{index}"));
            store
                .save(
                    &session,
                    &locator,
                    Some("e1".into()),
                    &[sample_meta("e1", None, "hello")],
                )
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let count = fs::read_dir(store.root())
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().extension().and_then(|e| e.to_str()) == Some("json"))
            .count();
        assert_eq!(count, 3);
    }
}
