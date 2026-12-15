//! Backend-local timing custody follows the original completion, never API constructors.
use std::{
    collections::HashMap,
    ops::Deref,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use octarium_api::{
    BackendError, Cancellation, CommandResult,
    identity::RequestId,
    requests::{Completion, RequestPhase},
};

type Timings = Mutex<HashMap<RequestId, Instant>>;
struct Timing {
    id: RequestId,
    started: Option<Instant>,
    entries: Weak<Timings>,
    duration: Mutex<Option<Duration>>,
    no_effect: std::sync::atomic::AtomicBool,
    execution_started: std::sync::atomic::AtomicBool,
    observed: std::sync::atomic::AtomicBool,
}
impl Timing {
    fn finish(&self) {
        let mut duration = self.duration.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entries) = self.entries.upgrade()
            && entries
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&self.id)
                .is_some()
        {
            *duration = self.started.map(|started| started.elapsed());
        }
    }
}
impl Drop for Timing {
    fn drop(&mut self) {
        self.finish();
    }
}

#[derive(Clone)]
pub(crate) struct CommandCompletion {
    inner: Completion<CommandResult>,
    timing: Arc<Timing>,
    quiet: bool,
    operation: &'static str,
    restore: bool,
    close_owner: Option<octarium_api::SessionCloseOwner>,
    permission_epoch: Option<u64>,
    permission_owner: Option<octarium_api::PermissionDecisionOwner>,
    recovery_owner: Option<octarium_api::QueueRecoveryOwner>,
}
impl CommandCompletion {
    pub(in crate::backend) fn new(
        inner: Completion<CommandResult>,
        entries: &Arc<Timings>,
        quiet: bool,
    ) -> Self {
        let started = Instant::now();
        let admitted = if let Ok(mut map) = entries.try_lock() {
            if map.len() < crate::OUTCOME_CAPACITY {
                map.insert(inner.id().clone(), started);
                true
            } else {
                false
            }
        } else {
            false
        };
        Self {
            quiet,
            operation: "unknown",
            close_owner: None,
            permission_epoch: None,
            permission_owner: None,
            recovery_owner: None,
            restore: octarium_logging::LogScope::capture()
                .is_some_and(|scope| scope.origin() == octarium_logging::OperationOrigin::Restore),
            timing: Arc::new(Timing {
                id: inner.id().clone(),
                started: admitted.then_some(started),
                entries: Arc::downgrade(entries),
                duration: Mutex::new(None),
                no_effect: std::sync::atomic::AtomicBool::new(false),
                execution_started: std::sync::atomic::AtomicBool::new(false),
                observed: std::sync::atomic::AtomicBool::new(false),
            }),
            inner,
        }
    }
    pub(in crate::backend) fn mark_no_effect(&self) {
        self.timing
            .no_effect
            .store(true, std::sync::atomic::Ordering::Release);
        self.inner.mark_no_effect();
    }
    pub(in crate::backend) fn execution_started(&self) -> bool {
        self.timing
            .execution_started
            .load(std::sync::atomic::Ordering::Acquire)
    }
    pub(in crate::backend) fn effect_is_none(&self) -> bool {
        self.timing
            .no_effect
            .load(std::sync::atomic::Ordering::Acquire)
    }
    pub(in crate::backend) fn observe_once(&self) -> bool {
        !self
            .timing
            .observed
            .swap(true, std::sync::atomic::Ordering::AcqRel)
    }
    pub(in crate::backend) fn with_operation(mut self, operation: &'static str) -> Self {
        self.operation = operation;
        self
    }
    pub(in crate::backend) fn with_close_owner(
        mut self,
        owner: Option<octarium_api::SessionCloseOwner>,
    ) -> Self {
        self.close_owner = owner;
        self
    }
    pub(in crate::backend) fn close_owner(&self) -> Option<&octarium_api::SessionCloseOwner> {
        self.close_owner.as_ref()
    }
    pub(in crate::backend) fn with_permission_epoch(mut self, epoch: Option<u64>) -> Self {
        self.permission_epoch = epoch;
        self
    }
    pub(in crate::backend) fn permission_epoch(&self) -> Option<u64> {
        self.permission_epoch
    }
    pub(in crate::backend) fn with_permission_owner(
        mut self,
        owner: Option<octarium_api::PermissionDecisionOwner>,
    ) -> Self {
        self.permission_owner = owner;
        self
    }
    pub(in crate::backend) fn permission_owner(
        &self,
    ) -> Option<&octarium_api::PermissionDecisionOwner> {
        self.permission_owner.as_ref()
    }
    pub(in crate::backend) fn with_recovery_owner(
        mut self,
        owner: Option<octarium_api::QueueRecoveryOwner>,
    ) -> Self {
        self.recovery_owner = owner;
        self
    }
    pub(in crate::backend) fn recovery_owner(&self) -> Option<&octarium_api::QueueRecoveryOwner> {
        self.recovery_owner.as_ref()
    }
    pub(in crate::backend) fn is_restore(&self) -> bool {
        self.restore
    }
    pub(in crate::backend) fn operation(&self) -> &'static str {
        self.operation
    }
    pub(in crate::backend) fn is_quiet(&self) -> bool {
        self.quiet
    }
    pub(in crate::backend) fn take_duration(&self) -> Option<Duration> {
        self.timing
            .duration
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }
    pub(in crate::backend) fn complete(
        &self,
        result: Result<CommandResult, BackendError>,
    ) -> Result<bool, BackendError> {
        let completed = self.inner.complete(result);
        if completed.is_ok() {
            self.timing.finish();
        }
        completed
    }
    pub(in crate::backend) fn refuse_before_execution(
        &self,
        error: BackendError,
    ) -> Result<bool, BackendError> {
        let refused = self.inner.refuse_before_execution(error);
        if matches!(refused, Ok(true)) {
            self.mark_no_effect();
        }
        if matches!(refused, Ok(true)) || matches!(self.inner.phase(), Ok(RequestPhase::Completed))
        {
            self.timing.finish();
        }
        refused
    }
    pub(in crate::backend) fn cancel(&self) -> Result<Cancellation, BackendError> {
        let result = self.inner.cancel();
        if matches!(result, Ok(Cancellation::CancelledBeforeExecution)) {
            self.mark_no_effect();
        }
        if matches!(
            result,
            Ok(Cancellation::CancelledBeforeExecution | Cancellation::AlreadyCompleted)
        ) || matches!(self.inner.phase(), Ok(RequestPhase::Completed))
        {
            self.timing.finish();
        }
        result
    }
    pub(in crate::backend) fn begin_execution(&self) -> Result<bool, BackendError> {
        let result = if let Some(owner) = &self.close_owner {
            match owner.admit(|| self.inner.begin_execution()) {
                Some(result) => result,
                None => {
                    let error = crate::backend::lifecycle::revoked();
                    self.refuse_before_execution(error.clone())?;
                    Err(error)
                }
            }
        } else {
            self.inner.begin_execution()
        };
        if matches!(result, Ok(true)) {
            self.timing
                .execution_started
                .store(true, std::sync::atomic::Ordering::Release);
        }
        if matches!(result, Ok(false))
            && matches!(self.inner.handle().try_poll(),Ok(octarium_api::RequestPoll::Ready(Err(error)))if error.code==octarium_api::ErrorCode::Cancelled)
        {
            self.mark_no_effect();
        }
        if result.is_err() || matches!(self.inner.phase(), Ok(RequestPhase::Completed)) {
            self.timing.finish();
        }
        result
    }
}
impl Deref for CommandCompletion {
    type Target = Completion<CommandResult>;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn last_owner_drop_clears_abandoned_timing_without_evicting_other_live_requests() {
        let service = octarium_api::identity::ServiceId {
            backend: octarium_api::identity::BackendId::parse("timing-test").unwrap(),
            epoch: 1,
        };
        let (queue, _receiver) = octarium_api::requests::RequestQueue::<(), CommandResult>::bounded(
            service,
            std::num::NonZeroUsize::new(2).unwrap(),
        );
        let (_, first) = queue.admit(()).unwrap();
        let (_, second) = queue.admit(()).unwrap();
        let entries = Arc::new(Mutex::new(HashMap::new()));
        let first = CommandCompletion::new(first, &entries, false);
        let second = CommandCompletion::new(second, &entries, false);
        let id = second.id().clone();
        assert_eq!(entries.lock().unwrap().len(), 2);
        drop(first);
        assert_eq!(entries.lock().unwrap().len(), 1);
        assert!(entries.lock().unwrap().contains_key(&id));
        drop(second);
        assert!(entries.lock().unwrap().is_empty());
    }
}
