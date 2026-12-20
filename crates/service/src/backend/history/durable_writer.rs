//! Best-effort daemon persistence for runtime-history sessions.
//!
//! Runtime-history adapters (such as ACP) only supply conversation history after
//! attaching a live agent process. This module asynchronously coalesces and
//! persists confirmed [`EntryMeta`] snapshots to [`DurableHistoryStore`] so a
//! future daemon cold start can display history and serve pages before attach.
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Condvar, Mutex},
    thread::JoinHandle,
};

use octarium_agent_protocol::{AgentRuntimeHost as RuntimeAdapter, NativeSessionRef};
use octarium_domain::{SessionId, session::history::EntryMeta};
use octarium_store::persistence::DurableHistoryStore;

use crate::backend::LocalBackendWorker;

pub(in crate::backend) fn entry_is_turn_start(meta: &EntryMeta) -> bool {
    let raw = meta.raw.value();
    raw.get("role").and_then(|v| v.as_str()) == Some("user")
        || raw
            .get("message")
            .and_then(|m| m.get("role"))
            .and_then(|v| v.as_str())
            == Some("user")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::backend) struct DurableHistoryFingerprint {
    pub leaf_id: Option<String>,
    pub count: usize,
    pub first_id: Option<String>,
    pub last_id: Option<String>,
    pub persisted_epoch: Option<u64>,
    pub window_prefix_omitted: bool,
}

impl DurableHistoryFingerprint {
    pub fn from_entries(
        leaf_id: Option<String>,
        entries: &[EntryMeta],
        persisted_epoch: Option<u64>,
        window_prefix_omitted: bool,
    ) -> Self {
        Self {
            leaf_id,
            count: entries.len(),
            first_id: entries.first().and_then(|entry| entry.id.clone()),
            last_id: entries.last().and_then(|entry| entry.id.clone()),
            persisted_epoch,
            window_prefix_omitted,
        }
    }
}

enum PendingWriteKind {
    Replace {
        entries: Vec<EntryMeta>,
        turn_starts: Vec<bool>,
        truncated: bool,
    },
    Append {
        expected_epoch: Option<u64>,
        entries: Vec<EntryMeta>,
        turn_starts: Vec<bool>,
        fallback_full: Option<(Vec<EntryMeta>, Vec<bool>, bool)>,
    },
}

struct PendingDurableWrite {
    session_id: SessionId,
    locator: NativeSessionRef,
    leaf_id: Option<String>,
    kind: PendingWriteKind,
}

#[derive(Default)]
struct WriterState {
    pending: HashMap<SessionId, PendingDurableWrite>,
    in_flight_sessions: HashSet<SessionId>,
    closed: bool,
}

/// Cheap cloneable barrier allowing page readers to flush one session's queued
/// writes without blocking on unrelated sessions or taking ownership of the writer.
#[derive(Clone)]
pub(in crate::backend) struct DurableHistoryFlusher {
    inner: Arc<(Mutex<WriterState>, Condvar)>,
}

impl DurableHistoryFlusher {
    pub(in crate::backend) fn flush_session(&self, id: &SessionId) {
        let (lock, condvar) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        while state.pending.contains_key(id) || state.in_flight_sessions.contains(id) {
            state = condvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Latest-wins background writer for [`DurableHistoryStore`].
///
/// Consecutive pure-suffix appends are coalesced so no entry is lost between
/// flushes, and the background thread is spawned lazily on the first enqueued
/// runtime-history write so non-runtime-history backends incur zero overhead.
pub(in crate::backend) struct DurableHistoryWriter {
    store: DurableHistoryStore,
    inner: Arc<(Mutex<WriterState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl DurableHistoryWriter {
    pub(in crate::backend) fn new(store: DurableHistoryStore) -> Self {
        Self {
            store,
            inner: Arc::new((Mutex::new(WriterState::default()), Condvar::new())),
            worker: Mutex::new(None),
        }
    }

    pub(in crate::backend) fn flusher(&self) -> DurableHistoryFlusher {
        DurableHistoryFlusher {
            inner: Arc::clone(&self.inner),
        }
    }

    pub(in crate::backend) fn enqueue_replace(
        &self,
        session_id: SessionId,
        locator: NativeSessionRef,
        leaf_id: Option<String>,
        entries: Vec<EntryMeta>,
        turn_starts: Vec<bool>,
        truncated: bool,
    ) {
        self.enqueue_write(PendingDurableWrite {
            session_id,
            locator,
            leaf_id,
            kind: PendingWriteKind::Replace {
                entries,
                turn_starts,
                truncated,
            },
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::backend) fn enqueue_append(
        &self,
        session_id: SessionId,
        locator: NativeSessionRef,
        leaf_id: Option<String>,
        expected_epoch: Option<u64>,
        entries: Vec<EntryMeta>,
        turn_starts: Vec<bool>,
        fallback_full: Option<(Vec<EntryMeta>, Vec<bool>, bool)>,
    ) {
        self.enqueue_write(PendingDurableWrite {
            session_id,
            locator,
            leaf_id,
            kind: PendingWriteKind::Append {
                expected_epoch,
                entries,
                turn_starts,
                fallback_full,
            },
        });
    }

    fn enqueue_write(&self, write: PendingDurableWrite) {
        self.ensure_worker();
        let (lock, condvar) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        let session_id = write.session_id.clone();
        match write.kind {
            PendingWriteKind::Replace { .. } => {
                state.pending.insert(session_id, write);
            }
            PendingWriteKind::Append {
                expected_epoch,
                entries,
                turn_starts,
                fallback_full,
            } => {
                if let Some(existing) = state.pending.get_mut(&session_id)
                    && existing.locator == write.locator
                {
                    existing.leaf_id = write.leaf_id;
                    match &mut existing.kind {
                        PendingWriteKind::Replace {
                            entries: prev_entries,
                            turn_starts: prev_turns,
                            ..
                        } => {
                            prev_entries.extend(entries);
                            prev_turns.extend(turn_starts);
                        }
                        PendingWriteKind::Append {
                            expected_epoch: prev_epoch,
                            entries: prev_entries,
                            turn_starts: prev_turns,
                            fallback_full: prev_fallback,
                        } => {
                            if prev_epoch.is_none() {
                                *prev_epoch = expected_epoch;
                            }
                            prev_entries.extend(entries);
                            prev_turns.extend(turn_starts);
                            if fallback_full.is_some() {
                                *prev_fallback = fallback_full;
                            }
                        }
                    }
                } else {
                    state.pending.insert(
                        session_id,
                        PendingDurableWrite {
                            session_id: write.session_id,
                            locator: write.locator,
                            leaf_id: write.leaf_id,
                            kind: PendingWriteKind::Append {
                                expected_epoch,
                                entries,
                                turn_starts,
                                fallback_full,
                            },
                        },
                    );
                }
            }
        }
        condvar.notify_all();
    }

    fn ensure_worker(&self) {
        let mut handle = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if handle.is_some() {
            return;
        }
        let closed = self
            .inner
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed;
        if closed {
            return;
        }
        let store = self.store.clone();
        let inner = Arc::clone(&self.inner);
        if let Ok(spawned) = std::thread::Builder::new()
            .name("octarium-durable-history".into())
            .spawn(move || writer_loop(store, inner))
        {
            *handle = Some(spawned);
        }
    }

    #[cfg(test)]
    pub(in crate::backend) fn flush(&self) {
        let (lock, condvar) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !state.pending.is_empty() || !state.in_flight_sessions.is_empty() {
            state = condvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for DurableHistoryWriter {
    fn drop(&mut self) {
        {
            let (lock, condvar) = &*self.inner;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            condvar.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

fn writer_loop(store: DurableHistoryStore, inner: Arc<(Mutex<WriterState>, Condvar)>) {
    let (lock, condvar) = &*inner;
    loop {
        let next = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(key) = state.pending.keys().next().cloned() {
                    let write = state.pending.remove(&key).expect("pending key");
                    state.in_flight_sessions.insert(key);
                    break Some(write);
                }
                if state.closed {
                    condvar.notify_all();
                    break None;
                }
                state = condvar.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(write) = next else {
            return;
        };
        let finished_id = write.session_id.clone();
        match write.kind {
            PendingWriteKind::Replace {
                entries,
                turn_starts,
                truncated,
            } => {
                let _ = store.replace_full(
                    &write.session_id,
                    &write.locator,
                    0,
                    write.leaf_id,
                    &entries,
                    &turn_starts,
                    truncated,
                );
            }
            PendingWriteKind::Append {
                expected_epoch,
                entries,
                turn_starts,
                fallback_full,
            } => {
                let appended = store.append_committed(
                    &write.session_id,
                    &write.locator,
                    expected_epoch,
                    0,
                    write.leaf_id.clone(),
                    &entries,
                    &turn_starts,
                );
                if matches!(appended, Ok(None))
                    && let Some((all, turns, truncated)) = fallback_full
                {
                    let _ = store.replace_full(
                        &write.session_id,
                        &write.locator,
                        0,
                        write.leaf_id,
                        &all,
                        &turns,
                        truncated,
                    );
                }
            }
        }
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight_sessions.remove(&finished_id);
        condvar.notify_all();
    }
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn session_native_locator(
        &self,
        id: &SessionId,
    ) -> Option<NativeSessionRef> {
        self.state
            .services
            .runtime
            .session_catalog(id)
            .ok()
            .and_then(|catalog| catalog.confirmed_identity(id))
            .map(|identity| identity.locator)
            .or_else(|| self.state.sessions.opening.native.get(id).cloned())
    }

    pub(in crate::backend) fn schedule_durable_history_save(&mut self, id: &SessionId) {
        if !self
            .state
            .services
            .runtime
            .session_catalog(id)
            .is_ok_and(|catalog| catalog.requires_runtime_history(id))
        {
            return;
        }
        let Some(locator) = self.session_native_locator(id) else {
            return;
        };
        let Some(resource) = self.state.sessions.sessions.get(id) else {
            return;
        };
        let entries = crate::backend::history::retained::snapshot_confirmed_entries(
            resource.conversation(),
            crate::backend::history::pages::INDEX_RECORDS,
        );
        if entries.is_empty() {
            return;
        }
        let leaf_id = resource.conversation().leaf_id.clone();
        let prev = self.state.history.durable_fingerprints.get(id).cloned();
        let first_id = entries.first().and_then(|entry| entry.id.clone());
        let last_id = entries.last().and_then(|entry| entry.id.clone());
        if let Some(prev) = &prev
            && prev.leaf_id == leaf_id
            && prev.count == entries.len()
            && prev.first_id == first_id
            && prev.last_id == last_id
        {
            return;
        }

        let is_suffix_extension = prev.as_ref().is_some_and(|prev| {
            prev.count > 0
                && entries.len() > prev.count
                && prev.first_id == first_id
                && entries[prev.count - 1].id == prev.last_id
        });
        if is_suffix_extension {
            let prev = prev.expect("checked suffix extension");
            let suffix = entries[prev.count..].to_vec();
            let suffix_turns: Vec<bool> = suffix.iter().map(entry_is_turn_start).collect();
            let truncated = entries.first().is_some_and(|entry| entry.parent_id.is_some());
            let fallback_full = (!prev.window_prefix_omitted).then(|| {
                let all_turns: Vec<bool> = entries.iter().map(entry_is_turn_start).collect();
                (entries, all_turns, truncated)
            });
            self.state.history.durable_fingerprints.insert(
                id.clone(),
                DurableHistoryFingerprint {
                    leaf_id: leaf_id.clone(),
                    count: prev.count + suffix.len(),
                    first_id,
                    last_id,
                    persisted_epoch: prev.persisted_epoch,
                    window_prefix_omitted: prev.window_prefix_omitted,
                },
            );
            self.state.history.durable_writer.enqueue_append(
                id.clone(),
                locator,
                leaf_id,
                prev.persisted_epoch,
                suffix,
                suffix_turns,
                fallback_full,
            );
            return;
        }

        let truncated = entries.first().is_some_and(|entry| entry.parent_id.is_some());
        if prev
            .as_ref()
            .is_some_and(|prev| prev.window_prefix_omitted)
            && truncated
        {
            // Do not overwrite a deeper durable store with a shallower truncated slice.
            return;
        }
        let turn_starts: Vec<bool> = entries.iter().map(entry_is_turn_start).collect();
        self.state.history.durable_fingerprints.insert(
            id.clone(),
            DurableHistoryFingerprint::from_entries(leaf_id.clone(), &entries, None, false),
        );
        self.state.history.durable_writer.enqueue_replace(
            id.clone(),
            locator,
            leaf_id,
            entries,
            turn_starts,
            truncated,
        );
    }
}
