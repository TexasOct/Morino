//! Host-neutral OS notification port backed by `nsh_core::notifications`.
//!
//! Never overwrites `UNUserNotificationCenter.currentNotificationCenter().delegate`.
//! On macOS, checks `NSBundle.mainBundle().bundleIdentifier()` once so bare dev
//! binaries report `NotifierAvailability::NeedsBundle` and skip OS notification,
//! permission, and badge calls cleanly instead of failing or crashing.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use morino_api::BackendId;
use morino_domain::notification::NotificationId;
use nsh_core::{
    notifications::{Notification, NotificationPermission},
    prelude::{
        Owner, Signal, close_notification, next_notification_press, notification_permission,
        request_notification_permission, set_badge, show_notification, signal, spawn, untracked,
    },
};

const AUTHORITATIVE_PREFIX: &str = "morino:";
#[deprecated(
    note = "DEPRECATED(notifications-legacy): legacy OS notification id prefix for daemons without notifications.v1"
)]
const LEGACY_PREFIX: &str = "morino-notice-";

/// Live OS notification availability reported by the platform adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotifierAvailability {
    Unsupported,
    NeedsBundle,
    NotDetermined,
    Denied,
    Authorized,
}

impl NotifierAvailability {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::NeedsBundle => "needs_bundle",
            Self::NotDetermined => "not_determined",
            Self::Denied => "denied",
            Self::Authorized => "authorized",
        }
    }
}

impl From<NotificationPermission> for NotifierAvailability {
    fn from(permission: NotificationPermission) -> Self {
        match permission {
            NotificationPermission::Default => Self::NotDetermined,
            NotificationPermission::Granted => Self::Authorized,
            NotificationPermission::Denied => Self::Denied,
            NotificationPermission::Unavailable => Self::Unsupported,
        }
    }
}

/// Stable OS notification identifier namespaced per backend.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SystemNotificationId(String);

/// Parsed identifier returned when the user activates an OS notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedSystemNotificationId {
    Authoritative {
        backend: BackendId,
        id: NotificationId,
    },
    #[deprecated(
        note = "DEPRECATED(notifications-legacy): legacy OS notification id for daemons without notifications.v1"
    )]
    Legacy(u64),
}

impl SystemNotificationId {
    pub(crate) fn authoritative(backend: &BackendId, id: &NotificationId) -> Self {
        Self(format!("{AUTHORITATIVE_PREFIX}{}:{id}", backend.as_str()))
    }

    #[deprecated(
        note = "DEPRECATED(notifications-legacy): legacy OS notification id for daemons without notifications.v1"
    )]
    #[allow(deprecated)]
    pub(crate) fn legacy(id: u64) -> Self {
        Self(format!("{LEGACY_PREFIX}{id}"))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn into_string(self) -> String {
        self.0
    }

    pub(crate) fn parse(raw: &str) -> Option<ParsedSystemNotificationId> {
        if let Some(rest) = raw.strip_prefix(AUTHORITATIVE_PREFIX) {
            let (backend_str, id_str) = rest.split_once(':')?;
            let backend = BackendId::parse(backend_str).ok()?;
            let id = NotificationId::parse(id_str).ok()?;
            return Some(ParsedSystemNotificationId::Authoritative { backend, id });
        }
        #[allow(deprecated)]
        {
            let legacy = raw.strip_prefix(LEGACY_PREFIX)?.parse::<u64>().ok()?;
            Some(ParsedSystemNotificationId::Legacy(legacy))
        }
    }
}

/// Request sent to the platform notification adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SystemNotificationRequest {
    pub(crate) id: SystemNotificationId,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) sound: bool,
}

#[cfg(target_os = "macos")]
fn has_app_bundle() -> bool {
    use std::sync::OnceLock;
    static HAS_BUNDLE: OnceLock<bool> = OnceLock::new();
    *HAS_BUNDLE.get_or_init(|| {
        objc2_foundation::NSBundle::mainBundle()
            .bundleIdentifier()
            .is_some()
    })
}

#[cfg(not(target_os = "macos"))]
fn has_app_bundle() -> bool {
    true
}

/// Opens the platform notification settings pane without blocking the caller.
pub(crate) fn open_system_settings() {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.Notifications-Settings.extension")
            .spawn();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NotifierMode {
    Nsh,
    Noop,
    #[cfg(test)]
    Recording,
}

struct NotifierInner {
    mode: NotifierMode,
    owner: Option<Owner>,
    started: Cell<bool>,
    auth_in_flight: Cell<bool>,
    availability: Cell<NotifierAvailability>,
    responses: RefCell<VecDeque<String>>,
    wake: Signal<u64>,
    #[cfg(test)]
    presented: RefCell<Vec<SystemNotificationRequest>>,
    #[cfg(test)]
    withdrawn: RefCell<Vec<String>>,
    #[cfg(test)]
    badge: Cell<Option<usize>>,
    #[cfg(test)]
    auth_requests: Cell<usize>,
}

struct AuthInFlightGuard(Rc<NotifierInner>);

impl Drop for AuthInFlightGuard {
    fn drop(&mut self) {
        self.0.auth_in_flight.set(false);
    }
}

impl NotifierInner {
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

#[derive(Clone)]
pub(crate) struct SystemNotifier {
    inner: Rc<NotifierInner>,
}

impl SystemNotifier {
    pub(crate) fn nsh() -> Self {
        let initial = if has_app_bundle() {
            NotifierAvailability::NotDetermined
        } else {
            NotifierAvailability::NeedsBundle
        };
        Self {
            inner: Rc::new(NotifierInner {
                mode: NotifierMode::Nsh,
                owner: Some(Owner::current()),
                started: Cell::new(false),
                auth_in_flight: Cell::new(false),
                availability: Cell::new(initial),
                responses: RefCell::new(VecDeque::new()),
                wake: signal(0u64),
                #[cfg(test)]
                presented: RefCell::new(Vec::new()),
                #[cfg(test)]
                withdrawn: RefCell::new(Vec::new()),
                #[cfg(test)]
                badge: Cell::new(None),
                #[cfg(test)]
                auth_requests: Cell::new(0),
            }),
        }
    }

    pub(crate) fn noop() -> Self {
        Self {
            inner: Rc::new(NotifierInner {
                mode: NotifierMode::Noop,
                owner: None,
                started: Cell::new(false),
                auth_in_flight: Cell::new(false),
                availability: Cell::new(NotifierAvailability::Unsupported),
                responses: RefCell::new(VecDeque::new()),
                wake: signal(0u64),
                #[cfg(test)]
                presented: RefCell::new(Vec::new()),
                #[cfg(test)]
                withdrawn: RefCell::new(Vec::new()),
                #[cfg(test)]
                badge: Cell::new(None),
                #[cfg(test)]
                auth_requests: Cell::new(0),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn recording(initial: NotifierAvailability) -> Self {
        Self {
            inner: Rc::new(NotifierInner {
                mode: NotifierMode::Recording,
                owner: None,
                started: Cell::new(false),
                auth_in_flight: Cell::new(false),
                availability: Cell::new(initial),
                responses: RefCell::new(VecDeque::new()),
                wake: signal(0u64),
                presented: RefCell::new(Vec::new()),
                withdrawn: RefCell::new(Vec::new()),
                badge: Cell::new(None),
                auth_requests: Cell::new(0),
            }),
        }
    }

    pub(crate) fn wake_signal(&self) -> Signal<u64> {
        self.inner.wake
    }

    pub(crate) fn availability(&self) -> NotifierAvailability {
        self.inner.availability.get()
    }

    pub(crate) fn start(&self) {
        if self.inner.mode != NotifierMode::Nsh || self.inner.started.replace(true) {
            return;
        }
        if !has_app_bundle() {
            self.inner.availability.set(NotifierAvailability::NeedsBundle);
            self.inner.bump_wake();
            return;
        }
        let inner_perm = Rc::clone(&self.inner);
        self.inner.spawn_owned(async move {
            let permission = notification_permission().await;
            inner_perm.availability.set(permission.into());
            inner_perm.bump_wake();
        });
        let inner_press = Rc::clone(&self.inner);
        self.inner.spawn_owned(async move {
            loop {
                let pressed_id = next_notification_press().await.id;
                if pressed_id.is_empty() {
                    continue;
                }
                inner_press.responses.borrow_mut().push_back(pressed_id);
                inner_press.bump_wake();
            }
        });
    }

    pub(crate) fn refresh_availability(&self) {
        if self.inner.mode != NotifierMode::Nsh || !has_app_bundle() {
            return;
        }
        let inner = Rc::clone(&self.inner);
        self.inner.spawn_owned(async move {
            let permission = notification_permission().await;
            let mapped: NotifierAvailability = permission.into();
            if inner.availability.replace(mapped) != mapped {
                inner.bump_wake();
            }
        });
    }

    pub(crate) fn request_permission(&self) {
        #[cfg(test)]
        if self.inner.mode == NotifierMode::Recording {
            self.inner
                .auth_requests
                .set(self.inner.auth_requests.get().saturating_add(1));
            return;
        }
        if self.inner.mode != NotifierMode::Nsh
            || !has_app_bundle()
            || self.inner.auth_in_flight.replace(true)
        {
            return;
        }
        let inner = Rc::clone(&self.inner);
        self.inner.spawn_owned(async move {
            let _guard = AuthInFlightGuard(Rc::clone(&inner));
            let permission = request_notification_permission().await;
            inner.availability.set(permission.into());
            inner.bump_wake();
        });
    }

    pub(crate) fn present(&self, request: SystemNotificationRequest) {
        #[cfg(test)]
        if self.inner.mode == NotifierMode::Recording {
            self.inner.presented.borrow_mut().push(request);
            return;
        }
        if self.inner.mode != NotifierMode::Nsh || !has_app_bundle() {
            return;
        }
        let mut notification =
            Notification::new(request.id.into_string(), request.title, request.body);
        notification.silent = !request.sound;
        let inner = Rc::clone(&self.inner);
        self.inner.spawn_owned(async move {
            let shown = show_notification(notification).await;
            if !shown {
                let permission = notification_permission().await;
                inner.availability.set(permission.into());
                inner.bump_wake();
            }
        });
    }

    pub(crate) fn withdraw(&self, ids: &[SystemNotificationId]) {
        #[cfg(test)]
        if self.inner.mode == NotifierMode::Recording {
            for id in ids {
                self.inner.withdrawn.borrow_mut().push(id.as_str().to_owned());
            }
            return;
        }
        if self.inner.mode == NotifierMode::Nsh && has_app_bundle() {
            for id in ids {
                close_notification(id.as_str());
            }
        }
    }

    pub(crate) fn set_badge(&self, count: usize) {
        #[cfg(test)]
        if self.inner.mode == NotifierMode::Recording {
            self.inner.badge.set(Some(count));
            return;
        }
        if self.inner.mode == NotifierMode::Nsh && has_app_bundle() {
            set_badge(u32::try_from(count).unwrap_or(u32::MAX));
        }
    }

    pub(crate) fn take_responses(&self) -> Vec<String> {
        self.inner.responses.borrow_mut().drain(..).collect()
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn set_availability(&self, availability: NotifierAvailability) {
        self.inner.availability.set(availability);
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn inject_press(&self, id: &str) {
        self.inner.responses.borrow_mut().push_back(id.to_owned());
    }

    #[cfg(test)]
    pub(crate) fn presented(&self) -> Vec<SystemNotificationRequest> {
        self.inner.presented.borrow().clone()
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn withdrawn(&self) -> Vec<String> {
        self.inner.withdrawn.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn badge(&self) -> Option<usize> {
        self.inner.badge.get()
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn auth_requests(&self) -> usize {
        self.inner.auth_requests.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(deprecated)]
    #[test]
    fn system_notification_id_roundtrips_authoritative_and_legacy() {
        let backend = BackendId::parse("local-b1").unwrap();
        let nid = NotificationId::parse("n-42").unwrap();
        let auth_id = SystemNotificationId::authoritative(&backend, &nid);
        assert_eq!(auth_id.as_str(), "morino:local-b1:n-42");
        assert_eq!(
            SystemNotificationId::parse(auth_id.as_str()),
            Some(ParsedSystemNotificationId::Authoritative {
                backend,
                id: nid,
            })
        );

        let legacy_id = SystemNotificationId::legacy(7);
        assert_eq!(legacy_id.as_str(), "morino-notice-7");
        assert_eq!(
            SystemNotificationId::parse(legacy_id.as_str()),
            Some(ParsedSystemNotificationId::Legacy(7))
        );
        assert_eq!(SystemNotificationId::parse("unknown"), None);
    }

    #[test]
    fn spawn_owned_preserves_pending_task_across_effect_reruns() {
        use nsh_core::element::{Accessible, Interactive, ParentElement};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        use std::task::Poll;

        struct GateState {
            open: bool,
            wakers: Vec<std::task::Waker>,
        }

        struct Gate(Arc<std::sync::Mutex<GateState>>);

        impl std::future::Future for Gate {
            type Output = ();

            fn poll(
                self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
            ) -> Poll<()> {
                let mut state = self.0.lock().unwrap();
                if state.open {
                    Poll::Ready(())
                } else {
                    state.wakers.push(cx.waker().clone());
                    Poll::Pending
                }
            }
        }

        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        thread_local! {
            static STATE: RefCell<Option<(
                Arc<std::sync::Mutex<GateState>>,
                Arc<AtomicBool>,
                Arc<AtomicBool>,
                Arc<AtomicBool>,
                Arc<AtomicBool>,
            )>> = const { RefCell::new(None) };
        }

        #[nsh_core::prelude::component]
        fn Probe() -> impl nsh_core::prelude::IntoElement {
            let notifier = SystemNotifier::nsh();
            let tick = signal(0u64);
            let gate_state = Arc::new(std::sync::Mutex::new(GateState {
                open: false,
                wakers: Vec::new(),
            }));
            let owned_dropped = Arc::new(AtomicBool::new(false));
            let owned_done = Arc::new(AtomicBool::new(false));
            let effect_dropped = Arc::new(AtomicBool::new(false));
            let effect_done = Arc::new(AtomicBool::new(false));
            let spawned_once = Rc::new(Cell::new(false));

            let gate_for_effect = gate_state.clone();
            let od = owned_dropped.clone();
            let odone = owned_done.clone();
            let ed = effect_dropped.clone();
            let edone = effect_done.clone();
            let inner = Rc::clone(&notifier.inner);
            nsh_core::prelude::effect(move || {
                let _ = tick.get();
                if spawned_once.replace(true) {
                    return;
                }
                let g1 = gate_for_effect.clone();
                let d1 = od.clone();
                let done1 = odone.clone();
                inner.spawn_owned(async move {
                    let _drop = DropFlag(d1);
                    Gate(g1).await;
                    done1.store(true, Ordering::SeqCst);
                });

                let g2 = gate_for_effect.clone();
                let d2 = ed.clone();
                let done2 = edone.clone();
                let _ = spawn(async move {
                    let _drop = DropFlag(d2);
                    Gate(g2).await;
                    done2.store(true, Ordering::SeqCst);
                });
            });

            STATE.with(|slot| {
                *slot.borrow_mut() = Some((
                    gate_state,
                    owned_dropped,
                    owned_done,
                    effect_dropped,
                    effect_done,
                ));
            });
            nsh_core::prelude::view().child(
                morino_ui_kit::style::action()
                    .label("bump")
                    .on_press(move || tick.update(|v| *v += 1)),
            )
        }

        let mut app = crate::harness::Harness::new(
            &nsh_core::element::Root::new::<Probe>(|| ()),
            200.0,
            100.0,
        );
        app.settle();
        let (gate, owned_dropped, owned_done, effect_dropped, effect_done) =
            STATE.with(|slot| slot.borrow().clone().unwrap());
        assert!(!owned_dropped.load(Ordering::SeqCst));
        assert!(!effect_dropped.load(Ordering::SeqCst));

        app.press("bump");
        app.settle();
        assert!(
            effect_dropped.load(Ordering::SeqCst),
            "plain spawn inside effect cancels on rerun"
        );
        assert!(
            !owned_dropped.load(Ordering::SeqCst),
            "spawn_owned must survive effect rerun"
        );

        {
            let mut state = gate.lock().unwrap();
            state.open = true;
            for waker in state.wakers.drain(..) {
                waker.wake();
            }
        }
        app.settle();
        assert!(owned_done.load(Ordering::SeqCst));
        assert!(!effect_done.load(Ordering::SeqCst));
        STATE.with(|slot| *slot.borrow_mut() = None);
    }
}
