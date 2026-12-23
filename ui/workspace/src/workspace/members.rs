//! Exact, read-only member observation bound to the original control lane.
use std::{collections::HashMap, sync::Arc, thread, time::Duration};

use octarium_api::{
    ServiceId, WorkspaceKey,
    observe::{
        Baseline, Interest, Status,
        summary::{Inventory, WorkspaceActivity, reduce_activity},
    },
};
use octarium_ui_core::{
    ipc::{
        inbound::{MAX_SUBSCRIPTION_EVENTS, SubscriptionFrame},
        observe::{OpenAck, PreparedOpen},
        request::{RequestError, Requests},
        subscription::BoundSubscription,
    },
    runtime::clock::AwakeDeadline,
};
use octarium_wire::{
    lifecycle::WireSubscriptionEventBody,
    observe::{OPERATION_OBSERVE_MEMBERS, Receiver},
};

pub struct Members {
    stream: BoundSubscription,
    receiver: Receiver,
    pending: Option<OpenAck>,
    baseline_deadline: Option<AwakeDeadline>,
    _owner: Arc<dyn Send + Sync>,
}

impl Members {
    #[allow(clippy::result_unit_err)]
    pub fn poll_activity(
        &mut self,
    ) -> Result<Option<HashMap<WorkspaceKey, WorkspaceActivity>>, ()> {
        self.poll().map(|inventory| {
            inventory.map(|inventory| {
                inventory
                    .workspaces
                    .iter()
                    .map(|row| (row.workspace.clone(), reduce_activity(Some(row))))
                    .collect()
            })
        })
    }

    pub fn open(
        requests: Arc<Requests>,
        service: &ServiceId,
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, RequestError> {
        if requests.server().backend_id != service.backend.as_str()
            || requests.server().epoch.0 != service.epoch
        {
            return Err(RequestError::Closed(
                "member observation requires the original daemon service".into(),
            ));
        }
        let open = PreparedOpen::new(
            &requests,
            service,
            Interest::MemberSummaries {
                backend: service.backend.clone(),
            },
            OPERATION_OBSERVE_MEMBERS,
        )?;
        let stream = BoundSubscription::register(requests.clone(), open.subscription(), None);
        let (receiver, pending) = open.send(Some(thread::current()))?;
        stream.queue().wake_current_thread();
        Ok(Self {
            stream,
            receiver,
            pending: Some(pending),
            baseline_deadline: None,
            _owner: owner,
        })
    }

    #[allow(clippy::result_unit_err)]
    pub fn poll(&mut self) -> Result<Option<&Inventory>, ()> {
        if let Some(receipt) = &self.pending {
            match receipt.try_ack(self.stream.requests()).map_err(|_| ())? {
                None => return Ok(None),
                Some(()) => {
                    self.pending = None;
                    self.baseline_deadline = Some(AwakeDeadline::after(Duration::from_secs(5)));
                }
            }
        }
        let mut changed = false;
        for _ in 0..MAX_SUBSCRIPTION_EVENTS {
            let Some(frame) = self.stream.queue().pop() else {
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
                .is_some_and(|deadline| deadline.is_expired())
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
