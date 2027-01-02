//! Host background-execution assertion adapter for short mobile grace windows.
//!
//! On iOS this requests a finite UIKit background task via
//! `UIApplication.beginBackgroundTaskWithName:expirationHandler:` and reserves
//! a teardown margin before the system budget expires. Each valid task token
//! is ended at most once across normal return, foreground resume, and
//! expiration-handler races. On other targets the controller is a no-op.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use morino_ui_core::runtime::activity::PlatformSignal;

/// Seconds reserved for graceful socket withdrawal/teardown before OS expiration.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) const IOS_TEARDOWN_MARGIN: Duration = Duration::from_secs(3);

/// Coordinates one active platform background task assertion at a time.
pub(crate) struct BackgroundTaskController {
    active_generation: Arc<AtomicU64>,
    #[cfg(target_os = "ios")]
    active_task: Arc<Mutex<Option<(u64, usize)>>>,
    #[cfg(not(target_os = "ios"))]
    active_task: Arc<Mutex<Option<u64>>>,
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    emit: Arc<dyn Fn(PlatformSignal) + Send + Sync>,
}

impl BackgroundTaskController {
    pub(crate) fn new(emit: impl Fn(PlatformSignal) + Send + Sync + 'static) -> Self {
        Self {
            active_generation: Arc::new(AtomicU64::new(0)),
            active_task: Arc::new(Mutex::new(None)),
            emit: Arc::new(emit),
        }
    }

    /// Starts a finite background task assertion for `generation`, ending any
    /// previous assertion first. Never blocks the caller waiting for network IO.
    pub(crate) fn begin(&self, generation: u64, _requested_grace: Duration) {
        self.end_current();
        self.active_generation.store(generation, Ordering::Release);

        #[cfg(target_os = "ios")]
        {
            self.begin_ios(generation, _requested_grace);
        }

        #[cfg(not(target_os = "ios"))]
        {
            if let Ok(mut slot) = self.active_task.lock() {
                *slot = Some(generation);
            }
        }
    }

    /// Ends the currently active assertion if one is still held. Safe to call
    /// multiple times; each OS task identifier is ended at most once.
    pub(crate) fn end_current(&self) {
        self.active_generation.store(0, Ordering::Release);

        #[cfg(target_os = "ios")]
        {
            let task = self.active_task.lock().ok().and_then(|mut slot| slot.take());
            if let Some((_, raw_id)) = task {
                end_ios_task(raw_id);
            }
        }

        #[cfg(not(target_os = "ios"))]
        {
            if let Ok(mut slot) = self.active_task.lock() {
                *slot = None;
            }
        }
    }

    /// Ends the assertion only when it still matches `generation`.
    #[allow(dead_code)]
    pub(crate) fn end_for_generation(&self, generation: u64) {
        if self.active_generation.load(Ordering::Acquire) == generation {
            self.end_current();
        }
    }

    #[cfg(target_os = "ios")]
    fn begin_ios(&self, generation: u64, requested_grace: Duration) {
        use std::sync::atomic::AtomicBool;

        use block2::RcBlock;
        use objc2::MainThreadMarker;
        use objc2_foundation::NSString;
        use objc2_ui_kit::{UIApplication, UIBackgroundTaskInvalid};

        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = UIApplication::sharedApplication(mtm);
        let active_generation = Arc::clone(&self.active_generation);
        let active_task = Arc::clone(&self.active_task);
        let emit = Arc::clone(&self.emit);
        let ended = Arc::new(AtomicBool::new(false));
        let ended_for_block = Arc::clone(&ended);

        let name = NSString::from_str(concat!(env!("MORINO_EFFECTIVE_BUNDLE_ID"), ".background-grace"));
        let handler = RcBlock::new(move || {
            if !ended_for_block.swap(true, Ordering::AcqRel) {
                let raw = active_task.lock().ok().and_then(|mut slot| {
                    if slot.is_some_and(|(task_gen, _)| task_gen == generation) {
                        slot.take().map(|(_, id)| id)
                    } else {
                        None
                    }
                });
                if active_generation.load(Ordering::Acquire) == generation {
                    active_generation.store(0, Ordering::Release);
                    emit(PlatformSignal::BackgroundTaskExpiring { generation });
                }
                if let Some(raw_id) = raw {
                    end_ios_task(raw_id);
                }
            }
        });

        let task_id = app.beginBackgroundTaskWithName_expirationHandler(Some(&name), Some(&handler));
        // SAFETY: UIBackgroundTaskInvalid is a static immutable UIKit sentinel.
        let invalid = unsafe { UIBackgroundTaskInvalid };
        if task_id == invalid {
            if self.active_generation.load(Ordering::Acquire) == generation {
                self.active_generation.store(0, Ordering::Release);
                (self.emit)(PlatformSignal::BackgroundTaskExpiring { generation });
            }
            return;
        }

        if let Ok(mut slot) = self.active_task.lock() {
            *slot = Some((generation, task_id));
        }

        // Check actual remaining budget and schedule bounded teardown early if needed.
        let remaining = app.backgroundTimeRemaining();
        if remaining.is_finite() {
            let os_budget = Duration::from_secs_f64(remaining.max(0.0));
            let safe_budget = os_budget.saturating_sub(IOS_TEARDOWN_MARGIN);
            if safe_budget.is_zero() {
                if self.active_generation.load(Ordering::Acquire) == generation {
                    (self.emit)(PlatformSignal::BackgroundTaskExpiring { generation });
                }
            } else if safe_budget < requested_grace {
                let active_generation = Arc::clone(&self.active_generation);
                let emit = Arc::clone(&self.emit);
                crate::async_runtime::spawn(async move {
                    tokio::time::sleep(safe_budget).await;
                    if active_generation.load(Ordering::Acquire) == generation {
                        emit(PlatformSignal::BackgroundTaskExpiring { generation });
                    }
                });
            }
        }
    }
}

impl Drop for BackgroundTaskController {
    fn drop(&mut self) {
        self.end_current();
    }
}

#[cfg(target_os = "ios")]
fn end_ios_task(raw_id: usize) {
    use objc2::MainThreadMarker;
    use objc2_ui_kit::UIApplication;

    if let Some(mtm) = MainThreadMarker::new() {
        UIApplication::sharedApplication(mtm).endBackgroundTask(raw_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_and_end_track_generation_and_drop_idempotently() {
        let emitted = Arc::new(Mutex::new(Vec::new()));
        let emitted_clone = Arc::clone(&emitted);
        let controller = BackgroundTaskController::new(move |signal| {
            emitted_clone.lock().unwrap().push(signal);
        });
        controller.begin(1, Duration::from_secs(25));
        assert_eq!(controller.active_generation.load(Ordering::Acquire), 1);
        controller.end_for_generation(99);
        assert_eq!(controller.active_generation.load(Ordering::Acquire), 1);
        controller.end_for_generation(1);
        assert_eq!(controller.active_generation.load(Ordering::Acquire), 0);
        controller.end_current();
        assert_eq!(controller.active_generation.load(Ordering::Acquire), 0);
        assert!(emitted.lock().unwrap().is_empty());
    }
}
