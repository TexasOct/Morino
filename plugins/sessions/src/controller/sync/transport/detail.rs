//! A separate windowed detail stream for one retained session.
use std::{
    num::NonZeroU64,
    sync::Arc,
    task::Waker,
    time::{Duration, Instant},
};

use morino_api::{
    ServiceId, SessionKey,
    observe::{Baseline, Interest, ResyncReason, Status, StreamId},
    snapshots::{SessionSnapshot, ViewportSource},
};
use morino_ui_core::ipc::{
    inbound::{MAX_SUBSCRIPTION_EVENTS, SubscriptionFrame},
    observe::{OpenAck, PreparedOpen},
    request::{RequestError, Requests},
    subscription::BoundSubscription,
};
use morino_wire::{
    lifecycle::WireSubscriptionEventBody,
    observe::{OPERATION_OBSERVE_SESSION_DETAIL, Receiver, WireDelivery, build_resume_cursor},
};

mod viewport;
pub(crate) use viewport::ViewportVerification;

/// A read-only observation, independent of command receipts and sibling sessions.
/// Dropping it unsubscribes; it does not close the session or its runtime.
pub struct SessionDetail {
    stream: BoundSubscription,
    receiver: Receiver,
    pending: Option<OpenAck>,
    baseline_deadline: Instant,
    publication: Option<NonZeroU64>,
    cached_snapshot: Option<Arc<SessionSnapshot>>,
    used_resume: bool,
}

impl SessionDetail {
    pub fn open(
        requests: Arc<Requests>,
        service: &ServiceId,
        key: SessionKey,
        timeline_limit: NonZeroU64,
        waker: Option<&Waker>,
    ) -> Result<Self, RequestError> {
        Self::open_with_resume(requests, service, key, timeline_limit, None, waker)
    }

    pub fn open_with_resume(
        requests: Arc<Requests>,
        service: &ServiceId,
        key: SessionKey,
        timeline_limit: NonZeroU64,
        resume_base: Option<Arc<SessionSnapshot>>,
        waker: Option<&Waker>,
    ) -> Result<Self, RequestError> {
        let resume = if requests.supports_live_baseline() {
            resume_base.as_deref().and_then(build_resume_cursor)
        } else {
            None
        };
        let used_resume = resume.is_some();
        let base_for_open = used_resume.then_some(resume_base).flatten();
        let open = PreparedOpen::new_with_resume(
            &requests,
            service,
            Interest::SessionDetail {
                session: key,
                timeline_limit,
            },
            OPERATION_OBSERVE_SESSION_DETAIL,
            resume,
            base_for_open,
        )?;
        let stream = BoundSubscription::register(requests.clone(), open.subscription(), waker);
        let (receiver, pending) = open.send(None)?;
        if let Some(waker) = waker {
            pending.register_waker(waker);
        }
        Ok(Self {
            stream,
            receiver,
            pending: Some(pending),
            baseline_deadline: Instant::now() + Duration::from_secs(10),
            publication: None,
            cached_snapshot: None,
            used_resume,
        })
    }

    pub fn used_resume(&self) -> bool {
        self.used_resume
    }

    #[allow(dead_code)]
    pub fn used_live_baseline(&self) -> bool {
        self.receiver.used_live_baseline()
    }

    pub fn id(&self) -> &StreamId {
        &self.receiver.state().open().stream
    }

    pub fn status(&self) -> Status {
        self.receiver.state().status()
    }

    pub fn snapshot_arc(&self) -> Option<&Arc<SessionSnapshot>> {
        self.cached_snapshot.as_ref()
    }

    /// Proof for the currently adopted detail, never for parked or lost rows.
    pub fn viewport_source(&self) -> Option<ViewportSource> {
        if !matches!(self.status(), Status::Observing(_)) {
            return None;
        }
        Some(ViewportSource {
            service: self.id().service.clone(),
            publication: self.publication?,
        })
    }

    pub fn received_revision(&self) -> u64 {
        self.stream.queue().received_revision()
    }

    pub fn register_waker(&self, waker: &Waker) {
        if let Some(pending) = &self.pending {
            pending.register_waker(waker);
        }
        self.stream.queue().register_waker(waker);
    }

    /// Poll the original lane. A terminal status or error withdraws this
    /// projection; reopening must use a new stream ID for this key alone.
    pub fn poll(&mut self) -> Result<Option<&SessionSnapshot>, RequestError> {
        if matches!(self.status(), Status::Closed(_) | Status::ResyncRequired(_)) {
            return Ok(None);
        }
        let advanced = self.advance();
        if advanced.is_err() {
            let _ = self.receiver.invalidate(ResyncReason::SourceReset);
        }
        if matches!(self.status(), Status::Closed(_) | Status::ResyncRequired(_)) {
            self.pending = None;
            self.cached_snapshot = None;
            self.stream.stop();
        }
        match advanced {
            Ok(true) => match self.receiver.value() {
                Some(Baseline::SessionDetail(view)) => Ok(Some(view)),
                _ => Ok(None),
            },
            Ok(false) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn advance(&mut self) -> Result<bool, RequestError> {
        if let Some(receipt) = &self.pending {
            match receipt.try_ack_with(self.stream.requests(), || {
                RequestError::Unsupported("detail acknowledged a different subscription".into())
            })? {
                None if Instant::now() >= self.baseline_deadline => {
                    return Err(RequestError::Timeout);
                }
                None => return Ok(false),
                Some(()) => {
                    self.pending = None;
                    self.baseline_deadline = Instant::now() + Duration::from_secs(10);
                }
            }
        }
        let mut changed = false;
        for _ in 0..=MAX_SUBSCRIPTION_EVENTS {
            let Some(frame) = self.stream.queue().pop() else {
                break;
            };
            let event = match frame {
                SubscriptionFrame::Event(event) => event,
                SubscriptionFrame::Resync(_) => {
                    self.receiver
                        .invalidate(ResyncReason::Overflow)
                        .map_err(|error| RequestError::Operation(error.to_api()))?;
                    break;
                }
                SubscriptionFrame::Closed(reason) => return Err(RequestError::Closed(reason)),
            };
            let WireSubscriptionEventBody::SessionDetailObservation {
                observation,
                publication,
            } = event.event
            else {
                return Err(RequestError::Unsupported(
                    "unexpected event on detail subscription".into(),
                ));
            };
            if match &observation.delivery {
                WireDelivery::Baseline { cursor, .. }
                | WireDelivery::LiveBaseline { cursor, .. } => {
                    cursor.0 != event.revision
                        || publication.is_none_or(|stamp| stamp.get() > cursor.0)
                }
                WireDelivery::Change { cursor, .. } => {
                    cursor.0 != event.revision
                        || publication.is_none_or(|stamp| stamp.get() > cursor.0)
                        || publication < self.publication
                }
                _ => publication.is_some(),
            } {
                return Err(RequestError::Unsupported(
                    "detail envelope cursor mismatch".into(),
                ));
            }
            self.receiver
                .receive(*observation)
                .map_err(|error| RequestError::Operation(error.to_api()))?;
            self.publication = publication;
            changed = true;
            if !matches!(self.status(), Status::Observing(_)) {
                break;
            }
        }
        if changed {
            self.cached_snapshot = match self.receiver.value() {
                Some(Baseline::SessionDetail(view)) => Some(Arc::new((**view).clone())),
                _ => None,
            };
        }
        if self.status() == Status::AwaitingBaseline && Instant::now() >= self.baseline_deadline {
            return Err(RequestError::Timeout);
        }
        Ok(changed)
    }
}
