//! Sessions detail demand, prewarm, retries and verified reading handoff.
use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU64,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::Waker,
    time::{Duration, Instant},
};

use octarium_api::{
    BackendHandle, BackendSnapshot, ErrorCode, ServiceId, SessionKey, WorkspaceKey,
    observe::{CloseReason, Status as DetailStatus},
    snapshots::{SessionSnapshot, ViewportSource},
};
use octarium_domain::workspace::ProjectId;
use octarium_sync::PoisonExt;
use octarium_ui_core::ipc::request::{RequestError, Requests};
use octarium_ui_core::store::LayoutRecord;

use crate::{
    controller::transport::detail::{SessionDetail, ViewportVerification},
    controller::{
        SessionHandle,
        mailbox::{Admission, SessionInbox},
    },
    reading::row::SessionRow,
    reading::viewport_cache::{self, Excerpt, Preview},
    window::tab::saved,
};

/// The application's already acquired workspace lane and its current authority.
pub struct DetailWorkspace<'a> {
    pub requests: &'a Arc<Requests>,
    pub key: &'a WorkspaceKey,
    pub service: &'a ServiceId,
    pub retired: bool,
}

impl DetailWorkspace<'_> {
    fn observe_session_detail_woken(
        &self,
        key: SessionKey,
        timeline_limit: NonZeroU64,
        waker: &Waker,
    ) -> Result<SessionDetail, RequestError> {
        if &key.workspace != self.key {
            return Err(RequestError::Operation(octarium_api::BackendError::new(
                ErrorCode::Denied,
                "session does not belong to this workspace",
            )));
        }
        SessionDetail::open(
            self.requests.clone(),
            self.service,
            key,
            timeline_limit,
            Some(waker),
        )
    }

    pub fn start_viewport_verification(
        &self,
        key: &SessionKey,
        source: &ViewportSource,
    ) -> Result<Option<ViewportVerification>, RequestError> {
        if self.retired || &key.workspace != self.key || &source.service != self.service {
            return Ok(None);
        }
        ViewportVerification::start(self.requests, key, source).map(Some)
    }

    fn poll_viewport_verification(
        &self,
        receipt: &ViewportVerification,
    ) -> Result<Option<bool>, RequestError> {
        receipt.try_result(self.requests)
    }

    fn viewport_connection_live(&self) -> bool {
        !self.retired && self.requests.is_live()
    }
}

const VERIFY_BUDGET: Duration = Duration::from_millis(80);
const PREVIEW_MOUNT_BUDGET: Duration = Duration::from_millis(160);
const PREVIEW_LIFETIME: Duration = Duration::from_secs(1);
const MAX_WARM_READINGS: usize = 32;
const WARM_READINGS_BUDGET_BYTES: usize = 32 * 1024 * 1024;
pub const INITIAL_DETAIL_TIMELINE_LIMIT: u64 = 120;

pub(crate) fn estimate_snapshot_bytes(snapshot: &SessionSnapshot) -> usize {
    use octarium_domain::TimelineItem;
    let message_bytes: usize = snapshot
        .conversation
        .timeline
        .iter()
        .map(|item| match item {
            TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg) => {
                msg.payload_bytes().saturating_add(256)
            }
            _ => 192,
        })
        .sum();
    message_bytes
        .saturating_add(
            snapshot
                .conversation
                .history_entries
                .len()
                .saturating_mul(192),
        )
        .saturating_add(snapshot.conversation.activities.len().saturating_mul(256))
        .saturating_add(512)
}

#[derive(Clone, PartialEq, Eq)]
pub struct Demand {
    request: u64,
    service: ServiceId,
    visible: HashMap<SessionKey, Instant>,
    inspector: Option<SessionKey>,
}

impl Demand {
    pub fn matches(&self, request: u64, service: Option<&ServiceId>) -> bool {
        self.request == request && service == Some(&self.service)
    }

    pub fn viewport_visible(
        &self,
        request: u64,
        service: Option<&ServiceId>,
        key: &SessionKey,
        measured_at: Instant,
    ) -> bool {
        self.request == request
            && service == Some(&self.service)
            && self
                .visible
                .get(key)
                .is_some_and(|since| measured_at > *since)
    }

    pub fn visible_since(&self, key: &SessionKey) -> Option<Instant> {
        self.visible.get(key).copied()
    }

    pub fn preview_is_current(&self, request: u64, key: &SessionKey, preview: &Preview) -> bool {
        preview.verified_at.elapsed() < PREVIEW_LIFETIME
            && self.matches(request, Some(&preview.entry.source.service))
            && self.visible_since(key) == Some(preview.since)
    }

    pub fn visible_keys(&self, request: u64, service: Option<&ServiceId>) -> Vec<SessionKey> {
        if self.request != request || service != Some(&self.service) {
            return Vec::new();
        }
        self.visible.keys().cloned().collect()
    }

    pub fn replace(
        previous: Option<&Self>,
        request: u64,
        service: ServiceId,
        visible: HashSet<SessionKey>,
        inspector: Option<SessionKey>,
        now: Instant,
    ) -> Self {
        // Preserve the start of an uninterrupted visible interval, but give
        // a hide/reveal (even with Inspector holding the stream) a new start.
        let previous = previous.filter(|old| old.request == request && old.service == service);
        let visible = visible
            .into_iter()
            .map(|key| {
                let since = previous
                    .and_then(|old| old.visible.get(&key))
                    .copied()
                    .unwrap_or(now);
                (key, since)
            })
            .collect();
        Self {
            request,
            service,
            visible,
            inspector,
        }
    }
}

pub type DemandSlot = Arc<Mutex<Option<Demand>>>;

pub struct MountedDemand<'a> {
    slot: &'a DemandSlot,
    request: &'a AtomicU64,
    stop: &'a AtomicBool,
}

impl<'a> MountedDemand<'a> {
    pub fn register(slot: &'a DemandSlot, request: &'a AtomicU64, stop: &'a AtomicBool) -> Self {
        Self {
            slot,
            request,
            stop,
        }
    }

    fn accepts(&self, request: u64) -> bool {
        self.request.load(Ordering::Acquire) == request && !self.stop.load(Ordering::Acquire)
    }

    pub fn preview_is_current(&self, request: u64, key: &SessionKey, preview: &Preview) -> bool {
        self.accepts(request)
            && self
                .slot
                .lock_or_recover()
                .as_ref()
                .is_some_and(|demand| demand.preview_is_current(request, key, preview))
    }

    pub fn publish(
        &self,
        request: u64,
        service: Option<ServiceId>,
        visible: HashSet<SessionKey>,
        inspector: Option<SessionKey>,
    ) -> bool {
        if !self.accepts(request) {
            return false;
        }
        let mut slot = self.slot.lock_or_recover();
        let next = service.map(|service| {
            Demand::replace(
                slot.as_ref(),
                request,
                service,
                visible,
                inspector,
                Instant::now(),
            )
        });
        if *slot == next {
            return false;
        }
        *slot = next;
        true
    }
}

#[derive(Clone)]
struct WarmReading {
    detail: Arc<SessionSnapshot>,
    source: octarium_api::snapshots::ViewportSource,
    bytes: usize,
    last_used: Instant,
    last_used_seq: u64,
}

pub struct WarmReadings {
    entries: HashMap<(ServiceId, SessionKey), WarmReading>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    seq: u64,
}

impl Default for WarmReadings {
    fn default() -> Self {
        Self::with_budget(MAX_WARM_READINGS, WARM_READINGS_BUDGET_BYTES)
    }
}

impl WarmReadings {
    pub fn with_budget(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            max_entries: max_entries.max(1),
            max_bytes,
            seq: 0,
        }
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn remember(
        &mut self,
        service: ServiceId,
        key: SessionKey,
        detail: Arc<SessionSnapshot>,
        source: octarium_api::snapshots::ViewportSource,
        now: Instant,
    ) {
        let entry_key = (service, key);
        let bytes = estimate_snapshot_bytes(&detail);
        if let Some(previous) = self.entries.remove(&entry_key) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.bytes);
        }
        self.seq = self.seq.saturating_add(1);
        let seq = self.seq;
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.entries.insert(
            entry_key.clone(),
            WarmReading {
                detail,
                source,
                bytes,
                last_used: now,
                last_used_seq: seq,
            },
        );
        while (self.entries.len() > self.max_entries || self.total_bytes > self.max_bytes)
            && self.entries.len() > 1
        {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(k, _)| *k != &entry_key)
                .min_by_key(|(_, value)| (value.last_used, value.last_used_seq))
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
    }

    fn get(&mut self, service: &ServiceId, key: &SessionKey, now: Instant) -> Option<WarmReading> {
        self.seq = self.seq.saturating_add(1);
        let seq = self.seq;
        let reading = self.entries.get_mut(&(service.clone(), key.clone()))?;
        reading.last_used = now;
        reading.last_used_seq = seq;
        Some(reading.clone())
    }

    pub fn remove(&mut self, service: &ServiceId, key: &SessionKey) {
        if let Some(removed) = self.entries.remove(&(service.clone(), key.clone())) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    fn start_verification(
        &mut self,
        workspace: &DetailWorkspace<'_>,
        service: &ServiceId,
        key: &SessionKey,
        control: &SessionSnapshot,
        waker: &std::task::Waker,
        now: Instant,
    ) -> Option<WarmVerification> {
        let reading = self.get(service, key, now)?;
        if !same_opening(control, &reading.detail) {
            self.remove(service, key);
            return None;
        }
        let receipt = workspace
            .start_viewport_verification(key, &reading.source)
            .ok()??;
        receipt.register_waker(waker);
        Some(WarmVerification {
            receipt,
            reading,
            deadline: now + VERIFY_BUDGET,
        })
    }
}

struct WarmVerification {
    receipt: ViewportVerification,
    reading: WarmReading,
    deadline: Instant,
}

#[derive(Default)]
pub struct Details(HashMap<SessionKey, Lane>);

/// Saved readers borrowed speculatively while the workspace remains in the
/// background. The lease and scheduling of the workspace stay with the host.
pub struct PrewarmDetails {
    hints: Vec<SessionKey>,
    fallback: Option<LayoutRecord>,
    deadline: Instant,
}

impl PrewarmDetails {
    pub fn register(
        layout: LayoutRecord,
        snapshot: Option<&BackendSnapshot>,
        workspace: &DetailWorkspace<'_>,
        details: &mut Details,
        waker: &Waker,
    ) -> Self {
        let hints = saved::readers(workspace.key, &layout, true);
        if let Some(snapshot) = snapshot {
            details.poll_prewarm_details(snapshot, workspace, &hints, waker);
        }
        Self {
            fallback: hints.is_empty().then_some(layout),
            hints,
            deadline: Instant::now() + Duration::from_secs(2),
        }
    }

    /// Return readiness only after consuming the first observed layout fallback
    /// and polling the set of detail streams it selected.
    pub fn poll(
        &mut self,
        snapshot: Option<&BackendSnapshot>,
        workspace: &DetailWorkspace<'_>,
        details: &mut Details,
        waker: &Waker,
    ) -> bool {
        if let Some(snapshot) = snapshot {
            if let Some(layout) = self.fallback.take()
                && let Some(key) = saved::first_in_empty_dock(
                    workspace.key,
                    &layout,
                    snapshot.sessions.iter().map(|session| &session.key),
                )
            {
                self.hints.push(key.clone());
            }
            details.poll_prewarm_details(snapshot, workspace, &self.hints, waker);
            if details.prewarm_details_ready(snapshot, &self.hints) {
                return true;
            }
        }
        Instant::now() >= self.deadline
    }
}

#[derive(Default)]
struct Lane {
    stream: Option<SessionDetail>,
    retry_at: Option<Instant>,
    failures: u32,
    stream_projected: bool,
    warm_projected: Option<Arc<SessionSnapshot>>,
    warm_check: Option<WarmVerification>,
    warm_attempted: bool,
    attempted_preview: Option<Instant>,
    checking: Option<Verification>,
    shown: Option<Shown>,
}

struct Verification {
    receipt: ViewportVerification,
    entry: Arc<Excerpt>,
    deadline: Instant,
    since: Instant,
    control: Arc<SessionSnapshot>,
}

struct Shown {
    preview: Preview,
    at: Instant,
    control: Arc<SessionSnapshot>,
}

impl Shown {
    fn current(
        &self,
        since: Option<Instant>,
        control: &Arc<SessionSnapshot>,
        now: Instant,
    ) -> bool {
        since == Some(self.preview.since)
            && same_preview_control(&self.control, control)
            && now.duration_since(self.at) < PREVIEW_LIFETIME
    }
}

impl Lane {
    fn preview_deadline(&self) -> Option<Instant> {
        let warm = self.warm_check.as_ref().map(|check| check.deadline);
        let preview = self
            .checking
            .as_ref()
            .map(|check| check.deadline)
            .or_else(|| {
                self.shown.as_ref().map(|shown| {
                    let budget = if shown.preview.mounted.load(Ordering::Acquire) {
                        PREVIEW_LIFETIME
                    } else {
                        PREVIEW_MOUNT_BUDGET
                    };
                    shown.at + budget
                })
            });
        match (warm, preview) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    #[allow(clippy::too_many_arguments)] // Preview admission takes its inputs from the current observation.
    fn stage_preview(
        &mut self,
        workspace: &DetailWorkspace<'_>,
        key: &SessionKey,
        since: Option<Instant>,
        control: &Arc<SessionSnapshot>,
        cache: &viewport_cache::Cache,
        now: Instant,
        has_reading: bool,
    ) -> bool {
        let Some(since) = since.filter(|_| !has_reading) else {
            self.checking = None;
            return false;
        };
        if let Some(check) = self.checking.take() {
            if check.since != since || !same_preview_control(&check.control, control) {
                return false;
            }
            match workspace.poll_viewport_verification(&check.receipt) {
                Ok(None) if now < check.deadline => {
                    self.checking = Some(check);
                    return true;
                }
                Ok(None) => return false,
                Ok(Some(true)) if workspace.viewport_connection_live() => {
                    self.shown = Some(Shown {
                        preview: Preview {
                            entry: check.entry,
                            since,
                            verified_at: now,
                            mounted: Default::default(),
                        },
                        at: now,
                        control: control.clone(),
                    });
                    return true;
                }
                _ => return false,
            }
        }
        if self.attempted_preview != Some(since) {
            self.attempted_preview = Some(since);
            if let Some(entry) = cache.get(key)
                && let Ok(Some(receipt)) = workspace.start_viewport_verification(key, &entry.source)
            {
                self.checking = Some(Verification {
                    receipt,
                    entry,
                    deadline: now + VERIFY_BUDGET,
                    since,
                    control: control.clone(),
                });
                return true;
            }
        }
        self.shown.as_ref().is_some_and(|shown| {
            !shown.preview.mounted.load(Ordering::Acquire)
                && now.duration_since(shown.at) < PREVIEW_MOUNT_BUDGET
        })
    }
}

impl Lane {
    fn retry(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        self.retry_at =
            Some(now + Duration::from_millis(25 << self.failures.saturating_sub(1).min(5)));
    }

    fn fail(&mut self, now: Instant) {
        self.stream = None;
        self.stream_projected = false;
        self.warm_projected = None;
        self.warm_check = None;
        self.retry(now);
    }
}

impl Details {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn clear_retry_backoffs(&mut self) {
        for lane in self.0.values_mut() {
            lane.retry_at = None;
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.0
            .values()
            .filter_map(|lane| {
                let preview = lane.preview_deadline();
                let retry = lane.stream.is_none().then_some(lane.retry_at).flatten();
                match (preview, retry) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                }
            })
            .min()
    }
}

impl Details {
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.0
            .values()
            .filter_map(|lane| {
                lane.stream
                    .as_ref()
                    .and_then(SessionDetail::snapshot_arc)
                    .map(|snap| estimate_snapshot_bytes(snap))
            })
            .sum()
    }

    pub fn cache_prewarmed_details(
        &self,
        snapshot: Option<&BackendSnapshot>,
        service: &ServiceId,
        warm_readings: &mut WarmReadings,
    ) {
        let Some(snapshot) = snapshot else { return };
        for control in &snapshot.sessions {
            if let Some(stream) = self
                .0
                .get(&control.key)
                .and_then(|lane| lane.stream.as_ref())
                && let Some(detail) = stream.snapshot_arc()
                && same_opening(control, detail)
                && !history_loading(detail)
                && let Some(source) = stream.viewport_source()
            {
                warm_readings.remember(
                    service.clone(),
                    control.key.clone(),
                    detail.clone(),
                    source,
                    Instant::now(),
                );
            }
        }
    }

    pub fn prewarm_details_ready(&self, snapshot: &BackendSnapshot, hints: &[SessionKey]) -> bool {
        hints.iter().all(|key| {
            !snapshot.sessions.iter().any(|session| &session.key == key)
                || self.0.get(key).is_some_and(|lane| {
                    lane.failures != 0
                        || lane
                            .stream
                            .as_ref()
                            .and_then(SessionDetail::snapshot_arc)
                            .is_some_and(|detail| !history_loading(detail))
                })
        })
    }

    pub fn poll_prewarm_details(
        &mut self,
        snapshot: &BackendSnapshot,
        workspace: &DetailWorkspace<'_>,
        hints: &[SessionKey],
        waker: &std::task::Waker,
    ) {
        self.0.retain(|key, _| {
            hints.contains(key) && snapshot.sessions.iter().any(|session| &session.key == key)
        });
        for key in hints {
            if !snapshot.sessions.iter().any(|session| &session.key == key) {
                continue;
            }
            let lane = self.0.entry(key.clone()).or_default();
            if lane.stream.is_none() && lane.failures == 0 {
                lane.stream = workspace
                    .observe_session_detail_woken(
                        key.clone(),
                        NonZeroU64::new(INITIAL_DETAIL_TIMELINE_LIMIT).unwrap(),
                        waker,
                    )
                    .ok();
                if lane.stream.is_none() {
                    lane.failures = 1;
                }
            }
            if let Some(stream) = &mut lane.stream {
                stream.register_waker(waker);
                if stream.poll().is_err()
                    || matches!(
                        stream.status(),
                        DetailStatus::Closed(_) | DetailStatus::ResyncRequired(_)
                    )
                {
                    lane.stream = None;
                    lane.failures = 1;
                }
            }
        }
    }

    pub fn admit_prewarmed_details(
        &mut self,
        snapshot: Option<&BackendSnapshot>,
        service: &ServiceId,
        hints: &[SessionKey],
        inbox: &mut SessionInbox,
        warm_readings: &mut WarmReadings,
    ) {
        let Some(snapshot) = snapshot else { return };
        for key in hints {
            let Some(lane) = self.0.get_mut(key) else {
                continue;
            };
            let Some(stream) = &mut lane.stream else {
                continue;
            };
            if stream.poll().is_err()
                || matches!(
                    stream.status(),
                    DetailStatus::Closed(_) | DetailStatus::ResyncRequired(_)
                )
            {
                lane.stream = None;
                continue;
            }
            let Some(detail) = stream.snapshot_arc() else {
                continue;
            };
            let Some(control) = snapshot.sessions.iter().find(|session| &session.key == key) else {
                continue;
            };
            if same_opening(control, detail) {
                let source = stream.viewport_source();
                if !history_loading(detail)
                    && let Some(source) = source.clone()
                {
                    warm_readings.remember(
                        service.clone(),
                        key.clone(),
                        detail.clone(),
                        source,
                        Instant::now(),
                    );
                }
                inbox.update_detail_with_viewport_source(key.clone(), Some(detail.clone()), source);
                lane.stream_projected = true;
            }
        }
    }
}

/// Current projection inputs and outputs supplied by the worker on one pass.
pub struct DetailRestore<'a> {
    pub request: u64,
    pub current_request: &'a AtomicU64,
    pub published_request: u64,
    pub workspace: &'a WorkspaceKey,
    pub service: &'a ServiceId,
    pub backend: &'a BackendHandle,
    pub snapshots: &'a HashMap<SessionKey, Arc<SessionSnapshot>>,
    pub project: &'a dyn Fn(&WorkspaceKey) -> Option<ProjectId>,
}

impl SessionInbox {
    pub fn restore_detail_hints(
        &mut self,
        session: &mut SessionHandle,
        hints: Vec<SessionKey>,
        pending: &mut HashSet<SessionKey>,
        target: DetailRestore<'_>,
    ) -> Option<String> {
        let mut error = None;
        for key in hints {
            if key.workspace != *target.workspace
                || !pending.insert(key.clone())
                || target.snapshots.contains_key(&key)
            {
                continue;
            }
            // Selected saved tabs use the same fenced Open admission as the dock.
            let admission = Admission {
                request: target.current_request.load(Ordering::Acquire),
                published: target.published_request,
                backend: Some(target.backend),
                owner: None,
                snapshots: target.snapshots,
                project: target.project,
            };
            if let Err(failure) =
                self.restore_session(session, &admission, target.request, target.service, key)
            {
                error = Some(failure);
            }
        }
        error
    }
}

pub struct DetailProjection<'a> {
    pub current_request: &'a AtomicU64,
    pub published_request: u64,
    pub published_service: Option<&'a ServiceId>,
    pub demand_slot: &'a DemandSlot,
    pub pending_hints: &'a mut HashSet<SessionKey>,
    pub observation_service: &'a ServiceId,
    pub session: &'a SessionHandle,
    pub snapshots: &'a HashMap<SessionKey, Arc<SessionSnapshot>>,
    pub rows: &'a [SessionRow],
    pub published_handoffs: &'a mut viewport_cache::Handoffs,
    pub published_previews: &'a mut viewport_cache::Previews,
    pub pending_handoffs: &'a mut viewport_cache::Previews,
    pub warm_readings: &'a mut WarmReadings,
    pub viewport_cache: &'a viewport_cache::Cache,
    pub bookmarks: &'a viewport_cache::Cache,
}

impl SessionInbox {
    pub fn poll_details(
        &mut self,
        details: &mut Details,
        workspace: &DetailWorkspace<'_>,
        waker: &Waker,
        projection: DetailProjection<'_>,
    ) -> bool {
        if projection.published_request != projection.current_request.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        let DetailProjection {
            current_request,
            published_request,
            published_service,
            demand_slot,
            pending_hints,
            observation_service,
            session,
            snapshots,
            rows,
            published_handoffs,
            published_previews,
            pending_handoffs,
            warm_readings,
            viewport_cache,
            bookmarks,
        } = projection;
        let demand = demand_slot.lock_or_recover().clone().filter(|demand| {
            demand.request == published_request
                && demand.request == current_request.load(Ordering::Acquire)
                && published_service == Some(&demand.service)
                && *observation_service == demand.service
        });
        if demand.is_some() {
            pending_hints.clear();
        }
        let originals = if published_request == current_request.load(Ordering::Acquire)
            && published_service == Some(observation_service)
        {
            session.inspection_demands(published_request, observation_service, now)
        } else {
            Default::default()
        };
        let mut keys = demand.as_ref().map_or_else(
            || (*pending_hints).clone(),
            |demand| {
                let mut keys: HashSet<_> = demand.visible.keys().cloned().collect();
                keys.extend(demand.inspector.clone());
                keys
            },
        );
        keys.extend(originals);
        let wanted = |key: &SessionKey| {
            keys.contains(key) && key.workspace == *workspace.key && snapshots.contains_key(key)
        };
        let mut changed = false;
        let mut previews = viewport_cache::Previews::new();
        let mut handoffs = Vec::new();
        let visible = |key: &SessionKey| demand.as_ref()?.visible.get(key).copied();
        let old_handoffs = published_handoffs.len();
        published_handoffs
            .retain(|key, handoff| visible(key) == Some(handoff.since) && wanted(key));
        changed |= old_handoffs != published_handoffs.len();
        details.0.retain(|key, _| {
            let keep = wanted(key);
            if !keep {
                changed |= self.update_detail_reading(key.clone(), None);
            }
            keep
        });
        for key in keys.iter().filter(|key| wanted(key)) {
            let lane = details.0.entry(key.clone()).or_default();
            let control = &snapshots[key];
            let since = visible(key);
            if lane.shown.as_ref().is_some_and(|shown| {
                !shown.current(since, control, now) || !workspace.viewport_connection_live()
            }) {
                lane.shown = None;
            }
            if lane.stream.is_none() && lane.retry_at.is_none_or(|retry| now >= retry) {
                // Initial lightweight tail for fast multi-pane rendering; older
                // history pages load seamlessly via SessionHistoryPage.
                match workspace.observe_session_detail_woken(
                    key.clone(),
                    NonZeroU64::new(INITIAL_DETAIL_TIMELINE_LIMIT).unwrap(),
                    waker,
                ) {
                    Ok(stream) => {
                        lane.stream = Some(stream);
                    }
                    Err(_) => {
                        lane.shown = None;
                        lane.fail(now);
                    }
                }
            }
            if let Some(stream) = &mut lane.stream {
                stream.register_waker(waker);
                let update = stream.poll().map(|view| view.is_some());
                let status = stream.status();
                if update.is_err()
                    || matches!(
                        status,
                        DetailStatus::Closed(_) | DetailStatus::ResyncRequired(_)
                    )
                {
                    if matches!(
                        status,
                        DetailStatus::Closed(CloseReason::Revoked | CloseReason::Released)
                    ) || matches!(&update, Err(RequestError::Operation(error)) if error.code == ErrorCode::Denied)
                    {
                        warm_readings.remove(observation_service, key);
                        self.forget_detail_reading(key);
                        changed = true;
                    } else {
                        changed |= self.update_detail_reading(key.clone(), None);
                    }
                    // Revocation terminates this stream, not future admission of the key.
                    lane.shown = None;
                    lane.checking = None;
                    published_handoffs.remove(key);
                    lane.fail(now);
                    continue;
                }
                let detail = stream
                    .snapshot_arc()
                    .filter(|view| same_opening(control, view));
                match detail {
                    Some(view) if !lane.stream_projected || matches!(update, Ok(true)) => {
                        lane.failures = 0;
                        lane.stream_projected = true;
                        lane.warm_projected = None;
                        lane.warm_check = None;
                        let source = stream.viewport_source();
                        if !history_loading(view) {
                            lane.checking = None;
                            if let Some(shown) = lane.shown.take() {
                                handoffs.push((key.clone(), shown.preview));
                            }
                        }
                        if !history_loading(view)
                            && let Some(source) = source.clone()
                        {
                            warm_readings.remember(
                                observation_service.clone(),
                                key.clone(),
                                Arc::clone(view),
                                source,
                                now,
                            );
                        }
                        changed |= self.update_detail_with_viewport_source(
                            key.clone(),
                            Some(Arc::clone(view)),
                            source,
                        );
                    }
                    None if lane.stream_projected => {
                        lane.stream_projected = false;
                        published_handoffs.remove(key);
                        changed |= self.update_detail_reading(key.clone(), None);
                    }
                    _ => {}
                }
            }
            if let Some(warm) = &lane.warm_projected
                && !same_opening(control, warm)
            {
                lane.warm_projected = None;
                warm_readings.remove(observation_service, key);
                changed |= self.update_detail_reading(key.clone(), None);
            }
            if !lane.stream_projected && lane.warm_projected.is_none() {
                if lane.warm_check.is_none() && !lane.warm_attempted {
                    lane.warm_attempted = true;
                    lane.warm_check = warm_readings.start_verification(
                        workspace,
                        observation_service,
                        key,
                        control,
                        waker,
                        now,
                    );
                }
                if let Some(check) = lane.warm_check.take() {
                    if same_opening(control, &check.reading.detail) {
                        match workspace.poll_viewport_verification(&check.receipt) {
                            Ok(None) if now < check.deadline => {
                                check.receipt.register_waker(waker);
                                lane.warm_check = Some(check);
                            }
                            Ok(Some(true)) if workspace.viewport_connection_live() => {
                                lane.failures = 0;
                                lane.checking = None;
                                if let Some(shown) = lane.shown.take() {
                                    handoffs.push((key.clone(), shown.preview));
                                }
                                lane.warm_projected = Some(check.reading.detail.clone());
                                changed |= self.update_detail_with_viewport_source(
                                    key.clone(),
                                    Some(check.reading.detail),
                                    Some(check.reading.source),
                                );
                            }
                            Ok(Some(false)) => {
                                warm_readings.remove(observation_service, key);
                            }
                            _ => {}
                        }
                    } else {
                        warm_readings.remove(observation_service, key);
                    }
                }
            }
            let initial_loading = self.initial_history_loading(key);
            let has_readable_detail =
                (lane.stream_projected && !initial_loading) || lane.warm_projected.is_some();
            if !has_readable_detail {
                // A warm check already covers the same source. An excerpt
                // from a different publication can be verified independently.
                let has_preview_candidate = viewport_cache.get(key).is_some_and(|entry| {
                    lane.warm_check
                        .as_ref()
                        .is_none_or(|warm| warm.reading.source != entry.source)
                }) && bookmarks.matches_preview(key, viewport_cache)
                    && !rows
                        .iter()
                        .any(|row| row.key == *key && !row.transcript.is_empty());
                let _ = lane.stage_preview(
                    workspace,
                    key,
                    since,
                    control,
                    viewport_cache,
                    now,
                    !has_preview_candidate,
                );
                if let Some(check) = &lane.checking {
                    check.receipt.register_waker(waker);
                }
            }
            if let Some(shown) = &lane.shown {
                previews.insert(key.clone(), shown.preview.clone());
            }
        }
        // Fence replies again after polling the transport. Nothing from a
        // previous visible interval may be published under this request.
        let gate = demand_slot.lock_or_recover();
        let current = |key: &SessionKey, preview: &Preview| {
            current_request.load(Ordering::Acquire) == published_request
                && gate.as_ref().is_some_and(|demand| {
                    demand.request == published_request
                        && demand.service == *observation_service
                        && demand.visible.get(key) == Some(&preview.since)
                })
        };
        previews.retain(|key, preview| current(key, preview));
        let previous = std::mem::replace(published_previews, previews);
        changed |= previous != *published_previews;
        // A handoff is eligible only if a preview was published previously.
        // The view additionally requires that its own pane actually mounted it.
        for (key, preview) in handoffs {
            if current(&key, &preview) && previous.get(&key) == Some(&preview) {
                pending_handoffs.insert(key, preview);
            }
        }
        changed
    }
}

// The aggregate may see an opening transition before or after the detail lane.
// Never admit history requests against the losing side of that transition.
fn same_preview_control(before: &SessionSnapshot, next: &SessionSnapshot) -> bool {
    before.key == next.key
        && before.revision == next.revision
        && before.summary == next.summary
        && same_opening(before, next)
}

fn same_opening(current: &SessionSnapshot, detail: &SessionSnapshot) -> bool {
    current.opening.as_ref().map(|opening| opening.incarnation)
        == detail.opening.as_ref().map(|opening| opening.incarnation)
        && current.summary.session_file == detail.summary.session_file
        && current.generation == detail.generation
}

fn history_loading(snapshot: &SessionSnapshot) -> bool {
    snapshot
        .opening
        .as_ref()
        .is_some_and(|opening| opening.history_loading)
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    #[test]
    fn mounted_demand_does_not_publish_stale_or_stopped_requests() {
        let slot = DemandSlot::default();
        let request = AtomicU64::new(7);
        let stop = AtomicBool::new(false);
        let mounted = MountedDemand::register(&slot, &request, &stop);
        let service = ServiceId {
            backend: BackendId::parse("mounted-detail").unwrap(),
            epoch: 1,
        };

        assert!(mounted.publish(7, Some(service.clone()), HashSet::new(), None));
        assert!(!mounted.publish(7, Some(service.clone()), HashSet::new(), None));
        assert!(!mounted.publish(6, None, HashSet::new(), None));
        stop.store(true, Ordering::Release);
        assert!(!mounted.publish(7, None, HashSet::new(), None));
        assert!(
            slot.lock_or_recover()
                .as_ref()
                .unwrap()
                .matches(7, Some(&service))
        );
        stop.store(false, Ordering::Release);
        assert!(mounted.publish(7, None, HashSet::new(), None));
        assert!(slot.lock_or_recover().is_none());
    }

    #[test]
    fn viewport_measurements_cannot_cross_a_hide_and_reveal_with_inspector_open() {
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("detail-visibility").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new("session"),
        };
        let service = ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        };
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let visible = |previous, request, at| {
            Demand::replace(
                previous,
                request,
                service.clone(),
                HashSet::from([key.clone()]),
                Some(key.clone()),
                after(at),
            )
        };
        let first = visible(None, 1, 0);
        let same = visible(Some(&first), 1, 20);
        assert!(same.viewport_visible(1, Some(&service), &key, after(10)));
        let hidden = Demand::replace(
            Some(&same),
            1,
            service.clone(),
            HashSet::new(),
            Some(key.clone()),
            after(30),
        );
        assert!(!hidden.viewport_visible(1, Some(&service), &key, after(10)));
        let revealed = visible(Some(&hidden), 1, 40);
        assert!(!revealed.viewport_visible(1, Some(&service), &key, after(10)));
        assert!(revealed.viewport_visible(1, Some(&service), &key, after(41)));
        let next_request = visible(Some(&revealed), 2, 50);
        assert!(!next_request.viewport_visible(2, Some(&service), &key, after(41)));
        assert!(next_request.viewport_visible(2, Some(&service), &key, after(51)));
    }

    #[test]
    fn lane_retry_starts_at_25ms_and_caps_at_800ms() {
        let start = Instant::now();
        let mut lane = Lane::default();
        for expected_ms in [25, 50, 100, 200, 400, 800, 800] {
            lane.retry(start);
            assert_eq!(
                lane.retry_at,
                Some(start + Duration::from_millis(expected_ms))
            );
        }
    }

    #[test]
    fn warm_readings_evicts_lru_on_byte_budget_and_retains_single_oversized_entry() {
        use octarium_api::snapshots::ViewportSource;
        use octarium_domain::{
            TimelineItem,
            session::message::{ContentBlock, MessageRole, NormalizedMessage},
        };
        use serde_json::json;

        let service = ServiceId {
            backend: BackendId::parse("warm-budget").unwrap(),
            epoch: 1,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        };
        let make_snapshot =
            |name: &str, payload_len: usize| -> (SessionKey, Arc<SessionSnapshot>) {
                let key = SessionKey {
                    workspace: workspace.clone(),
                    session: SessionId::new(name),
                };
                let mut snapshot = crate::controller::drafts::composer::test_snapshot(&key);
                let msg = NormalizedMessage::new(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text("x".repeat(payload_len))],
                    json!({}),
                );
                snapshot.conversation.timeline = vec![TimelineItem::Message(msg)];
                (key, Arc::new(snapshot))
            };

        let (ka, sa) = make_snapshot("a", 1_024);
        let (kb, sb) = make_snapshot("b", 1_024);
        let (kc, sc) = make_snapshot("c", 1_024);
        let (kd, sd) = make_snapshot("d", 1_024);
        let (ke, se) = make_snapshot("e", 10_240);

        let one_bytes = estimate_snapshot_bytes(&sa);
        let budget = one_bytes * 3 + 128;
        let source = ViewportSource {
            service: service.clone(),
            publication: std::num::NonZeroU64::new(1).unwrap(),
        };
        let now = Instant::now();
        let mut warm = WarmReadings::with_budget(8, budget);

        warm.remember(service.clone(), ka.clone(), sa, source.clone(), now);
        warm.remember(
            service.clone(),
            kb.clone(),
            sb,
            source.clone(),
            now + Duration::from_millis(1),
        );
        warm.remember(
            service.clone(),
            kc.clone(),
            sc,
            source.clone(),
            now + Duration::from_millis(2),
        );
        assert!(warm.total_bytes() <= budget);

        // Refresh A so B becomes the coldest entry before inserting D.
        assert!(
            warm.get(&service, &ka, now + Duration::from_millis(3))
                .is_some()
        );
        warm.remember(
            service.clone(),
            kd.clone(),
            sd,
            source.clone(),
            now + Duration::from_millis(4),
        );

        assert!(
            warm.get(&service, &kb, now + Duration::from_millis(5))
                .is_none()
        );
        assert!(
            warm.get(&service, &ka, now + Duration::from_millis(5))
                .is_some()
        );
        assert!(
            warm.get(&service, &kd, now + Duration::from_millis(5))
                .is_some()
        );
        assert!(warm.total_bytes() <= budget);

        // Single oversized entry evicts all prior entries yet remains retained itself.
        warm.remember(
            service.clone(),
            ke.clone(),
            se,
            source,
            now + Duration::from_millis(6),
        );
        assert_eq!(warm.entries.len(), 1);
        assert!(
            warm.get(&service, &ke, now + Duration::from_millis(7))
                .is_some()
        );
    }
}
