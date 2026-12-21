//! Typed Git status replica on an already acquired workspace lane.
use std::{sync::Arc, task::Waker, thread, time::Duration};

use octarium_api::{
    ServiceId, WorkspaceKey,
    observe::{Baseline, resources::GitOverview},
};
use octarium_ui_core::{
    ipc::{
        control_lane::ControlLane,
        inbound::{MAX_SUBSCRIPTION_EVENTS, SubscriptionFrame},
        observe::{OpenAck, PreparedOpen},
        request::{RequestError, Requests},
        subscription::LocalSubscription,
    },
    runtime::clock::AwakeDeadline,
};
use octarium_wire::observe::Receiver;

pub struct Overview {
    requests: Arc<Requests>,
    stream: LocalSubscription,
    receiver: Receiver,
    receipt: Option<OpenAck>,
    deadline: AwakeDeadline,
}

impl Overview {
    pub fn open(
        requests: Arc<Requests>,
        lane: &ControlLane,
        service: &ServiceId,
        workspace: WorkspaceKey,
    ) -> Result<Self, RequestError> {
        let open = PreparedOpen::new(
            &requests,
            service,
            octarium_api::observe::Interest::GitOverview {
                workspace,
                scope: octarium_api::observe::GitScope::Workspace,
            },
            octarium_wire::observe::OPERATION_OBSERVE_GIT_OVERVIEW,
        )?;
        let stream = LocalSubscription::register(lane, open.subscription(), None);
        stream.queue().wake_current_thread();
        let (receiver, receipt) = open.send(Some(thread::current()))?;
        Ok(Self {
            requests,
            stream,
            receiver,
            receipt: Some(receipt),
            deadline: AwakeDeadline::after(Duration::from_secs(12)),
        })
    }

    pub fn received_revision(&self) -> u64 {
        self.stream.queue().received_revision()
    }

    pub fn poll_woken(&mut self, waker: &Waker) -> Result<Option<&GitOverview>, RequestError> {
        if let Some(receipt) = &self.receipt {
            receipt.register_waker(waker);
        }
        // Registration is consumed on delivery. Rearm before each poll.
        self.stream.queue().register_waker(waker);
        self.poll()
    }

    pub fn poll(&mut self) -> Result<Option<&GitOverview>, RequestError> {
        if let Some(receipt) = &self.receipt {
            match receipt.try_ack(&self.requests)? {
                Some(()) => self.receipt = None,
                None if !self.deadline.is_expired() => return Ok(None),
                None => return Err(RequestError::Timeout),
            }
        }
        let mut changed = false;
        for _ in 0..=MAX_SUBSCRIPTION_EVENTS {
            let Some(frame) = self.stream.queue().pop() else {
                break;
            };
            let event = match frame {
                SubscriptionFrame::Event(event) => event,
                SubscriptionFrame::Resync(event) => return Err(RequestError::Closed(event.reason)),
                SubscriptionFrame::Closed(reason) => return Err(RequestError::Closed(reason)),
            };
            receive_git_overview(&mut self.receiver, event)?;
            changed = true;
        }
        match self.receiver.value() {
            Some(Baseline::GitOverview(view)) if changed => Ok(Some(view)),
            None if self.deadline.is_expired() => Err(RequestError::Timeout),
            _ => Ok(None),
        }
    }
}

use octarium_wire::{
    lifecycle::{WireSubscriptionEvent, WireSubscriptionEventBody},
    observe::WireDelivery,
};

/// Correlate the Git delivery cursor with the revision on the subscribed stream.
fn receive_git_overview(
    receiver: &mut Receiver,
    event: WireSubscriptionEvent,
) -> Result<(), RequestError> {
    let WireSubscriptionEventBody::GitOverviewObservation { observation } = event.event else {
        return Err(RequestError::Closed("unexpected Git overview event".into()));
    };
    if !matches!(&observation.delivery, WireDelivery::Baseline { cursor, .. } | WireDelivery::Change { cursor, .. } if cursor.0 == event.revision)
    {
        return Err(RequestError::Closed("invalid Git overview cursor".into()));
    }
    receiver
        .receive(*observation)
        .map_err(|error| RequestError::Operation(error.to_api()))?;
    Ok(())
}

impl Drop for Overview {
    fn drop(&mut self) {
        if self.stream.stop() {
            let (operation, arguments) = self.stream.unsubscribe_request();
            let _ = self.requests.send_without_wait(operation, arguments);
        }
    }
}
