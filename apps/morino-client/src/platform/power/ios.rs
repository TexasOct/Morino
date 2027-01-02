//! iOS UIKit notification observers paired with `NWPathMonitor`.
//!
//! Uses `NSNotificationCenter::defaultCenter()` with string notification names
//! so no extra `objc2-ui-kit` notification features are required.

use std::{ptr::NonNull, sync::Arc};

use block2::RcBlock;
use morino_ui_core::runtime::activity::PlatformSignal;
use objc2::{
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue, NSString,
};

use super::{apple_network::AppleNetworkMonitor, codec::decode_ios_notification};

const IOS_NOTIFICATIONS: &[&str] = &[
    "UIApplicationDidReceiveMemoryWarningNotification",
    "UIApplicationProtectedDataDidBecomeAvailable",
    "UIApplicationProtectedDataWillBecomeUnavailable",
    "UIApplicationDidEnterBackgroundNotification",
    "UIApplicationWillEnterForegroundNotification",
    "UIApplicationDidBecomeActiveNotification",
    "UIApplicationWillResignActiveNotification",
];

pub(super) struct Guard {
    tokens: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    _network: Option<AppleNetworkMonitor>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.tokens.is_empty() {
            return;
        }
        let center = NSNotificationCenter::defaultCenter();
        for token in self.tokens.drain(..) {
            unsafe {
                let observer = &*Retained::as_ptr(&token).cast::<AnyObject>();
                center.removeObserver(observer);
            }
        }
    }
}

pub(super) fn install(emit: Arc<dyn Fn(PlatformSignal) + Send + Sync>) -> Guard {
    let mut tokens = Vec::with_capacity(IOS_NOTIFICATIONS.len());
    let center = NSNotificationCenter::defaultCenter();
    let queue = NSOperationQueue::mainQueue();
    for name_str in IOS_NOTIFICATIONS {
        let Some(signal) = decode_ios_notification(name_str) else {
            continue;
        };
        let name = NSString::from_str(name_str);
        let emit = Arc::clone(&emit);
        let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
            emit(signal);
        });
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(&name),
                None,
                Some(&queue),
                &block,
            )
        };
        tokens.push(token);
    }
    let network = AppleNetworkMonitor::start(emit);
    Guard {
        tokens,
        _network: network,
    }
}
