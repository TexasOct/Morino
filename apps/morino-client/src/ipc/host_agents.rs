//! Client-side `host.agents_observe` stream for connection-level host agent sync.

use std::{sync::Arc, thread, time::Duration};

use morino_api::ServiceId;
use morino_ui_core::{
    ipc::{
        inbound::{MAX_SUBSCRIPTION_EVENTS, SubscriptionFrame},
        request::{Receipt, RequestError, Requests},
        subscription::BoundSubscription,
    },
    runtime::clock::AwakeDeadline,
};
use morino_wire::{
    catalog::WireBootstrap,
    host_agents::{
        FEATURE_HOST_AGENTS_SYNC, OPERATION_HOST_AGENTS_OBSERVE, WireHostAgentsObserveRequest,
        WireHostAgentsSnapshot,
    },
    lifecycle::WireSubscriptionEventBody,
    schema_is_supported,
};

/// Whether a connected daemon advertises `host.agents_sync.v1`.
pub(crate) fn daemon_supports_host_agents_sync(bootstrap: &WireBootstrap) -> bool {
    bootstrap
        .capabilities
        .features
        .iter()
        .any(|feature| feature == FEATURE_HOST_AGENTS_SYNC)
}

/// Latest-Wins read-only observer for one daemon's `host.agents_observe` stream.
pub(crate) struct HostAgentsStream {
    stream: BoundSubscription,
    pending: Option<(Receipt, u64)>,
    baseline_deadline: Option<AwakeDeadline>,
    _owner: Arc<dyn Send + Sync>,
}

impl HostAgentsStream {
    pub(crate) fn open(
        requests: Arc<Requests>,
        service: &ServiceId,
        schema: u32,
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, RequestError> {
        if requests.server().backend_id != service.backend.as_str()
            || requests.server().epoch.0 != service.epoch
        {
            return Err(RequestError::Closed(
                "host agents observation requires the original daemon service".into(),
            ));
        }
        let stream = BoundSubscription::reserve(requests.clone());
        let subscription = stream.id();
        let req = WireHostAgentsObserveRequest {
            schema,
            service: service.into(),
            subscription,
        };
        let args = serde_json::to_value(req)?;
        let sequence = requests.reserve_request()?.sequence;
        let receipt = requests.start_call_at(
            sequence,
            OPERATION_HOST_AGENTS_OBSERVE,
            args,
            Some(thread::current()),
        )?;
        stream.queue().wake_current_thread();
        Ok(Self {
            stream,
            pending: Some((receipt, subscription)),
            baseline_deadline: None,
            _owner: owner,
        })
    }

    #[allow(clippy::result_unit_err)]
    pub(crate) fn poll(&mut self) -> Result<Option<WireHostAgentsSnapshot>, ()> {
        if let Some((receipt, expected_sub)) = &self.pending {
            match receipt
                .try_result::<u64>(self.stream.requests())
                .map_err(|_| ())?
            {
                None => return Ok(None),
                Some(ack) => {
                    if ack != *expected_sub {
                        return Err(());
                    }
                    self.pending = None;
                    self.baseline_deadline = Some(AwakeDeadline::after(Duration::from_secs(5)));
                }
            }
        }
        let mut latest = None;
        for _ in 0..MAX_SUBSCRIPTION_EVENTS {
            let Some(frame) = self.stream.queue().pop() else {
                break;
            };
            let SubscriptionFrame::Event(event) = frame else {
                return Err(());
            };
            let WireSubscriptionEventBody::HostAgentsChanged { agents } = event.event else {
                return Err(());
            };
            if !schema_is_supported(agents.schema) {
                return Err(());
            }
            latest = Some(*agents);
        }
        if latest.is_some() {
            self.baseline_deadline = None;
            return Ok(latest);
        }
        if self
            .baseline_deadline
            .is_some_and(|deadline| deadline.is_expired())
        {
            return Err(());
        }
        Ok(None)
    }
}
