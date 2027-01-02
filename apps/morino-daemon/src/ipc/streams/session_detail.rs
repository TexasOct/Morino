//! Exact retained-session observation on a leased workspace lane.
use std::{
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use morino_api::{
    BackendHandle, ErrorCode, SessionKey, SubscriptionPoll,
    events::BackendEvent,
    observe::{self, Control, Cursor, Interest, Open, ResyncReason},
    snapshots::{SessionDetailSubscription, SessionSnapshot, ViewportSource},
};
use morino_protocol::{FrameKind, OperationRequest};
use morino_store::workspaces::WorkspaceRegistryAdapter;
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{WireResync, WireSubscriptionEvent, WireSubscriptionEventBody},
    observe::{
        WireBaseline, WireChange, WireControl, WireDelivery, WireEvent, WireLiveBaseline,
        WireVerifyViewportSource,
    },
    session::{WireSessionSnapshot, WireSessionUpdate},
};
use tokio::sync::Notify;

use super::{
    StreamRegistry,
    presence::{
        CoalesceStats, OriginPresenceHandle, is_critical_session_transition, wait_with_presence,
    },
    task,
};
use crate::{
    backend::state::DaemonState,
    ipc::control::writer::{CloseReason, PreparedPayload, Writer},
};

/// The observation parks on the source wake for session changes. Lease
/// revocation, membership changes and a contended listener lock publish no wake
/// on this session's own feed, so an idle observation still revisits that
/// custody on this bounded fallback. Revocation latency is the only reason this
/// stream keeps a timer at all.
const REVALIDATE: Duration = Duration::from_millis(15);
const DETAIL_QUEUE_WAIT: Duration = Duration::from_secs(2);
const MAX_DRAIN_PER_PASS: usize = 256;

const DETAIL_TIMELINE_ITEMS: usize = 300;

/// A positive reply is queued under the same lease, membership and published
/// source checks. No lock spans encoding, retry, or waiting for writer space.
pub(super) fn verify_viewport(
    state: &DaemonState,
    origin: u64,
    request: OperationRequest,
    writer: &Writer,
) {
    let id = request.id;
    let result = (|| {
        let check: WireVerifyViewportSource = serde_json::from_value(request.arguments)
            .map_err(|_| WireBackendError::invalid("invalid viewport source verification"))?;
        let key = check.session.to_api()?;
        let source = ViewportSource {
            service: check.service.to_api()?,
            publication: check.publication,
        };
        let mut positive = Some(writer.prepare_metadata_result(id.clone(), true)?);
        let registry = state.member_registry();
        let matched = {
            let _admission = state.workspace_operation()?;
            state.with_leased_workspace(origin, &key.workspace, |backend| {
                registry
                    .with_active_member_epoch(&key, |membership| {
                        let Some(membership) = membership else {
                            return Ok(false);
                        };
                        let mut queued = false;
                        let matched = backend
                            .with_viewport_source(&key, membership, &source, &mut || {
                                queued = writer.try_enqueue_guarded(
                                    positive.take().expect("single verified reply"),
                                );
                            })
                            .map_err(|error| WireBackendError::from(&error))?;
                        if matched && !queued {
                            return Err(WireBackendError::new(
                                WireErrorCode::Backpressure,
                                "viewport verification could not be queued",
                            ));
                        }
                        Ok(matched)
                    })
                    .map_err(|error| WireBackendError::from(&error))?
            })?
        };
        Ok::<_, WireBackendError>(matched)
    })();
    match result {
        Ok(true) => {} // The original positive reply is already queued.
        Ok(false) => {
            writer.deliver_completed(id, false);
        }
        Err(error) => writer.send_failed(id, error),
    }
}

pub(super) fn open(
    state: &Arc<DaemonState>,
    origin: u64,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
    wire_schema: u32,
) {
    let id = request.id;
    if id.backend != state.info().backend_id || id.epoch != state.info().epoch {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::StaleEpoch,
                "detail request names a different daemon",
            ),
        );
    }
    // Registered inside the snapshot/listener barrier in `session_detail`, so a
    // change cannot publish between the bootstrap cursor and the observation.
    let wake = Arc::new(Notify::new());
    let admitted = (|| {
        let wire: WireControl = serde_json::from_value(request.arguments)
            .map_err(|_| WireBackendError::invalid("invalid detail control"))?;
        let Control::Open(open) = Control::try_from(wire)? else {
            return Err(WireBackendError::invalid("expected session detail Open"));
        };
        let Interest::SessionDetail {
            session,
            timeline_limit,
        } = &open.interest
        else {
            return Err(WireBackendError::invalid(
                "expected session detail interest",
            ));
        };
        let limit = timeline_limit.get() as usize; // validated by Control conversion
        if limit > DETAIL_TIMELINE_ITEMS || open.request.sequence != id.sequence {
            return Err(WireBackendError::invalid(
                "detail window or request identity is invalid",
            ));
        }
        let _admission = state.workspace_operation()?;
        let (backend, grant) =
            state.with_detail_source(origin, &session.workspace, None, |backend, grant| {
                Ok((backend.clone(), grant))
            })?;
        if backend.identity() != open.stream.service {
            return Err(WireBackendError::new(
                WireErrorCode::StaleEpoch,
                "detail names a different workspace service",
            ));
        }
        let registry = state.member_registry();
        let membership = registry
            .try_active_member_epoch(session)
            .map_err(|e| WireBackendError::from(&e))?
            .ok_or_else(|| {
                WireBackendError::new(WireErrorCode::NotFound, "session is not an active member")
            })?;
        let feed = backend
            .session_detail(session, membership, Some(task::callback(&wake)))
            .map_err(|e| WireBackendError::from(&e))?;
        Ok((
            open,
            Scope {
                origin,
                grant,
                membership,
                backend,
                registry,
            },
            limit,
            feed,
        ))
    })();
    let (open, scope, limit, feed) = match admitted {
        Ok(value) => value,
        Err(error) => return writer.send_failed(id, error),
    };
    let subscription = open.stream.subscription.0.get();
    let stop = Arc::new(AtomicBool::new(false));
    if streams.reserve(subscription, stop.clone()).is_err() {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::Backpressure,
                "session detail slot unavailable",
            ),
        );
    }
    // Latch the same coalescing wake the task waits on, so connection teardown
    // stops observation instead of leaving it parked on the source.
    streams.wake_on_stop(subscription, &stop, wake.clone());
    let observation = Arc::new(Observation {
        state: state.clone(),
        writer: writer.clone(),
        scope: Arc::new(scope),
        open,
        limit,
        stop: stop.clone(),
        wake,
        slots: streams.clone(),
        presence: state.origin_presence(origin),
        wire_schema,
    });
    let slots = streams.downgrade();
    // Started only after the positive reply is queued: a lost reply must not
    // leave an observation the client cannot name.
    if !writer.deliver_completed(id, subscription) {
        if let Some(slots) = slots.upgrade() {
            slots.remove_if_same(subscription, &stop);
        }
        return;
    }
    tokio::spawn(async move {
        observation.run(feed).await;
        if let Some(slots) = slots.upgrade() {
            slots.remove_if_same(subscription, &stop);
        }
    });
}

struct Scope {
    origin: u64,
    grant: u64,
    membership: u64,
    backend: BackendHandle,
    registry: WorkspaceRegistryAdapter,
}

impl Scope {
    fn with_current<T>(
        &self,
        state: &DaemonState,
        key: &SessionKey,
        run: impl FnOnce() -> Result<T, WireBackendError>,
    ) -> Result<T, WireBackendError> {
        let _admission = state.workspace_operation()?;
        state.with_detail_source(
            self.origin,
            &key.workspace,
            Some(self.grant),
            |backend, _| {
                let revoked = || {
                    WireBackendError::new(WireErrorCode::Denied, "session detail grant was revoked")
                };
                if !Arc::ptr_eq(backend, &self.backend) {
                    return Err(revoked());
                }
                self.registry
                    .with_active_member_epoch(key, |epoch| {
                        if epoch != Some(self.membership) {
                            return Err(revoked());
                        }
                        run()
                    })
                    .map_err(|e| WireBackendError::from(&e))?
            },
        )
    }
}

/// Observation authority plus ownership of the retained detail view.
struct Observation {
    state: Arc<DaemonState>,
    writer: Writer,
    scope: Arc<Scope>,
    open: Open,
    limit: usize,
    stop: Arc<AtomicBool>,
    wake: Arc<Notify>,
    slots: StreamRegistry,
    presence: OriginPresenceHandle,
    wire_schema: u32,
}

impl Observation {
    fn key(&self) -> &SessionKey {
        let Interest::SessionDetail { session, .. } = &self.open.interest else {
            unreachable!()
        };
        session
    }

    fn running(&self) -> bool {
        !self.stop.load(Ordering::Acquire) && !self.writer.is_closed()
    }

    fn event(
        &self,
        revision: u64,
        publication: Option<NonZeroU64>,
        delivery: WireDelivery,
    ) -> WireSubscriptionEvent {
        WireSubscriptionEvent {
            subscription: self.open.stream.subscription.0.get(),
            revision,
            event: WireSubscriptionEventBody::SessionDetailObservation {
                publication,
                observation: Box::new(WireEvent {
                    stream: (&self.open.stream).into(),
                    interest: (&self.open.interest).try_into().expect("admitted interest"),
                    delivery,
                }),
            },
        }
    }

    fn delivery(&self) -> task::Delivery<'_> {
        task::Delivery {
            writer: &self.writer,
            stop: &self.stop,
            wake: &self.wake,
        }
    }

    fn with_slot<T>(&self, action: impl FnOnce() -> T) -> Result<T, WireBackendError> {
        self.slots
            .with_matching(self.open.stream.subscription.0.get(), &self.stop, action)
            .ok_or_else(|| {
                WireBackendError::new(WireErrorCode::NotOpen, "session detail stream closed")
            })
    }

    fn enqueue(&self, pending: &mut Option<Vec<u8>>) -> Result<(), WireBackendError> {
        self.with_slot(|| {
            self.scope.with_current(&self.state, self.key(), || {
                task::queue(&self.writer, pending);
                Ok(())
            })
        })?
    }

    /// Normalize and encode on the blocking pool, then release its permit
    /// before waiting for any writer space.
    fn prepare(
        &self,
        before: Option<Arc<SessionSnapshot>>,
        next: Arc<SessionSnapshot>,
        revision: u64,
        next_revision: u64,
        publication: NonZeroU64,
    ) -> Option<(Arc<SessionSnapshot>, PreparedPayload)> {
        // Normalize once into the observer window without round-tripping through wire DTOs.
        let view = WireSessionSnapshot::normalize_observer_window(&next, self.limit);
        let Some(before) = before else {
            let started = std::time::Instant::now();
            let delivery = if self.wire_schema >= morino_wire::WIRE_SCHEMA_SYNC_P2
                && let Some(resume) = self.open.resume.as_ref()
            {
                match WireLiveBaseline::between(&view, resume, self.limit) {
                    Ok(live) => {
                        let entries = live.snapshot.conversation.timeline.len() as u64;
                        morino_telemetry::sync::record_catchup_result(
                            self.state.sync_telemetry(),
                            crate::logging::logger(),
                            "live_baseline",
                            "hit",
                            "none",
                            entries,
                            started.elapsed().as_millis() as u64,
                        );
                        WireDelivery::LiveBaseline {
                            opened: (&self.open.request).into(),
                            cursor: Cursor(next_revision),
                            value: Box::new(live),
                        }
                    }
                    Err(reason) => {
                        morino_telemetry::sync::record_catchup_result(
                            self.state.sync_telemetry(),
                            crate::logging::logger(),
                            "live_baseline",
                            "fallback",
                            reason.as_label(),
                            view.conversation.timeline.len() as u64,
                            started.elapsed().as_millis() as u64,
                        );
                        let wire = WireSessionSnapshot::from_observer_window(&view).ok()?;
                        WireDelivery::Baseline {
                            opened: (&self.open.request).into(),
                            cursor: Cursor(next_revision),
                            value: Box::new(WireBaseline::SessionDetail(Box::new(wire))),
                        }
                    }
                }
            } else {
                let wire = WireSessionSnapshot::from_observer_window(&view).ok()?;
                WireDelivery::Baseline {
                    opened: (&self.open.request).into(),
                    cursor: Cursor(next_revision),
                    value: Box::new(WireBaseline::SessionDetail(Box::new(wire))),
                }
            };
            let event = self.event(next_revision, Some(publication), delivery);
            let payload = self.writer.prepare_payload(FrameKind::Event, &event).ok()?;
            return Some((Arc::new(view), payload));
        };
        // The delivered cursor is the delta's own sequence: the client checks
        // both ends of the interval before applying any field.
        let update = WireSessionUpdate::between_with_stream_delta(
            &before,
            &view,
            revision,
            Some(next_revision),
        )
        .ok()?;
        let delivery = WireDelivery::Change {
            base: Cursor(revision),
            cursor: Cursor(next_revision),
            value: Box::new(WireChange::SessionDetail(Box::new(update))),
        };
        let payload = self
            .writer
            .prepare_payload(
                FrameKind::Event,
                self.event(next_revision, Some(publication), delivery),
            )
            .ok()?;
        Some((Arc::new(view), payload))
    }

    async fn run(self: &Arc<Self>, feed: SessionDetailSubscription) {
        let (revision, terminal) = self.observe(feed).await;
        if !self.running() {
            return;
        }
        // Loss barriers also discard unfinished chunks before retiring this ID.
        let enqueue =
            |pending: &mut Option<Vec<u8>>| self.with_slot(|| task::queue(&self.writer, pending));
        if matches!(terminal, WireDelivery::Closed { .. })
            && let Ok(PreparedPayload::Frame(frame)) = self
                .writer
                .prepare_payload(FrameKind::Event, self.event(revision, None, terminal))
            && self
                .delivery()
                .frame(frame, Duration::from_millis(20), enqueue)
                .await
                .is_ok()
        {
            return;
        }
        let barrier = self.writer.prepare_payload(
            FrameKind::Resync,
            WireResync {
                subscription: self.open.stream.subscription.0.get(),
                revision,
                reason: "session detail unavailable".into(),
            },
        );
        let lost = match barrier {
            Ok(PreparedPayload::Frame(frame)) => self
                .delivery()
                .frame(frame, Duration::ZERO, enqueue)
                .await
                .is_err_and(|error| error.code != WireErrorCode::NotOpen),
            _ => self.with_slot(|| ()).is_ok(),
        };
        if lost {
            // No barrier could be confirmed: retire the lane instead of leaving
            // a consumer to mistake its silence for a live stream.
            self.writer.close(CloseReason::SubscriptionLoss);
        }
    }

    async fn observe(self: &Arc<Self>, feed: SessionDetailSubscription) -> (u64, WireDelivery) {
        use morino_wire::lifecycle::WireClientPresence;

        let mut revision = feed.cursor.revision;
        let mut sent: Option<Arc<SessionSnapshot>> = None;
        let mut pending = Some((revision, feed.publication, feed.snapshot));
        let mut saw_critical = true;
        let mut last_sent_at: Option<tokio::time::Instant> = None;
        let mut stats = CoalesceStats::default();
        let resync = |revision, reason| (revision, WireDelivery::Resync { reason });
        let closed = |revision, reason| (revision, WireDelivery::Closed { reason });
        while self.running() {
            // Bounded Latest-Wins drain: collapse queued SessionChanged bursts
            // while breaking immediately on terminal or critical transitions.
            for _ in 0..MAX_DRAIN_PER_PASS {
                if saw_critical && pending.is_some() && sent.is_some() {
                    break;
                }
                match feed.subscription.try_poll() {
                    Ok(SubscriptionPoll::Event(event)) => match event.value {
                        BackendEvent::SessionChanged(next) => {
                            let Some(publication) = event.viewport_publication else {
                                return resync(revision, ResyncReason::SourceReset);
                            };
                            if pending.is_some() {
                                stats.collapsed_events = stats.collapsed_events.saturating_add(1);
                                stats.overwritten_dropped =
                                    stats.overwritten_dropped.saturating_add(1);
                            }
                            if is_critical_session_transition(sent.as_deref(), &next) {
                                saw_critical = true;
                            }
                            pending = Some((event.cursor.revision, publication, next));
                            if self.presence.get() == WireClientPresence::Active || saw_critical {
                                break;
                            }
                        }
                        // Runtime release is distinct from losing observation. The
                        // canonical snapshot publishes runtime/lease changes.
                        BackendEvent::SessionReleased(_) => continue,
                        BackendEvent::SessionRemoved(_) | BackendEvent::WorkspaceReleased(_) => {
                            return closed(revision, observe::CloseReason::Revoked);
                        }
                        _ => unreachable!("exact listener filter"),
                    },
                    Ok(SubscriptionPoll::ResyncRequired { .. }) => {
                        return resync(revision, ResyncReason::Overflow);
                    }
                    Ok(SubscriptionPoll::Closed) => {
                        return closed(revision, observe::CloseReason::Unavailable);
                    }
                    Ok(SubscriptionPoll::Empty) => break,
                    Err(error) if error.code == ErrorCode::Busy => break,
                    Err(_) => return resync(revision, ResyncReason::SourceReset),
                }
            }

            let presence = self.presence.get();
            let defer_wait = if pending.is_some() && !saw_critical {
                match presence {
                    WireClientPresence::Active => None,
                    WireClientPresence::Parked => Some(REVALIDATE),
                    WireClientPresence::Background => {
                        let window = self.presence.coalesce_window();
                        last_sent_at.and_then(|last| {
                            let due = last + window;
                            let now = tokio::time::Instant::now();
                            (now < due)
                                .then_some(due.saturating_duration_since(now).min(REVALIDATE))
                        })
                    }
                }
            } else {
                None
            };

            if let Some(delay) = defer_wait {
                match self.scope.with_current(&self.state, self.key(), || Ok(())) {
                    Ok(()) => {}
                    Err(error) if error.code == WireErrorCode::Busy => {}
                    Err(_) => return closed(revision, observe::CloseReason::Revoked),
                }
                if !wait_with_presence(
                    &self.stop,
                    &self.writer,
                    &self.wake,
                    &self.presence,
                    Some(delay),
                )
                .await
                {
                    return closed(revision, observe::CloseReason::Released);
                }
                continue;
            }

            if let Some((next_revision, publication, next)) = pending.take() {
                let was_critical = saw_critical;
                saw_critical = false;
                let step = {
                    let channel = Arc::clone(self);
                    let before = sent.clone();
                    move || channel.prepare(before, next, revision, next_revision, publication)
                };
                let Some(Some((view, payload))) = task::blocking(step).await else {
                    return resync(revision, ResyncReason::SourceReset);
                };
                if self
                    .delivery()
                    .event(
                        self.open.stream.subscription.0.get(),
                        payload,
                        DETAIL_QUEUE_WAIT,
                        task::ChunkFailure::Resync,
                        |frame| self.enqueue(frame),
                    )
                    .await
                    .is_err()
                {
                    return resync(revision, ResyncReason::SourceReset);
                }
                revision = next_revision;
                sent = Some(view);
                last_sent_at = Some(tokio::time::Instant::now());
                stats.delivered_frames = stats.delivered_frames.saturating_add(1);
                if was_critical {
                    stats.critical_flushes = stats.critical_flushes.saturating_add(1);
                }
                if stats.collapsed_events > 0 {
                    let presence_label = match self.presence.get() {
                        WireClientPresence::Active => "active",
                        WireClientPresence::Background => "background",
                        WireClientPresence::Parked => "parked",
                    };
                    let flush_reason = if was_critical {
                        "critical"
                    } else if self.presence.get() == WireClientPresence::Active {
                        "active_wake"
                    } else {
                        "window"
                    };
                    morino_telemetry::sync::record_coalesce_batch(
                        self.state.sync_telemetry(),
                        crate::logging::logger(),
                        "session_detail",
                        presence_label,
                        flush_reason,
                        stats.collapsed_events,
                        stats.overwritten_dropped,
                        stats.delivered_frames,
                        self.presence.coalesce_window().as_millis() as u64,
                    );
                    stats = CoalesceStats::default();
                }
            } else {
                // Revalidate the lease, grant and membership before waiting:
                // none of them is published on this session's detail feed.
                match self.scope.with_current(&self.state, self.key(), || Ok(())) {
                    Ok(()) => {}
                    Err(error) if error.code == WireErrorCode::Busy => {}
                    Err(_) => return closed(revision, observe::CloseReason::Revoked),
                }
                if !wait_with_presence(
                    &self.stop,
                    &self.writer,
                    &self.wake,
                    &self.presence,
                    Some(REVALIDATE),
                )
                .await
                {
                    return closed(revision, observe::CloseReason::Released);
                }
            }
        }
        closed(revision, observe::CloseReason::Released)
    }
}
