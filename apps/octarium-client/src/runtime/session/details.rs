//! Window demand and per-session detail streams. Only the worker opens streams;
//! the UI publishes a replaceable set and never owns an IPC handle.
use std::num::NonZeroU64;

use octarium_api::observe::{CloseReason, Status as DetailStatus};
use octarium_client_ipc::observe::ViewportVerification;
use octarium_sync::PoisonExt;

use crate::{
    RemoteError, SessionDetail,
    runtime::{
        viewport_cache::{Excerpt, Preview},
        *,
    },
};

const VERIFY_BUDGET: Duration = Duration::from_millis(80);
const PREVIEW_MOUNT_BUDGET: Duration = Duration::from_millis(160);
const PREVIEW_LIFETIME: Duration = Duration::from_secs(1);
const MAX_WARM_READINGS: usize = 32;
pub(crate) const INITIAL_DETAIL_TIMELINE_LIMIT: u64 = 120;

#[derive(Clone, PartialEq, Eq)]
pub struct Demand {
    request: u64,
    service: ServiceId,
    visible: HashMap<SessionKey, Instant>,
    inspector: Option<SessionKey>,
}

impl Demand {
    pub(super) fn matches(&self, request: u64, service: Option<&ServiceId>) -> bool {
        self.request == request && service == Some(&self.service)
    }

    pub(super) fn viewport_visible(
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

    pub(super) fn visible_keys(
        &self,
        request: u64,
        service: Option<&ServiceId>,
    ) -> Vec<SessionKey> {
        if self.request != request || service != Some(&self.service) {
            return Vec::new();
        }
        self.visible.keys().cloned().collect()
    }

    fn replace(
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

#[derive(Clone)]
pub(in crate::runtime) struct WarmReading {
    detail: Arc<SessionSnapshot>,
    source: octarium_api::snapshots::ViewportSource,
    last_used: Instant,
}

#[derive(Default)]
pub(in crate::runtime) struct WarmReadings(HashMap<(ServiceId, SessionKey), WarmReading>);

impl WarmReadings {
    pub(in crate::runtime) fn remember(
        &mut self,
        service: ServiceId,
        key: SessionKey,
        detail: Arc<SessionSnapshot>,
        source: octarium_api::snapshots::ViewportSource,
        now: Instant,
    ) {
        let entry_key = (service, key);
        if !self.0.contains_key(&entry_key)
            && self.0.len() >= MAX_WARM_READINGS
            && let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, value)| value.last_used)
                .map(|(key, _)| key.clone())
        {
            self.0.remove(&oldest);
        }
        self.0.insert(
            entry_key,
            WarmReading {
                detail,
                source,
                last_used: now,
            },
        );
    }

    pub(in crate::runtime) fn get(
        &mut self,
        service: &ServiceId,
        key: &SessionKey,
        now: Instant,
    ) -> Option<WarmReading> {
        let reading = self.0.get_mut(&(service.clone(), key.clone()))?;
        reading.last_used = now;
        Some(reading.clone())
    }

    pub(in crate::runtime) fn remove(&mut self, service: &ServiceId, key: &SessionKey) {
        self.0.remove(&(service.clone(), key.clone()));
    }

    pub(in crate::runtime) fn clear(&mut self) {
        self.0.clear();
    }

    pub(in crate::runtime) fn start_verification(
        &mut self,
        workspace: &RemoteWorkspace,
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

pub(in crate::runtime) struct WarmVerification {
    receipt: ViewportVerification,
    reading: WarmReading,
    deadline: Instant,
}

#[derive(Default)]
pub(in crate::runtime) struct Details(HashMap<SessionKey, Lane>);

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

impl Observation {
    pub(in crate::runtime) fn cache_prewarmed_details(&self, warm_readings: &mut WarmReadings) {
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        for control in &snapshot.sessions {
            if let Some(stream) = self
                .details
                .0
                .get(&control.key)
                .and_then(|lane| lane.stream.as_ref())
                && let Some(detail) = stream.snapshot_arc()
                && same_opening(control, detail)
                && !history_loading(detail)
                && let Some(source) = stream.viewport_source()
            {
                warm_readings.remember(
                    self.service.clone(),
                    control.key.clone(),
                    detail.clone(),
                    source,
                    Instant::now(),
                );
            }
        }
    }

    pub(in crate::runtime) fn prewarm_details_ready(&self, hints: &[SessionKey]) -> bool {
        self.snapshot().is_some_and(|snapshot| {
            hints.iter().all(|key| {
                !snapshot.sessions.iter().any(|session| &session.key == key)
                    || self.details.0.get(key).is_some_and(|lane| {
                        lane.failures != 0
                            || lane
                                .stream
                                .as_ref()
                                .and_then(SessionDetail::snapshot_arc)
                                .is_some_and(|detail| !history_loading(detail))
                    })
            })
        })
    }

    pub(in crate::runtime) fn poll_prewarm_details(
        &mut self,
        hints: &[SessionKey],
        waker: &std::task::Waker,
    ) {
        let Some(snapshot) = self.sessions.workspace_observation().snapshot else {
            return;
        };
        self.details.0.retain(|key, _| {
            hints.contains(key) && snapshot.sessions.iter().any(|session| &session.key == key)
        });
        for key in hints {
            if !snapshot.sessions.iter().any(|session| &session.key == key) {
                continue;
            }
            let lane = self.details.0.entry(key.clone()).or_default();
            if lane.stream.is_none() && lane.failures == 0 {
                lane.stream = self
                    .workspace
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

    pub(in crate::runtime) fn admit_prewarmed_details(
        &mut self,
        hints: &[SessionKey],
        inbox: &mut SessionInbox,
        warm_readings: &mut WarmReadings,
    ) {
        let Some(snapshot) = self.sessions.workspace_observation().snapshot else {
            return;
        };
        for key in hints {
            let Some(lane) = self.details.0.get_mut(key) else {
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
                        self.service.clone(),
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
        workspace: &RemoteWorkspace,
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
    pub(in crate::runtime) fn clear(&mut self) {
        self.0.clear();
    }

    pub(in crate::runtime) fn next_deadline(&self) -> Option<Instant> {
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

impl Connection {
    #[cfg(test)]
    pub(crate) fn set_fixture_visible(
        &self,
        request: u64,
        service: &ServiceId,
        key: &SessionKey,
    ) -> Instant {
        self.set_reading_demand(
            request,
            Some(service.clone()),
            HashSet::from([key.clone()]),
            None,
        );
        self.reading_demand
            .lock_or_recover()
            .as_ref()
            .unwrap()
            .visible[key]
    }

    pub(crate) fn preview_is_current(
        &self,
        request: u64,
        key: &SessionKey,
        preview: &Preview,
    ) -> bool {
        self.request.load(Ordering::Acquire) == request
            && !self.stop.load(Ordering::Acquire)
            && preview.verified_at.elapsed() < PREVIEW_LIFETIME
            && self
                .reading_demand
                .lock_or_recover()
                .as_ref()
                .is_some_and(|demand| {
                    demand.request == request
                        && demand.service == preview.entry.source.service
                        && demand.visible.get(key) == Some(&preview.since)
                })
    }

    pub(crate) fn set_reading_demand(
        &self,
        request: u64,
        service: Option<ServiceId>,
        visible: HashSet<SessionKey>,
        inspector: Option<SessionKey>,
    ) {
        if self.request.load(Ordering::Acquire) != request || self.stop.load(Ordering::Acquire) {
            return;
        }
        let mut slot = self.reading_demand.lock_or_recover();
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
        if *slot != next {
            *slot = next;
            drop(slot);
            self.wake_worker();
        }
    }
}

impl Worker {
    pub(in crate::runtime) fn prepare_workspace_details(
        &mut self,
        observation: &mut Observation,
        request: u64,
        hints: Vec<SessionKey>,
    ) {
        let workspaces = &self.model.workspaces;
        let project = |workspace: &WorkspaceKey| {
            workspaces
                .iter()
                .find(|row| &row.key == workspace)
                .map(|row| row.project_id.clone())
        };
        for key in hints {
            if key.workspace != *observation.workspace.key()
                || !observation.pending_hints.insert(key.clone())
                || self.snapshots.contains_key(&key)
            {
                continue;
            }
            // Use the same fenced Open admission as the dock to prepare selected tabs.
            let admission = Admission {
                request: self.request.load(Ordering::Acquire),
                published: self.model.request,
                backend: Some(&observation.backend),
                owner: None,
                snapshots: &self.snapshots,
                project: &project,
            };
            if let Err(error) = self.inbox.restore_session(
                &mut self.session,
                &admission,
                request,
                &observation.service,
                key.clone(),
            ) {
                self.model.error = Some(error);
            }
        }
    }

    pub(in crate::runtime) fn poll_details(&mut self) -> bool {
        let Some(observation) = &mut self.observation else {
            return false;
        };
        if self.model.request != self.request.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        let demand = self
            .reading_demand
            .lock_or_recover()
            .clone()
            .filter(|demand| {
                demand.request == self.model.request
                    && demand.request == self.request.load(Ordering::Acquire)
                    && self.model.service.as_ref() == Some(&demand.service)
                    && observation.service == demand.service
            });
        if demand.is_some() {
            observation.pending_hints.clear();
        }
        let originals = if self.model.request == self.request.load(Ordering::Acquire)
            && self.model.service.as_ref() == Some(&observation.service)
        {
            self.session
                .inspection_demands(self.model.request, &observation.service, now)
        } else {
            Default::default()
        };
        let mut keys = demand.as_ref().map_or_else(
            || observation.pending_hints.clone(),
            |demand| {
                let mut keys: HashSet<_> = demand.visible.keys().cloned().collect();
                keys.extend(demand.inspector.clone());
                keys
            },
        );
        keys.extend(originals);
        let wanted = |key: &SessionKey| {
            keys.contains(key)
                && key.workspace == *observation.workspace.key()
                && self.snapshots.contains_key(key)
        };
        let mut changed = false;
        let mut previews = viewport_cache::Previews::new();
        let mut handoffs = Vec::new();
        let visible = |key: &SessionKey| demand.as_ref()?.visible.get(key).copied();
        let old_handoffs = self.model.viewport_handoffs.len();
        self.model
            .viewport_handoffs
            .retain(|key, handoff| visible(key) == Some(handoff.since) && wanted(key));
        changed |= old_handoffs != self.model.viewport_handoffs.len();
        observation.details.0.retain(|key, _| {
            let keep = wanted(key);
            if !keep {
                changed |= self.inbox.update_detail_reading(key.clone(), None);
            }
            keep
        });
        for key in keys.iter().filter(|key| wanted(key)) {
            let lane = observation.details.0.entry(key.clone()).or_default();
            let control = &self.snapshots[key];
            let since = visible(key);
            if lane.shown.as_ref().is_some_and(|shown| {
                !shown.current(since, control, now)
                    || !observation.workspace.viewport_connection_live()
            }) {
                lane.shown = None;
            }
            if lane.stream.is_none() && lane.retry_at.is_none_or(|retry| now >= retry) {
                // Initial lightweight tail for fast multi-pane rendering; older
                // history pages load seamlessly via SessionHistoryPage.
                match observation.workspace.observe_session_detail_woken(
                    key.clone(),
                    NonZeroU64::new(INITIAL_DETAIL_TIMELINE_LIMIT).unwrap(),
                    self.tasks.waker(),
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
                stream.register_waker(self.tasks.waker());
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
                    ) || matches!(&update, Err(RemoteError::Operation(error)) if error.code == ErrorCode::Denied)
                    {
                        self.warm_readings.remove(&observation.service, key);
                        self.inbox.forget_detail_reading(key);
                        changed = true;
                    } else {
                        changed |= self.inbox.update_detail_reading(key.clone(), None);
                    }
                    // Revocation terminates this stream, not future admission of the key.
                    lane.shown = None;
                    lane.checking = None;
                    self.model.viewport_handoffs.remove(key);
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
                            self.warm_readings.remember(
                                observation.service.clone(),
                                key.clone(),
                                Arc::clone(view),
                                source,
                                now,
                            );
                        }
                        changed |= self.inbox.update_detail_with_viewport_source(
                            key.clone(),
                            Some(Arc::clone(view)),
                            source,
                        );
                    }
                    None if lane.stream_projected => {
                        lane.stream_projected = false;
                        self.model.viewport_handoffs.remove(key);
                        changed |= self.inbox.update_detail_reading(key.clone(), None);
                    }
                    _ => {}
                }
            }
            if let Some(warm) = &lane.warm_projected
                && !same_opening(control, warm)
            {
                lane.warm_projected = None;
                self.warm_readings.remove(&observation.service, key);
                changed |= self.inbox.update_detail_reading(key.clone(), None);
            }
            if !lane.stream_projected && lane.warm_projected.is_none() {
                if lane.warm_check.is_none() && !lane.warm_attempted {
                    lane.warm_attempted = true;
                    lane.warm_check = self.warm_readings.start_verification(
                        &observation.workspace,
                        &observation.service,
                        key,
                        control,
                        self.tasks.waker(),
                        now,
                    );
                }
                if let Some(check) = lane.warm_check.take() {
                    if same_opening(control, &check.reading.detail) {
                        match observation
                            .workspace
                            .poll_viewport_verification(&check.receipt)
                        {
                            Ok(None) if now < check.deadline => {
                                check.receipt.register_waker(self.tasks.waker());
                                lane.warm_check = Some(check);
                            }
                            Ok(Some(true)) if observation.workspace.viewport_connection_live() => {
                                lane.failures = 0;
                                lane.checking = None;
                                if let Some(shown) = lane.shown.take() {
                                    handoffs.push((key.clone(), shown.preview));
                                }
                                lane.warm_projected = Some(check.reading.detail.clone());
                                changed |= self.inbox.update_detail_with_viewport_source(
                                    key.clone(),
                                    Some(check.reading.detail),
                                    Some(check.reading.source),
                                );
                            }
                            Ok(Some(false)) => {
                                self.warm_readings.remove(&observation.service, key);
                            }
                            _ => {}
                        }
                    } else {
                        self.warm_readings.remove(&observation.service, key);
                    }
                }
            }
            let initial_loading = self.inbox.initial_history_loading(key);
            let has_readable_detail =
                (lane.stream_projected && !initial_loading) || lane.warm_projected.is_some();
            if !has_readable_detail {
                // A warm check already covers the same source. An excerpt
                // from a different publication can be verified independently.
                let has_preview_candidate =
                    self.viewport_cache.get(key).is_some_and(|entry| {
                        lane.warm_check
                            .as_ref()
                            .is_none_or(|warm| warm.reading.source != entry.source)
                    }) && self.bookmarks.matches_preview(key, &self.viewport_cache)
                        && !self
                            .model
                            .sessions
                            .iter()
                            .any(|row| row.key == *key && !row.transcript.is_empty());
                let _ = lane.stage_preview(
                    &observation.workspace,
                    key,
                    since,
                    control,
                    &self.viewport_cache,
                    now,
                    !has_preview_candidate,
                );
                if let Some(check) = &lane.checking {
                    check.receipt.register_waker(self.tasks.waker());
                }
            }
            if let Some(shown) = &lane.shown {
                previews.insert(key.clone(), shown.preview.clone());
            }
        }
        // Fence replies again after polling the transport. Nothing from a
        // previous visible interval may be published under this request.
        let gate = self.reading_demand.lock_or_recover();
        let current = |key: &SessionKey, preview: &Preview| {
            self.request.load(Ordering::Acquire) == self.model.request
                && gate.as_ref().is_some_and(|demand| {
                    demand.request == self.model.request
                        && demand.service == observation.service
                        && demand.visible.get(key) == Some(&preview.since)
                })
        };
        previews.retain(|key, preview| current(key, preview));
        let previous = std::mem::replace(&mut self.model.viewport_previews, previews);
        changed |= previous != self.model.viewport_previews;
        // A handoff is eligible only if a preview was published previously.
        // The view additionally requires that its own pane actually mounted it.
        for (key, preview) in handoffs {
            if current(&key, &preview) && previous.get(&key) == Some(&preview) {
                self.viewport_handoffs.insert(key, preview);
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests;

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
