//! Typed Git status replica on an already acquired workspace lane.
use std::num::NonZeroU64;

use octarium_api::{
    ServiceId, WorkspaceKey,
    observe::{
        Baseline, ConnectionGeneration, Control, GitScope, Interest, InterestGeneration, Open,
        SubscriptionId, resources::GitOverview,
    },
};
use octarium_wire::{
    lifecycle::WireSubscriptionEventBody,
    observe::{OPERATION_OBSERVE_GIT_OVERVIEW, Receiver, WireControl, WireDelivery},
};

use super::*;

pub(crate) struct Overview {
    stream: RemoteSubscription,
    receiver: Receiver,
    receipt: Option<RemoteReceipt>,
    deadline: Instant,
}

impl RemoteClient {
    pub(crate) fn observe_git_overview(
        self: &Arc<Self>,
        service: &ServiceId,
        workspace: WorkspaceKey,
    ) -> Result<Overview, RemoteError> {
        let id = self
            .next_subscription
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| RemoteError::Closed("subscription identity space exhausted".into()))?
            + 1;
        let nonce = NonZeroU64::new(id).expect("nonzero subscription");
        let request = self.reserve_request()?;
        let open = Open {
            request: octarium_api::RequestId {
                service: service.clone(),
                sequence: request.sequence,
            },
            stream: octarium_api::observe::StreamId {
                service: service.clone(),
                connection: ConnectionGeneration(nonce),
                subscription: SubscriptionId(nonce),
                interest_generation: InterestGeneration(nonce),
            },
            interest: Interest::GitOverview {
                workspace,
                scope: GitScope::Workspace,
            },
        };
        let args = serde_json::to_value(WireControl::try_from(&Control::Open(open.clone()))?)?;
        let receiver = Receiver::new(open)?;
        let queue = self.control_lane.inbox.subscribe(id);
        let stream = RemoteSubscription {
            client: self.clone(),
            id,
            queue,
            stopped: AtomicBool::new(false),
        };
        stream.wake_current_thread();
        let receipt = self.start_call_at(
            request.sequence,
            OPERATION_OBSERVE_GIT_OVERVIEW,
            args,
            Some(thread::current()),
        )?;
        Ok(Overview {
            stream,
            receiver,
            receipt: Some(receipt),
            deadline: Instant::now() + Duration::from_secs(12),
        })
    }
}

impl Overview {
    #[cfg(all(test, unix))]
    pub(in crate::ipc) fn received_revision(&self) -> u64 {
        self.stream.received_revision()
    }

    pub(crate) fn poll(&mut self) -> Result<Option<&GitOverview>, RemoteError> {
        if let Some(receipt) = &self.receipt {
            match receipt.try_result::<u64>(&self.stream.client)? {
                Some(id) if id == self.stream.id() => self.receipt = None,
                Some(_) => {
                    return Err(RemoteError::Closed(
                        "Git overview acknowledged another subscription".into(),
                    ));
                }
                None if Instant::now() < self.deadline => return Ok(None),
                None => return Err(RemoteError::Timeout),
            }
        }
        let mut changed = false;
        for _ in 0..=MAX_SUBSCRIPTION_EVENTS {
            let Some(frame) = self.stream.try_next() else {
                break;
            };
            let event = match frame {
                SubscriptionFrame::Event(event) => event,
                SubscriptionFrame::Resync(event) => return Err(RemoteError::Closed(event.reason)),
                SubscriptionFrame::Closed(reason) => return Err(RemoteError::Closed(reason)),
            };
            let WireSubscriptionEventBody::GitOverviewObservation { observation } = event.event
            else {
                return Err(RemoteError::Closed("unexpected Git overview event".into()));
            };
            if !matches!(&observation.delivery, WireDelivery::Baseline { cursor, .. } | WireDelivery::Change { cursor, .. } if cursor.0 == event.revision)
            {
                return Err(RemoteError::Closed("invalid Git overview cursor".into()));
            }
            self.receiver.receive(*observation)?;
            changed = true;
        }
        match self.receiver.value() {
            Some(Baseline::GitOverview(view)) if changed => Ok(Some(view)),
            None if Instant::now() >= self.deadline => Err(RemoteError::Timeout),
            _ => Ok(None),
        }
    }
}
