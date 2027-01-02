//! Typed NSH native module bridge (`morino-ui-sessions/native`) for the TSX Sessions UI.
//!
//! Business state, daemon worker mailbox, transcript projection/grouping,
//! history paging/recovery, IME composer binding/protocol, queue custody,
//! permissions, extensions, drafts, and `.ftl` i18n stay in Rust. TSX
//! subscribes to [`MorinoSessions::subscribe`], reads strongly-typed `JsObject`
//! snapshots, and reads active transcripts incrementally via [`SessionReader`].
//!
//! Synchronous `#[module]` / `#[class]` calls run on the engine thread outside
//! the reactive runtime (`engine_id() == None`). They only touch plain
//! `RefCell`/`Cell` state (`PlainBridgeCache`) and queue demand/command updates
//! flushed immediately on commit via [`MorinoSessions::flush`] (`ModuleCx`) or
//! [`sync_engine_tick`].

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

use base64::Engine as _;
use morino_api::SessionKey;
use morino_ui_surface::plugin::{
    DemandHandle, DemandKey, DemandLedger, HostAgentsCache, ServiceContainer,
};
use nsh_core::{
    element::{EngineId, create_root, engine_id},
    prelude::*,
};

use crate::surface::SessionBindingHandle;

mod cache;
mod commands;
mod projection;
#[cfg(test)]
mod tests;
pub mod types;

use cache::{PlainBridgeCache, compute_transcript_delta, fallback_meta};

pub(crate) struct BridgeRuntime {
    pub(crate) binding: SessionBindingHandle,
    pub(crate) demands: DemandLedger,
    pub(crate) services: ServiceContainer,
    pub(crate) owner: Owner,
    reading_handles: RefCell<HashMap<String, (Owner, DemandHandle, Signal<bool>)>>,
    engine: Option<EngineId>,
}

thread_local! {
    static RUNTIME: RefCell<Option<BridgeRuntime>> = const { RefCell::new(None) };
    static BRIDGE_CACHE: RefCell<PlainBridgeCache> = RefCell::new(PlainBridgeCache::default());
    static TSX_READING_TOKENS: RefCell<HashMap<String, SessionKey>> = RefCell::new(HashMap::new());
    static TSX_OPEN_READERS: RefCell<HashMap<SessionKey, usize>> = RefCell::new(HashMap::new());
    static TSX_SUBAGENT_KEYS: RefCell<HashSet<crate::window::identity::SubagentPanelKey>> = RefCell::new(HashSet::new());
    static TSX_DEMAND_DIRTY: Cell<bool> = const { Cell::new(false) };
    static BRIDGE_STATE_DIRTY: Cell<bool> = const { Cell::new(false) };
    static PENDING_COMMANDS: RefCell<VecDeque<String>> = RefCell::new(VecDeque::new());
    static PENDING_VISIBILITY: RefCell<VecDeque<(SessionKey, bool, bool)>> = RefCell::new(VecDeque::new());
    static SUBSCRIBE_WIRED: RefCell<bool> = const { RefCell::new(false) };
    static SUBSCRIBER_OWNER: RefCell<Option<Owner>> = const { RefCell::new(None) };
    static SUBSCRIBER: RefCell<Option<Signal<u64>>> = const { RefCell::new(None) };
}

fn in_matching_engine() -> bool {
    let current = engine_id();
    if current.is_none() {
        return false;
    }
    RUNTIME.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|rt| rt.engine.is_some() && rt.engine == current)
    })
}

fn active_session_keys() -> HashSet<SessionKey> {
    let mut keys = HashSet::new();
    TSX_READING_TOKENS.with(|tokens| {
        for key in tokens.borrow().values() {
            keys.insert(key.clone());
        }
    });
    TSX_OPEN_READERS.with(|readers| {
        for key in readers.borrow().keys() {
            keys.insert(key.clone());
        }
    });
    keys
}

fn ensure_active_composers(rt: &BridgeRuntime) {
    let keys = active_session_keys();
    for key in &keys {
        commands::ensure_composer_for_session(rt, key);
    }
}

fn refresh_cache(rt: &BridgeRuntime) {
    ensure_active_composers(rt);
    let keys = active_session_keys();
    let subagent_keys = TSX_SUBAGENT_KEYS.with(|set| {
        let mut set = set.borrow_mut();
        if set.len() > 64 {
            set.retain(|k| keys.contains(&k.session));
        }
        set.clone()
    });
    let (prev_sessions, prev_subagents) = BRIDGE_CACHE.with(|slot| {
        let mut cache = slot.borrow_mut();
        (
            std::mem::take(&mut cache.sessions),
            std::mem::take(&mut cache.subagent_panels),
        )
    });
    let next = cache::refresh_cache(rt, keys, subagent_keys, prev_sessions, prev_subagents);
    BRIDGE_CACHE.with(|slot| {
        *slot.borrow_mut() = next;
    });
}

pub(crate) fn refresh_cache_from_engine() {
    if !in_matching_engine() {
        return;
    }
    if SUBSCRIBE_WIRED.with(|flag| *flag.borrow()) {
        return;
    }
    with_runtime(refresh_cache);
}

pub(crate) fn install_runtime(
    binding: SessionBindingHandle,
    demands: DemandLedger,
    services: ServiceContainer,
) {
    RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(BridgeRuntime {
            binding: binding.clone(),
            demands,
            services,
            owner: Owner::current(),
            reading_handles: RefCell::new(HashMap::new()),
            engine: engine_id(),
        });
    });
    if in_matching_engine() {
        with_runtime(refresh_cache);
    }
    TSX_DEMAND_DIRTY.with(|flag| flag.set(true));
    let rev = SUBSCRIBER.with(|slot| *slot.borrow());
    if let Some(rev) = rev {
        wire_subscriber(rev, binding);
    }
}

pub(crate) fn clear_runtime() {
    let owner = SUBSCRIBER_OWNER.with(|slot| slot.borrow_mut().take());
    if let Some(owner) = owner {
        owner.dispose();
    }
    TSX_READING_TOKENS.with(|tokens| tokens.borrow_mut().clear());
    TSX_OPEN_READERS.with(|readers| readers.borrow_mut().clear());
    TSX_SUBAGENT_KEYS.with(|set| set.borrow_mut().clear());
    TSX_DEMAND_DIRTY.with(|flag| flag.set(false));
    BRIDGE_STATE_DIRTY.with(|flag| flag.set(false));
    PENDING_COMMANDS.with(|queue| queue.borrow_mut().clear());
    PENDING_VISIBILITY.with(|queue| queue.borrow_mut().clear());
    BRIDGE_CACHE.with(|slot| *slot.borrow_mut() = PlainBridgeCache::default());
    let runtime = RUNTIME.with(|slot| slot.borrow_mut().take());
    if let Some(rt) = runtime {
        for (_, (token_owner, handle, active)) in rt.reading_handles.borrow_mut().drain() {
            untracked(|| active.set(false));
            drop(handle);
            token_owner.dispose();
        }
    }
    SUBSCRIBE_WIRED.with(|flag| *flag.borrow_mut() = false);
}

fn wire_subscriber(rev: Signal<u64>, binding: SessionBindingHandle) {
    let already = SUBSCRIBE_WIRED.with(|flag| {
        let mut flag = flag.borrow_mut();
        if *flag {
            true
        } else {
            *flag = true;
            false
        }
    });
    if already {
        return;
    }
    let scope = binding.scope;
    let store = binding.window.store;
    let hosts = binding.window.hosts;
    let drafts_busy = binding.drafts.busy;
    let drafts_editing = binding.drafts.editing;
    let drafts_preferred = binding.drafts.preferred;
    let drafts_reset_seq = binding.drafts.reset_seq;
    let awaiting_create = binding.awaiting_create;
    let activity = binding.activity;
    let naming = binding.naming;
    let (owner, ()) = create_root(|| {
        effect(move || {
            let current_scope = scope.get();
            if let Some(service) = current_scope.service.as_ref() {
                RUNTIME.with(|slot| {
                    if let Some(rt) = slot.borrow().as_ref()
                        && let Some(cache) = rt.services.service::<HostAgentsCache>()
                    {
                        let _ = cache.get(service.backend.as_str());
                    }
                });
            }
            store.with(|_| {});
            if in_matching_engine() {
                untracked(|| {
                    with_runtime(ensure_active_composers);
                });
            }
            hosts.with(|all| {
                for host in all {
                    if host.live() {
                        let _ = host.retired.get();
                        let _ = host.composer.editor_value().get();
                        let _ = host.composer.composing().get();
                        let _ = host.composer.submission_sequence().get();
                        let _ = host.composer.editor_proposal();
                        let _ = host.composer.completion_rows();
                        let _ = host.composer.send_disabled();
                        let _ = host.composer.send_pending();
                        let _ = host.composer.stop_disabled();
                        let _ = host.composer.stop_unavailable();
                    }
                }
            });
            let _ = drafts_busy.get();
            let _ = drafts_editing.get();
            let _ = drafts_preferred.get();
            let _ = drafts_reset_seq.get();
            let _ = awaiting_create.get();
            let _ = activity.try_with(|sig| sig.with(|_| {}));
            let _ = naming.active();
            if in_matching_engine() {
                untracked(|| {
                    with_runtime(refresh_cache);
                });
            }
            untracked(|| rev.update(|n| *n = n.wrapping_add(1)));
        });
    });
    let old = SUBSCRIBER_OWNER.with(|slot| slot.borrow_mut().replace(owner));
    if let Some(old) = old {
        old.dispose();
    }
}

fn sync_reading_demands(rt: &BridgeRuntime) {
    let desired = TSX_READING_TOKENS.with(|tokens| tokens.borrow().clone());
    let mut handles = rt.reading_handles.borrow_mut();
    let stale: Vec<String> = handles
        .keys()
        .filter(|token| !desired.contains_key(*token))
        .cloned()
        .collect();
    for token in stale {
        if let Some((token_owner, handle, active)) = handles.remove(&token) {
            untracked(|| active.set(false));
            drop(handle);
            token_owner.dispose();
        }
    }
    for (token, key) in desired {
        if let Some((_, _, active)) = handles.get(&token) {
            if !active.get_untracked() {
                untracked(|| active.set(true));
            }
            continue;
        }
        let resource_key = crate::window::identity::key_text(&key);
        let (token_owner, (handle, active)) = create_root(|| {
            let active = signal(true);
            let handle = rt.demands.declare(
                DemandKey::new("session_reading", resource_key),
                computed(move || active.get()),
            );
            (handle, active)
        });
        handles.insert(token, (token_owner, handle, active));
    }
}

/// Flushes TSX bridge demand, visibility, command, and subscriber updates that
/// arrived outside the reactive runtime.
pub(crate) fn sync_engine_tick() {
    let current = engine_id();
    if current.is_none() {
        return;
    }
    let matches = RUNTIME.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|rt| rt.engine.is_some() && rt.engine == current)
    });
    if !matches {
        return;
    }
    if TSX_DEMAND_DIRTY.with(|flag| flag.replace(false)) {
        with_runtime(sync_reading_demands);
    }
    let vis_updates: Vec<_> = PENDING_VISIBILITY.with(|q| q.borrow_mut().drain(..).collect());
    let had_vis = !vis_updates.is_empty();
    for (key, visible, focused) in vis_updates {
        with_runtime(|rt| {
            commands::apply_reading_visibility(rt, &key, visible, focused);
        });
    }
    let queued: Vec<_> = PENDING_COMMANDS.with(|q| q.borrow_mut().drain(..).collect());
    let had_cmds = !queued.is_empty();
    for raw in queued {
        let _ = with_runtime(|rt| commands::dispatch(rt, &raw));
    }
    let vis_updates_empty_or_queued = !had_vis && !had_cmds;
    if BRIDGE_STATE_DIRTY.with(|flag| flag.replace(false)) {
        with_runtime(refresh_cache);
        bump_subscriber();
    } else if !vis_updates_empty_or_queued {
        with_runtime(refresh_cache);
    }
}

pub(crate) fn with_runtime<R>(f: impl FnOnce(&BridgeRuntime) -> R) -> Option<R> {
    RUNTIME.with(|slot| slot.borrow().as_ref().map(f))
}

pub(crate) fn parse_session_key(raw: &str) -> Option<SessionKey> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<SessionKey>(trimmed).ok()
}

pub(crate) fn parse_subagent_key(raw: &str) -> Option<crate::window::identity::SubagentPanelKey> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("subagent:").unwrap_or(trimmed);
    if stripped.is_empty() {
        return None;
    }
    serde_json::from_str::<crate::window::identity::SubagentPanelKey>(stripped).ok()
}

pub(crate) fn bump_subscriber() {
    if !in_matching_engine() {
        BRIDGE_STATE_DIRTY.with(|flag| flag.set(true));
        return;
    }
    with_runtime(refresh_cache);
    let rev = SUBSCRIBER.with(|slot| *slot.borrow());
    if let Some(rev) = rev {
        untracked(|| rev.update(|n| *n = n.wrapping_add(1)));
    }
}

/// Retained per-session reader supporting lightweight metadata snapshots,
/// incremental transcript row deltas, and indexed row lookups.
#[class]
pub struct SessionReader {
    key: Option<SessionKey>,
    session_key_json: String,
    last_meta_rev: u64,
    last_transcript_rev: u64,
    last_rows: Option<Arc<Vec<types::TranscriptRowDto>>>,
}

impl Drop for SessionReader {
    fn drop(&mut self) {
        if let Some(key) = &self.key {
            TSX_OPEN_READERS.with(|readers| {
                let mut map = readers.borrow_mut();
                if let Some(count) = map.get_mut(key) {
                    if *count > 1 {
                        *count -= 1;
                    } else {
                        map.remove(key);
                    }
                }
            });
            BRIDGE_STATE_DIRTY.with(|flag| flag.set(true));
        }
    }
}

impl SessionReader {
    fn open(session_key_json: String) -> Self {
        let key = parse_session_key(&session_key_json);
        if let Some(key) = &key {
            TSX_OPEN_READERS.with(|readers| {
                *readers.borrow_mut().entry(key.clone()).or_insert(0) += 1;
            });
            BRIDGE_STATE_DIRTY.with(|flag| flag.set(true));
            if in_matching_engine() {
                with_runtime(refresh_cache);
            }
        }
        Self {
            key,
            session_key_json,
            last_meta_rev: 0,
            last_transcript_rev: 0,
            last_rows: None,
        }
    }

    fn current_source_stamp(&self) -> Option<(bool, u64, usize, Option<u64>)> {
        let key = self.key.as_ref()?;
        if !in_matching_engine() {
            return None;
        }
        with_runtime(|rt| {
            rt.binding.window.store.with_untracked(|store| {
                store
                    .row(key)
                    .map(|row| {
                        (
                            true,
                            row.publication(),
                            row.transcript.len(),
                            row.incarnation,
                        )
                    })
                    .unwrap_or((false, 0, 0, None))
            })
        })
    }

    fn current_entry_parts(
        &self,
    ) -> (
        types::SessionMetaSnapshotDto,
        u64,
        u64,
        Arc<Vec<types::TranscriptRowDto>>,
    ) {
        let Some(key) = &self.key else {
            return (
                types::SessionMetaSnapshotDto::unavailable(&self.session_key_json),
                0,
                0,
                Arc::new(Vec::new()),
            );
        };
        let live_stamp = self.current_source_stamp();
        let cached = BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            let entry = cache.sessions.get(key)?;
            if let Some(stamp) = live_stamp
                && (entry.source_has_row != stamp.0
                    || entry.source_publication != stamp.1
                    || entry.source_row_count != stamp.2
                    || entry.source_incarnation != stamp.3)
            {
                return None;
            }
            Some((
                entry.meta.clone(),
                entry.meta_rev,
                entry.transcript_rev,
                Arc::clone(&entry.rows),
            ))
        });
        if let Some(entry) = cached {
            return entry;
        }
        if in_matching_engine()
            && let Some((rows, rev, meta_rev, meta)) = with_runtime(|rt| {
                commands::ensure_composer_for_session(rt, key);
                let rows = rt.binding.window.store.with_untracked(|store| {
                    store
                        .row(key)
                        .map(|row| projection::project_transcript_rows(&row.transcript))
                        .unwrap_or_default()
                });
                let rev = cache::next_transcript_rev();
                let meta_rev = cache::next_meta_rev();
                let meta = projection::project_session_meta(rt, key, rev, rows.len() as u32);
                (Arc::new(rows), rev, meta_rev, meta)
            })
        {
            return (meta, meta_rev, rev, rows);
        }
        BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            if let Some(entry) = cache.sessions.get(key) {
                (
                    entry.meta.clone(),
                    entry.meta_rev,
                    entry.transcript_rev,
                    Arc::clone(&entry.rows),
                )
            } else {
                (
                    fallback_meta(&cache, Some(key), &self.session_key_json),
                    0,
                    0,
                    Arc::new(Vec::new()),
                )
            }
        })
    }
}

#[class]
impl SessionReader {
    /// Returns the lightweight metadata and composer snapshot without transcript rows.
    pub fn meta(&self) -> types::SessionMetaSnapshotDto {
        let Some(key) = &self.key else {
            return types::SessionMetaSnapshotDto::unavailable(&self.session_key_json);
        };
        let live_stamp = self.current_source_stamp();
        let cached = BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            let entry = cache.sessions.get(key)?;
            if let Some(stamp) = live_stamp
                && (entry.source_has_row != stamp.0
                    || entry.source_publication != stamp.1
                    || entry.source_row_count != stamp.2
                    || entry.source_incarnation != stamp.3)
            {
                return None;
            }
            Some(entry.meta.clone())
        });
        if let Some(meta) = cached {
            return meta;
        }
        if in_matching_engine()
            && let Some(meta) = with_runtime(|rt| {
                commands::ensure_composer_for_session(rt, key);
                let row_count = rt.binding.window.store.with_untracked(|store| {
                    store
                        .row(key)
                        .map(|row| row.transcript.len() as u32)
                        .unwrap_or(0)
                });
                projection::project_session_meta(rt, key, self.last_transcript_rev, row_count)
            })
        {
            return meta;
        }
        BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            if let Some(entry) = cache.sessions.get(key) {
                entry.meta.clone()
            } else {
                fallback_meta(&cache, Some(key), &self.session_key_json)
            }
        })
    }

    /// Returns metadata only when `meta_rev` advanced since the previous pull.
    pub fn meta_if_changed(&mut self) -> Option<types::SessionMetaSnapshotDto> {
        let Some(key) = &self.key else {
            if self.last_meta_rev == 0 {
                self.last_meta_rev = 1;
                return Some(types::SessionMetaSnapshotDto::unavailable(
                    &self.session_key_json,
                ));
            }
            return None;
        };
        let live_stamp = self.current_source_stamp();
        let cached = BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            let entry = cache.sessions.get(key)?;
            if let Some(stamp) = live_stamp
                && (entry.source_has_row != stamp.0
                    || entry.source_publication != stamp.1
                    || entry.source_row_count != stamp.2
                    || entry.source_incarnation != stamp.3)
            {
                return None;
            }
            if self.last_meta_rev != 0 && self.last_meta_rev == entry.meta_rev {
                return Some((entry.meta_rev, None));
            }
            Some((entry.meta_rev, Some(entry.meta.clone())))
        });
        if let Some((rev, maybe_meta)) = cached {
            self.last_meta_rev = rev;
            return maybe_meta;
        }
        let meta = self.meta();
        self.last_meta_rev = cache::next_meta_rev();
        Some(meta)
    }

    /// Computes and returns the minimal transcript delta since the previous pull.
    pub fn pull_transcript_delta(&mut self) -> types::SessionTranscriptDeltaDto {
        let (_, _, rev, rows) = self.current_entry_parts();
        if self.last_rows.is_some() && self.last_transcript_rev == rev {
            return types::SessionTranscriptDeltaDto {
                unchanged: true,
                reset: false,
                rev,
                total: rows.len() as u32,
                patch_start: rows.len() as u32,
                prepend_rows: Vec::new(),
                tail_rows: Vec::new(),
                patches: Vec::new(),
            };
        }
        if let Some(prev) = &self.last_rows
            && Arc::ptr_eq(prev, &rows)
        {
            self.last_transcript_rev = rev;
            return types::SessionTranscriptDeltaDto {
                unchanged: true,
                reset: false,
                rev,
                total: rows.len() as u32,
                patch_start: rows.len() as u32,
                prepend_rows: Vec::new(),
                tail_rows: Vec::new(),
                patches: Vec::new(),
            };
        }
        let delta = compute_transcript_delta(
            self.last_rows.as_deref().map(|v| v.as_slice()),
            rows.as_slice(),
            rev,
        );
        self.last_transcript_rev = rev;
        self.last_rows = Some(rows);
        delta
    }

    /// Returns the number of transcript rows currently projected for this session.
    pub fn row_count(&self) -> u32 {
        let Some(key) = &self.key else {
            return 0;
        };
        if let Some(rows) = &self.last_rows {
            return rows.len() as u32;
        }
        BRIDGE_CACHE.with(|slot| {
            slot.borrow()
                .sessions
                .get(key)
                .map(|entry| entry.rows.len() as u32)
                .unwrap_or(0)
        })
    }

    /// Returns a single projected transcript row by zero-based index, if present.
    pub fn row_at(&self, index: u32) -> Option<types::TranscriptRowDto> {
        let idx = index as usize;
        if let Some(rows) = &self.last_rows {
            return rows.get(idx).cloned();
        }
        let key = self.key.as_ref()?;
        BRIDGE_CACHE.with(|slot| {
            slot.borrow()
                .sessions
                .get(key)
                .and_then(|entry| entry.rows.get(idx).cloned())
        })
    }
}

/// Rust-to-TSX bridge for the Sessions plugin.
#[module]
pub struct MorinoSessions;

#[module]
impl MorinoSessions {
    /// Returns a reactive revision signal bumped whenever session, composer,
    /// draft, sidebar, or rename state changes.
    pub fn subscribe(_cx: &mut ModuleCx) -> Signal<u64> {
        let rev = global::<u64>();
        SUBSCRIBER.with(|slot| *slot.borrow_mut() = Some(rev));
        let binding = RUNTIME.with(|slot| slot.borrow().as_ref().map(|rt| rt.binding.clone()));
        if let Some(binding) = binding {
            wire_subscriber(rev, binding);
        }
        rev
    }

    /// Flushes queued TSX demand, visibility, command, and cache updates
    /// immediately on the current engine commit.
    pub fn flush(_cx: &mut ModuleCx) {
        if in_matching_engine() {
            sync_engine_tick();
        }
    }

    /// Opens an incremental [`SessionReader`] handle scoped to `sessionKeyJson`.
    pub fn open_session(session_key_json: String) -> SessionReader {
        SessionReader::open(session_key_json)
    }

    /// Acquires a `session_reading` demand token for a mounted TSX session pane.
    pub fn acquire_reading_demand(token: String, session_key_json: String) -> bool {
        if token.trim().is_empty() {
            return false;
        }
        let Some(key) = parse_session_key(&session_key_json) else {
            return false;
        };
        TSX_READING_TOKENS.with(|tokens| {
            tokens.borrow_mut().insert(token, key);
        });
        TSX_DEMAND_DIRTY.with(|flag| flag.set(true));
        if in_matching_engine() {
            sync_engine_tick();
        }
        true
    }

    /// Releases a previously acquired `session_reading` demand token.
    pub fn release_reading_demand(token: String) -> bool {
        let removed =
            TSX_READING_TOKENS.with(|tokens| tokens.borrow_mut().remove(&token).is_some());
        if removed {
            TSX_DEMAND_DIRTY.with(|flag| flag.set(true));
            if in_matching_engine() {
                sync_engine_tick();
            }
        }
        removed
    }

    /// Updates session pane visibility/focus, ensures its retained composer host,
    /// and notifies the worker mailbox when visible and connected.
    pub fn set_reading_visible(session_key_json: String, visible: bool, focused: bool) -> bool {
        let Some(key) = parse_session_key(&session_key_json) else {
            return false;
        };
        if in_matching_engine() {
            with_runtime(|rt| {
                commands::apply_reading_visibility(rt, &key, visible, focused);
            })
            .is_some()
        } else {
            PENDING_VISIBILITY.with(|q| q.borrow_mut().push_back((key, visible, focused)));
            BRIDGE_STATE_DIRTY.with(|flag| flag.set(true));
            true
        }
    }

    /// Projects workspace-scoped sidebar sessions, VCS summary, and rename state.
    pub fn workspace_snapshot() -> types::WorkspaceSessionsSnapshotDto {
        if in_matching_engine() {
            return with_runtime(projection::project_workspace_snapshot)
                .unwrap_or_else(types::WorkspaceSessionsSnapshotDto::unavailable);
        }
        BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            if cache.workspace.connected
                || cache.workspace.has_workspace
                || cache.workspace.has_service
                || !cache.workspace.sessions.is_empty()
                || cache.workspace.vcs.is_some()
                || cache.workspace.rename_status.is_some()
            {
                cache.workspace.clone()
            } else {
                types::WorkspaceSessionsSnapshotDto::unavailable()
            }
        })
    }

    /// Projects a single session's pane-header VCS summary (`branch`, `worktree`).
    pub fn session_header(session_key_json: String) -> Option<types::VcsSummaryDto> {
        let key = parse_session_key(&session_key_json)?;
        if in_matching_engine() {
            return with_runtime(|rt| projection::project_session_header(rt, &key)).flatten();
        }
        BRIDGE_CACHE.with(|slot| slot.borrow().vcs_by_workspace.get(&key.workspace).cloned())
    }

    /// Returns the projected subagent status pill summary for one session header.
    pub fn session_subagents(session_key_json: String) -> Option<types::SubagentHeaderSummaryDto> {
        let key = parse_session_key(&session_key_json)?;
        if in_matching_engine() {
            return with_runtime(|rt| projection::project_session_subagents(rt, &key)).flatten();
        }
        BRIDGE_CACHE.with(|slot| slot.borrow().subagents_by_session.get(&key).cloned())
    }

    /// Projects the snapshot for one dedicated tiling subagent panel.
    pub fn subagent_snapshot(subagent_key_json: String) -> types::SubagentPanelSnapshotDto {
        let Some(key) = parse_subagent_key(&subagent_key_json) else {
            return types::SubagentPanelSnapshotDto::unavailable(&subagent_key_json);
        };
        let added = TSX_SUBAGENT_KEYS.with(|set| set.borrow_mut().insert(key.clone()));
        if added {
            BRIDGE_STATE_DIRTY.with(|flag| flag.set(true));
        }
        if in_matching_engine() {
            let (prev_pub, prev_memory) = BRIDGE_CACHE.with(|slot| {
                slot.borrow()
                    .subagent_panels
                    .get(&key)
                    .map(|entry| (entry.snapshot.publication, entry.steer_supported_memory))
                    .unwrap_or((0, false))
            });
            if let Some((snapshot, images, steer_supported_memory)) = with_runtime(|rt| {
                projection::project_subagent_snapshot(rt, &key, prev_memory, prev_pub)
            }) {
                let mut final_snapshot = snapshot;
                BRIDGE_CACHE.with(|slot| {
                    let mut cache = slot.borrow_mut();
                    let rows_changed = cache
                        .subagent_panels
                        .get(&key)
                        .is_none_or(|e| e.snapshot.rows != final_snapshot.rows);
                    if rows_changed {
                        final_snapshot.publication = cache::next_subagent_pub();
                    }
                    cache.subagent_panels.insert(
                        key.clone(),
                        cache::CachedSubagentEntry {
                            snapshot: final_snapshot.clone(),
                            transcript_images: images,
                            steer_supported_memory,
                        },
                    );
                });
                return final_snapshot;
            }
            return types::SubagentPanelSnapshotDto::unavailable(&subagent_key_json);
        }
        BRIDGE_CACHE.with(|slot| {
            slot.borrow()
                .subagent_panels
                .get(&key)
                .map(|entry| entry.snapshot.clone())
                .unwrap_or_else(|| types::SubagentPanelSnapshotDto::unavailable(&subagent_key_json))
        })
    }

    /// Projects a full conversation snapshot for callers that do not keep a [`SessionReader`].
    pub fn session_snapshot(session_key_json: String) -> types::SessionConversationSnapshotDto {
        let Some(key) = parse_session_key(&session_key_json) else {
            return types::SessionConversationSnapshotDto::unavailable(&session_key_json);
        };
        if in_matching_engine() {
            return with_runtime(|rt| projection::project_session_snapshot(rt, &key))
                .unwrap_or_else(|| {
                    types::SessionConversationSnapshotDto::unavailable(&session_key_json)
                });
        }
        BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            if let Some(entry) = cache.sessions.get(&key) {
                let meta = &entry.meta;
                types::SessionConversationSnapshotDto {
                    status: meta.status.clone(),
                    status_message: meta.status_message.clone(),
                    session_key_json: meta.session_key_json.clone(),
                    title: meta.title.clone(),
                    runtime_state: meta.runtime_state.clone(),
                    agent_mark_key: meta.agent_mark_key.clone(),
                    reading_namespace: meta.reading_namespace,
                    incarnation: meta.incarnation,
                    publication: meta.publication,
                    vcs: meta.vcs.clone(),
                    rows: entry.rows.as_ref().clone(),
                    history: meta.history.clone(),
                    navigation: meta.navigation.clone(),
                    composer: meta.composer.clone(),
                }
            } else {
                let meta = fallback_meta(&cache, Some(&key), &session_key_json);
                types::SessionConversationSnapshotDto {
                    status: meta.status,
                    status_message: meta.status_message,
                    session_key_json: meta.session_key_json,
                    title: meta.title,
                    runtime_state: meta.runtime_state,
                    agent_mark_key: meta.agent_mark_key,
                    reading_namespace: meta.reading_namespace,
                    incarnation: meta.incarnation,
                    publication: meta.publication,
                    vcs: meta.vcs,
                    rows: Vec::new(),
                    history: meta.history,
                    navigation: meta.navigation,
                    composer: meta.composer,
                }
            }
        })
    }

    /// Projects the empty-workspace first-prompt draft state.
    pub fn draft_snapshot(workspace_key_json: Option<String>) -> types::DraftEmptySnapshotDto {
        if in_matching_engine() {
            return with_runtime(|rt| {
                projection::project_draft_snapshot(rt, workspace_key_json.as_deref())
            })
            .unwrap_or_else(|| types::DraftEmptySnapshotDto::unavailable(workspace_key_json));
        }
        BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            if workspace_key_json.is_none()
                && (cache.default_draft.connected
                    || cache.default_draft.workspace_key.is_some()
                    || cache.default_draft.busy
                    || cache.default_draft.reset_seq > 0)
            {
                return cache.default_draft.clone();
            }
            types::DraftEmptySnapshotDto {
                workspace_key: workspace_key_json,
                connected: cache.connected,
                busy: cache.draft_busy,
                reset_seq: cache.draft_reset_seq,
                reset_workspace_key: cache.draft_reset_workspace_key.clone(),
            }
        })
    }

    /// Returns a `data:<mime>;base64,...` URI for a transcript image section.
    pub fn image_data_uri(session_key_json: String, section_key: String) -> Option<String> {
        if let Some(key) = parse_session_key(&session_key_json) {
            if in_matching_engine() {
                return with_runtime(|rt| projection::image_data_uri(rt, &key, &section_key))
                    .flatten();
            }
            return BRIDGE_CACHE.with(|slot| {
                let cache = slot.borrow();
                let entry = cache.sessions.get(&key)?;
                let (mime, bytes) = entry.transcript_images.get(&section_key)?;
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                Some(format!("data:{mime};base64,{encoded}"))
            });
        }
        let sub_key = parse_subagent_key(&session_key_json)?;
        if in_matching_engine() {
            return with_runtime(|rt| {
                projection::subagent_image_data_uri(rt, &sub_key, &section_key)
            })
            .flatten();
        }
        BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            let entry = cache.subagent_panels.get(&sub_key)?;
            let (mime, bytes) = entry.transcript_images.get(&section_key)?;
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            Some(format!("data:{mime};base64,{encoded}"))
        })
    }

    /// Returns a `data:<mime>;base64,...` URI for a pending composer attachment.
    pub fn composer_attachment_data_uri(
        session_key_json: String,
        attachment_id: String,
    ) -> Option<String> {
        let key = parse_session_key(&session_key_json)?;
        if in_matching_engine() {
            return with_runtime(|rt| {
                projection::composer_attachment_data_uri(rt, &key, &attachment_id)
            })
            .flatten();
        }
        BRIDGE_CACHE.with(|slot| {
            let cache = slot.borrow();
            let entry = cache.sessions.get(&key)?;
            let (mime, data) = entry.composer_attachment_images.get(&attachment_id)?;
            Some(format!("data:{mime};base64,{data}"))
        })
    }

    /// Dispatches a typed `SessionBridgeCommand` JSON payload and returns
    /// `{ ok, error }`.
    pub fn dispatch(command_json: String) -> types::ActionResultDto {
        if in_matching_engine() {
            return with_runtime(|rt| commands::dispatch(rt, &command_json))
                .unwrap_or_else(|| types::ActionResultDto::err("Sessions worker unavailable"));
        }
        // Validate JSON synchronously so malformed commands fail immediately.
        match serde_json::from_str::<types::SessionBridgeCommand>(&command_json) {
            Ok(_) => {
                let has_runtime = with_runtime(|_| ()).is_some();
                if has_runtime {
                    PENDING_COMMANDS.with(|q| q.borrow_mut().push_back(command_json));
                    BRIDGE_STATE_DIRTY.with(|flag| flag.set(true));
                    types::ActionResultDto::ok()
                } else {
                    types::ActionResultDto::err("Sessions worker unavailable")
                }
            }
            Err(err) => types::ActionResultDto::err(format!("Invalid session command: {err}")),
        }
    }

    /// Returns static capability flags for diagnostics and contract tests.
    pub fn capabilities() -> Vec<String> {
        vec![
            "daemon-worker".to_owned(),
            "composer-ime".to_owned(),
            "transcript-projection".to_owned(),
            "incremental-session-reader".to_owned(),
        ]
    }
}

pub(crate) fn register(registry: &mut Registry) {
    crate::i18n::register();
    registry.module::<MorinoSessions>().class::<SessionReader>();
}
