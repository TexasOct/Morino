//! Saved-history paging for one observed session.
//!
//! The controller owns the page cursor and the bounded saved-history prefix;
//! the message projector joins that prefix to the live snapshot, so a page
//! never becomes execution authority or an alternate transcript.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::message::{
    navigation::{Navigation, NavigationIntent, NavigationView, ViewportAnchor, ViewportSample},
    rows::{RowId, TranscriptRow},
    transcripts::{CapturedViewport, HistoryJoin, Transcripts},
};
use morino_api::{
    BackendError, BackendHandle, ErrorCode, MessageKey, Query, QueryResult, RequestHandle,
    RequestPoll, ServiceId, SessionHistoryPage, SessionKey, Wake,
    snapshots::{SessionSnapshot, ViewportSource},
};
use morino_domain::{
    TimelineItem,
    session::history::{CanonicalEntryKind, EntryMeta, SessionEntry, SessionEntryKind},
    settings::locale::SupportedLocale,
};
use morino_logging::Logger;

mod admission;
mod logging;
mod recovery;
mod window;
use admission::{AdmissionError, MAX_WINDOW_ENTRIES, checked_entries};
use recovery::{Attempt, Recovery};
#[cfg(test)]
mod tests;

/// One failed retriable attempt is retried after this delay. It is a dispatch
/// cadence, not a timer: a waiting lane is admitted by the next command pass
/// that observes the due instant.
const RETRY_DELAY: Duration = Duration::from_millis(150);
/// Bound retry admissions in one command pass so many overdue lanes cannot
/// monopolize the backend queue. Remaining due lanes wait for the next pass.
const MAX_RETRY_ADMISSIONS: usize = 4;

/// Direction of one saved-history request. `Newer` never reads a page: it
/// returns over parked entries the window slid past, or reopens the tail the
/// reader made room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryRequest {
    Tail,
    Older,
    Newer,
}

/// Local read admission for one lane. A lane owns at most one receipt or one
/// scheduled retry, so loading is derived instead of stored separately.
enum ReadState {
    Idle,
    InFlight {
        request: RequestHandle<QueryResult>,
        generation: u64,
        revision: u64,
        retry_spent: bool,
        direction: HistoryRequest,
        tail_anchored_at_first: bool,
    },
    Waiting {
        due: Instant,
        generation: u64,
        direction: HistoryRequest,
        retry_spent: bool,
    },
}

impl ReadState {
    fn loading(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// Monotonic time seam for retry scheduling.
struct Clock(Arc<dyn Fn() -> Instant + Send + Sync>);

impl Default for Clock {
    fn default() -> Self {
        Self(Arc::new(Instant::now))
    }
}

impl Clock {
    fn now(&self) -> Instant {
        (self.0)()
    }
}

/// Structural projection metadata used only to suppress duplicate diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProjectionSummary {
    namespace: u64,
    pages: u64,
    entries: u64,
    rows: u64,
    join: HistoryJoin,
}

/// One saved-history lane. `next_older` is a service-issued continuation; it
/// is never interpreted locally and never survives a service/incarnation swap.
struct PagedSession {
    key: SessionKey,
    service: ServiceId,
    incarnation: u64,
    source_file: Option<PathBuf>,
    identity: u64,
    last_accessed: u64,
    entries: Vec<SessionEntry>,
    /// Newer entries an older page pushed past the window's newer edge. The
    /// window slides instead of dropping the page just read, so a reader can
    /// keep going older than one window still keeps the tail readable below.
    parked: VecDeque<SessionEntry>,
    /// An older page had to retire the followed tail to make room. The chain no
    /// longer reaches the live leaf until the reading jumps to latest.
    tail_detached: bool,
    /// Projected chain: the window followed by its parked newer entries, so the
    /// projector reads one contiguous history. Rebuilt when the chain changes,
    /// never per publication.
    display: Vec<SessionEntry>,
    display_chain: u64,
    chain: u64,
    view: Option<String>,
    join: HistoryJoin,
    revision: u64,
    read: ReadState,
    recovery: Recovery,
    confirmed_source: Option<MessageKey>,
    next_older: Option<String>,
    tail_available: bool,
    tail_anchor: Option<String>,
    observed_history_epoch: u64,
    /// The initial strict tail anchor could not be placed by the source, so the
    /// one silent retry reads the tail without an anchor. Provisional live
    /// entries are absent from saved history until the runtime confirms them.
    tail_unanchored: bool,
    stale: bool,
    confirmed_history_ready: bool,
    /// The source answered `Unsupported` for a history page: it binds no page
    /// port, so no retry can produce older history. Kept for the lane's
    /// lifetime so a session that is already at its first message does not
    /// keep offering a load the source can never serve.
    pages_unsupported: bool,
    pages_unsupported_before_confirmation: bool,
    error: Option<BackendError>,
    pages: u64,
    rows: Arc<Vec<TranscriptRow>>,
    /// Published reading namespace. Kept separately from `rows` so Follow
    /// remains valid across a JumpLatest splice before reprojection finishes.
    namespace: u64,
    navigation: NavigationView,
    viewport: Option<ViewportSample>,
    excerpt: Option<CapturedViewport>,
    excerpt_source: Option<ViewportSource>,
    viewport_ready: bool,
    /// A fresh detail baseline does not revalidate an older paged prefix.
    excerpt_requires_fresh_pages: bool,
    /// An explicit action fences older samples. A measurement cannot advance
    /// the command watermark, even when it arrives ahead of the next command.
    navigation_sequence: u64,
    viewport_sequence: u64,
    /// Sequence watermarks captured at `park()`, so returning to a parked
    /// session still permits bookmark restore until new interaction occurs.
    parked_navigation_sequence: u64,
    parked_viewport_sequence: u64,
    /// A JumpLatest cleared the prefix but the projector has not republished
    /// the replacement namespace yet. Viewport intents in this window carry
    /// row ids from the discarded source and must not pin the new tail.
    jump_pending: bool,
    summary: Option<ProjectionSummary>,
}

impl PagedSession {
    fn advance_recovery(
        &mut self,
        snapshot: &SessionSnapshot,
        backend: &BackendHandle,
        wake: Option<&Wake>,
        generation: u64,
        now: Instant,
    ) -> bool {
        if self.join != HistoryJoin::Invalid || self.read.loading() || self.stale {
            return false;
        }
        if matches!(self.recovery, Recovery::Idle) {
            let Some((upper, lower)) = snapshot
                .read_state
                .latest
                .as_ref()
                .filter(|upper| self.same_recovery_source(upper))
                .zip(self.entries.last())
            else {
                return false;
            };
            self.recovery = Recovery::Reading {
                attempt: Box::new(Attempt::new(
                    generation,
                    self.revision,
                    now,
                    upper.clone(),
                    lower.meta.clone(),
                )),
                receipt: None,
            };
        }
        let Recovery::Reading { attempt, receipt } = &mut self.recovery else {
            return false;
        };
        if attempt.generation != generation
            || attempt.revision != self.revision
            || now >= attempt.expires
            || snapshot.read_state.latest.as_ref().is_some_and(|latest| {
                latest.session != attempt.upper.session
                    || latest.source_epoch != attempt.upper.source_epoch
                    || latest.native_session != attempt.upper.native_session
            })
        {
            self.recovery = Recovery::Unavailable;
            return false;
        }
        if receipt.is_some() || now < attempt.retry_at {
            return false;
        }
        match backend.query(attempt.query()) {
            Ok(request) => {
                if let Some(wake) = wake {
                    let _ = request.notify_when_complete(wake.clone());
                }
                *receipt = Some(request);
                true
            }
            Err(error) => {
                if !recovery::can_reopen(error.code) || !attempt.reopen(now + RETRY_DELAY) {
                    self.recovery = Recovery::Unavailable;
                }
                true
            }
        }
    }

    fn same_recovery_source(&self, key: &MessageKey) -> bool {
        key.session == self.key
            && self.confirmed_source.as_ref().is_some_and(|source| {
                source.source_epoch == key.source_epoch
                    && source.native_session == key.native_session
            })
    }

    fn poll_recovery(&mut self, generation: u64, now: Instant) -> bool {
        let Recovery::Reading { attempt, receipt } = &mut self.recovery else {
            return false;
        };
        let Some(request) = receipt.as_ref() else {
            return false;
        };
        if attempt.generation != generation
            || attempt.revision != self.revision
            || now >= attempt.expires
        {
            self.recovery = Recovery::Unavailable;
            return false;
        }
        let page = match request.try_poll() {
            Ok(RequestPoll::Pending) => return false,
            Err(error) if error.code == ErrorCode::Busy => return false,
            Ok(RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))))
                if page.service == self.service
                    && page.session == self.key
                    && page.incarnation == self.incarnation =>
            {
                page
            }
            Ok(RequestPoll::Ready(Err(error)))
                if recovery::can_reopen(error.code) && attempt.reopen(now + RETRY_DELAY) =>
            {
                *receipt = None;
                return false;
            }
            _ => {
                self.recovery = Recovery::Unavailable;
                return false;
            }
        };
        match attempt.receive(&page) {
            Ok(Some((upper, entries))) => {
                self.recovery = Recovery::Verified {
                    revision: attempt.revision,
                    upper,
                    entries,
                };
                true
            }
            Ok(None) => {
                *receipt = None;
                false
            }
            Err(()) => {
                self.recovery = Recovery::Unavailable;
                false
            }
        }
    }

    fn commit_recovery(&mut self, snapshot: &SessionSnapshot, published: &[SessionEntry]) {
        if !matches!(self.recovery, Recovery::Verified { .. }) {
            return;
        }
        let Recovery::Verified {
            revision,
            upper,
            entries,
        } = std::mem::replace(&mut self.recovery, Recovery::Unavailable)
        else {
            unreachable!()
        };
        let Some(latest) = snapshot.read_state.latest.as_ref() else {
            return;
        };
        if self.revision != revision
            || !self.same_recovery_source(&upper)
            || !self.same_recovery_source(latest)
            || opening_incarnation(snapshot) != self.incarnation
        {
            return;
        }
        if published.last().and_then(|entry| entry.meta.id.as_deref())
            != Some(latest.entry_id.as_str())
        {
            return;
        }
        // A live turn may advance after the read starts. Keep the certified
        // endpoint fixed and extend it only over directly linked committed
        // messages from this detail publication. Never infer a link from order.
        let (visible_prefix, suffix) = if latest == &upper {
            (published, &[][..])
        } else {
            let Some(at) = published
                .iter()
                .position(|entry| entry.meta.id.as_deref() == Some(&upper.entry_id))
            else {
                return;
            };
            let (prefix, suffix) = published.split_at(at + 1);
            let mut parent = upper.entry_id.as_str();
            for entry in suffix {
                let Some(id) = entry.meta.id.as_deref() else {
                    return;
                };
                if entry.meta.parent_id.as_deref() != Some(parent) {
                    return;
                }
                parent = id;
            }
            (prefix, suffix)
        };
        let Ok(merged) = checked_entries(self.entries.iter().chain(&entries).chain(suffix)) else {
            return;
        };

        let unstable: HashSet<_> = snapshot
            .conversation
            .pending_appended_entries
            .iter()
            .chain(&snapshot.conversation.pending_history_updates)
            .filter_map(|entry| entry.meta.id.as_deref())
            .collect();
        let mut visible = HashSet::new();
        for meta in &snapshot.conversation.history_entries {
            if let Some(id) = meta.id.as_deref()
                && !visible.insert(id)
            {
                return;
            }
        }
        let positions: HashMap<_, _> = merged
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| Some((entry.meta.id.as_deref()?, (index, &entry.meta))))
            .collect();
        let mut previous = None;
        for entry in visible_prefix {
            let Some(&(index, meta)) = entry.meta.id.as_deref().and_then(|id| positions.get(id))
            else {
                return;
            };
            if entry.meta.canonical_kind != CanonicalEntryKind::Message
                || entry
                    .meta
                    .id
                    .as_deref()
                    .is_some_and(|id| unstable.contains(id))
                || meta.parent_id != entry.meta.parent_id
                || previous.is_some_and(|previous| previous >= index)
            {
                return;
            }
            previous = Some(index);
        }
        self.entries = merged;
        self.revision = self.revision.saturating_add(1);
        self.chain = self.chain.saturating_add(1);
        self.recovery = Recovery::Idle;
    }

    fn new(key: SessionKey, service: ServiceId, incarnation: u64, identity: u64) -> Self {
        Self {
            key,
            service,
            incarnation,
            source_file: None,
            identity,
            last_accessed: identity,
            entries: Vec::new(),
            parked: VecDeque::new(),
            tail_detached: false,
            display: Vec::new(),
            display_chain: 0,
            chain: 0,
            view: None,
            join: HistoryJoin::NoBoundary,
            revision: 0,
            read: ReadState::Idle,
            recovery: Recovery::Idle,
            confirmed_source: None,
            next_older: None,
            tail_available: false,
            tail_anchor: None,
            observed_history_epoch: 0,
            tail_unanchored: false,
            stale: false,
            confirmed_history_ready: false,
            pages_unsupported: false,
            pages_unsupported_before_confirmation: false,
            error: None,
            pages: 0,
            rows: Arc::default(),
            namespace: 0,
            navigation: NavigationView::default(),
            viewport: None,
            excerpt: None,
            excerpt_source: None,
            viewport_ready: false,
            excerpt_requires_fresh_pages: false,
            navigation_sequence: 0,
            viewport_sequence: 0,
            parked_navigation_sequence: 0,
            parked_viewport_sequence: 0,
            jump_pending: false,
            summary: None,
        }
    }

    fn has_older(&self) -> bool {
        if self.pages_unsupported {
            return false;
        }
        if self.pages == 0 {
            self.tail_available
        } else {
            self.next_older.is_some() || (self.stale && self.tail_available)
        }
    }

    /// The window slid away from the newest end the reader already holds: newer
    /// entries are parked below it, or the followed tail was retired.
    fn has_newer(&self) -> bool {
        self.tail_detached || !self.parked.is_empty()
    }

    /// Return the window over parked entries the reader already holds. This is
    /// reading, not a page read: no request leaves the client.
    fn slide_newer(&mut self, step: usize) -> bool {
        if window::slide_newer(
            &mut self.entries,
            &mut self.parked,
            step,
            MAX_WINDOW_ENTRIES,
        ) == 0
        {
            return false;
        }
        self.chain = self.chain.saturating_add(1);
        self.revision = self.revision.saturating_add(1);
        true
    }

    /// The projector reads one contiguous history: the displayed window, then
    /// the parked newer entries behind it. When `parked` is empty, callers
    /// borrow `entries` directly without duplicating the `Vec<SessionEntry>`.
    fn sync_display(&mut self) {
        if self.parked.is_empty() {
            if !self.display.is_empty() || self.display.capacity() > 0 {
                self.display.clear();
                self.display.shrink_to_fit();
            }
            self.display_chain = self.chain;
            return;
        }
        if self.display_chain == self.chain {
            return;
        }
        self.display.clear();
        self.display.extend(self.entries.iter().cloned());
        self.display.extend(self.parked.iter().cloned());
        self.display_chain = self.chain;
    }

    fn committed_slice(&self) -> &[SessionEntry] {
        if self.parked.is_empty() {
            &self.entries
        } else {
            &self.display
        }
    }

    fn estimated_bytes(&self) -> usize {
        let entries_bytes: usize = self.entries.iter().map(estimate_entry_bytes).sum();
        let parked_bytes: usize = self.parked.iter().map(estimate_entry_bytes).sum();
        let display_bytes = if self.display.is_empty() {
            0
        } else {
            self.display
                .len()
                .saturating_mul(std::mem::size_of::<SessionEntry>())
        };
        entries_bytes
            .saturating_add(parked_bytes)
            .saturating_add(display_bytes)
    }

    fn update_tail(&mut self, snapshot: &SessionSnapshot) {
        let confirmed = has_confirmed_history(snapshot);
        self.confirmed_history_ready = confirmed;
        if self.pages_unsupported && self.pages_unsupported_before_confirmation && confirmed {
            self.pages_unsupported = false;
            self.pages_unsupported_before_confirmation = false;
        }
        self.tail_available = tail_available(snapshot);
        self.tail_anchor = self
            .tail_available
            .then(|| oldest_native_boundary(snapshot))
            .flatten()
            .filter(|meta| meta.parent_id.is_some())
            .and_then(|meta| meta.id.clone());
        if self.pages == 0 && !self.tail_available {
            self.read = ReadState::Idle;
            self.error = None;
            self.stale = false;
        }
    }

    #[cfg(test)]
    fn install_page(&mut self, page: SessionHistoryPage, tail: bool) -> Result<(), BackendError> {
        self.install_older_page(page, tail, false, &[], |_| None)
    }

    fn install_older_page(
        &mut self,
        page: SessionHistoryPage,
        tail: bool,
        tail_anchored_at_first: bool,
        protected: &[String],
        _verified_leaf: impl Fn(&[SessionEntry]) -> Option<(String, Option<String>)>,
    ) -> Result<(), BackendError> {
        if page.session != self.key
            || page.service != self.service
            || page.incarnation != self.incarnation
        {
            return Err(BackendError::new(
                ErrorCode::ReadFailed,
                "history page belongs to another session, service or incarnation",
            ));
        }
        let anchored_reopen = tail;
        if !anchored_reopen && self.view.as_ref().is_some_and(|view| *view != page.view) {
            return Err(reset_required());
        }

        let incoming = checked_entries(page.entries.iter()).map_err(admission_error)?;
        // An exclusive strict tail request anchored at `entries[0]` returns an
        // empty page with no continuation when `entries[0]` is already the first
        // native record; that confirms EOF rather than a rewrite.
        let confirmed_at_native_start =
            tail_anchored_at_first && incoming.is_empty() && page.next_older.is_none();
        let recovering = anchored_reopen && !self.entries.is_empty();
        // A fresh view may reuse native IDs after a rewrite. Proof requires
        // an identical retained record, not merely an incoming parent ID.
        let old_ids: HashSet<_> = self
            .entries
            .iter()
            .filter_map(|entry| entry.meta.id.as_deref())
            .collect();
        let overlap = incoming.iter().position(|entry| {
            entry
                .meta
                .id
                .as_deref()
                .is_some_and(|id| old_ids.contains(id))
        });
        // A pure prepend is proven when the incoming page ends exactly at the
        // current first entry's parent. Any other overlap must repeat an
        // identical retained record: that is rewrite detection, not order.
        let adjacent_prepend = overlap.is_none()
            && incoming.last().and_then(|entry| entry.meta.id.as_deref())
                == self
                    .entries
                    .first()
                    .and_then(|entry| entry.meta.parent_id.as_deref());
        if recovering && !confirmed_at_native_start {
            // Same native id with the same parent link is the same record: the
            // snapshot projection and a saved-history page materialise the same
            // message differently, so payload equality is not an identity test.
            let repeats_retained = overlap.is_some_and(|index| {
                let (Some(id), parent) = (
                    incoming[index].meta.id.as_deref(),
                    incoming[index].meta.parent_id.as_deref(),
                ) else {
                    return false;
                };
                self.entries.iter().any(|entry| {
                    entry.meta.id.as_deref() == Some(id)
                        && entry.meta.parent_id.as_deref() == parent
                })
            });
            if !repeats_retained && !adjacent_prepend {
                return Err(reset_required());
            }
        }
        let prepend = overlap.unwrap_or(incoming.len());
        let shared_suffix = &incoming[prepend..];
        // An anchored tail reopen may carry newer context the client already
        // seeded partially; the id-deduped prepend below is the merge. Only a
        // cursor continuation has to line up as an exact suffix.
        if !recovering && !self.entries.starts_with(shared_suffix) {
            return Err(if recovering {
                reset_required()
            } else {
                admission_error(AdmissionError::Disconnected)
            });
        }
        if !anchored_reopen
            && page.next_older.is_some()
            && (prepend == 0 || page.next_older == self.next_older)
        {
            return Err(admission_error(AdmissionError::Disconnected));
        }
        // Sliding window: an older page always enters the window. The entries
        // it pushes past the newer edge stay readable in `parked`, and only a
        // full chain retires the newest entry, which is the followed tail. A
        // page is never re-read for room it cannot have.
        let mut next_entries = self.entries.clone();
        let mut next_parked = self.parked.clone();
        let slide = window::prepend(
            &mut next_entries,
            &mut next_parked,
            incoming[..prepend].to_vec(),
            MAX_WINDOW_ENTRIES,
        );
        let byte_detached = window::trim_prepend_bytes(
            &mut next_entries,
            &mut next_parked,
            MIN_WINDOW_ENTRIES,
            MAX_WINDOW_BYTES,
            estimate_entry_bytes,
        );
        protect_anchor(
            (&self.entries, &self.parked),
            (&next_entries, &next_parked),
            protected,
        )?;
        self.entries = next_entries;
        self.parked = next_parked;
        self.chain = self.chain.saturating_add(1);
        self.tail_detached |= slide.detached > 0 || byte_detached > 0;
        self.view = Some(page.view);
        self.pages = self.pages.saturating_add(1);
        self.revision = self.revision.saturating_add(1);
        self.invalidate_viewport();
        if tail {
            self.excerpt_requires_fresh_pages = false;
        }
        self.next_older = page.next_older;
        self.tail_unanchored = false;
        self.stale = false;
        // A served page proves a page port even after an earlier refusal.
        self.pages_unsupported = false;
        self.pages_unsupported_before_confirmation = false;
        Ok(())
    }

    /// Record the terminal outcome of one page attempt. `Unsupported` is a
    /// capability answer rather than a failed read: the source has no page
    /// port, so retiring the demand is the only outcome a retry could reach.
    /// Runtime-history adapters (such as ACP) temporarily answer `Unsupported`
    /// before any history entry has been confirmed; remember that distinction so
    /// confirmed history re-enables paging without retry loops.
    fn record_failure(&mut self, error: BackendError) {
        self.stale |= error.code == ErrorCode::HistoryResetRequired;
        if error.code == ErrorCode::Unsupported {
            self.pages_unsupported = true;
            self.pages_unsupported_before_confirmation = !self.confirmed_history_ready;
            self.error = None;
            return;
        }
        self.error = Some(error);
    }

    fn clear_measurement(&mut self) {
        self.viewport = None;
        self.excerpt = None;
        self.excerpt_source = None;
    }

    fn invalidate_viewport(&mut self) {
        self.clear_measurement();
        self.viewport_ready = false;
    }

    fn has_paged_window(&self) -> bool {
        self.pages > 0 || !self.entries.is_empty()
    }

    #[cfg(test)]
    fn apply_page(&mut self, page: SessionHistoryPage) -> Result<(), BackendError> {
        self.install_page(page, self.pages == 0)
    }
}

/// Publication of one lane's paging state to the row owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagingView {
    pub pages: usize,
    pub has_older: bool,
    pub has_newer: bool,
    pub loading: bool,
    pub loading_tail: bool,
    pub loading_newer: bool,
    pub stale: bool,
    pub error: Option<ErrorCode>,
    /// Content revision; changes on every installed page and JumpLatest.
    pub revision: u64,
}

const DEFAULT_MAX_PARKED_LANES: usize = 16;
const DEFAULT_PARKED_BUDGET_BYTES: usize = 32 * 1024 * 1024;
const MAX_WINDOW_BYTES: usize = 16 * 1024 * 1024;
const MIN_WINDOW_ENTRIES: usize = 64;

fn estimate_entry_bytes(entry: &SessionEntry) -> usize {
    let kind_bytes = match &entry.kind {
        SessionEntryKind::Message(msg)
        | SessionEntryKind::CustomMessage(msg)
        | SessionEntryKind::BranchSummary(msg)
        | SessionEntryKind::Compaction(msg) => msg.retained_bytes().saturating_add(128),
        _ => 192,
    };
    kind_bytes
        .saturating_add(entry.meta.raw.resident_bytes())
        .saturating_add(192)
}

/// Controller-owned paging state, one lane per observed session.
pub(super) struct HistoryPager {
    sessions: HashMap<SessionKey, PagedSession>,
    transcripts: Transcripts,
    next_identity: u64,
    access_clock: u64,
    parked_budget_bytes: usize,
    max_parked_lanes: usize,
    logger: Option<Logger>,
    wake: Option<Wake>,
    clock: Clock,
}

impl Default for HistoryPager {
    fn default() -> Self {
        Self {
            sessions: HashMap::new(),
            transcripts: Transcripts::with_viewport_capture(),
            next_identity: 0,
            access_clock: 0,
            parked_budget_bytes: DEFAULT_PARKED_BUDGET_BYTES,
            max_parked_lanes: DEFAULT_MAX_PARKED_LANES,
            logger: None,
            wake: None,
            clock: Clock::default(),
        }
    }
}

impl HistoryPager {
    fn next_access(&mut self) -> u64 {
        self.access_clock = self.access_clock.saturating_add(1);
        self.access_clock
    }

    #[cfg(test)]
    pub(super) fn with_parked_budget(mut self, max_lanes: usize, max_bytes: usize) -> Self {
        self.max_parked_lanes = max_lanes.max(1);
        self.parked_budget_bytes = max_bytes;
        self
    }
    pub(super) fn with_logger(mut self, logger: Option<Logger>) -> Self {
        self.logger = logger;
        self
    }

    pub(super) fn with_wake(mut self, wake: Option<Wake>) -> Self {
        self.wake = wake;
        self
    }

    /// Replace the retry clock in tests. Production uses `Instant::now`.
    #[cfg(test)]
    pub(super) fn set_clock(&mut self, now: impl Fn() -> Instant + Send + Sync + 'static) {
        self.clock = Clock(Arc::new(now));
    }

    /// Admit one older-page request for `key`. The first call opens the frozen
    /// tail; later calls continue from the service-issued cursor. A repeated
    /// call while an attempt or scheduled retry is live is a no-op, not a
    /// second episode. `generation` is the dispatching connection fence; a
    /// scheduled retry is only admitted while that fence is still current.
    #[cfg(test)]
    pub(super) fn request(
        &mut self,
        backend: &BackendHandle,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        generation: u64,
        reload_tail: bool,
    ) -> Result<(), BackendError> {
        self.request_direction(
            backend,
            service,
            snapshot,
            generation,
            if reload_tail {
                HistoryRequest::Tail
            } else {
                HistoryRequest::Older
            },
        )
    }

    pub(super) fn request_direction(
        &mut self,
        backend: &BackendHandle,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        generation: u64,
        requested: HistoryRequest,
    ) -> Result<(), BackendError> {
        let key = &snapshot.key;
        let incarnation = opening_incarnation(snapshot);
        if let Some(previous) = self.sessions.get(key)
            && (previous.service != *service || previous.incarnation != incarnation)
        {
            let reason = if previous.service != *service {
                "service"
            } else {
                "incarnation"
            };
            logging::lane_replaced(
                self.logger.as_ref(),
                &previous.service,
                key,
                reason,
                previous.incarnation,
                previous.identity,
            );
            self.transcripts.remove(key);
            self.sessions.remove(key);
        }
        if !self.sessions.contains_key(key) {
            let identity = self.next_identity;
            self.next_identity = self.next_identity.saturating_add(1);
            self.sessions.insert(
                key.clone(),
                PagedSession::new(key.clone(), service.clone(), incarnation, identity),
            );
            logging::lane_opened(self.logger.as_ref(), service, key, incarnation, identity);
        }
        let session = self
            .sessions
            .get_mut(key)
            .expect("paging lane inserted above");
        session.update_tail(snapshot);
        // Reading back toward the followed tail is local: the parked segment
        // already holds it. Only a retired tail needs the source again.
        if requested == HistoryRequest::Newer {
            return reopen_newer(
                self.logger.as_ref(),
                self.wake.as_ref(),
                backend,
                session,
                generation,
                self.clock.now(),
            );
        }
        let direction = match requested {
            HistoryRequest::Tail => HistoryRequest::Tail,
            HistoryRequest::Older => {
                if session.stale || session.pages == 0 {
                    HistoryRequest::Tail
                } else {
                    HistoryRequest::Older
                }
            }
            // Served before the page path: `reopen_newer` returned above.
            HistoryRequest::Newer => return Ok(()),
        };
        if session.read.loading() {
            return Ok(());
        }
        // A source that answered `Unsupported` binds no page port. Every later
        // demand, explicit retry included, would refuse the same way, so stop
        // asking and leave the reader without an unloadable prefix.
        if session.pages_unsupported {
            return Ok(());
        }
        match direction {
            HistoryRequest::Older if !session.has_older() => return Ok(()),
            HistoryRequest::Tail if session.pages == 0 && !session.tail_available => return Ok(()),
            _ => {}
        }
        admit_page(
            self.logger.as_ref(),
            self.wake.as_ref(),
            backend,
            session,
            generation,
            direction,
            false,
            self.clock.now(),
        )
    }

    /// Admit due scheduled retries after the command pass has applied its
    /// navigation, so JumpLatest or a lane replacement can cancel one first.
    /// Only an unchanged generation, published model, backend identity and
    /// opening incarnation are allowed to retry. Invalid waiting states become
    /// idle without an error or a resubmission.
    pub(super) fn advance_retries(
        &mut self,
        generation: u64,
        published: u64,
        backend: Option<&BackendHandle>,
        snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> Vec<SessionKey> {
        let now = self.clock.now();
        let Self {
            sessions,
            logger,
            wake,
            ..
        } = self;
        let logger = logger.as_ref();
        let wake = wake.as_ref();
        let mut affected = Vec::new();
        let mut admitted = 0;
        for (key, session) in sessions.iter_mut() {
            let ReadState::Waiting {
                due,
                generation: waiting_generation,
                direction,
                retry_spent,
            } = session.read
            else {
                continue;
            };
            let current = waiting_generation == generation
                && generation == published
                && backend.is_some_and(|backend| backend.identity() == session.service)
                && snapshots.get(key).is_some_and(|snapshot| {
                    opening_incarnation(snapshot) == session.incarnation
                        && match direction {
                            HistoryRequest::Tail | HistoryRequest::Older => {
                                session.pages > 0 || tail_available(snapshot)
                            }
                            HistoryRequest::Newer => false,
                        }
                });
            if !current {
                session.read = ReadState::Idle;
                affected.push(key.clone());
                continue;
            }
            if due > now || admitted >= MAX_RETRY_ADMISSIONS {
                continue;
            }
            admitted += 1;
            let backend = backend.expect("a current retry has a backend");
            session.update_tail(&snapshots[key]);
            // Admit with the waiting episode's `retry_spent` budget so
            // multi-chunk narrowing and silent re-anchoring keep their retry.
            let _ = admit_page(
                logger,
                wake,
                backend,
                session,
                generation,
                direction,
                retry_spent,
                now,
            );
            affected.push(key.clone());
        }
        if generation == published
            && let Some(backend) = backend
        {
            for (key, session) in sessions.iter_mut() {
                if admitted >= MAX_RETRY_ADMISSIONS {
                    break;
                }
                if let Some(snapshot) = snapshots.get(key)
                    && backend.identity() == session.service
                    && opening_incarnation(snapshot) == session.incarnation
                    && session.advance_recovery(snapshot, backend, wake, generation, now)
                {
                    admitted += 1;
                }
            }
        }
        affected
    }

    /// Keys with an in-flight request, so a projection pass can observe them
    /// without polling every retained session.
    pub(super) fn pending(&self) -> Vec<SessionKey> {
        self.sessions
            .iter()
            .filter(|(_, session)| {
                matches!(session.read, ReadState::InFlight { .. })
                    || matches!(
                        session.recovery,
                        Recovery::Reading {
                            receipt: Some(_),
                            ..
                        }
                    )
            })
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// Observe one lane's in-flight request. Returns true when a page was
    /// installed or a terminal error was observed, so the caller republishes.
    pub(super) fn poll_current(&mut self, key: &SessionKey, generation: u64) -> bool {
        let Some(session) = self.sessions.get_mut(key) else {
            return false;
        };
        if matches!(session.read, ReadState::InFlight {generation: dispatched, revision, ..}
            if dispatched != generation || revision != session.revision)
        {
            session.read = ReadState::Idle;
            return true;
        }
        let recovered = session.poll_recovery(generation, self.clock.now());
        self.poll_with(key, |request| request.try_poll()) || recovered
    }

    #[cfg(test)]
    fn poll(&mut self, key: &SessionKey) -> bool {
        self.poll_with(key, |request| request.try_poll())
    }

    /// Observe the stored original with an injectable one-shot observer. The
    /// observer borrows that exact handle, so tests exercise the production
    /// transition without replacing a receipt or admitting another query.
    fn poll_with(
        &mut self,
        key: &SessionKey,
        poll: impl FnOnce(&RequestHandle<QueryResult>) -> Result<RequestPoll<QueryResult>, BackendError>,
    ) -> bool {
        let Self {
            sessions,
            transcripts,
            logger,
            clock,
            wake,
            ..
        } = self;
        let Some(session) = sessions.get_mut(key) else {
            return false;
        };
        let ReadState::InFlight {
            request,
            generation,
            retry_spent,
            direction,
            tail_anchored_at_first,
            ..
        } = &session.read
        else {
            return false;
        };
        let polled = match poll(request) {
            Ok(RequestPoll::Pending) => return false,
            Ok(RequestPoll::Ready(result)) => result,
            // Observation lock contention is not this operation's outcome.
            // Keep the receipt; the 16 ms worker poll retries the same handle.
            Err(error) if error.code == ErrorCode::Busy => return false,
            Err(error) => Err(error),
        };
        let generation = *generation;
        let retry_spent = *retry_spent;
        let direction = *direction;
        let tail_anchored_at_first = *tail_anchored_at_first;
        session.read = ReadState::Idle;
        match polled {
            Ok(QueryResult::SessionHistoryPage(page)) => {
                let received = page.entries.len() as u64;
                let source_bytes = page.source_bytes;
                let scanned_bytes = page.scanned_bytes;
                let protected = session
                    .navigation
                    .anchor
                    .map_or_else(Vec::new, |anchor| transcripts.entry_ids(key, &[anchor.row]));
                let install = match direction {
                    HistoryRequest::Newer => Ok(false),
                    HistoryRequest::Tail | HistoryRequest::Older => session
                        .install_older_page(
                            (*page).clone(),
                            direction == HistoryRequest::Tail,
                            tail_anchored_at_first,
                            &protected,
                            |chunk| transcripts.newest_verified_in(key, chunk),
                        )
                        .map(|()| false),
                };
                match install {
                    Ok(true) => {
                        session.read = ReadState::Waiting {
                            due: clock.now(),
                            generation,
                            direction,
                            retry_spent: false,
                        };
                        session.error = None;
                        if let Some(wake) = wake.as_ref() {
                            wake();
                        }
                        true
                    }
                    Ok(false) => {
                        session.error = None;
                        logging::page_installed(
                            logger.as_ref(),
                            &session.service,
                            &session.key,
                            session.incarnation,
                            logging::PageInstall {
                                received,
                                retained: session.entries.len() as u64,
                                parked: session.parked.len() as u64,
                                tail_detached: session.tail_detached,
                                source_bytes,
                                scanned_bytes,
                                pages: session.pages,
                                revision: session.revision,
                                has_older: session.has_older(),
                            },
                        );
                        true
                    }
                    Err(error)
                        if (direction == HistoryRequest::Older
                            && !retry_spent
                            && !session.entries.is_empty()
                            && error.code == ErrorCode::HistoryResetRequired)
                            || (direction == HistoryRequest::Tail
                                && !retry_spent
                                && (session.stale || session.pages == 0)
                                && error.code == ErrorCode::HistoryResetRequired) =>
                    {
                        // Silently re-anchor against the fresh synced tail
                        // instead of exposing cursor/view invalidation to the UI.
                        if direction == HistoryRequest::Tail {
                            session.entries.clear();
                            session.parked.clear();
                            session.view = None;
                            session.next_older = None;
                            session.pages = 0;
                            session.stale = false;
                            session.tail_unanchored = session.tail_anchor.is_none();
                            session.chain = session.chain.saturating_add(1);
                            session.revision = session.revision.saturating_add(1);
                        }
                        session.read = ReadState::Waiting {
                            due: clock.now(),
                            generation,
                            direction: HistoryRequest::Tail,
                            retry_spent: true,
                        };
                        session.error = None;
                        if let Some(wake) = wake.as_ref() {
                            wake();
                        }
                        true
                    }
                    Err(error) => {
                        logging::page_failed(
                            logger.as_ref(),
                            &session.service,
                            &session.key,
                            session.incarnation,
                            "adopt",
                            Some(error.code),
                        );
                        session.record_failure(error);
                        true
                    }
                }
            }
            Ok(_) => {
                let error = BackendError::new(
                    ErrorCode::ReadFailed,
                    "history query returned an unexpected result",
                );
                logging::page_failed(
                    logger.as_ref(),
                    &session.service,
                    &session.key,
                    session.incarnation,
                    "unexpected_result",
                    Some(error.code),
                );
                session.record_failure(error);
                true
            }
            Err(error)
                if direction == HistoryRequest::Older
                    && !retry_spent
                    && !session.entries.is_empty()
                    && error.code == ErrorCode::HistoryResetRequired =>
            {
                // The reader cursor expired or the source appended a new entry:
                // silently reopen anchored at the oldest retained entry while
                // keeping the lane loading with no user-visible disruption.
                session.read = ReadState::Waiting {
                    due: clock.now(),
                    generation,
                    direction: HistoryRequest::Tail,
                    retry_spent: false,
                };
                session.error = None;
                if let Some(wake) = wake.as_ref() {
                    wake();
                }
                true
            }
            Err(error)
                if !retry_spent
                    && (retryable(error.code)
                        || (error.code == ErrorCode::HistoryResetRequired
                            && matches!(direction, HistoryRequest::Tail))) =>
            {
                // The failed attempt is not the operation's outcome yet. Stay
                // loading and publish neither an error nor a page failure.
                session.read = ReadState::Waiting {
                    due: clock.now() + RETRY_DELAY,
                    generation,
                    direction,
                    retry_spent: true,
                };
                session.error = None;
                true
            }
            Err(error)
                if direction == HistoryRequest::Tail
                    && !retry_spent
                    && error.code == ErrorCode::NotFound
                    && (session.pages == 0 || session.stale) =>
            {
                // The strict tail anchor named a stale/provisional entry the
                // synced source cannot place. Reset stale window state and
                // retry once anchored at the new synced tail boundary (or
                // unanchored if no boundary exists).
                let has_stale_entries = !session.entries.is_empty();
                let retry_anchored = has_stale_entries && session.tail_anchor.is_some();
                if has_stale_entries || session.stale {
                    session.entries.clear();
                    session.parked.clear();
                    session.view = None;
                    session.next_older = None;
                    session.pages = 0;
                    session.stale = false;
                    session.chain = session.chain.saturating_add(1);
                    session.revision = session.revision.saturating_add(1);
                }
                session.tail_unanchored = !retry_anchored;
                session.read = ReadState::Waiting {
                    due: clock.now(),
                    generation,
                    direction: HistoryRequest::Tail,
                    retry_spent: true,
                };
                session.error = None;
                if let Some(wake) = wake.as_ref() {
                    wake();
                }
                true
            }
            Err(error) => {
                logging::page_failed(
                    logger.as_ref(),
                    &session.service,
                    &session.key,
                    session.incarnation,
                    "poll",
                    Some(error.code),
                );
                session.record_failure(error);
                true
            }
        }
    }

    /// Presentation locale is a rendering input, not a reader generation.
    pub(super) fn set_locale(&mut self, locale: SupportedLocale) -> bool {
        self.transcripts.set_locale(locale)
    }

    /// Verified ancestry join for the projected prefix.
    pub fn join(&self, key: &SessionKey) -> Option<HistoryJoin> {
        self.sessions.get(key).map(|session| session.join)
    }

    /// Published navigation state for one reading.
    /// Native entry id of one rendered row, for position markers that outlive
    /// the measured excerpt.
    pub(super) fn entry_for_row(&self, key: &SessionKey, row: RowId) -> Option<String> {
        self.transcripts.entry_ids(key, &[row]).into_iter().next()
    }

    pub(super) fn navigation(&self, key: &SessionKey) -> Option<NavigationView> {
        self.sessions.get(key).map(|session| session.navigation)
    }

    pub(super) fn viewport(&self, key: &SessionKey) -> Option<&ViewportSample> {
        self.sessions.get(key)?.viewport.as_ref()
    }

    pub(super) fn excerpt(&self, key: &SessionKey) -> Option<&CapturedViewport> {
        let session = self.sessions.get(key)?;
        (!session.stale)
            .then_some(session.excerpt.as_ref())
            .flatten()
    }

    pub(super) fn bind_excerpt_source(
        &mut self,
        key: &SessionKey,
        detail: &SessionSnapshot,
        source: &ViewportSource,
    ) {
        if let Some(session) = self.sessions.get_mut(key)
            && session.pages > 0
            && !session.stale
            && !session.excerpt_requires_fresh_pages
            && session.service == source.service
            && detail.key == *key
            && let Some(capture) = &mut session.excerpt
            && let Some(latest) = &detail.read_state.latest
            && latest.session == *key
            && self
                .transcripts
                .proves_paged_entry(key, &capture.anchor.entry_id)
        {
            capture.bookmark = Some(MessageKey {
                entry_id: capture.anchor.entry_id.to_string(),
                ..latest.clone()
            });
            // No excerpt_source: page text is never a verified cold preview.
        }
        if let Some(session) = self.sessions.get_mut(key)
            && session.pages == 0
            && !session.stale
            && session.service == source.service
            && detail.key == *key
            && session
                .excerpt
                .as_ref()
                .is_some_and(|excerpt| excerpt.matches_detail(detail))
        {
            if let Some(capture) = &mut session.excerpt {
                capture.bookmark = capture.current_bookmark(detail);
            }
            session.excerpt_source = Some(source.clone());
        }
    }

    pub(super) fn resolve_viewport_anchor(
        &self,
        key: &SessionKey,
        capture: &CapturedViewport,
    ) -> Option<ViewportAnchor> {
        let session = self.sessions.get(key)?;
        if session.pages != 0 || session.stale {
            return None;
        }
        self.transcripts.resolve_viewport_anchor(key, capture)
    }

    pub(super) fn resume_if_pristine(
        &mut self,
        key: &SessionKey,
        capture: &CapturedViewport,
        detail: &SessionSnapshot,
    ) -> bool {
        let Some(session) = self.sessions.get(key) else {
            return false;
        };
        // A passive viewport measurement (the pane's first frame after a
        // switch) is not interaction: only an explicit navigation cancels a
        // restore. The read-state cursor may still be arriving when the pane
        // mounts, so an unknown current bookmark trusts the marker captured
        // from this same reading; a known one must still match it exactly.
        // The marker's daemon-side `source_epoch` is a membership epoch that a
        // re-admission changes; it is not part of the reading position. The
        // position proof is the session and its native conversation, and the
        // anchor must resolve inside the current rows (checked below).
        let current = capture.current_bookmark(detail);
        let marker = capture.bookmark.as_ref();
        let scoped = |key: &MessageKey| {
            key.session == detail.key
                && marker.is_none_or(|marker| marker.native_session == key.native_session)
        };
        if session.navigation_sequence != session.parked_navigation_sequence
            || capture.following != Some(false)
            || marker.is_none()
            || current.is_some_and(|current| {
                current.session != marker.unwrap().session
                    || current.native_session != marker.unwrap().native_session
            })
            || !scoped(marker.unwrap())
        {
            return false;
        }
        let Some(anchor) = self.resolve_viewport_anchor(key, capture) else {
            return false;
        };
        let nav = &mut self
            .sessions
            .get_mut(key)
            .expect("resolved same session")
            .navigation;
        nav.following = false;
        nav.anchor = Some(anchor);
        true
    }

    /// A restore never sends a history read. The saved position resolves
    /// against the rows already projected from the current detail window; when
    /// it is outside them the reading simply opens at that window (following),
    /// which keeps the first paint local and never parks the pane.
    pub(super) fn stamped_excerpt(
        &self,
        key: &SessionKey,
    ) -> Option<(&CapturedViewport, &ViewportSource)> {
        Some((
            self.excerpt(key)?,
            self.sessions.get(key)?.excerpt_source.as_ref()?,
        ))
    }

    /// Apply one fenced viewport/follow/jump request. Returns false for stale,
    /// foreign-namespace or unknown-row intents, which are not errors.
    pub(super) fn navigate(
        &mut self,
        key: &SessionKey,
        intent: NavigationIntent,
    ) -> Result<bool, BackendError> {
        let Some(session) = self.sessions.get_mut(key) else {
            return Ok(false);
        };
        if intent.sequence <= session.navigation_sequence {
            return Ok(false);
        }
        // Follow and JumpLatest are lane-level modes, not row references:
        // they stay valid across a JumpLatest namespace splice. Only Viewport
        // needs the published source identity and a live row set.
        if let Navigation::Viewport { projection, .. } = &intent.action
            && (intent.sequence <= session.viewport_sequence
                || !session.viewport_ready
                || session.jump_pending
                || intent.namespace != session.namespace
                || !projection.matches(&session.rows))
        {
            return Ok(false);
        }
        match intent.action {
            Navigation::JumpLatest => {
                if session.pages_unsupported && session.pages == 0 && !session.tail_detached {
                    // When paging is unavailable and the live tail was never paged away,
                    // keep the committed timeline entries rather than discarding older items.
                    let previous_namespace = session.namespace;
                    let previous_entries = session.entries.len() as u64;
                    session.read = ReadState::Idle;
                    session.error = None;
                    session.clear_measurement();
                    session.navigation = NavigationView {
                        anchor: None,
                        following: true,
                        latest_revision: intent.sequence,
                    };
                    logging::jump_latest(
                        self.logger.as_ref(),
                        &session.service,
                        &session.key,
                        session.incarnation,
                        intent.sequence,
                        previous_namespace,
                        0,
                        previous_entries,
                    );
                } else {
                    // Far navigation discards the paged prefix; the next tail
                    // request reopens the frozen window at the live boundary.
                    let previous_namespace = session.namespace;
                    let previous_pages = session.pages;
                    let previous_entries = session.entries.len() as u64;
                    session.read = ReadState::Idle;
                    session.error = None;
                    session.entries.clear();
                    session.parked.clear();
                    session.tail_detached = false;
                    session.chain = session.chain.saturating_add(1);
                    session.recovery = Recovery::Idle;
                    session.confirmed_source = None;
                    session.stale = false;
                    session.view = None;
                    session.pages = 0;
                    session.next_older = None;
                    session.tail_unanchored = false;
                    session.observed_history_epoch = 0;
                    session.pages_unsupported = false;
                    session.pages_unsupported_before_confirmation = false;
                    session.revision = session.revision.saturating_add(1);
                    session.join = HistoryJoin::NoBoundary;
                    session.jump_pending = true;
                    session.excerpt_requires_fresh_pages = false;
                    session.invalidate_viewport();
                    session.navigation = NavigationView {
                        anchor: None,
                        following: true,
                        latest_revision: intent.sequence,
                    };
                    self.transcripts.release_history(key);
                    logging::jump_latest(
                        self.logger.as_ref(),
                        &session.service,
                        &session.key,
                        session.incarnation,
                        intent.sequence,
                        previous_namespace,
                        previous_pages,
                        previous_entries,
                    );
                }
            }
            Navigation::Follow(following) => {
                let changed = session.navigation.following != following;
                session.navigation.following = following;
                if following {
                    session.navigation.anchor = None;
                    // Reaching the live tail is not a jump: keep the committed
                    // window and discard only pending work from paused reading.
                    if changed {
                        session.read = ReadState::Idle;
                        session.error = None;
                    }
                }
                if changed {
                    session.clear_measurement();
                    logging::follow_changed(
                        self.logger.as_ref(),
                        &session.service,
                        &session.key,
                        session.incarnation,
                        following,
                        intent.sequence,
                    );
                }
            }
            Navigation::Viewport {
                sample, projection, ..
            } => {
                if sample.following != session.navigation.following
                    || !self.transcripts.accepts_viewport(key, &projection, &sample)
                {
                    return Ok(false);
                }
                // A retained page can still be shown after the page authority
                // is lost. It cannot contribute text to a new capture.
                session.excerpt_source = None;
                session.excerpt = (!session.stale && !session.excerpt_requires_fresh_pages)
                    .then(|| self.transcripts.capture_viewport(key, &projection, &sample))
                    .flatten();
                if !sample.following {
                    session.navigation.anchor = Some(sample.anchor);
                }
                session.viewport = Some(sample);
                session.viewport_sequence = intent.sequence;
                return Ok(true);
            }
        }
        session.navigation_sequence = intent.sequence;
        Ok(true)
    }

    /// Paging status for the row owner; `None` means this lane has not projected yet.
    pub(super) fn view(&self, key: &SessionKey) -> Option<PagingView> {
        let session = self.sessions.get(key)?;
        Some(PagingView {
            pages: session.pages as usize,
            // A stale lane usually re-anchors on its next page. A source with
            // no page port never will, so it advertises no prefix at all.
            has_older: session.has_older() || (session.stale && !session.pages_unsupported),
            has_newer: session.has_newer(),
            loading: session.read.loading(),
            loading_tail: matches!(
                session.read,
                ReadState::InFlight {
                    direction: HistoryRequest::Tail,
                    ..
                } | ReadState::Waiting {
                    direction: HistoryRequest::Tail,
                    ..
                }
            ),
            loading_newer: false,
            stale: session.stale,
            error: session.error.as_ref().map(|error| error.code),
            revision: session.revision,
        })
    }

    /// Drop lanes and projected rows for sessions the caller no longer keeps.
    /// Keep parked lanes that own a paged window under a bounded byte + MRU
    /// budget: tier-1 sheds heavyweight projector caches while preserving
    /// `entries` + `namespace`; tier-2 evicts the coldest parked lanes outright.
    pub(super) fn retain(&mut self, live: &HashSet<SessionKey>) {
        let non_keep: Vec<SessionKey> = self
            .sessions
            .keys()
            .filter(|key| !live.contains(*key) && !self.keep_parked(key))
            .cloned()
            .collect();
        for key in non_keep {
            self.sessions.remove(&key);
            self.transcripts.remove(&key);
        }

        let mut parked: Vec<(u64, u64, SessionKey, usize)> = self
            .sessions
            .iter()
            .filter(|(key, session)| {
                !live.contains(*key) && (session.has_paged_window() || session.namespace != 0)
            })
            .map(|(key, session)| {
                let bytes = session
                    .estimated_bytes()
                    .saturating_add(self.transcripts.estimated_bytes(key));
                (session.last_accessed, session.identity, key.clone(), bytes)
            })
            .collect();
        parked.sort_by_key(|(last_accessed, identity, _, _)| (*last_accessed, *identity));

        let mut total_bytes: usize = parked.iter().map(|(_, _, _, b)| *b).sum();
        if total_bytes > self.parked_budget_bytes {
            // Tier 1: shed projector/display/rows on the coldest parked lanes while keeping
            // committed entries and reading namespace intact.
            for (_, _, key, lane_bytes) in &mut parked {
                if total_bytes <= self.parked_budget_bytes {
                    break;
                }
                if let Some(session) = self.sessions.get_mut(key) {
                    session.display.clear();
                    session.display.shrink_to_fit();
                    session.display_chain = 0;
                    session.rows = Arc::default();
                }
                self.transcripts.shed_heavy_caches(key);
                let new_bytes = self
                    .sessions
                    .get(key)
                    .map_or(0, PagedSession::estimated_bytes)
                    .saturating_add(self.transcripts.estimated_bytes(key));
                total_bytes = total_bytes.saturating_sub(lane_bytes.saturating_sub(new_bytes));
                *lane_bytes = new_bytes;
            }
        }

        let mut remaining = parked.len();
        for (_, _, key, lane_bytes) in parked {
            if remaining <= self.max_parked_lanes && total_bytes <= self.parked_budget_bytes {
                break;
            }
            self.sessions.remove(&key);
            self.transcripts.remove(&key);
            total_bytes = total_bytes.saturating_sub(lane_bytes);
            remaining = remaining.saturating_sub(1);
        }
    }

    fn keep_parked(&self, key: &SessionKey) -> bool {
        self.sessions
            .get(key)
            .is_some_and(|session| session.has_paged_window() || session.namespace != 0)
    }

    pub(super) fn invalidate_viewport(&mut self, key: &SessionKey) {
        if let Some(session) = self.sessions.get_mut(key) {
            session.invalidate_viewport();
        }
    }

    pub(super) fn refresh_detail_source(&mut self, key: &SessionKey) {
        if let Some(session) = self.sessions.get_mut(key) {
            session.invalidate_viewport();
            // Keep ordinary paging and the parked display unchanged. An
            // excerpt must wait for a proven tail reopen or release of the prefix.
            session.excerpt_requires_fresh_pages = session.pages > 0;
        }
        self.transcripts.refresh_detail_source(key);
    }

    pub(super) fn park(&mut self, key: &SessionKey) {
        // The measured sample belongs to the visible pane; the persisted
        // position marker is what restores the reading on the next visit.
        self.invalidate_viewport(key);
        if let Some(session) = self.sessions.get_mut(key) {
            session.read = ReadState::Idle;
            session.recovery = Recovery::Idle;
            session.parked_navigation_sequence = session.navigation_sequence;
            session.parked_viewport_sequence = session.viewport_sequence;
        }
    }

    pub(super) fn forget(&mut self, key: &SessionKey) {
        self.sessions.remove(key);
        self.transcripts.remove(key);
    }

    pub(super) fn parked(
        &self,
        key: &SessionKey,
        service: &ServiceId,
    ) -> Option<(Arc<Vec<TranscriptRow>>, u64)> {
        let session = self.sessions.get(key)?;
        (session.service == *service && session.namespace != 0)
            .then(|| (session.rows.clone(), session.namespace))
    }

    /// A first file announcement is not proof of source replacement.
    pub(super) fn fence_source(&mut self, snapshot: &SessionSnapshot) {
        let previous = self
            .sessions
            .get(&snapshot.key)
            .and_then(|session| session.source_file.as_ref());
        if previous
            .zip(snapshot.summary.session_file.as_ref())
            .is_some_and(|(old, new)| old != new)
        {
            self.forget(&snapshot.key);
        }
    }

    /// An opening epoch fences I/O even when it is still the same reading.
    pub(super) fn fence_read(&mut self, snapshot: &SessionSnapshot) {
        let Some(session) = self.sessions.get_mut(&snapshot.key) else {
            return;
        };
        let incarnation = opening_incarnation(snapshot);
        if session.incarnation != incarnation {
            session.incarnation = incarnation;
            session.invalidate_viewport();
            session.read = ReadState::Idle;
            session.recovery = Recovery::Idle;
            session.view = None;
            session.next_older = None;
            session.tail_unanchored = false;
            session.pages_unsupported = false;
            session.pages_unsupported_before_confirmation = false;
            session.stale = session.pages > 0;
        }
    }

    /// Project the bounded saved-history prefix with the current live snapshot.
    pub(super) fn project(
        &mut self,
        key: &SessionKey,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
    ) -> Option<(Arc<Vec<TranscriptRow>>, u64)> {
        self.project_with_local(key, service, snapshot, &[])
            .map(|(rows, ns, _)| (rows, ns))
    }

    /// Project the bounded saved-history prefix, live snapshot, and optimistic
    /// local user messages, returning any confirmed local IDs ready to retire.
    pub(super) fn project_with_local(
        &mut self,
        key: &SessionKey,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        local_messages: &[crate::controller::LocalMessageView],
    ) -> Option<(Arc<Vec<TranscriptRow>>, u64, Vec<String>)> {
        self.fence_source(snapshot);
        let incarnation = opening_incarnation(snapshot);
        if let Some(previous) = self.sessions.get(key)
            && previous.service != *service
        {
            // A new service epoch (daemon restart, reconnect that re-adopts the
            // workspace) is a new reading authority. The retained rows, cursors
            // and page proofs name the retired connection, and a lane left bound
            // to it can never be projected again: no demand can name the
            // published service to reopen it, so the pane would park on stale
            // rows. Open a fresh lane at the live window instead.
            logging::lane_replaced(
                self.logger.as_ref(),
                &previous.service,
                key,
                "service",
                previous.incarnation,
                previous.identity,
            );
            self.transcripts.remove(key);
            self.sessions.remove(key);
        }
        let created = !self.sessions.contains_key(key);
        if created {
            let identity = self.next_identity;
            self.next_identity = self.next_identity.checked_add(1)?;
            self.sessions.insert(
                key.clone(),
                PagedSession::new(key.clone(), service.clone(), incarnation, identity),
            );
            logging::lane_opened(self.logger.as_ref(), service, key, incarnation, identity);
        }
        let touched = self.next_access();
        let session = self.sessions.get_mut(key)?;
        session.last_accessed = touched;
        if session.service != *service {
            return None;
        }
        if let Some(file) = &snapshot.summary.session_file {
            session.source_file = Some(file.clone());
        }
        session.update_tail(snapshot);
        // Only overlap with the committed boundary advances the retained list.
        // The projection may still show the latest window as an unverified tail.
        let published = published_entries(snapshot);
        session.commit_recovery(snapshot, &published);
        let changed_source = session.confirmed_source.is_some()
            && snapshot
                .read_state
                .latest
                .as_ref()
                .is_some_and(|latest| !session.same_recovery_source(latest));
        let current_history_epoch = snapshot.conversation.durable_view.epoch;
        let epoch_changed = session.observed_history_epoch > 0
            && current_history_epoch != session.observed_history_epoch;
        let absorption = if changed_source {
            session.recovery = Recovery::Unavailable;
            window::Absorption::Detached
        } else if session.tail_detached {
            // The window slid away from the followed tail, so a live
            // publication describes a leaf this reading no longer holds. It is
            // not a gap the reader can act on: a tail read reopens it.
            window::Absorption::NoEvidence
        } else {
            let absorbed = window::absorb(
                &mut session.entries,
                &mut session.parked,
                published.clone(),
                MAX_WINDOW_ENTRIES,
            );
            if absorbed == window::Absorption::Joined {
                window::trim_absorb_bytes(
                    &mut session.entries,
                    &mut session.parked,
                    MIN_WINDOW_ENTRIES,
                    MAX_WINDOW_BYTES,
                    estimate_entry_bytes,
                );
                absorbed
            } else if absorbed == window::Absorption::Detached
                && epoch_changed
                && session.pages == 0
                && !session.entries.is_empty()
            {
                // A full history sync bumped `durable_view.epoch` while no
                // older page was loaded yet, so `session.entries` only holds
                // the previous pre-sync seed. Reset it so subsequent older
                // reads anchor on the newly synced tail instead of stale IDs.
                session.entries.clear();
                session.parked.clear();
                session.view = None;
                session.next_older = None;
                session.tail_unanchored = false;
                session.recovery = Recovery::Idle;
                session.confirmed_source = snapshot.read_state.latest.clone();
                session.error = None;
                session.read = ReadState::Idle;
                session.stale = false;
                session.pages_unsupported = false;
                session.pages_unsupported_before_confirmation = false;
                session.chain = session.chain.saturating_add(1);
                session.revision = session.revision.saturating_add(1);
                let reabsorbed = window::absorb(
                    &mut session.entries,
                    &mut session.parked,
                    published,
                    MAX_WINDOW_ENTRIES,
                );
                if reabsorbed == window::Absorption::Joined {
                    window::trim_absorb_bytes(
                        &mut session.entries,
                        &mut session.parked,
                        MIN_WINDOW_ENTRIES,
                        MAX_WINDOW_BYTES,
                        estimate_entry_bytes,
                    );
                }
                reabsorbed
            } else {
                absorbed
            }
        };
        if epoch_changed {
            session.pages_unsupported = false;
            session.pages_unsupported_before_confirmation = false;
            if session.pages > 0 && !session.stale {
                session.stale = true;
            }
        }
        session.observed_history_epoch = current_history_epoch;
        if absorption == window::Absorption::Joined {
            session.chain = session.chain.saturating_add(1);
            session.recovery = Recovery::Idle;
            // Preserve the old source identity if this publication lacks a
            // durable watermark. It must not rebind that prefix to a new source.
            if session.confirmed_source.is_none() {
                session.confirmed_source = snapshot.read_state.latest.clone();
            }
        }
        let previous_summary = session.summary;
        let previous_join = session.join;
        let reader = if session.pages == 0 {
            0
        } else {
            session.identity.saturating_add(1)
        };
        session.sync_display();
        let committed = session.committed_slice();
        let (candidate, join, confirmed_local_ids) = self.transcripts.project_committed_with_local(
            service,
            snapshot,
            committed,
            (session.revision, reader),
            session.identity,
            local_messages,
        );
        let join = match absorption {
            window::Absorption::Detached => HistoryJoin::Invalid,
            window::Absorption::NoEvidence if previous_join == HistoryJoin::Invalid => {
                HistoryJoin::Invalid
            }
            _ => join,
        };
        let namespace = self
            .transcripts
            .reading_namespace(service, snapshot, session.identity);
        // A page that can no longer prove its path to the live leaf is not a
        // replacement reading when it would drop the row the reader pinned.
        // Keep the window they are already looking at instead. A restore has no
        // anchor yet: it is replacing the reading on purpose, so its own page
        // must be published for the anchor to resolve inside it.
        let rows = candidate;
        session.join = join;
        if !session.stale && session.pages > 0 && matches!(join, HistoryJoin::Joined { .. }) {
            session.excerpt_requires_fresh_pages = false;
        }
        if !Arc::ptr_eq(&session.rows, &rows) {
            session.clear_measurement();
            if session
                .navigation
                .anchor
                .is_some_and(|anchor| !rows.iter().any(|row| row.id == anchor.row))
            {
                session.navigation.anchor = None;
            }
        }
        session.rows = rows.clone();
        if session.namespace != 0 && session.namespace != namespace {
            // A replacement reading source invalidates row-indexed anchors.
            // Preserve the requested follow mode across the splice.
            session.navigation.anchor = None;
            session.clear_measurement();
        }
        session.namespace = namespace;
        session.jump_pending = false;
        session.viewport_ready = true;
        let summary = ProjectionSummary {
            namespace,
            pages: session.pages,
            entries: session.entries.len() as u64,
            rows: rows.len() as u64,
            join,
        };
        if join != previous_join && logging::join_is_degraded(join) {
            logging::join_degraded(
                self.logger.as_ref(),
                &session.service,
                &session.key,
                session.incarnation,
                join,
            );
        }
        if previous_summary != Some(summary) {
            logging::projected(
                self.logger.as_ref(),
                &session.service,
                &session.key,
                session.incarnation,
                summary,
                snapshot.transcript.sources,
                snapshot.transcript.stream,
            );
        }
        session.summary = Some(summary);
        Some((rows, namespace, confirmed_local_ids))
    }

    pub(super) fn project_local_only(
        &mut self,
        key: &SessionKey,
        local_messages: &[crate::controller::LocalMessageView],
    ) -> (Arc<Vec<TranscriptRow>>, u64) {
        self.transcripts.project_local_only(key, local_messages)
    }
}

/// The committed messages one publication carries, as window entries.
fn published_entries(snapshot: &SessionSnapshot) -> Vec<SessionEntry> {
    let pending: HashSet<_> = snapshot
        .conversation
        .pending_appended_entries
        .iter()
        .chain(&snapshot.conversation.pending_history_updates)
        .filter_map(|entry| entry.meta.id.as_deref())
        .collect();
    snapshot
        .conversation
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::HistoryMessage(message) => Some(message),
            _ => None,
        })
        .map_while(|message| {
            let id = message.source_entry_id.as_deref()?;
            if pending.contains(id) {
                return None;
            }
            let mut matching = snapshot
                .conversation
                .history_entries
                .iter()
                .filter(|meta| meta.id.as_deref() == Some(id));
            let meta = matching.next()?;
            // Windowed publications strip pending payloads but mark their metadata
            // Unknown. Do not retain these messages or cross them, even if a later
            // message is confirmed. The renderer still receives the whole snapshot.
            if meta.canonical_kind != CanonicalEntryKind::Message || matching.next().is_some() {
                return None;
            }
            Some(SessionEntry {
                meta: meta.clone(),
                kind: SessionEntryKind::Message(message.clone()),
            })
        })
        .collect()
}

fn has_confirmed_history(snapshot: &SessionSnapshot) -> bool {
    snapshot.conversation.leaf_id.is_some()
        && snapshot
            .conversation
            .history_entries
            .iter()
            .any(|entry| entry.canonical_kind == CanonicalEntryKind::Message)
}

fn tail_available(snapshot: &SessionSnapshot) -> bool {
    snapshot
        .reading_window
        .is_some_and(|window| window.timeline_start > 0)
}

fn oldest_native_boundary(snapshot: &SessionSnapshot) -> Option<&EntryMeta> {
    let id = snapshot
        .conversation
        .timeline
        .iter()
        .find_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                message.source_entry_id.as_deref()
            }
            TimelineItem::Compaction(compaction) => compaction.producer_id(),
            TimelineItem::Marker(marker) => marker
                .id
                .strip_suffix(":model")
                .or_else(|| marker.id.strip_suffix(":thinking")),
            TimelineItem::Unknown(item) => item.source_entry_id.as_deref(),
            _ => None,
        })?;
    snapshot
        .conversation
        .history_entries
        .iter()
        .find(|meta| meta.id.as_deref() == Some(id))
}

#[cfg(test)]
pub(super) fn paging_snapshot(key: &SessionKey) -> SessionSnapshot {
    let mut snapshot = crate::controller::input::drafts::composer::test_snapshot(key);
    snapshot.reading_window = Some(morino_api::snapshots::ReadingWindow {
        timeline_start: 5,
        omitted_entries: 5,
    });
    snapshot
}

fn opening_incarnation(snapshot: &SessionSnapshot) -> u64 {
    snapshot
        .opening
        .as_ref()
        .map(|opening| opening.incarnation)
        .unwrap_or_default()
}

fn retryable(code: ErrorCode) -> bool {
    matches!(code, ErrorCode::Busy | ErrorCode::QueueFull)
}

/// Serve one newer-direction demand. The window only has to slide back over
/// entries it already parked; a retired tail is the one case that needs the
/// source again, and then the retained prefix cannot prove a path to a leaf it
/// no longer holds, so the reading restarts at the live boundary.
fn reopen_newer(
    logger: Option<&Logger>,
    wake: Option<&Wake>,
    backend: &BackendHandle,
    session: &mut PagedSession,
    generation: u64,
    now: Instant,
) -> Result<(), BackendError> {
    /// One screenful of retained history, not a source page.
    const SLIDE_ENTRIES: usize = 512;
    if session.read.loading() {
        return Ok(());
    }
    if session.parked.is_empty() {
        if !session.tail_detached {
            return Ok(());
        }
        session.entries.clear();
        session.parked.clear();
        session.chain = session.chain.saturating_add(1);
        session.tail_detached = false;
        session.next_older = None;
        session.tail_unanchored = false;
        session.observed_history_epoch = 0;
        session.view = None;
        session.pages = 0;
        session.stale = false;
        session.revision = session.revision.saturating_add(1);
        return admit_page(
            logger,
            wake,
            backend,
            session,
            generation,
            HistoryRequest::Tail,
            false,
            now,
        );
    }
    if session.parked.is_empty() {
        return Ok(());
    }
    session.slide_newer(SLIDE_ENTRIES);
    Ok(())
}

/// Admit one history page query for a lane. Initial and retried admissions
/// share this path so both use the same cursor, anchor and logging fields.
#[allow(clippy::too_many_arguments)] // Shared admission path takes its dependencies explicitly.
fn admit_page(
    logger: Option<&Logger>,
    wake: Option<&Wake>,
    backend: &BackendHandle,
    session: &mut PagedSession,
    generation: u64,
    direction: HistoryRequest,
    retry: bool,
    now: Instant,
) -> Result<(), BackendError> {
    let (before, anchor, direction_label) = match direction {
        // `Newer` never reaches a page read: the caller serves it from parked
        // history or names the reopen `Tail`.
        HistoryRequest::Newer => return Ok(()),
        HistoryRequest::Tail => (
            None,
            if session.tail_unanchored {
                None
            } else {
                match session.entries.as_slice() {
                    [] => session.tail_anchor.clone(),
                    // Anchors are exclusive. Request before the first identified
                    // record after `entries[0]` so the reopened page can prove the
                    // first record is unchanged.
                    [_, rest @ ..] => rest
                        .iter()
                        .find_map(|entry| entry.meta.id.clone())
                        .or_else(|| session.tail_anchor.clone()),
                }
            },
            "tail",
        ),
        HistoryRequest::Older => {
            if let Some(cursor) = session.next_older.clone() {
                (Some(cursor), None, "older")
            } else {
                (None, None, "older")
            }
        }
    };
    let pages = session.pages;
    let entries = session.entries.len() as u64;
    let revision = session.revision;
    let strict_anchor =
        before.is_none() && anchor.is_some() && backend.supports_strict_history_anchor();
    let tail_anchored_at_first = direction == HistoryRequest::Tail
        && strict_anchor
        && anchor.is_some()
        && anchor.as_deref()
            == session
                .entries
                .first()
                .and_then(|entry| entry.meta.id.as_deref());
    match backend.query(Query::SessionHistoryPage {
        session: session.key.clone(),
        anchor,
        before,
        strict_anchor,
    }) {
        Ok(request) => {
            if let Some(wake) = wake {
                let _ = request.notify_when_complete(wake.clone());
            }
            session.read = ReadState::InFlight {
                request,
                generation,
                revision,
                retry_spent: retry,
                direction,
                tail_anchored_at_first,
            };
            session.error = None;
            logging::page_requested(
                logger,
                &session.service,
                &session.key,
                session.incarnation,
                direction_label,
                pages,
                entries,
                revision,
                retry,
            );
            Ok(())
        }
        Err(error)
            if !retry
                && direction == HistoryRequest::Older
                && !session.entries.is_empty()
                && error.code == ErrorCode::HistoryResetRequired =>
        {
            session.read = ReadState::Waiting {
                due: now,
                generation,
                direction: HistoryRequest::Tail,
                retry_spent: false,
            };
            session.error = None;
            if let Some(wake) = wake {
                wake();
            }
            Ok(())
        }
        Err(error)
            if !retry
                && (retryable(error.code)
                    || (error.code == ErrorCode::HistoryResetRequired
                        && matches!(direction, HistoryRequest::Tail))) =>
        {
            session.read = ReadState::Waiting {
                due: now + RETRY_DELAY,
                generation,
                direction,
                retry_spent: true,
            };
            session.error = None;
            Ok(())
        }
        Err(error) => {
            session.read = ReadState::Idle;
            session.record_failure(error.clone());
            logging::page_failed(
                logger,
                &session.service,
                &session.key,
                session.incarnation,
                "request",
                Some(error.code),
            );
            Err(error)
        }
    }
}

fn reset_required() -> BackendError {
    BackendError::new(
        ErrorCode::HistoryResetRequired,
        "history cannot be joined to the retained window; reload the tail or jump to latest",
    )
}

/// Never advance the cursor past the current committed viewport anchor.
fn protect_anchor(
    current: (&[SessionEntry], &VecDeque<SessionEntry>),
    next: (&[SessionEntry], &VecDeque<SessionEntry>),
    protected: &[String],
) -> Result<(), BackendError> {
    let holds = |chain: (&[SessionEntry], &VecDeque<SessionEntry>), id: &str| {
        chain.0.iter().chain(chain.1.iter()).any(|entry| {
            entry
                .meta
                .id
                .as_deref()
                .is_some_and(|retained| retained == id)
        })
    };
    if protected
        .iter()
        .any(|id| holds(current, id) && !holds(next, id))
    {
        return Err(BackendError::new(
            ErrorCode::Backpressure,
            "history slide would evict the reading anchor",
        ));
    }
    Ok(())
}

fn admission_error(error: AdmissionError) -> BackendError {
    BackendError::new(
        match error {
            AdmissionError::Backpressure => ErrorCode::Backpressure,
            AdmissionError::Invalid | AdmissionError::Disconnected => ErrorCode::ReadFailed,
        },
        match error {
            AdmissionError::Backpressure => "history page exceeds the retained window allowance",
            AdmissionError::Invalid => "history page is not a valid saved-history prefix",
            AdmissionError::Disconnected => {
                "history page does not connect to the retained viewport"
            }
        },
    )
}
