//! Open a resource stream and correlate its acknowledgement on the original lane.
use std::{num::NonZeroU64, sync::Arc, task::Waker, thread::Thread};

use morino_api::{
    RequestId, ServiceId,
    observe::{
        ConnectionGeneration, Control, Interest, InterestGeneration, Open, SessionResumeCursor,
        StreamId, SubscriptionId,
    },
    snapshots::SessionSnapshot,
};
use morino_wire::observe::{Receiver, WireControl};
use serde_json::Value;

use crate::ipc::request::{Receipt, RequestError, Requests};

pub struct PreparedOpen<'a> {
    requests: &'a Requests,
    operation: &'static str,
    sequence: u64,
    subscription: NonZeroU64,
    arguments: Value,
    receiver: Receiver,
}

pub struct OpenAck {
    receipt: Receipt,
    subscription: NonZeroU64,
}

impl OpenAck {
    pub fn register_waker(&self, waker: &Waker) {
        self.receipt.register_waker(waker);
    }

    pub fn try_ack(&self, requests: &Requests) -> Result<Option<()>, RequestError> {
        self.try_ack_with(requests, || {
            RequestError::Closed("stream acknowledged another subscription".into())
        })
    }

    pub fn try_ack_with(
        &self,
        requests: &Requests,
        mismatch: impl FnOnce() -> RequestError,
    ) -> Result<Option<()>, RequestError> {
        match self.receipt.try_result::<u64>(requests)? {
            Some(id) if id == self.subscription.get() => Ok(Some(())),
            Some(_) => Err(mismatch()),
            None => Ok(None),
        }
    }
}

impl<'a> PreparedOpen<'a> {
    pub fn new(
        requests: &'a Requests,
        service: &ServiceId,
        interest: Interest,
        operation: &'static str,
    ) -> Result<Self, RequestError> {
        Self::new_with_resume(requests, service, interest, operation, None, None)
    }

    pub fn new_with_resume(
        requests: &'a Requests,
        service: &ServiceId,
        interest: Interest,
        operation: &'static str,
        resume: Option<SessionResumeCursor>,
        resume_base: Option<Arc<SessionSnapshot>>,
    ) -> Result<Self, RequestError> {
        let subscription = NonZeroU64::new(requests.lane().reserve_subscription_id())
            .expect("subscription IDs start at one");
        let sequence = requests.reserve_request()?.sequence;
        let (resume, resume_base) = if requests.supports_live_baseline()
            && resume.is_some()
            && resume_base.is_some()
        {
            (resume, resume_base)
        } else {
            (None, None)
        };
        // The embedded service owns the resource. The outer command sends
        // this sequence on the authenticated daemon's backend and epoch.
        let open = Open {
            request: RequestId {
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
            resume,
        };
        let wire = WireControl::try_from(&Control::Open(open.clone()))
            .map_err(|error| RequestError::Operation(error.to_api()))?;
        let arguments = serde_json::to_value(wire)?;
        let receiver = Receiver::new_with_resume(open, resume_base)
            .map_err(|error| RequestError::Operation(error.to_api()))?;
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
            },
        ))
    }
}
