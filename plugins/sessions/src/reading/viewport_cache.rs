//! Private display-only excerpts. The cache never supplies a session reading.
//!
//! One entry is the reading window, not one element: the visible rows plus a
//! screen of context above and below (bounded by `CapturedViewport`). The
//! window is what a switch paints and what the anchor positions inside; an
//! element alone would restore a pinned row with blank space around it.
use std::{
    cmp::Reverse,
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::AtomicBool,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::message::{navigation::ViewportAnchor, transcripts::CapturedViewport};
use morino_api::{SessionKey, snapshots::ViewportSource};
use morino_ui_core::store::private::{PrivateBlobStore, hex_digest};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;

pub type Previews = HashMap<SessionKey, Preview>;
pub type Handoffs = HashMap<SessionKey, Handoff>;

#[derive(Clone)]
pub struct Preview {
    pub entry: Arc<Excerpt>,
    pub since: Instant,
    pub verified_at: Instant,
    pub mounted: Arc<AtomicBool>,
}

impl PartialEq for Preview {
    fn eq(&self, other: &Self) -> bool {
        self.since == other.since && Arc::ptr_eq(&self.mounted, &other.mounted)
    }
}

#[derive(Clone, PartialEq)]
pub struct Handoff {
    pub since: Instant,
    pub anchor: ViewportAnchor,
}

const BUDGET: usize = 16 * 1024 * 1024;
const MAX_ENTRIES: usize = 64;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Excerpt {
    key: SessionKey,
    pub source: ViewportSource,
    pub capture: Arc<CapturedViewport>,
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
pub struct Cache {
    store: Option<Arc<PrivateBlobStore>>,
    entries: Entries,
    markers: bool,
    pending: Entries,
    writing: Option<Receiver<Option<Entries>>>,
    flush_at: Option<Instant>,
}

impl Cache {
    pub fn open_bookmarks(root: PathBuf) -> Self {
        let store = PrivateBlobStore::new(root.join("bookmarks"), BUDGET);
        let bytes = store.load().ok().flatten();
        Self {
            store: Some(Arc::new(store)),
            markers: true,
            entries: decode(bytes.as_deref(), true),
            ..Self::default()
        }
    }
    /// Preview content that never reaches disk.
    pub fn memory() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &SessionKey) -> Option<Arc<Excerpt>> {
        self.entries.get(key).cloned()
    }

    /// An older prose excerpt may outlive its reading position (notably after
    /// paging). Do not mount it or let its handoff override the newer bookmark.
    pub fn matches_preview(&self, key: &SessionKey, previews: &Cache) -> bool {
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

    pub fn capture(
        &mut self,
        key: &SessionKey,
        capture: &CapturedViewport,
        source: &ViewportSource,
    ) {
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

    pub fn flush_now(&mut self, runtime: &Handle) {
        if !self.pending.is_empty() {
            self.flush_at = None;
        }
        self.flush(runtime, Instant::now());
    }

    pub fn flush(&mut self, runtime: &Handle, now: Instant) {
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
        runtime.spawn_blocking(move || {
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

    pub fn finish(&mut self, runtime: &Handle) {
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
        self.flush(runtime, Instant::now());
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
    ordered.sort_unstable_by_key(|entry| Reverse(entry.saved));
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
    sorted.sort_unstable_by_key(|entry| Reverse(entry.saved));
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
fn fixture_preview(key: SessionKey, service: morino_api::ServiceId, since: Instant) -> Preview {
    use crate::message::transcripts::{CapturedProse, CapturedRow, ProseLocation, ProseSpeaker};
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

#[cfg(test)]
mod tests {
    use morino_api::{BackendId, ServiceId, WorkspaceKey};
    use morino_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    #[test]
    fn memory_cache_keeps_a_valid_viewport_excerpt_without_scheduling_disk_io() {
        let backend = BackendId::parse("viewport-memory").unwrap();
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: backend.clone(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new("session"),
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
}
