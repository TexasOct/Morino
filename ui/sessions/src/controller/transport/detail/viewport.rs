use std::task::Waker;

use octarium_api::{SessionKey, snapshots::ViewportSource};
use octarium_ui_core::ipc::request::{Receipt, RequestError, Requests};
use octarium_wire::observe::{OPERATION_VERIFY_VIEWPORT_SOURCE, WireVerifyViewportSource};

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
