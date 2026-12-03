//! Exact, read-only member observation bound to the original control lane.
use std::num::NonZeroU64;

use octarium_api::{
    ServiceId,
    observe::{
        Baseline, ConnectionGeneration, Control, Interest, InterestGeneration, Open, Status,
        StreamId, SubscriptionId, summary::Inventory,
    },
};
use octarium_wire::{
    lifecycle::WireSubscriptionEventBody,
    observe::{OPERATION_OBSERVE_MEMBERS, Receiver, WireControl},
};

use super::*;

pub(crate) struct Members {
    stream: RemoteSubscription,
    receiver: Receiver,
    pending: Option<RemoteReceipt>,
    baseline_deadline: Option<Instant>,
}

impl Members {
    pub(crate) fn open(
        client: &Arc<RemoteClient>,
        service: &ServiceId,
    ) -> Result<Self, RemoteError> {
        if client.server().backend_id != service.backend.as_str()
            || client.server().epoch.0 != service.epoch
        {
            return Err(RemoteError::Closed(
                "member observation requires the original daemon service".into(),
            ));
        }
        let id = client.next_subscription.fetch_add(1, Ordering::Relaxed) + 1;
        let nonce = NonZeroU64::new(id).expect("subscription ids start at one");
        let call = client.reserve_request()?;
        // This nonce is echoed within the authenticated socket; it grants no
        // authority and never lets frames migrate between sockets.
        let open = Open {
            request: octarium_api::RequestId {
                service: service.clone(),
                sequence: call.sequence,
            },
            stream: StreamId {
                service: service.clone(),
                connection: ConnectionGeneration(nonce),
                subscription: SubscriptionId(nonce),
                interest_generation: InterestGeneration(nonce),
            },
            interest: Interest::MemberSummaries {
                backend: service.backend.clone(),
            },
        };
        let args = serde_json::to_value(WireControl::try_from(&Control::Open(open.clone()))?)?;
        let receiver = Receiver::new(open)?;
        let queue = client.control_lane.inbox.subscribe(id);
        let stream = RemoteSubscription {
            client: client.clone(),
            id,
            queue,
            stopped: AtomicBool::new(false),
        };
        let pending = client.start_call_at(
            call.sequence,
            OPERATION_OBSERVE_MEMBERS,
            args,
            Some(thread::current()),
        )?;
        stream.wake_current_thread();
        Ok(Self {
            stream,
            receiver,
            pending: Some(pending),
            baseline_deadline: None,
        })
    }

    pub(crate) fn poll(&mut self) -> Result<Option<&Inventory>, ()> {
        if let Some(receipt) = &self.pending {
            match receipt
                .try_result::<u64>(&self.stream.client)
                .map_err(|_| ())?
            {
                None => return Ok(None),
                Some(id) if id == self.stream.id() => {
                    self.pending = None;
                    self.baseline_deadline = Some(Instant::now() + Duration::from_secs(5));
                }
                Some(_) => return Err(()),
            }
        }
        let mut changed = false;
        for _ in 0..MAX_SUBSCRIPTION_EVENTS {
            let Some(frame) = self.stream.try_next() else {
                break;
            };
            let SubscriptionFrame::Event(event) = frame else {
                return Err(());
            };
            let WireSubscriptionEventBody::MemberObservation { observation } = event.event else {
                return Err(());
            };
            self.receiver.receive(*observation).map_err(|_| ())?;
            changed = true;
        }
        if !changed {
            return if self
                .baseline_deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                Err(())
            } else {
                Ok(None)
            };
        }
        match (self.receiver.state().status(), self.receiver.value()) {
            (Status::Observing(_), Some(Baseline::MemberSummaries(inventory))) => {
                self.baseline_deadline = None;
                Ok(Some(inventory))
            }
            _ => Err(()),
        }
    }
}
