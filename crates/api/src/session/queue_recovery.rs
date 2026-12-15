//! Host-local, revocable custody of an exclusive recovery consumer.
use std::sync::{Arc, Mutex};

use crate::{
    commands::{Command, CommandResult},
    error::BackendError,
    requests::RequestHandle,
};

/// One consumer incarnation, never accepted from a wire payload.
#[derive(Clone, Debug, Default)]
pub struct QueueRecoveryOwner(Arc<Mutex<bool>>);

impl QueueRecoveryOwner {
    pub fn revoke(&self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = true;
    }

    pub fn is_revoked(&self) -> bool {
        *self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Linearize bounded, nonblocking admission with withdrawal. No I/O,
    /// waiting or re-entry into this owner is permitted inside `admission`.
    pub fn admit<T>(&self, admission: impl FnOnce() -> T) -> Option<T> {
        let revoked = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if *revoked { None } else { Some(admission()) }
    }
}

type Submit = dyn Fn(Command) -> Result<RequestHandle<CommandResult>, BackendError> + Send + Sync;

/// A controller-owned consumer. Dropping it withdraws claims independently of
/// the business command queue. This is not a durable import receipt.
pub struct QueueRecoveryConsumer {
    submit: Box<Submit>,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl QueueRecoveryConsumer {
    pub fn new(
        submit: impl Fn(Command) -> Result<RequestHandle<CommandResult>, BackendError>
        + Send
        + Sync
        + 'static,
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Self {
        Self {
            submit: Box::new(submit),
            release: Some(Box::new(release)),
        }
    }

    /// Submit only claim/acknowledgement commands for this consumer's workspace.
    /// Implementations must reject other commands and preserve the exact owner.
    pub fn command(&self, command: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
        (self.submit)(command)
    }
}

impl Drop for QueueRecoveryConsumer {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consumer_drop_revokes_captured_custody_not_a_replacement() {
        let first = QueueRecoveryOwner::default();
        let second = QueueRecoveryOwner::default();
        let release = first.clone();
        let consumer = QueueRecoveryConsumer::new(|_| unreachable!(), move || release.revoke());
        assert!(first.admit(|| ()).is_some());
        drop(consumer);
        assert!(
            first
                .admit(|| panic!("withdrawn callback must not run"))
                .is_none()
        );
        assert!(first.is_revoked());
        assert!(!first.same_owner(&second));
        assert_eq!(second.admit(|| 7), Some(7));
        first.revoke();
        assert!(first.is_revoked());
    }
}
