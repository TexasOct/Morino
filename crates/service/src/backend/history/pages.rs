//! Worker-only bounded reader registry. No history payloads are cached here.
//! Reader IO happens outside the registry lock, never on the service worker.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use octarium_agent_protocol::{
    AgentCatalogError, HistoryContinuation, HistoryIndexLimits, HistoryOpenLimits,
    HistoryPageError, HistoryPageLimits, HistoryPageSource, NativeSessionIdentity,
    SavedHistoryWindow,
};
use octarium_api::{
    BackendError, ErrorCode, SessionHistoryPage,
    backend::HistoryPageOwner,
    identity::{ServiceId, SessionKey},
};

// Shared observation policy; cursor and payload limits stay service-local
// because they measure reader handles, not encoded client pages.
const VIEWS: usize = octarium_api::HISTORY_RETENTION.sessions;
const CURSORS: usize = 64;
const JOBS: usize = octarium_api::HISTORY_RETENTION.concurrent_reads;
const TTL: Duration = octarium_api::HISTORY_RETENTION.ttl;
// Indexed views retain more than ordinary open descriptors. Share their TTL
// and retirement, but give construction and residency their own workspace cap.
const INDEX_VIEWS: usize = 2;
const INDEX_BYTES: u64 = 512 * 1024 * 1024;
pub(in crate::backend) const INDEX_RECORDS: usize = 128 * 1024;

type Reader = Arc<Mutex<View>>;

/// Shared native proof/source, never the owner of a cursor or view TTL.
struct Source {
    fence: Fence,
    native: Mutex<Box<dyn HistoryPageSource>>,
}

/// The cold session pins only the exact indexed source revision.
#[derive(Clone)]
pub(in crate::backend) struct PinnedIndex(Arc<Source>);

impl PinnedIndex {
    /// Cheap freshness probe for a retained cold source. Lock contention
    /// defers to the read path, which validates under the reader lock.
    pub fn is_current(&self) -> bool {
        let Ok(source) = self.0.native.try_lock() else {
            return true;
        };
        let fence_current = match self.0.fence.validate() {
            Ok(()) => true,
            Err(error) if error.code == ErrorCode::Busy => true,
            Err(_) => false,
        };
        let source_current = match source.validate_view() {
            Ok(()) => true,
            Err(HistoryPageError::Catalog(AgentCatalogError::RegistryBusy)) => true,
            Err(_) => false,
        };
        fence_current && source_current
    }

    pub fn validate(&self) -> Result<(), BackendError> {
        let source = self.0.native.try_lock().map_err(|_| index_busy())?;
        self.0.fence.validate()?;
        source.validate_view().map_err(map_error)
    }

    pub fn read_exact(
        &self,
        since: Option<&str>,
    ) -> Result<octarium_domain::session::history::HistoryBatch, BackendError> {
        let mut source = self.0.native.try_lock().map_err(|_| index_busy())?;
        self.0.fence.validate()?;
        let batch = source
            .read_exact_history(since)
            .map_err(|error| match error {
                HistoryPageError::AnchorNotFound => refusal(
                    ErrorCode::Rejected,
                    "History cursor is unavailable; request full history",
                ),
                other => map_error(other),
            })?;
        self.0.fence.validate()?;
        Ok(batch)
    }
}

#[derive(Clone)]
pub(in crate::backend) struct Fence {
    pub key: SessionKey,
    pub bookmark: Option<octarium_api::MessageKey>,
    pub incarnation: u64,
    pub native: NativeSessionIdentity,
    pub authority: Option<Arc<dyn octarium_agent_protocol::AgentCatalog>>,
    pub connection: Option<HistoryPageOwner>,
}
impl PartialEq for Fence {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.incarnation == other.incarnation
            && self.native == other.native
    }
}
impl Fence {
    pub fn validate(&self) -> Result<(), BackendError> {
        validate_connection(self.connection.as_ref())?;
        if let Some(catalog) = &self.authority {
            catalog
                .validate_history_identity(&self.native)
                .map_err(history_authority_error)?;
        }
        Ok(())
    }
}
struct View {
    cursors: HashMap<u64, HistoryContinuation>,
    next_cursor: u64,
}
struct Slot {
    touched: Instant,
    reader: Reader,
    source: Arc<Source>,
    connection: Option<HistoryPageOwner>,
    bounded_bookmark: bool,
}
struct IndexSlot {
    touched: Instant,
    source: Arc<Source>,
    cold: bool,
}
#[derive(Default)]
struct State {
    next: u64,
    active: usize,
    cleanup: bool,
    index_builds: Vec<(Fence, bool)>,
    views: HashMap<u64, Slot>,
    indexes: Vec<IndexSlot>,
}
#[derive(Clone, Default)]
pub(in crate::backend) struct PageReaders(Arc<Mutex<State>>);

#[derive(Debug)]
pub(in crate::backend) struct AdmissionError {
    pub cause: &'static str,
    pub error: BackendError,
}
impl AdmissionError {
    fn new(cause: &'static str, error: BackendError) -> Self {
        Self { cause, error }
    }
}

#[derive(Clone, Copy)]
pub(in crate::backend) enum PageAnchor<'a> {
    Hint(Option<&'a str>),
    Required(Option<&'a str>),
}
impl PageAnchor<'_> {
    pub fn is_some(self) -> bool {
        matches!(self, Self::Hint(Some(_)) | Self::Required(Some(_)))
    }
}

/// Admission reserves a job before spawning, so a blocked adapter cannot cause
/// unbounded queued jobs. Drop returns the reservation even during unwinding.
pub(in crate::backend) struct ReadJob {
    owner: PageReaders,
    fence: Fence,
    before: Option<(u64, u64, Reader, Arc<Source>)>,
    /// Tail-only native id; a strict read is not allowed to fall back to EOF.
    anchor: Option<String>,
    strict_anchor: bool,
    pub(in crate::backend) required_entry: Option<String>,
    bounded_bookmark: bool,
    pinned: Option<PinnedIndex>,
    service: ServiceId,
}
/// Longest anchor accepted; oversized legacy hints are ignored.
const ANCHOR_LIMIT: usize = octarium_api::MAX_ENTRY_ID_UTF16;
fn refusal(code: ErrorCode, message: &'static str) -> BackendError {
    BackendError::new(code, message)
}
fn validate_connection(connection: Option<&HistoryPageOwner>) -> Result<(), BackendError> {
    if connection.is_some_and(|owner| !owner.is_open()) {
        return Err(refusal(ErrorCode::Closed, "history connection closed"));
    }
    Ok(())
}

fn same_connection(a: Option<&HistoryPageOwner>, b: Option<&HistoryPageOwner>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.same_owner(b),
        _ => false,
    }
}

impl Slot {
    fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.touched) >= TTL
            || validate_connection(self.connection.as_ref()).is_err()
    }
}

fn index_busy() -> BackendError {
    refusal(ErrorCode::Busy, "history index is in use or being built")
}
fn reset() -> BackendError {
    refusal(
        ErrorCode::HistoryResetRequired,
        "history view expired or changed; load a fresh tail",
    )
}
pub(in crate::backend) fn history_authority_error(error: AgentCatalogError) -> BackendError {
    match error {
        AgentCatalogError::RegistryBusy => {
            refusal(ErrorCode::Busy, "history ownership registry is busy")
        }
        AgentCatalogError::Io { .. } => refusal(
            ErrorCode::WorkerFailed,
            "history ownership registry is unavailable",
        ),
        AgentCatalogError::Unsupported => {
            refusal(ErrorCode::Unsupported, "history catalog is unavailable")
        }
        _ => reset(),
    }
}

pub(in crate::backend) fn history_authority_cause(error: &BackendError) -> &'static str {
    match error.code {
        ErrorCode::Busy => "registry_busy",
        ErrorCode::Closed => "closed",
        ErrorCode::WorkerFailed => "worker",
        ErrorCode::Unsupported => "unsupported",
        _ => "scope_changed",
    }
}

fn map_error(error: HistoryPageError) -> BackendError {
    let code = match error {
        HistoryPageError::Catalog(AgentCatalogError::RegistryBusy) => {
            return history_authority_error(AgentCatalogError::RegistryBusy);
        }
        HistoryPageError::Catalog(AgentCatalogError::Unsupported) => ErrorCode::Unsupported,
        HistoryPageError::OversizedEntry => ErrorCode::Oversized,
        HistoryPageError::AnchorNotFound => ErrorCode::NotFound,
        HistoryPageError::ResetRequired
        | HistoryPageError::Catalog(AgentCatalogError::Conflict { .. }) => {
            ErrorCode::HistoryResetRequired
        }
        HistoryPageError::InvalidLimits
        | HistoryPageError::InvalidContinuation
        | HistoryPageError::ForeignContinuation => ErrorCode::InvalidInput,
        _ => ErrorCode::ReadFailed,
    };
    BackendError::new(code, error.to_string())
}
impl PageReaders {
    /// Retirement must observe an empty registry, not merely no outstanding
    /// producers: a contended cleanup admission may not have spawned one yet.
    pub fn retirement_ready(&self) -> Result<bool, BackendError> {
        let state = self
            .0
            .try_lock()
            .map_err(|_| refusal(ErrorCode::Busy, "history reader registry is busy"))?;
        Ok(state.views.is_empty()
            && state.indexes.is_empty()
            && state.active == 0
            && !state.cleanup
            && state.index_builds.is_empty())
    }
    pub fn needs_cleanup(&self, now: Instant, all: bool) -> bool {
        self.0.try_lock().is_ok_and(|state| {
            !state.cleanup
                && (state
                    .views
                    .values()
                    .any(|slot| Arc::strong_count(&slot.reader) == 1 && (all || slot.expired(now)))
                    || state.indexes.iter().any(|slot| {
                        Arc::strong_count(&slot.source) == 1
                            && (all || now.saturating_duration_since(slot.touched) >= TTL)
                    }))
        })
    }
    pub fn take_cleanup(&self, now: Instant, all: bool) -> Option<CleanupJob> {
        let mut state = self.0.try_lock().ok()?;
        if state.cleanup {
            return None;
        }
        let ids: Vec<_> = state
            .views
            .iter()
            .filter(|(_, slot)| Arc::strong_count(&slot.reader) == 1 && (all || slot.expired(now)))
            .map(|(id, _)| *id)
            .collect();
        let slots: Vec<_> = ids
            .into_iter()
            .filter_map(|id| state.views.remove(&id))
            .collect();
        // Detached views still hold source references until this cleanup runs.
        // Count those references so the same job can retire both layers.
        let mut indexes = Vec::new();
        state.indexes.retain(|index| {
            let detached = slots
                .iter()
                .filter(|slot| Arc::ptr_eq(&slot.source, &index.source))
                .count();
            if Arc::strong_count(&index.source) == 1 + detached
                && (all || now.saturating_duration_since(index.touched) >= TTL)
            {
                indexes.push(index.source.clone());
                false
            } else {
                true
            }
        });
        if slots.is_empty() && indexes.is_empty() {
            return None;
        }
        state.cleanup = true;
        Some(CleanupJob {
            owner: self.clone(),
            slots,
            indexes,
        })
    }
    pub fn admit(
        &self,
        service: ServiceId,
        mut fence: Fence,
        before: Option<&str>,
        anchor: PageAnchor<'_>,
        now: Instant,
    ) -> Result<ReadJob, AdmissionError> {
        let valid_anchor = |anchor: &str| !anchor.is_empty() && anchor.len() <= ANCHOR_LIMIT;
        let (anchor, strict_anchor) = match anchor {
            PageAnchor::Hint(anchor) => (
                anchor.filter(|anchor| before.is_none() && valid_anchor(anchor)),
                false,
            ),
            PageAnchor::Required(Some(anchor)) if before.is_none() && valid_anchor(anchor) => {
                (Some(anchor), true)
            }
            PageAnchor::Required(_) => {
                return Err(AdmissionError::new(
                    "invalid_anchor",
                    refusal(
                        ErrorCode::InvalidInput,
                        "strict history requires an anchor and no continuation",
                    ),
                ));
            }
        };
        validate_connection(fence.connection.as_ref())
            .map_err(|error| AdmissionError::new("closed", error))?;
        let invalid_cursor = || AdmissionError::new("invalid_cursor", reset());
        service
            .validate_workspace(&fence.key.workspace)
            .map_err(|error| AdmissionError::new("scope_changed", error))?;
        let before = before
            .map(|token| {
                if token.len() > 128 {
                    return Err(invalid_cursor());
                }
                let prefix = format!("hp-{:x}-", service.epoch);
                let rest = token.strip_prefix(&prefix).ok_or_else(invalid_cursor)?;
                let (view, cursor) = rest.split_once('-').ok_or_else(invalid_cursor)?;
                Ok((
                    view.parse::<u64>().map_err(|_| invalid_cursor())?,
                    cursor.parse::<u64>().map_err(|_| invalid_cursor())?,
                ))
            })
            .transpose()?;
        let mut state = self.0.try_lock().map_err(|_| {
            AdmissionError::new(
                "busy",
                refusal(ErrorCode::Busy, "history reader registry is busy"),
            )
        })?;
        if state.active >= JOBS {
            return Err(AdmissionError::new(
                "backpressure",
                refusal(ErrorCode::QueueFull, "history read capacity exhausted"),
            ));
        }
        let mut bounded_bookmark = false;
        let before = if let Some((view, cursor)) = before {
            let slot = state
                .views
                .get(&view)
                .filter(|slot| same_connection(slot.connection.as_ref(), fence.connection.as_ref()))
                .ok_or_else(|| AdmissionError::new("view_missing", reset()))?;
            if slot.expired(now) {
                return Err(AdmissionError::new("view_expired", reset()));
            }
            if slot.source.fence != fence {
                return Err(AdmissionError::new("view_changed", reset()));
            }
            // Retain the admitted view through queue delay, and carry its original authority.
            fence.authority = slot.source.fence.authority.clone();
            bounded_bookmark = slot.bounded_bookmark;
            Some((view, cursor, slot.reader.clone(), slot.source.clone()))
        } else {
            None
        };
        state.active += 1;
        Ok(ReadJob {
            owner: self.clone(),
            service,
            fence,
            before,
            anchor: anchor.map(str::to_owned),
            strict_anchor,
            required_entry: None,
            bounded_bookmark,
            pinned: None,
        })
    }
}
pub(in crate::backend) struct CleanupJob {
    owner: PageReaders,
    slots: Vec<Slot>,
    indexes: Vec<Arc<Source>>,
}
impl Drop for CleanupJob {
    fn drop(&mut self) {
        // Invoked only by the accounted opening worker, outside the registry lock.
        self.slots.clear();
        self.indexes.clear();
        if let Ok(mut state) = self.owner.0.lock() {
            state.cleanup = false;
        }
    }
}
impl Drop for ReadJob {
    fn drop(&mut self) {
        // Only worker jobs use this short lock; no IO or adapter call holds it.
        if let Ok(mut state) = self.owner.0.lock() {
            state.active = state.active.saturating_sub(1);
        }
    }
}
struct IndexBuild {
    owner: PageReaders,
    fence: Fence,
}
impl Drop for IndexBuild {
    fn drop(&mut self) {
        if let Ok(mut state) = self.owner.0.lock()
            && let Some(pos) = state
                .index_builds
                .iter()
                .position(|(f, _)| f == &self.fence)
        {
            state.index_builds.remove(pos);
        }
    }
}
impl ReadJob {
    pub fn fence(&self) -> Fence {
        self.fence.clone()
    }

    pub fn use_pin(&mut self, pin: &PinnedIndex) -> Result<(), BackendError> {
        if self.fence != pin.0.fence
            || self
                .before
                .as_ref()
                .is_some_and(|(_, _, _, source)| !Arc::ptr_eq(source, &pin.0))
        {
            return Err(reset());
        }
        self.fence.authority = pin.0.fence.authority.clone();
        self.pinned = Some(pin.clone());
        Ok(())
    }

    fn validate_cold_fence(&self) -> Result<(), BackendError> {
        let mut attempt = 0;
        loop {
            match self.fence.validate() {
                Err(error) if error.code == ErrorCode::Busy && attempt < 5 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                other => return other,
            }
        }
    }

    fn begin_cold_index_build(&self) -> Result<IndexBuild, BackendError> {
        let mut attempt = 0;
        loop {
            match self.begin_index_build(true) {
                Err(error) if error.code == ErrorCode::Busy && attempt < 5 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                other => return other,
            }
        }
    }

    pub fn open_cold(
        self,
        open: impl FnOnce(HistoryIndexLimits) -> Result<Box<dyn HistoryPageSource>, HistoryPageError>,
    ) -> Result<Option<(PinnedIndex, SavedHistoryWindow)>, BackendError> {
        let _build = self.begin_cold_index_build()?;
        self.validate_cold_fence()?;
        let limits = HistoryIndexLimits::new(INDEX_BYTES, INDEX_RECORDS).expect("index limits");
        let window = HistoryPageLimits::new(128)
            .expect("cold entry limit")
            .with_byte_budget(4 * 1024 * 1024, 4 * 1024 * 1024)
            .expect("cold byte limit");
        let mut source = match open(limits) {
            Ok(source) => source,
            // The cold optimization is optional. Keep the full reader's error
            // and source-missing semantics on the compatibility path.
            Err(HistoryPageError::ResetRequired) => return Err(reset()),
            Err(_) => return Ok(None),
        };
        let window = match source.saved_window(window) {
            Ok(Some(window)) => window,
            Ok(None) | Err(HistoryPageError::OversizedEntry | HistoryPageError::ScanLimit) => {
                return Ok(None);
            }
            Err(error) => return Err(map_error(error)),
        };
        self.validate_cold_fence()?;
        let pin = self.register_index(source, true)?;
        Ok(Some((pin, window)))
    }

    fn new_source(&self, source: Box<dyn HistoryPageSource>) -> Arc<Source> {
        let mut fence = self.fence.clone();
        // Source authority is reusable across owners; connection custody is not.
        fence.connection = None;
        Arc::new(Source {
            fence,
            native: Mutex::new(source),
        })
    }

    fn register_index(
        &self,
        source: Box<dyn HistoryPageSource>,
        cold: bool,
    ) -> Result<PinnedIndex, BackendError> {
        let source = self.new_source(source);
        let mut state = self.owner.0.lock().map_err(|_| reset())?;
        state.indexes.push(IndexSlot {
            touched: Instant::now(),
            source: source.clone(),
            cold,
        });
        Ok(PinnedIndex(source))
    }

    fn bounded_bookmark(&self) -> bool {
        self.required_entry.is_some() || self.bounded_bookmark
    }

    fn open_view(
        &self,
        source: Arc<Source>,
        reuse_legacy: bool,
    ) -> Result<(u64, Reader), BackendError> {
        self.fence.validate()?;
        let mut state = self.owner.0.lock().map_err(|_| reset())?;
        let now = Instant::now();
        if reuse_legacy
            && self.fence.connection.is_none()
            && let Some((&id, slot)) = state.views.iter().find(|(_, slot)| {
                Arc::ptr_eq(&slot.source, &source)
                    && slot.connection.is_none()
                    && slot.bounded_bookmark == self.bounded_bookmark()
                    && !slot.expired(now)
            })
        {
            return Ok((id, slot.reader.clone()));
        }
        let id = state.next.checked_add(1).ok_or_else(reset)?;
        let removed = if state.views.len() >= VIEWS {
            let oldest = state
                .views
                .iter()
                .filter(|(_, slot)| {
                    Arc::strong_count(&slot.reader) == 1
                        && (slot.expired(now)
                            || same_connection(
                                slot.connection.as_ref(),
                                self.fence.connection.as_ref(),
                            ))
                })
                .min_by_key(|(_, slot)| (!slot.expired(now), slot.touched))
                .map(|(id, _)| *id)
                .ok_or_else(|| refusal(ErrorCode::Busy, "history reader capacity is in use"))?;
            state.views.remove(&oldest)
        } else {
            None
        };
        let reader = Arc::new(Mutex::new(View {
            cursors: HashMap::new(),
            next_cursor: 0,
        }));
        state.next = id;
        state.views.insert(
            id,
            Slot {
                touched: now,
                reader: reader.clone(),
                source,
                connection: self.fence.connection.clone(),
                bounded_bookmark: self.bounded_bookmark(),
            },
        );
        drop(state);
        drop(removed);
        Ok((id, reader))
    }

    /// A fresh bookmark can reuse a still-current proof. Its view is separate.
    fn cached_index(&self) -> Result<Option<PinnedIndex>, BackendError> {
        let cached = self
            .owner
            .0
            .lock()
            .map_err(|_| reset())?
            .indexes
            .iter()
            .find(|slot| slot.source.fence == self.fence && slot.touched.elapsed() < TTL)
            .map(|slot| PinnedIndex(slot.source.clone()));
        let Some(pin) = cached else { return Ok(None) };
        match pin.validate() {
            Ok(()) => Ok(Some(pin)),
            Err(error) if error.code == ErrorCode::HistoryResetRequired => {
                self.remove_index(&pin.0, true)?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    fn remove_index(&self, source: &Arc<Source>, stale: bool) -> Result<(), BackendError> {
        let mut state = self.owner.0.lock().map_err(|_| reset())?;
        if let Some(i) = state
            .indexes
            .iter()
            .position(|slot| Arc::ptr_eq(&slot.source, source))
        {
            let removed = Self::detach_index(&mut state, i, stale, 1)?;
            drop(state);
            drop(removed);
        }
        Ok(())
    }

    /// Never discard another owner's live view for index capacity. A proven
    /// stale revision may be removed, but only when no pending read or cold pin owns it.
    fn detach_index(
        state: &mut State,
        i: usize,
        stale: bool,
        borrowed: usize,
    ) -> Result<(IndexSlot, Vec<Slot>), BackendError> {
        let source = &state.indexes[i].source;
        let now = Instant::now();
        let mut ids = Vec::new();
        for (&id, slot) in &state.views {
            if Arc::ptr_eq(&slot.source, source) {
                if Arc::strong_count(&slot.reader) != 1
                    || !(stale || slot.connection.is_none() || slot.expired(now))
                {
                    return Err(index_busy());
                }
                ids.push(id);
            }
        }
        if Arc::strong_count(source) != 1 + ids.len() + borrowed {
            return Err(index_busy());
        }
        let slots = ids
            .into_iter()
            .filter_map(|id| state.views.remove(&id))
            .collect();
        Ok((state.indexes.remove(i), slots))
    }

    fn begin_index_build(&self, cold: bool) -> Result<IndexBuild, BackendError> {
        if cold {
            // Retry can encounter an obsolete proof still referenced by browse
            // views. Discard those views only after validating that exact proof,
            // not because a different connection asked to open the session.
            let previous = self
                .owner
                .0
                .lock()
                .map_err(|_| reset())?
                .indexes
                .iter()
                .find(|slot| slot.cold && slot.source.fence == self.fence)
                .map(|slot| PinnedIndex(slot.source.clone()));
            if let Some(previous) = previous {
                match previous.validate() {
                    Err(error) if error.code == ErrorCode::HistoryResetRequired => {
                        self.remove_index(&previous.0, true)?;
                    }
                    Ok(()) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let mut state = self.owner.0.lock().map_err(|_| reset())?;
        if state.cleanup || state.index_builds.iter().any(|(f, _)| f == &self.fence) {
            return Err(index_busy());
        }
        let limit = if cold { VIEWS } else { INDEX_VIEWS };
        let builds = state
            .index_builds
            .iter()
            .filter(|(_, build_cold)| *build_cold == cold)
            .count();
        let mut removed = None;
        if let Some(i) = state
            .indexes
            .iter()
            .position(|slot| slot.cold == cold && slot.source.fence == self.fence)
        {
            // Another worker may have published since our cache lookup.
            if !cold && state.indexes[i].touched.elapsed() < TTL {
                return Err(index_busy());
            }
            // A cold retry replaces its old proof only after the session dropped its pin.
            removed = Some(Self::detach_index(&mut state, i, false, 0)?);
        } else if state
            .indexes
            .iter()
            .filter(|slot| slot.cold == cold)
            .count()
            + builds
            >= limit
        {
            let mut candidates: Vec<_> = state
                .indexes
                .iter()
                .enumerate()
                .filter(|(_, slot)| slot.cold == cold)
                .map(|(i, slot)| (slot.touched, i))
                .collect();
            candidates.sort_unstable();
            for (_, i) in candidates {
                if let Ok(detached) = Self::detach_index(&mut state, i, false, 0) {
                    removed = Some(detached);
                    break;
                }
            }
            if removed.is_none() {
                return Err(index_busy());
            }
        }
        let mut fence = self.fence.clone();
        fence.connection = None;
        state.index_builds.push((fence.clone(), cold));
        drop(state);
        drop(removed);
        Ok(IndexBuild {
            owner: self.owner.clone(),
            fence,
        })
    }
    #[cfg(test)]
    pub fn read(
        self,
        open: impl FnOnce(HistoryOpenLimits) -> Result<Box<dyn HistoryPageSource>, HistoryPageError>,
    ) -> Result<SessionHistoryPage, BackendError> {
        self.read_logged(open, None::<fn(HistoryIndexLimits) -> _>, None, 0)
    }

    pub fn read_logged(
        self,
        open: impl FnOnce(HistoryOpenLimits) -> Result<Box<dyn HistoryPageSource>, HistoryPageError>,
        open_index: Option<
            impl FnOnce(HistoryIndexLimits) -> Result<Box<dyn HistoryPageSource>, HistoryPageError>,
        >,
        logger: Option<&octarium_logging::Logger>,
        sequence: u64,
    ) -> Result<SessionHistoryPage, BackendError> {
        let older = self.before.is_some();
        let anchored = self.anchor.is_some();
        let log = |stage, cause, stats: Option<(&octarium_agent_protocol::HistoryPage, bool)>| {
            if let Some(logger) = logger {
                logger.emit(
                    &octarium_telemetry::HISTORY_PAGE_READ,
                    &octarium_logging::LogContext::new(),
                    |fields| {
                        fields
                            .label("stage", stage)
                            .label("cause", cause)
                            .unsigned("backend_sequence", sequence)
                            .boolean("older", older)
                            .boolean("anchored", anchored);
                        if let Some((page, has_older)) = stats {
                            fields
                                .unsigned("entries", page.entries.len() as u64)
                                .unsigned("source_bytes", page.source_bytes as u64)
                                .unsigned("scanned_bytes", page.scanned_bytes as u64)
                                .boolean("has_older", has_older);
                        }
                    },
                );
            }
        };
        let read_error = |cause, error| {
            log("read", cause, None);
            error
        };
        self.fence
            .validate()
            .map_err(|error| read_error(history_authority_cause(&error), error))?;
        let native_cause = |error: &HistoryPageError| match error {
            HistoryPageError::ResetRequired => "source_changed",
            HistoryPageError::ScanLimit => "scan_limit",
            HistoryPageError::OversizedEntry => "oversized",
            HistoryPageError::Catalog(AgentCatalogError::Unsupported) => "unsupported",
            HistoryPageError::Catalog(AgentCatalogError::RegistryBusy) => "registry_busy",
            HistoryPageError::Catalog(AgentCatalogError::Conflict { .. }) => "scope_changed",
            HistoryPageError::AnchorNotFound => "anchor_not_found",
            HistoryPageError::Catalog(_) => "catalog",
            _ => "invalid",
        };
        let native_error = |stage, error| {
            log(stage, native_cause(&error), None);
            map_error(error)
        };
        let (id, cursor, existing, source, reuse_legacy) =
            if let Some((id, cursor, reader, source)) = self.before.as_ref() {
                (
                    *id,
                    Some(*cursor),
                    Some(reader.clone()),
                    source.clone(),
                    false,
                )
            } else {
                let (source, indexed) = if let Some(pin) = &self.pinned {
                    (pin.0.clone(), true)
                } else {
                    let regular = || {
                        let source = open(HistoryOpenLimits::default())
                            .map_err(|error| native_error("open", error))?;
                        Ok((self.new_source(source), false))
                    };
                    if let Some(open_index) = open_index.filter(|_| self.required_entry.is_some()) {
                        if let Some(cached) = self.cached_index()? {
                            (cached.0, true)
                        } else {
                            let build = self.begin_index_build(false)?;
                            let limits = HistoryIndexLimits::new(INDEX_BYTES, INDEX_RECORDS)
                                .expect("valid service index limits");
                            match open_index(limits) {
                                Ok(source) => {
                                    self.fence.validate()?;
                                    (self.register_index(source, false)?.0, true)
                                }
                                Err(
                                    error @ (HistoryPageError::Catalog(
                                        AgentCatalogError::Unsupported,
                                    )
                                    | HistoryPageError::ScanLimit
                                    | HistoryPageError::InvalidRecord),
                                ) => {
                                    log("open", native_cause(&error), None);
                                    drop(build);
                                    regular()?
                                }
                                Err(error) => return Err(native_error("open", error)),
                            }
                        }
                    } else {
                        regular()?
                    }
                };
                (0, None, None, source, indexed)
            };
        let before = match (cursor, existing.as_ref()) {
            (Some(cursor), Some(reader)) => Some(
                reader
                    .try_lock()
                    .map_err(|_| index_busy())?
                    .cursors
                    .get(&cursor)
                    .cloned()
                    .ok_or_else(|| read_error("cursor_missing", reset()))?,
            ),
            _ => None,
        };
        if source.fence != self.fence {
            return Err(read_error("view_changed", reset()));
        }
        source
            .fence
            .validate()
            .map_err(|error| read_error(history_authority_cause(&error), error))?;
        let mut native = source
            .native
            .try_lock()
            .map_err(|_| read_error("busy", index_busy()))?;
        let mut limits = HistoryPageLimits::default();
        if self.bounded_bookmark() {
            limits = limits
                .with_byte_budget(4 * 1024 * 1024, 8 * 1024 * 1024)
                .expect("valid bookmark page limits");
        }
        let page = match (
            before.as_ref(),
            self.anchor.as_deref(),
            self.required_entry.as_deref(),
        ) {
            (None, anchor, Some(target)) => native.read_bookmark(target, anchor, limits),
            (None, Some(anchor), None) => {
                match native.read_tail_before(anchor, limits) {
                    // Only legacy hints can degrade to an unanchored EOF read.
                    Err(
                        error @ (HistoryPageError::AnchorNotFound
                        | HistoryPageError::Catalog(AgentCatalogError::Unsupported)),
                    ) if !self.strict_anchor => {
                        log("anchor_fallback", native_cause(&error), None);
                        native.read(None, limits)
                    }
                    other => other,
                }
            }
            _ => native.read(before.as_ref(), limits),
        }
        .map_err(|error| native_error("read", error))?;
        if let Some(id) = &self.required_entry
            && page
                .entries
                .iter()
                .filter(|entry| entry.meta.id.as_ref() == Some(id))
                .count()
                != 1
        {
            return Err(read_error(
                "anchor_not_found",
                refusal(
                    ErrorCode::NotFound,
                    "history bookmark is not in the bounded native window",
                ),
            ));
        }
        // Validate the adapter's entry count and continuity bounds, not its byte counters.
        if page.entries.len() > HistoryPageLimits::default().max_entries()
            || page
                .continuity
                .as_ref()
                .is_some_and(|continuity| !continuity.is_valid_for(page.entries.len()))
        {
            return Err(read_error(
                "oversized",
                refusal(
                    ErrorCode::Oversized,
                    "history adapter exceeded its page budget",
                ),
            ));
        }
        source
            .fence
            .validate()
            .and_then(|()| validate_connection(self.fence.connection.as_ref()))
            .map_err(|error| read_error(history_authority_cause(&error), error))?;
        // Keep the native read serialized through token publication (legacy
        // indexed calls can share a view). No registry lock was held during IO.
        let (id, reader) = match existing {
            Some(reader) => (id, reader),
            None => self.open_view(source.clone(), reuse_legacy)?,
        };
        let mut view = reader.lock().map_err(|_| reset())?;
        let mut page = page;
        let next = page.next_older.take();
        let next_older = if let Some(next) = next {
            view.next_cursor = view
                .next_cursor
                .checked_add(1)
                .ok_or_else(|| read_error("cursor_missing", reset()))?;
            let token = view.next_cursor;
            if view.cursors.len() >= CURSORS
                && let Some(oldest) = view.cursors.keys().copied().min()
            {
                view.cursors.remove(&oldest);
            }
            view.cursors.insert(token, next);
            Some(format!("hp-{:x}-{id}-{token}", self.service.epoch))
        } else {
            None
        };
        drop(view);
        drop(native);
        // In-use views cannot be pruned or evicted. Start idle TTL after IO.
        let mut state = self
            .owner
            .0
            .lock()
            .map_err(|_| read_error("view_changed", reset()))?;
        let now = Instant::now();
        if let Some(slot) = state.views.get_mut(&id) {
            slot.touched = now;
        }
        if let Some(index) = state
            .indexes
            .iter_mut()
            .find(|index| Arc::ptr_eq(&index.source, &source))
        {
            index.touched = now;
        }
        drop(state);
        log("complete", "none", Some((&page, next_older.is_some())));
        Ok(SessionHistoryPage {
            session: self.fence.key.clone(),
            service: self.service.clone(),
            incarnation: self.fence.incarnation,
            view: format!("hp-{:x}-{id}", self.service.epoch),
            continuity: page.continuity,
            entries: page.entries,
            next_older,
            source_bytes: page.source_bytes as u64,
            scanned_bytes: page.scanned_bytes as u64,
        })
    }
}

#[cfg(test)]
mod tests;
