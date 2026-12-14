//! Best-effort daemon persistence for runtime-history session cold starts.
//!
//! Runtime-history adapters (such as ACP) only supply conversation history after
//! attaching a live agent process. This module asynchronously coalesces and
//! persists confirmed [`EntryMeta`] snapshots to [`HistoryCacheStore`] so a
//! future daemon cold start can display history and serve pages before attach.
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex},
    thread::JoinHandle,
};

use octarium_agent_protocol::{AgentRuntimeHost as RuntimeAdapter, NativeSessionRef};
use octarium_domain::{SessionId, session::history::EntryMeta};
use octarium_store::persistence::HistoryCacheStore;

use crate::backend::LocalBackendWorker;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::backend) struct CacheFingerprint {
    pub leaf_id: Option<String>,
    pub count: usize,
    pub last_id: Option<String>,
}

impl CacheFingerprint {
    pub fn from_entries(leaf_id: Option<String>, entries: &[EntryMeta]) -> Self {
        Self {
            leaf_id,
            count: entries.len(),
            last_id: entries.last().and_then(|entry| entry.id.clone()),
        }
    }
}

struct PendingCacheWrite {
    session_id: SessionId,
    locator: NativeSessionRef,
    leaf_id: Option<String>,
    entries: Vec<EntryMeta>,
}

#[derive(Default)]
struct WriterState {
    pending: HashMap<SessionId, PendingCacheWrite>,
    in_flight: usize,
    closed: bool,
}

/// Latest-wins background writer for [`HistoryCacheStore`].
///
/// The background thread is spawned lazily on the first enqueued runtime-history
/// write so non-runtime-history backends incur zero thread overhead.
pub(in crate::backend) struct RuntimeHistoryCacheWriter {
    store: HistoryCacheStore,
    inner: Arc<(Mutex<WriterState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl RuntimeHistoryCacheWriter {
    pub(in crate::backend) fn new(store: HistoryCacheStore) -> Self {
        Self {
            store,
            inner: Arc::new((Mutex::new(WriterState::default()), Condvar::new())),
            worker: Mutex::new(None),
        }
    }

    pub(in crate::backend) fn enqueue(
        &self,
        session_id: SessionId,
        locator: NativeSessionRef,
        leaf_id: Option<String>,
        entries: Vec<EntryMeta>,
    ) {
        self.ensure_worker();
        let (lock, condvar) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        state.pending.insert(
            session_id.clone(),
            PendingCacheWrite {
                session_id,
                locator,
                leaf_id,
                entries,
            },
        );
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
            .name("octarium-history-cache".into())
            .spawn(move || writer_loop(store, inner))
        {
            *handle = Some(spawned);
        }
    }

    #[cfg(test)]
    pub(in crate::backend) fn flush(&self) {
        let (lock, condvar) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !state.pending.is_empty() || state.in_flight > 0 {
            state = condvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for RuntimeHistoryCacheWriter {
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

fn writer_loop(store: HistoryCacheStore, inner: Arc<(Mutex<WriterState>, Condvar)>) {
    let (lock, condvar) = &*inner;
    loop {
        let next = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(key) = state.pending.keys().next().cloned() {
                    let write = state.pending.remove(&key).expect("pending key");
                    state.in_flight += 1;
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
        let _ = store.save(
            &write.session_id,
            &write.locator,
            write.leaf_id,
            &write.entries,
        );
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight = state.in_flight.saturating_sub(1);
        if state.pending.is_empty() && state.in_flight == 0 {
            condvar.notify_all();
        }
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

    pub(in crate::backend) fn schedule_runtime_history_cache_save(&mut self, id: &SessionId) {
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
        let fingerprint = CacheFingerprint::from_entries(leaf_id.clone(), &entries);
        if self.state.history.last_cached_fingerprints.get(id) == Some(&fingerprint) {
            return;
        }
        self.state
            .history
            .last_cached_fingerprints
            .insert(id.clone(), fingerprint);
        self.state
            .history
            .cache_writer
            .enqueue(id.clone(), locator, leaf_id, entries);
    }
}
