//! Private display-only excerpts. The cache never supplies a session reading.
//!
//! One entry is the reading window, not one element: the visible rows plus a
//! screen of context above and below (bounded by `CapturedViewport`). The
//! window is what a switch paints and what the anchor positions inside; an
//! element alone would restore a pinned row with blank space around it.
use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use octarium_api::snapshots::ViewportSource;
use octarium_store::persistence::{PrivateBlobStore, hex_digest};
use octarium_ui_message::transcripts::CapturedViewport;
use serde::{Deserialize, Serialize};

use super::*;

pub(crate) type Previews = HashMap<SessionKey, Preview>;
pub(crate) type Handoffs = HashMap<SessionKey, Handoff>;

#[derive(Clone)]
pub(crate) struct Preview {
    pub(crate) entry: Arc<Excerpt>,
    pub(crate) since: Instant,
    pub(crate) verified_at: Instant,
    pub(crate) mounted: Arc<AtomicBool>,
}

impl PartialEq for Preview {
    fn eq(&self, other: &Self) -> bool {
        self.since == other.since && Arc::ptr_eq(&self.mounted, &other.mounted)
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Handoff {
    pub(crate) since: Instant,
    pub(crate) anchor: octarium_ui_message::navigation::ViewportAnchor,
}

const BUDGET: usize = 16 * 1024 * 1024;
const MAX_ENTRIES: usize = 64;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Excerpt {
    key: SessionKey,
    pub(crate) source: ViewportSource,
    pub(crate) capture: Arc<CapturedViewport>,
    saved: u64,
    checksum: String,
}

impl Excerpt {
    fn checksum(&self) -> String {
        let bytes = serde_json::to_vec(&(&self.key, &self.source, &self.capture, self.saved))
            .expect("excerpt serializes");
        hex_digest(&bytes)
    }

    fn valid(&self, marker: bool) -> bool {
        self.key.workspace.backend == self.source.service.backend
            && if marker {
                valid_marker(&self.key, &self.capture)
            } else {
                self.capture.valid_excerpt()
            }
            && self.checksum == self.checksum()
    }
}

fn valid_marker(key: &SessionKey, c: &CapturedViewport) -> bool {
    c.rows.is_empty()
        && c.intra.is_finite()
        && c.intra >= 0.
        && (c.following == Some(true)
            || c.following == Some(false)
                && c.bookmark.as_ref().is_some_and(|m| {
                    &m.session == key
                        && m.source_epoch > 0
                        && !m.entry_id.is_empty()
                        && m.entry_id.len() <= 1024
                        && m.entry_id == c.anchor.entry_id.as_ref()
                }))
}

type Entries = HashMap<SessionKey, Arc<Excerpt>>;

#[derive(Default)]
pub(super) struct Cache {
    store: Option<Arc<PrivateBlobStore>>,
    entries: Entries,
    markers: bool,
    pending: Entries,
    writing: Option<Receiver<Option<Entries>>>,
    flush_at: Option<Instant>,
}

impl Cache {
    pub(super) fn open_bookmarks(root: PathBuf) -> Self {
        Self::open_document(root, true)
    }
    /// Preview content that never reaches disk.
    pub(super) fn memory() -> Self {
        Self::default()
    }
    fn open_document(root: PathBuf, markers: bool) -> Self {
        let store = PrivateBlobStore::new(
            root.join(if markers {
                "session-bookmarks-v1"
            } else {
                "transcript-cache-v1"
            }),
            BUDGET,
        );
        let bytes = store.load().ok().flatten();
        Self {
            store: Some(Arc::new(store)),
            markers,
            entries: decode(bytes.as_deref(), markers),
            ..Self::default()
        }
    }

    pub(super) fn get(&self, key: &SessionKey) -> Option<Arc<Excerpt>> {
        self.entries.get(key).cloned()
    }

    /// An older prose excerpt may outlive its reading position (notably after
    /// paging). Do not mount it or let its handoff override the newer bookmark.
    pub(super) fn matches_preview(&self, key: &SessionKey, previews: &Cache) -> bool {
        let Some(marker) = self.get(key) else {
            return true;
        };
        previews.get(key).is_some_and(|entry| {
            let m = &marker.capture;
            let p = &entry.capture;
            m.following == p.following
                && (m.following == Some(true)
                    || (m.bookmark == p.bookmark && m.anchor == p.anchor && m.intra == p.intra))
        })
    }

    fn capture(&mut self, key: &SessionKey, capture: &CapturedViewport, source: &ViewportSource) {
        if self
            .entries
            .get(key)
            .is_some_and(|entry| entry.source == *source && *entry.capture == *capture)
            || !(if self.markers {
                valid_marker(key, capture)
            } else {
                capture.valid_excerpt()
            })
        {
            return;
        }
        let saved = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut entry = Excerpt {
            key: key.clone(),
            source: source.clone(),
            capture: Arc::new(capture.clone()),
            saved: u64::try_from(saved).unwrap_or(u64::MAX),
            checksum: String::new(),
        };
        if self.store.is_some() {
            entry.checksum = entry.checksum();
        }
        let entry = Arc::new(entry);
        self.entries.insert(key.clone(), entry.clone());
        trim_memory(&mut self.entries);
        if self.store.is_some() {
            self.pending.insert(key.clone(), entry);
            trim_memory(&mut self.pending);
            self.flush_at
                .get_or_insert_with(|| Instant::now() + FLUSH_INTERVAL);
        }
    }

    pub(super) fn flush(&mut self, now: Instant) {
        if let Some(writing) = &self.writing {
            match writing.try_recv() {
                Ok(Some(batch)) => {
                    self.pending.retain(|key, entry| {
                        !batch
                            .get(key)
                            .is_some_and(|written| Arc::ptr_eq(entry, written))
                    });
                }
                Err(mpsc::TryRecvError::Empty) => return,
                _ => {}
            }
            self.writing = None;
        }
        if self.pending.is_empty() {
            self.flush_at = None;
            return;
        }
        if self.flush_at.is_some_and(|at| now < at) {
            return;
        }
        self.flush_at = Some(now + FLUSH_INTERVAL);
        let Some(store) = self.store.clone() else {
            return;
        };
        let batch = self.pending.clone();
        let markers = self.markers;
        let (done, result) = mpsc::sync_channel(1);
        crate::async_runtime::spawn_blocking(move || {
            let ok = store
                .replace(|bytes| {
                    let mut entries = decode(bytes, markers);
                    for (key, entry) in &batch {
                        if entries.get(key).is_none_or(|old| old.saved <= entry.saved) {
                            entries.insert(key.clone(), entry.clone());
                        }
                    }
                    trim(&mut entries)
                })
                .is_ok();
            let _ = done.send(ok.then_some(batch));
        });
        self.writing = Some(result);
    }

    pub(super) fn finish(&mut self) {
        // Best effort on shutdown, off the UI and with a bounded wait even
        // when the filesystem stalls. This cache is never a durability gate.
        if let Some(writing) = &self.writing {
            match writing.recv_timeout(Duration::from_millis(100)) {
                Ok(Some(batch)) => self.pending.retain(|key, entry| {
                    !batch
                        .get(key)
                        .is_some_and(|written| Arc::ptr_eq(entry, written))
                }),
                Err(mpsc::RecvTimeoutError::Timeout) => return,
                _ => {}
            }
            self.writing = None;
        }
        self.flush_at = None;
        self.flush(Instant::now());
        if let Some(writing) = &self.writing {
            let _ = writing.recv_timeout(Duration::from_millis(100));
        }
    }
}

fn decode(bytes: Option<&[u8]>, markers: bool) -> HashMap<SessionKey, Arc<Excerpt>> {
    let Some(bytes) = bytes else {
        return HashMap::new();
    };
    let Ok(rows) = serde_json::from_slice::<Vec<Excerpt>>(bytes) else {
        return HashMap::new();
    };
    if rows.len() > MAX_ENTRIES {
        return HashMap::new();
    }
    let mut entries = HashMap::new();
    for entry in rows.into_iter().filter(|e| e.valid(markers)) {
        if entries.insert(entry.key.clone(), Arc::new(entry)).is_some() {
            return HashMap::new();
        }
    }
    entries
}

fn trim_memory(entries: &mut HashMap<SessionKey, Arc<Excerpt>>) {
    let mut ordered: Vec<_> = entries.values().cloned().collect();
    ordered.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.saved));
    let mut bytes = 0usize;
    entries.clear();
    for entry in ordered.into_iter().take(MAX_ENTRIES) {
        bytes += entry.capture.payload_bytes() + entry.key.session.0.len() + 256;
        if bytes > BUDGET {
            break;
        }
        entries.insert(entry.key.clone(), entry);
    }
}

/// Evict least-recently captured, with an aggregate bound on the actual UTF-8
/// JSON file (including escaping, keys and checksums).
fn trim(entries: &mut HashMap<SessionKey, Arc<Excerpt>>) -> Vec<u8> {
    let mut sorted: Vec<_> = entries.values().cloned().collect();
    sorted.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.saved));
    let mut bytes = vec![b'['];
    entries.clear();
    for entry in sorted.into_iter().take(MAX_ENTRIES) {
        let encoded = serde_json::to_vec(&entry).expect("excerpt serializes");
        if bytes.len() + encoded.len() + 2 > BUDGET {
            break;
        }
        if bytes.len() > 1 {
            bytes.push(b',');
        }
        bytes.extend(encoded);
        entries.insert(entry.key.clone(), entry);
    }
    bytes.push(b']');
    bytes
}

#[cfg(test)]
pub(crate) fn fixture_preview(key: SessionKey, service: ServiceId, since: Instant) -> Preview {
    use octarium_ui_message::transcripts::{
        CapturedProse, CapturedRow, ProseLocation, ProseSpeaker,
    };
    let anchor = ProseLocation {
        entry_id: "cached-entry".into(),
        block_index: 0,
    };
    Preview {
        entry: Arc::new(Excerpt {
            key,
            source: ViewportSource {
                service,
                publication: std::num::NonZeroU64::MIN,
            },
            capture: Arc::new(CapturedViewport {
                following: Some(false),
                bookmark: None,
                rows: vec![CapturedRow {
                    speaker: ProseSpeaker::User,
                    blocks: vec![CapturedProse {
                        location: anchor.clone(),
                        text: "Verified cached prose".into(),
                    }],
                }],
                anchor,
                intra: 0.0,
            }),
            saved: 0,
            checksum: String::new(),
        }),
        since,
        verified_at: Instant::now(),
        mounted: Default::default(),
    }
}

/// Drop the retired content cache from earlier builds. Preview text is
/// process-local now, so `transcript-cache-v1` holds only stale excerpts; the
/// durable half lives in `session-bookmarks-v1` and contains no text.
pub(super) fn remove_legacy_excerpt_cache(root: &std::path::Path) {
    // Best effort: a missing directory, a foreign owner or a transient IO error
    // never blocks startup. Nothing but our own discarded cache is removed.
    let _ = std::fs::remove_dir_all(root.join("transcript-cache-v1"));
}

impl Worker {
    pub(super) fn remember_viewports(&mut self, keys: impl IntoIterator<Item = SessionKey>) {
        for key in keys {
            if let Some((marker, source)) = self.inbox.reading_marker(&key) {
                self.bookmarks.capture(&key, &marker, source);
            }
            // A passive sample of the fallback tail must not erase the old bookmark.
            if let Some((capture, source)) = self.inbox.stamped_viewport(&key) {
                self.viewport_cache.capture(&key, capture, source);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_cache_keeps_a_valid_viewport_excerpt_without_scheduling_disk_io() {
        let backend = octarium_api::BackendId::parse("viewport-memory").unwrap();
        let key = SessionKey {
            workspace: octarium_api::WorkspaceKey {
                backend: backend.clone(),
                workspace: octarium_domain::workspace::WorkspaceId::parse("workspace").unwrap(),
            },
            session: octarium_domain::SessionId::new("session"),
        };
        let preview = fixture_preview(key.clone(), ServiceId { backend, epoch: 1 }, Instant::now());
        let mut cache = Cache::memory();
        cache.capture(&key, &preview.entry.capture, &preview.entry.source);
        let captured = cache
            .get(&key)
            .expect("valid excerpt is available on return");
        assert!(captured.capture.as_ref() == preview.entry.capture.as_ref());
        assert_eq!(captured.source, preview.entry.source);
        assert!(cache.pending.is_empty());
    }

    #[test]
    fn the_retired_excerpt_cache_is_removed_and_bookmarks_survive() {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join("transcript-cache-v1");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("previews.json"), b"[]").unwrap();
        let bookmarks = root.path().join("session-bookmarks-v1");
        std::fs::create_dir_all(&bookmarks).unwrap();
        std::fs::write(bookmarks.join("previews.json"), b"[]").unwrap();

        remove_legacy_excerpt_cache(root.path());

        assert!(!legacy.exists());
        assert!(bookmarks.join("previews.json").exists());
        // Calling it again on a clean directory is a no-op.
        remove_legacy_excerpt_cache(root.path());
    }
}
