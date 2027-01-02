//! Platform remote push notification adapter (iOS APNs, Android FCM).
//!
//! All `objc2`, `nsh_platform_ios`, `nsh_platform_apple`, `nsh_android`, and
//! `jni` interactions stay inside this `platform/` seam. Events originating on
//! UIKit, JNI, or background threads are buffered in a lock-protected queue and
//! bridged onto the NSH reactive executor via `tokio::sync::Notify` so UI
//! signals are never touched off-thread.

#[cfg(test)]
use std::cell::RefCell;
use std::{
    cell::Cell,
    collections::VecDeque,
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use morino_api::BackendId;
use morino_domain::notification::{NotificationId, PushPlatform};
use morino_relay::push::ApnsEnvironment;
use nsh_core::prelude::{Owner, Signal, signal, spawn, untracked};
use tokio::sync::Notify;

/// Event delivered by the OS remote push subsystem.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
pub(crate) enum RemotePushEvent {
    Token {
        platform: PushPlatform,
        token: String,
        environment: ApnsEnvironment,
    },
    Tap {
        backend: BackendId,
        notification_id: NotificationId,
    },
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    TokenError(String),
}

#[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
static HOOKS_INSTALLED: AtomicBool = AtomicBool::new(false);
static FOREGROUND_ACTIVE: AtomicBool = AtomicBool::new(true);
static EVENT_QUEUE: OnceLock<Mutex<VecDeque<RemotePushEvent>>> = OnceLock::new();
static EVENT_NOTIFY: OnceLock<Mutex<Option<Arc<Notify>>>> = OnceLock::new();

fn queue() -> &'static Mutex<VecDeque<RemotePushEvent>> {
    EVENT_QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn notify_slot() -> &'static Mutex<Option<Arc<Notify>>> {
    EVENT_NOTIFY.get_or_init(|| Mutex::new(None))
}

#[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
fn enqueue_global_event(event: RemotePushEvent) {
    if let Ok(mut q) = queue().lock() {
        q.push_back(event);
    }
    if let Ok(slot) = notify_slot().lock()
        && let Some(notify) = slot.as_ref()
    {
        notify.notify_one();
    }
}

fn drain_global_events() -> Vec<RemotePushEvent> {
    queue()
        .lock()
        .map(|mut q| q.drain(..).collect())
        .unwrap_or_default()
}

/// Extracts `aps-environment` from an Apple `embedded.mobileprovision` plist payload.
#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
pub(crate) fn parse_mobileprovision_aps_environment(bytes: &[u8]) -> Option<ApnsEnvironment> {
    const KEY: &[u8] = b"<key>aps-environment</key>";
    const OPEN: &[u8] = b"<string>";
    const CLOSE: &[u8] = b"</string>";
    let key_pos = bytes.windows(KEY.len()).position(|window| window == KEY)?;
    let after_key = &bytes[key_pos + KEY.len()..];
    let open_pos = after_key.windows(OPEN.len()).position(|window| window == OPEN)?;
    let value_start = &after_key[open_pos + OPEN.len()..];
    let close_pos = value_start
        .windows(CLOSE.len())
        .position(|window| window == CLOSE)?;
    let raw = std::str::from_utf8(&value_start[..close_pos]).ok()?.trim();
    match raw {
        "development" => Some(ApnsEnvironment::Sandbox),
        "production" => Some(ApnsEnvironment::Production),
        _ => None,
    }
}

/// Installs process-wide OS remote push delegates and observers.
///
/// Must be called on the main/UI thread before NSH selects its `AppDelegate`
/// class on iOS or handles launch intents on Android. Safe to call repeatedly.
#[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
pub(crate) fn install_process_hooks() {
    #[cfg(target_os = "ios")]
    {
        ios::install_hooks();
    }
    #[cfg(target_os = "android")]
    {
        android::install_hooks();
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        HOOKS_INSTALLED.store(true, Ordering::Release);
    }
}

#[cfg(target_os = "ios")]
mod ios {
    use nsh_platform_apple::notifications::{
        ForeignNotification, ForeignNotificationHandler, Presentation, set_foreign_handler,
    };
    use nsh_platform_ios::{ApplicationEvent, on_application_event};
    use objc2::MainThreadMarker;
    use objc2_foundation::{NSBundle, NSOperationQueue, NSString};
    use objc2_ui_kit::UIApplication;

    use super::{
        ApnsEnvironment, FOREGROUND_ACTIVE, HOOKS_INSTALLED, Ordering, PushPlatform,
        RemotePushEvent, enqueue_global_event, parse_mobileprovision_aps_environment,
    };

    struct IosForeignHandler;

    impl ForeignNotificationHandler for IosForeignHandler {
        fn presentation(&self, _notification: &ForeignNotification) -> Presentation {
            if FOREGROUND_ACTIVE.load(Ordering::Acquire) {
                Presentation::default()
                    .banner(false)
                    .list(false)
                    .sound(false)
                    .badge(false)
            } else {
                Presentation::default()
            }
        }

        fn pressed(&self, notification: &ForeignNotification) {
            if let Some((backend, notification_id)) =
                crate::notifications::push::parse_remote_push_tap(&notification.user_info)
            {
                enqueue_global_event(RemotePushEvent::Tap {
                    backend,
                    notification_id,
                });
            }
        }
    }

    pub(super) fn install_hooks() {
        if MainThreadMarker::new().is_none() {
            return;
        }
        if HOOKS_INSTALLED.swap(true, Ordering::AcqRel) {
            return;
        }
        on_application_event(|event| match event {
            ApplicationEvent::RegisteredForRemoteNotifications { device_token, .. } => {
                let token = morino_relay::auth::hex_encode(device_token);
                if !token.is_empty() {
                    enqueue_global_event(RemotePushEvent::Token {
                        platform: PushPlatform::Apns,
                        token,
                        environment: detect_apns_environment(),
                    });
                }
            }
            ApplicationEvent::FailedToRegisterForRemoteNotifications { error, .. } => {
                enqueue_global_event(RemotePushEvent::TokenError((*error).to_owned()));
            }
            ApplicationEvent::RemoteNotification { .. } => {}
            _ => {}
        });
        set_foreign_handler(IosForeignHandler);
    }

    fn detect_apns_environment() -> ApnsEnvironment {
        if let Ok(override_env) = std::env::var("MORINO_APNS_ENVIRONMENT") {
            match override_env.trim().to_ascii_lowercase().as_str() {
                "sandbox" | "development" => return ApnsEnvironment::Sandbox,
                "production" => return ApnsEnvironment::Production,
                _ => {}
            }
        }
        let name = NSString::from_str("embedded");
        let ext = NSString::from_str("mobileprovision");
        if let Some(path) = NSBundle::mainBundle().pathForResource_ofType(Some(&name), Some(&ext))
            && let Ok(bytes) = std::fs::read(path.to_string())
            && let Some(env) = parse_mobileprovision_aps_environment(&bytes)
        {
            return env;
        }
        if cfg!(debug_assertions) {
            ApnsEnvironment::Sandbox
        } else {
            ApnsEnvironment::Production
        }
    }

    pub(super) fn request_remote_notifications() {
        if let Some(mtm) = MainThreadMarker::new() {
            UIApplication::sharedApplication(mtm).registerForRemoteNotifications();
            return;
        }
        let block = block2::RcBlock::new(|| {
            if let Some(mtm) = MainThreadMarker::new() {
                UIApplication::sharedApplication(mtm).registerForRemoteNotifications();
            }
        });
        // SAFETY: `NSOperationQueue.mainQueue` runs blocks on the main UIKit thread.
        unsafe {
            NSOperationQueue::mainQueue().addOperationWithBlock(&block);
        }
    }
}

#[cfg(target_os = "android")]
mod android {
    use jni::{
        JNIEnv,
        objects::{JClass, JString},
    };
    use nsh_android::notifications::{
        ForeignNotification, ForeignNotificationHandler, set_foreign_handler,
    };

    use super::{
        ApnsEnvironment, HOOKS_INSTALLED, Ordering, PushPlatform, RemotePushEvent,
        enqueue_global_event,
    };

    struct AndroidForeignHandler;

    impl ForeignNotificationHandler for AndroidForeignHandler {
        fn pressed(&self, notification: &ForeignNotification) {
            if let Some((backend, notification_id)) =
                crate::notifications::push::parse_remote_push_tap(&notification.extras)
            {
                enqueue_global_event(RemotePushEvent::Tap {
                    backend,
                    notification_id,
                });
            }
        }
    }

    pub(super) fn install_hooks() {
        if HOOKS_INSTALLED.swap(true, Ordering::AcqRel) {
            return;
        }
        set_foreign_handler(AndroidForeignHandler);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_morino_mobile_MorinoPushBridge_nativeOnFcmToken(
        mut env: JNIEnv<'_>,
        _class: JClass<'_>,
        token: JString<'_>,
    ) {
        if token.is_null() {
            return;
        }
        if let Ok(raw) = env.get_string(&token) {
            let token = String::from(raw);
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                enqueue_global_event(RemotePushEvent::Token {
                    platform: PushPlatform::Fcm,
                    token: trimmed.to_owned(),
                    environment: ApnsEnvironment::Production,
                });
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PushPortMode {
    Platform,
    Noop,
    #[cfg(test)]
    Recording,
}

struct PushPortInner {
    mode: PushPortMode,
    owner: Option<Owner>,
    started: Cell<bool>,
    registered_requested: Cell<bool>,
    wake: Signal<u64>,
    #[cfg(test)]
    local_events: RefCell<VecDeque<RemotePushEvent>>,
    #[cfg(test)]
    registration_requests: Cell<usize>,
}

impl PushPortInner {
    fn spawn_owned(&self, future: impl std::future::Future<Output = ()> + 'static) {
        if let Some(owner) = self.owner.filter(|owner| owner.is_live()) {
            owner.run(move || {
                let _ = spawn(future);
            });
        } else {
            let _ = spawn(future);
        }
    }

    fn bump_wake(&self) {
        let wake = self.wake;
        untracked(|| wake.update(|n| *n = n.wrapping_add(1)));
    }
}

/// Host-neutral handle over the OS remote push adapter.
#[derive(Clone)]
pub(crate) struct RemotePushPort {
    inner: Rc<PushPortInner>,
}

impl RemotePushPort {
    pub(crate) fn platform() -> Self {
        Self {
            inner: Rc::new(PushPortInner {
                mode: PushPortMode::Platform,
                owner: Some(Owner::current()),
                started: Cell::new(false),
                registered_requested: Cell::new(false),
                wake: signal(0u64),
                #[cfg(test)]
                local_events: RefCell::new(VecDeque::new()),
                #[cfg(test)]
                registration_requests: Cell::new(0),
            }),
        }
    }

    pub(crate) fn noop() -> Self {
        Self {
            inner: Rc::new(PushPortInner {
                mode: PushPortMode::Noop,
                owner: None,
                started: Cell::new(false),
                registered_requested: Cell::new(false),
                wake: signal(0u64),
                #[cfg(test)]
                local_events: RefCell::new(VecDeque::new()),
                #[cfg(test)]
                registration_requests: Cell::new(0),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn recording() -> Self {
        Self {
            inner: Rc::new(PushPortInner {
                mode: PushPortMode::Recording,
                owner: None,
                started: Cell::new(false),
                registered_requested: Cell::new(false),
                wake: signal(0u64),
                local_events: RefCell::new(VecDeque::new()),
                registration_requests: Cell::new(0),
            }),
        }
    }

    pub(crate) fn wake_signal(&self) -> Signal<u64> {
        self.inner.wake
    }

    pub(crate) fn start(&self) {
        if self.inner.mode != PushPortMode::Platform || self.inner.started.replace(true) {
            return;
        }
        let notify = Arc::new(Notify::new());
        if let Ok(mut slot) = notify_slot().lock() {
            *slot = Some(Arc::clone(&notify));
        }
        let has_buffered = queue().lock().is_ok_and(|q| !q.is_empty());
        if has_buffered {
            self.inner.bump_wake();
        }
        let inner = Rc::clone(&self.inner);
        self.inner.spawn_owned(async move {
            loop {
                notify.notified().await;
                inner.bump_wake();
            }
        });
    }

    pub(crate) fn set_foreground_active(&self, active: bool) {
        FOREGROUND_ACTIVE.store(active, Ordering::Release);
    }

    pub(crate) fn ensure_registered(&self) {
        if self.inner.registered_requested.replace(true) {
            return;
        }
        #[cfg(test)]
        if self.inner.mode == PushPortMode::Recording {
            self.inner
                .registration_requests
                .set(self.inner.registration_requests.get().saturating_add(1));
            return;
        }
        if self.inner.mode == PushPortMode::Platform {
            #[cfg(target_os = "ios")]
            ios::request_remote_notifications();
        }
    }

    pub(crate) fn mark_unregistered(&self) {
        self.inner.registered_requested.set(false);
    }

    pub(crate) fn take_events(&self) -> Vec<RemotePushEvent> {
        #[cfg(test)]
        if self.inner.mode == PushPortMode::Recording {
            return self.inner.local_events.borrow_mut().drain(..).collect();
        }
        if self.inner.mode == PushPortMode::Platform {
            return drain_global_events();
        }
        Vec::new()
    }

    #[cfg(test)]
    pub(crate) fn inject_event(&self, event: RemotePushEvent) {
        self.inner.local_events.borrow_mut().push_back(event);
    }

    #[cfg(test)]
    pub(crate) fn registration_requests(&self) -> usize {
        self.inner.registration_requests.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_aps_environment_from_mobileprovision_bytes() {
        let dev = b"binary-header<key>aps-environment</key>\n\t<string>development</string>tail";
        assert_eq!(
            parse_mobileprovision_aps_environment(dev),
            Some(ApnsEnvironment::Sandbox)
        );
        let prod = b"header<key>aps-environment</key><string>production</string>tail";
        assert_eq!(
            parse_mobileprovision_aps_environment(prod),
            Some(ApnsEnvironment::Production)
        );
        assert_eq!(parse_mobileprovision_aps_environment(b"<plist></plist>"), None);
    }

    #[test]
    fn recording_push_port_tracks_idempotent_registration_and_events() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let port = RemotePushPort::recording();
        port.ensure_registered();
        port.ensure_registered();
        assert_eq!(port.registration_requests(), 1);
        port.mark_unregistered();
        port.ensure_registered();
        assert_eq!(port.registration_requests(), 2);

        let backend = BackendId::parse("b1").unwrap();
        let nid = NotificationId::parse("n-1").unwrap();
        port.inject_event(RemotePushEvent::Tap {
            backend: backend.clone(),
            notification_id: nid.clone(),
        });
        assert_eq!(
            port.take_events(),
            vec![RemotePushEvent::Tap {
                backend,
                notification_id: nid,
            }]
        );
        assert!(port.take_events().is_empty());
    }
}
