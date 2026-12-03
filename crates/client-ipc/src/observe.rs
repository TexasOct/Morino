//! Open a resource stream and correlate its acknowledgement on the original lane.
use std::{num::NonZeroU64, task::Waker, thread::Thread};

use octarium_api::{
    ServiceId, SessionKey, WorkspaceKey,
    observe::{
        ConnectionGeneration, Control, GitScope, Interest, InterestGeneration, Open, StreamId,
        SubscriptionId,
    },
    snapshots::ViewportSource,
};
use octarium_wire::{
    lifecycle::{WireSubscriptionEvent, WireSubscriptionEventBody},
    observe::{
        OPERATION_OBSERVE_GIT_OVERVIEW, OPERATION_OBSERVE_MEMBERS,
        OPERATION_OBSERVE_SESSION_DETAIL, OPERATION_VERIFY_VIEWPORT_SOURCE, Receiver, WireControl,
        WireDelivery, WireVerifyViewportSource,
    },
};

use crate::request::{Receipt, RequestError, Requests};

/// Correlate the Git delivery cursor with the revision on the subscribed stream.
pub fn receive_git_overview(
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

/// Read-only verification on the lane that issued the viewport proof.
#[must_use]
pub struct ViewportVerification(Receipt);

impl ViewportVerification {
    pub fn start(
        requests: &Requests,
        session: &SessionKey,
        source: &ViewportSource,
    ) -> Result<Self, RequestError> {
        let check = WireVerifyViewportSource {
            session: session.into(),
            service: (&source.service).into(),
            publication: source.publication,
        };
        let sequence = requests.reserve_request()?.sequence;
        let receipt = requests.start_call_at(
            sequence,
            OPERATION_VERIFY_VIEWPORT_SOURCE,
            serde_json::to_value(check)?,
            None,
        )?;
        Ok(Self(receipt))
    }

    pub fn wait(self, requests: &Requests) -> Result<bool, RequestError> {
        self.0.wait(requests)
    }

    pub fn try_result(&self, requests: &Requests) -> Result<Option<bool>, RequestError> {
        self.0.try_result(requests)
    }

    pub fn register_waker(&self, waker: &Waker) {
        self.0.register_waker(waker);
    }
}

pub struct PreparedOpen<'a> {
    requests: &'a Requests,
    operation: &'static str,
    sequence: u64,
    subscription: NonZeroU64,
    arguments: serde_json::Value,
    receiver: Receiver,
}

pub struct OpenAck {
    receipt: Receipt,
    subscription: NonZeroU64,
    operation: &'static str,
}

impl OpenAck {
    pub fn register_waker(&self, waker: &Waker) {
        self.receipt.register_waker(waker);
    }

    pub fn try_ack(&self, requests: &Requests) -> Result<Option<()>, RequestError> {
        match self.receipt.try_result::<u64>(requests)? {
            Some(id) if id == self.subscription.get() => Ok(Some(())),
            Some(_) if self.operation == OPERATION_OBSERVE_SESSION_DETAIL => Err(
                RequestError::Unsupported("detail acknowledged a different subscription".into()),
            ),
            Some(_) => Err(RequestError::Closed(
                "stream acknowledged another subscription".into(),
            )),
            None => Ok(None),
        }
    }
}

impl<'a> PreparedOpen<'a> {
    pub fn members(requests: &'a Requests, service: &ServiceId) -> Result<Self, RequestError> {
        if requests.server().backend_id != service.backend.as_str()
            || requests.server().epoch.0 != service.epoch
        {
            return Err(RequestError::Closed(
                "member observation requires the original daemon service".into(),
            ));
        }
        Self::new(
            requests,
            service,
            Interest::MemberSummaries {
                backend: service.backend.clone(),
            },
            OPERATION_OBSERVE_MEMBERS,
        )
    }

    pub fn session_detail(
        requests: &'a Requests,
        service: &ServiceId,
        session: SessionKey,
        timeline_limit: NonZeroU64,
    ) -> Result<Self, RequestError> {
        Self::new(
            requests,
            service,
            Interest::SessionDetail {
                session,
                timeline_limit,
            },
            OPERATION_OBSERVE_SESSION_DETAIL,
        )
    }

    pub fn git_overview(
        requests: &'a Requests,
        service: &ServiceId,
        workspace: WorkspaceKey,
    ) -> Result<Self, RequestError> {
        Self::new(
            requests,
            service,
            Interest::GitOverview {
                workspace,
                scope: GitScope::Workspace,
            },
            OPERATION_OBSERVE_GIT_OVERVIEW,
        )
    }

    fn new(
        requests: &'a Requests,
        service: &ServiceId,
        interest: Interest,
        operation: &'static str,
    ) -> Result<Self, RequestError> {
        let subscription = NonZeroU64::new(requests.lane().reserve_subscription_id())
            .expect("subscription IDs start at one");
        let sequence = requests.reserve_request()?.sequence;
        // The embedded service owns the resource. The outer command sends
        // this sequence on the authenticated daemon's backend and epoch.
        let open = Open {
            request: octarium_api::RequestId {
                service: service.clone(),
                sequence,
            },
            stream: StreamId {
                service: service.clone(),
                connection: ConnectionGeneration(subscription),
                subscription: SubscriptionId(subscription),
                interest_generation: InterestGeneration(subscription),
            },
            interest,
        };
        let wire = WireControl::try_from(&Control::Open(open.clone()))
            .map_err(|error| RequestError::Operation(error.to_api()))?;
        let arguments = serde_json::to_value(wire)?;
        let receiver =
            Receiver::new(open).map_err(|error| RequestError::Operation(error.to_api()))?;
        Ok(Self {
            requests,
            operation,
            sequence,
            subscription,
            arguments,
            receiver,
        })
    }

    pub fn subscription(&self) -> u64 {
        self.subscription.get()
    }

    /// The caller must register its event queue before opening the stream.
    pub fn send(self, notify: Option<Thread>) -> Result<(Receiver, OpenAck), RequestError> {
        let receipt =
            self.requests
                .start_call_at(self.sequence, self.operation, self.arguments, notify)?;
        Ok((
            self.receiver,
            OpenAck {
                receipt,
                subscription: self.subscription,
                operation: self.operation,
            },
        ))
    }
}
