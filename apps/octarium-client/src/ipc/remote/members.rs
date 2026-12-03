//! Exact, read-only member observation bound to the original control lane.
use octarium_api::{
    ServiceId,
    observe::{Baseline, Status, summary::Inventory},
};
use octarium_client_ipc::observe::{OpenAck, PreparedOpen};
use octarium_wire::{lifecycle::WireSubscriptionEventBody, observe::Receiver};

use super::*;

pub(crate) struct Members {
    stream: RemoteSubscription,
    receiver: Receiver,
    pending: Option<OpenAck>,
    baseline_deadline: Option<Instant>,
}

impl Members {
    pub(crate) fn open(
        client: &Arc<RemoteClient>,
        service: &ServiceId,
    ) -> Result<Self, RemoteError> {
        let open = PreparedOpen::members(&client.requests, service)?;
        let id = open.subscription();
        let stream = RemoteSubscription {
            client: client.clone(),
            local: LocalSubscription::register(&client.control_lane, id, None),
        };
        let (receiver, pending) = open.send(Some(thread::current()))?;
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
                .try_ack(&self.stream.client.requests)
                .map_err(|_| ())?
            {
                None => return Ok(None),
                Some(()) => {
                    self.pending = None;
                    self.baseline_deadline = Some(Instant::now() + Duration::from_secs(5));
                }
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
