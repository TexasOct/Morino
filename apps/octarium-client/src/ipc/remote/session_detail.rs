//! A separate windowed detail stream for one retained session.
use std::num::NonZeroU64;

use octarium_api::{
    ServiceId, SessionKey,
    observe::{
        Baseline, ConnectionGeneration, Control, Interest, InterestGeneration, Open, ResyncReason,
        Status, StreamId, SubscriptionId,
    },
    snapshots::{SessionSnapshot, ViewportSource},
};
use octarium_wire::{
    lifecycle::WireSubscriptionEventBody,
    observe::{OPERATION_OBSERVE_SESSION_DETAIL, Receiver, WireControl, WireDelivery},
};

use super::*;

/// A read-only observation, independent of command receipts and sibling sessions.
/// Dropping it unsubscribes; it does not close the session or its runtime.
pub struct SessionDetail {
    stream: RemoteSubscription,
    receiver: Receiver,
    pending: Option<RemoteReceipt>,
    baseline_deadline: Instant,
    publication: Option<NonZeroU64>,
    cached_snapshot: Option<Arc<SessionSnapshot>>,
}

impl RemoteClient {
    /// Start a detail stream for an already acquired workspace. The service
    /// identity is the one returned by workspace acquisition, not the handshake.
    pub fn observe_session_detail(
        self: &Arc<Self>,
        service: &ServiceId,
        key: SessionKey,
        timeline_limit: NonZeroU64,
    ) -> Result<SessionDetail, RemoteError> {
        SessionDetail::open(self, service, key, timeline_limit, None)
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn observe_session_detail_woken(
        self: &Arc<Self>,
        service: &ServiceId,
        key: SessionKey,
        timeline_limit: NonZeroU64,
        waker: &std::task::Waker,
    ) -> Result<SessionDetail, RemoteError> {
        SessionDetail::open(self, service, key, timeline_limit, Some(waker))
    }
}

impl SessionDetail {
    fn open(
        client: &Arc<RemoteClient>,
        service: &ServiceId,
        key: SessionKey,
        timeline_limit: NonZeroU64,
        waker: Option<&std::task::Waker>,
    ) -> Result<Self, RemoteError> {
        let id = client
            .next_subscription
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| RemoteError::Closed("subscription identity space exhausted".into()))?
            + 1;
        let nonce = NonZeroU64::new(id).expect("nonzero subscription");
        let request = client.reserve_request()?;
        // A stream uses the workspace service for its embedded runtime leases;
        // the outer operation still addresses the authenticated daemon epoch.
        let open = Open {
            request: octarium_api::RequestId {
                service: service.clone(),
                sequence: request.sequence,
            },
            stream: StreamId {
                service: service.clone(),
                connection: ConnectionGeneration(nonce),
                subscription: SubscriptionId(nonce),
                interest_generation: InterestGeneration(nonce),
            },
            interest: Interest::SessionDetail {
                session: key,
                timeline_limit,
            },
        };
        let args = serde_json::to_value(WireControl::try_from(&Control::Open(open.clone()))?)?;
        let receiver = Receiver::new(open)?;
        let queue = client.control_lane.inbox.subscribe_with_waker(id, waker);
        let stream = RemoteSubscription {
            client: client.clone(),
            id,
            queue,
            stopped: AtomicBool::new(false),
        };
        let pending = client.start_call_at(
            request.sequence,
            OPERATION_OBSERVE_SESSION_DETAIL,
            args,
            None,
        )?;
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
        })
    }

    pub fn id(&self) -> &StreamId {
        &self.receiver.state().open().stream
    }

    pub fn status(&self) -> Status {
        self.receiver.state().status()
    }

    pub(crate) fn snapshot_arc(&self) -> Option<&Arc<SessionSnapshot>> {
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

    #[cfg(test)]
    pub(in crate::ipc) fn received_revision(&self) -> u64 {
        self.stream.queue.received_revision()
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn register_waker(&self, waker: &std::task::Waker) {
        if let Some(pending) = &self.pending {
            pending.register_waker(waker);
        }
        self.stream.register_waker(waker);
    }

    /// Poll the original lane. A terminal status or error withdraws this
    /// projection; reopening must use a new stream ID for this key alone.
    pub fn poll(&mut self) -> Result<Option<&SessionSnapshot>, RemoteError> {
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

    fn advance(&mut self) -> Result<bool, RemoteError> {
        if let Some(receipt) = &self.pending {
            match receipt.try_result::<u64>(&self.stream.client)? {
                None if Instant::now() >= self.baseline_deadline => {
                    return Err(RemoteError::Timeout);
                }
                None => return Ok(false),
                Some(id) if id == self.stream.id() => {
                    self.pending = None;
                    self.baseline_deadline = Instant::now() + Duration::from_secs(10);
                }
                Some(_) => {
                    return Err(RemoteError::Unsupported(
                        "detail acknowledged a different subscription".into(),
                    ));
                }
            }
        }
        let mut changed = false;
        for _ in 0..=MAX_SUBSCRIPTION_EVENTS {
            let Some(frame) = self.stream.try_next() else {
                break;
            };
            let event = match frame {
                SubscriptionFrame::Event(event) => event,
                SubscriptionFrame::Resync(_) => {
                    self.receiver.invalidate(ResyncReason::Overflow)?;
                    break;
                }
                SubscriptionFrame::Closed(reason) => return Err(RemoteError::Closed(reason)),
            };
            let WireSubscriptionEventBody::SessionDetailObservation {
                observation,
                publication,
            } = event.event
            else {
                return Err(RemoteError::Unsupported(
                    "unexpected event on detail subscription".into(),
                ));
            };
            if match &observation.delivery {
                WireDelivery::Baseline { cursor, .. } => {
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
                return Err(RemoteError::Unsupported(
                    "detail envelope cursor mismatch".into(),
                ));
            }
            self.receiver.receive(*observation)?;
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
            return Err(RemoteError::Timeout);
        }
        Ok(changed)
    }
}
