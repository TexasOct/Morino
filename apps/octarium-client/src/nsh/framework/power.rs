//! Platform sleep, wake, display, and user-session observer registration.

use octarium_ui_core::runtime::activity::PlatformSignal;

/// RAII registration guard; dropping it unsubscribes all OS notifications.
pub(crate) struct PowerGuard {
    #[cfg(target_os = "macos")]
    tokens: Vec<
        objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>,
    >,
}

#[cfg(target_os = "macos")]
impl Drop for PowerGuard {
    fn drop(&mut self) {
        if self.tokens.is_empty() {
            return;
        }
        let center = objc2_app_kit::NSWorkspace::sharedWorkspace().notificationCenter();
        for token in self.tokens.drain(..) {
            unsafe {
                let observer =
                    &*objc2::rc::Retained::as_ptr(&token).cast::<objc2::runtime::AnyObject>();
                center.removeObserver(observer);
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn install(emit: impl Fn(PlatformSignal) + 'static) -> PowerGuard {
    use std::ptr::NonNull;
    use std::rc::Rc;

    use block2::RcBlock;
    use objc2_app_kit::{
        NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceScreensDidSleepNotification,
        NSWorkspaceScreensDidWakeNotification, NSWorkspaceSessionDidBecomeActiveNotification,
        NSWorkspaceSessionDidResignActiveNotification, NSWorkspaceWillSleepNotification,
    };
    use objc2_foundation::{NSNotification, NSOperationQueue};

    // Headless NSH tests may mount off the main thread; skip AppKit workspace observers there.
    if objc2::MainThreadMarker::new().is_none() {
        return PowerGuard { tokens: Vec::new() };
    }

    let emit = Rc::new(emit);
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    let queue = NSOperationQueue::mainQueue();
    let mut tokens = Vec::with_capacity(6);

    use octarium_ui_core::runtime::activity::ClientActivityMode;

    unsafe {
        let notifications = [
            (
                NSWorkspaceWillSleepNotification,
                PlatformSignal::PowerSleeping,
            ),
            (
                NSWorkspaceDidWakeNotification,
                PlatformSignal::PowerWoke {
                    sleep_duration: None,
                },
            ),
            (
                NSWorkspaceScreensDidSleepNotification,
                PlatformSignal::PowerSleeping,
            ),
            (
                NSWorkspaceScreensDidWakeNotification,
                PlatformSignal::PowerWoke {
                    sleep_duration: None,
                },
            ),
            (
                NSWorkspaceSessionDidResignActiveNotification,
                PlatformSignal::Activity(ClientActivityMode::Background),
            ),
            (
                NSWorkspaceSessionDidBecomeActiveNotification,
                PlatformSignal::PowerWoke {
                    sleep_duration: None,
                },
            ),
        ];
        for (name, signal) in notifications {
            let emit = Rc::clone(&emit);
            let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
                emit(signal);
            });
            let token = center.addObserverForName_object_queue_usingBlock(
                Some(name),
                None,
                Some(&queue),
                &block,
            );
            tokens.push(token);
        }
    }

    PowerGuard { tokens }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn install(_emit: impl Fn(PlatformSignal) + 'static) -> PowerGuard {
    PowerGuard {}
}
