//! Typed Git status replica on an already acquired workspace lane.
use octarium_api::{
    ServiceId, WorkspaceKey,
    observe::{Baseline, resources::GitOverview},
};
use octarium_client_ipc::observe::{OpenAck, PreparedOpen};
use octarium_wire::{
    lifecycle::WireSubscriptionEventBody,
    observe::{Receiver, WireDelivery},
};

use super::*;

pub(crate) struct Overview {
    stream: RemoteSubscription,
    receiver: Receiver,
    receipt: Option<OpenAck>,
    deadline: Instant,
}

impl RemoteClient {
    pub(crate) fn observe_git_overview(
        self: &Arc<Self>,
        service: &ServiceId,
        workspace: WorkspaceKey,
    ) -> Result<Overview, RemoteError> {
        let open = PreparedOpen::git_overview(&self.requests, service, workspace)?;
        let id = open.subscription();
        let stream = RemoteSubscription {
            client: self.clone(),
            local: LocalSubscription::register(&self.control_lane, id, None),
        };
        stream.wake_current_thread();
        let (receiver, receipt) = open.send(Some(thread::current()))?;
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

    pub(crate) fn poll_woken(
        &mut self,
        waker: &std::task::Waker,
    ) -> Result<Option<&GitOverview>, RemoteError> {
        if let Some(receipt) = &self.receipt {
            receipt.register_waker(waker);
        }
        // Registration is consumed on delivery. Rearm before each poll.
        self.stream.register_waker(waker);
        self.poll()
    }

    pub(crate) fn poll(&mut self) -> Result<Option<&GitOverview>, RemoteError> {
        if let Some(receipt) = &self.receipt {
            match receipt.try_ack(&self.stream.client.requests)? {
                Some(()) => self.receipt = None,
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
