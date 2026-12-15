//! Pending response interest is not permission authority. Dropping a request
//! withdraws its unclaimed registration; only a validated guard may respond.
use octarium_domain::session::permission::PermissionConsumerGuard;

use crate::error::{BackendError, ErrorCode};

type PollConsumer =
    dyn FnMut() -> Result<Option<PermissionConsumerGuard>, BackendError> + Send + Sync;

pub struct PermissionConsumerRequest {
    poll: Box<PollConsumer>,
    withdraw: Option<Box<dyn FnOnce() + Send + Sync>>,
    taken: bool,
}

impl PermissionConsumerRequest {
    /// Both callbacks must be bounded and nonblocking. `poll` transfers one
    /// validated guard at most once. `withdraw` releases any unclaimed result.
    pub fn new(
        poll: impl FnMut() -> Result<Option<PermissionConsumerGuard>, BackendError>
        + Send
        + Sync
        + 'static,
        withdraw: impl FnOnce() + Send + Sync + 'static,
    ) -> Self {
        Self {
            poll: Box::new(poll),
            withdraw: Some(Box::new(withdraw)),
            taken: false,
        }
    }

    pub fn ready(guard: PermissionConsumerGuard) -> Self {
        let mut guard = Some(guard);
        Self::new(move || Ok(guard.take()), || {})
    }

    /// `None` is pending, not an active responding epoch. Completion notification
    /// is supplied by the Backend factory; polling itself never waits for IO.
    pub fn try_take(&mut self) -> Result<Option<PermissionConsumerGuard>, BackendError> {
        if self.taken {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "permission registration was already taken",
            ));
        }
        let result = (self.poll)()?;
        self.taken = result.is_some();
        Ok(result)
    }
}

impl Drop for PermissionConsumerRequest {
    fn drop(&mut self) {
        if let Some(withdraw) = self.withdraw.take() {
            withdraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::session::permission::PermissionConsumer;

    use super::*;

    #[test]
    fn an_unclaimed_ready_guard_is_withdrawn_but_a_taken_guard_is_retained() {
        let consumer = PermissionConsumer::default();
        let request = PermissionConsumerRequest::ready(consumer.acquire());
        assert!(consumer.current().is_some());
        drop(request);
        assert!(consumer.current().is_none());
        let mut request = PermissionConsumerRequest::ready(consumer.acquire());
        let guard = request.try_take().unwrap().unwrap();
        assert_eq!(request.try_take().err().unwrap().code, ErrorCode::Closed);
        drop(request);
        assert!(consumer.current().is_some());
        drop(guard);
        assert!(consumer.current().is_none());
    }
}
