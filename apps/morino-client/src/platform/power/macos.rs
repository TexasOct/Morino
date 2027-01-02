//! macOS `NSWorkspace` power/session observers paired with `NWPathMonitor`.

use std::{ptr::NonNull, sync::Arc};

use block2::RcBlock;
use morino_ui_core::runtime::activity::{ClientActivityMode, PlatformSignal};
use objc2::{
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceScreensDidSleepNotification,
    NSWorkspaceScreensDidWakeNotification, NSWorkspaceSessionDidBecomeActiveNotification,
    NSWorkspaceSessionDidResignActiveNotification, NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{NSNotification, NSObjectProtocol, NSOperationQueue};

use super::apple_network::AppleNetworkMonitor;

pub(super) struct Guard {
    tokens: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    _network: Option<AppleNetworkMonitor>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.tokens.is_empty() {
            return;
        }
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        for token in self.tokens.drain(..) {
            unsafe {
                let observer = &*Retained::as_ptr(&token).cast::<AnyObject>();
                center.removeObserver(observer);
            }
        }
    }
}

pub(super) fn install(emit: Arc<dyn Fn(PlatformSignal) + Send + Sync>) -> Guard {
    // Headless NSH tests may mount off the main thread; skip AppKit workspace observers there.
    let mut tokens = Vec::new();
    if objc2::MainThreadMarker::new().is_some() {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let queue = NSOperationQueue::mainQueue();
        tokens.reserve(6);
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
                let emit = Arc::clone(&emit);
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
    }
    let network = AppleNetworkMonitor::start(emit);
    Guard {
        tokens,
        _network: network,
    }
}
