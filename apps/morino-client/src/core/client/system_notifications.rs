//! Host-owned system notification engine backed by NSH's cross-platform
//! notifications API and the plugin-agnostic `SystemNotificationHandle`.
//!
//! There is intentionally no in-app notification inbox/panel: plugins enqueue
//! typed intents into `ServiceContainer`, and this module owns OS permission,
//! suppression when the target is already visible, withdrawal on resolution,
//! badge sync, and click-to-open target routing.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use morino_api::{BackendId, WorkspaceKey};
use morino_i18n::{I18n, message::UiText};
use morino_plugin_sdk::contracts::ActionKind;
use morino_ui_surface::plugin::{
    MemberInventorySnapshot, MemberSummariesCache, NotificationKind, NotificationLevel,
    NotificationTarget, ResourceKey, SystemNotificationCommand, SystemNotificationHandle,
};
use morino_ui_workspace::snapshot::{MemberFeedState, Snapshot};
use nsh_core::{
    notifications::{Notification, NotificationPermission},
    prelude::{
        Owner, Signal, close_notification, effect, next_notification_press,
        notification_permission, request_notification_permission, set_badge, show_notification,
        signal, spawn, untracked,
    },
};
use serde_json::json;

use super::{ClientLink, HostUiSignals};
use crate::core::surface::SurfaceCore;

const SYSTEM_ID_PREFIX: &str = "morino-notice-";
const MAX_RECORDS: usize = 256;
const PENDING_ACTIVATION_TTL: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SystemAuthorization {
    NotDetermined,
    Authorized,
    Denied,
    Unavailable,
}

impl From<NotificationPermission> for SystemAuthorization {
    fn from(permission: NotificationPermission) -> Self {
        match permission {
            NotificationPermission::Default => Self::NotDetermined,
            NotificationPermission::Granted => Self::Authorized,
            NotificationPermission::Denied => Self::Denied,
            NotificationPermission::Unavailable => Self::Unavailable,
        }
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
    authorization: Cell<SystemAuthorization>,
    responses: RefCell<VecDeque<String>>,
    wake: Signal<u64>,
    #[cfg(test)]
    presented: RefCell<Vec<Notification>>,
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
        Self {
            inner: Rc::new(NotifierInner {
                mode: NotifierMode::Nsh,
                owner: Some(Owner::current()),
                started: Cell::new(false),
                auth_in_flight: Cell::new(false),
                authorization: Cell::new(SystemAuthorization::NotDetermined),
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
                authorization: Cell::new(SystemAuthorization::Unavailable),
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
    pub(crate) fn recording(initial_auth: SystemAuthorization) -> Self {
        Self {
            inner: Rc::new(NotifierInner {
                mode: NotifierMode::Recording,
                owner: None,
                started: Cell::new(false),
                auth_in_flight: Cell::new(false),
                authorization: Cell::new(initial_auth),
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

    pub(crate) fn authorization(&self) -> SystemAuthorization {
        self.inner.authorization.get()
    }

    pub(crate) fn start(&self) {
        if self.inner.mode != NotifierMode::Nsh || self.inner.started.replace(true) {
            return;
        }
        let inner_perm = Rc::clone(&self.inner);
        self.inner.spawn_owned(async move {
            let permission = notification_permission().await;
            let mapped: SystemAuthorization = permission.into();
            inner_perm.authorization.set(mapped);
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

    pub(crate) fn request_authorization(&self) {
        #[cfg(test)]
        if self.inner.mode == NotifierMode::Recording {
            self.inner
                .auth_requests
                .set(self.inner.auth_requests.get().saturating_add(1));
            return;
        }
        if self.inner.mode != NotifierMode::Nsh || self.inner.auth_in_flight.replace(true) {
            return;
        }
        let inner = Rc::clone(&self.inner);
        self.inner.spawn_owned(async move {
            let _guard = AuthInFlightGuard(Rc::clone(&inner));
            let permission = request_notification_permission().await;
            let mapped: SystemAuthorization = permission.into();
            inner.authorization.set(mapped);
            inner.bump_wake();
        });
    }

    pub(crate) fn present(&self, notification: Notification) {
        #[cfg(test)]
        if self.inner.mode == NotifierMode::Recording {
            self.inner.presented.borrow_mut().push(notification);
            return;
        }
        if self.inner.mode != NotifierMode::Nsh {
            return;
        }
        let inner = Rc::clone(&self.inner);
        self.inner.spawn_owned(async move {
            let shown = show_notification(notification).await;
            if !shown {
                let permission = notification_permission().await;
                let mapped: SystemAuthorization = permission.into();
                inner.authorization.set(mapped);
                inner.bump_wake();
            }
        });
    }

    pub(crate) fn withdraw(&self, id: &str) {
        #[cfg(test)]
        if self.inner.mode == NotifierMode::Recording {
            self.inner.withdrawn.borrow_mut().push(id.to_owned());
            return;
        }
        if self.inner.mode == NotifierMode::Nsh {
            close_notification(id);
        }
    }

    pub(crate) fn set_badge(&self, count: usize) {
        #[cfg(test)]
        if self.inner.mode == NotifierMode::Recording {
            self.inner.badge.set(Some(count));
            return;
        }
        if self.inner.mode == NotifierMode::Nsh {
            set_badge(u32::try_from(count).unwrap_or(u32::MAX));
        }
    }

    pub(crate) fn take_responses(&self) -> Vec<String> {
        self.inner.responses.borrow_mut().drain(..).collect()
    }

    #[cfg(test)]
    pub(crate) fn set_authorization(&self, auth: SystemAuthorization) {
        self.inner.authorization.set(auth);
    }

    #[cfg(test)]
    pub(crate) fn inject_press(&self, id: &str) {
        self.inner.responses.borrow_mut().push_back(id.to_owned());
    }

    #[cfg(test)]
    pub(crate) fn presented(&self) -> Vec<Notification> {
        self.inner.presented.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn withdrawn(&self) -> Vec<String> {
        self.inner.withdrawn.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn badge(&self) -> Option<usize> {
        self.inner.badge.get()
    }

    #[cfg(test)]
    pub(crate) fn auth_requests(&self) -> usize {
        self.inner.auth_requests.get()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DeliveryContext {
    pub app_foreground: bool,
    pub active_workspace: Option<WorkspaceKey>,
    pub visible_resources: HashSet<ResourceKey>,
}

impl DeliveryContext {
    pub(crate) fn target_visible(&self, target: &NotificationTarget) -> bool {
        if !self.app_foreground {
            return false;
        }
        match target {
            NotificationTarget::Workspace { workspace } => {
                self.active_workspace.as_ref() == Some(workspace)
            }
            NotificationTarget::Panel {
                workspace,
                resource,
            } => {
                self.active_workspace.as_ref() == Some(workspace)
                    && self.visible_resources.contains(resource)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActivationAction {
    ActivateApp,
    SwitchWorkspace(String),
    OpenPanel { kind: String, resource: String },
}

#[derive(Clone, Debug)]
struct NotificationRecord {
    id: u64,
    title: UiText,
    body: UiText,
    #[allow(dead_code)]
    level: NotificationLevel,
    #[allow(dead_code)]
    kind: NotificationKind,
    target: NotificationTarget,
    read: bool,
    resolved: bool,
}

#[derive(Default)]
struct CenterState {
    next_id: u64,
    records: Vec<NotificationRecord>,
    index: HashMap<(String, String), u64>,
    delivered_os: HashMap<u64, String>,
    pending_delivery: VecDeque<u64>,
    auth_requested: bool,
    last_badge: Option<usize>,
    pending_activation: Option<(NotificationTarget, Instant)>,
}

impl CenterState {
    fn prune_if_needed(&mut self) {
        if self.records.len() <= MAX_RECORDS {
            return;
        }
        let excess = self.records.len() - MAX_RECORDS;
        let mut removed = 0usize;
        let mut removed_ids = HashSet::new();
        self.records.retain(|record| {
            if removed < excess && (record.resolved || record.read) {
                removed += 1;
                removed_ids.insert(record.id);
                false
            } else {
                true
            }
        });
        if !removed_ids.is_empty() {
            self.index.retain(|_, id| !removed_ids.contains(id));
            self.delivered_os.retain(|id, _| !removed_ids.contains(id));
            self.pending_delivery.retain(|id| !removed_ids.contains(id));
        }
    }
}

#[derive(Clone)]
pub(crate) struct SystemNotificationCenter {
    state: Rc<RefCell<CenterState>>,
    notifier: SystemNotifier,
}

impl SystemNotificationCenter {
    pub(crate) fn new(notifier: SystemNotifier) -> Self {
        Self {
            state: Rc::new(RefCell::new(CenterState::default())),
            notifier,
        }
    }

    pub(crate) fn start_system(&self) {
        self.notifier.start();
    }

    pub(crate) fn notifier_wake(&self) -> Signal<u64> {
        self.notifier.wake_signal()
    }

    pub(crate) fn sync(
        &self,
        handle: &SystemNotificationHandle,
        context: &DeliveryContext,
        locale: &Rc<RefCell<I18n>>,
    ) -> Vec<ActivationAction> {
        let mut actions = Vec::new();
        let mut to_withdraw = Vec::new();
        let commands = handle.drain();
        let responses = self.notifier.take_responses();
        let auth = self.notifier.authorization();
        let now = Instant::now();

        let mut state = self.state.borrow_mut();

        for command in commands {
            match command {
                SystemNotificationCommand::Raise(intent) => {
                    let key = (intent.plugin_id.clone(), intent.dedupe_key.clone());
                    if state.index.contains_key(&key) {
                        continue;
                    }
                    state.next_id = state.next_id.wrapping_add(1).max(1);
                    let id = state.next_id;
                    let read = context.target_visible(&intent.target);
                    state.index.insert(key, id);
                    state.records.push(NotificationRecord {
                        id,
                        title: intent.title,
                        body: intent.body,
                        level: intent.level,
                        kind: intent.kind,
                        target: intent.target,
                        read,
                        resolved: false,
                    });
                    if !read {
                        state.pending_delivery.push_back(id);
                    }
                }
                SystemNotificationCommand::Resolve {
                    plugin_id,
                    dedupe_key,
                } => {
                    let key = (plugin_id, dedupe_key);
                    if let Some(&id) = state.index.get(&key) {
                        if let Some(record) = state.records.iter_mut().find(|r| r.id == id) {
                            record.resolved = true;
                            record.read = true;
                        }
                        state
                            .pending_delivery
                            .retain(|pending_id| *pending_id != id);
                        if let Some(system_id) = state.delivered_os.remove(&id) {
                            to_withdraw.push(system_id);
                        }
                    }
                }
            }
        }

        let mut became_visible = Vec::new();
        for record in &mut state.records {
            if !record.read && context.target_visible(&record.target) {
                record.read = true;
                became_visible.push(record.id);
            }
        }
        for id in became_visible {
            state
                .pending_delivery
                .retain(|pending_id| *pending_id != id);
            if let Some(system_id) = state.delivered_os.remove(&id) {
                to_withdraw.push(system_id);
            }
        }

        for pressed_id in responses {
            actions.push(ActivationAction::ActivateApp);
            let Some(id_str) = pressed_id.strip_prefix(SYSTEM_ID_PREFIX) else {
                continue;
            };
            let Ok(id) = id_str.parse::<u64>() else {
                continue;
            };
            let target = state
                .records
                .iter_mut()
                .find(|record| record.id == id)
                .map(|record| {
                    record.read = true;
                    record.target.clone()
                });
            state
                .pending_delivery
                .retain(|pending_id| *pending_id != id);
            if let Some(system_id) = state.delivered_os.remove(&id) {
                to_withdraw.push(system_id);
            }
            if let Some(target) = target {
                route_target(&mut state, context, target, now, &mut actions);
            }
        }

        if let Some((target, created_at)) = state.pending_activation.clone() {
            if now.saturating_duration_since(created_at) > PENDING_ACTIVATION_TTL {
                state.pending_activation = None;
            } else if context.active_workspace.as_ref() == Some(target.workspace()) {
                state.pending_activation = None;
                if let NotificationTarget::Panel { resource, .. } = target {
                    actions.push(ActivationAction::OpenPanel {
                        kind: resource.kind.to_owned(),
                        resource: resource.to_string(),
                    });
                }
            }
        }

        let mut to_present = Vec::new();
        let mut retry = VecDeque::new();
        let mut request_auth = false;
        while let Some(id) = state.pending_delivery.pop_front() {
            let Some(record) = state.records.iter().find(|r| r.id == id) else {
                continue;
            };
            if record.read || record.resolved {
                continue;
            }
            match auth {
                SystemAuthorization::Authorized => {
                    let (title, body) = match locale.try_borrow_mut() {
                        Ok(mut i18n) => (i18n.render(&record.title), i18n.render(&record.body)),
                        Err(_) => continue,
                    };
                    let system_id = format!("{SYSTEM_ID_PREFIX}{id}");
                    state.delivered_os.insert(id, system_id.clone());
                    to_present.push(Notification::new(system_id, title, body));
                }
                SystemAuthorization::NotDetermined => {
                    if !state.auth_requested {
                        state.auth_requested = true;
                        request_auth = true;
                    }
                    retry.push_back(id);
                }
                SystemAuthorization::Denied | SystemAuthorization::Unavailable => {}
            }
        }
        state.pending_delivery = retry;
        state.prune_if_needed();

        let unread = state
            .records
            .iter()
            .filter(|record| !record.read && !record.resolved)
            .count();
        let badge_update = if state.last_badge != Some(unread) {
            state.last_badge = Some(unread);
            Some(unread)
        } else {
            None
        };
        drop(state);

        for system_id in to_withdraw {
            self.notifier.withdraw(&system_id);
        }
        if request_auth {
            self.notifier.request_authorization();
        }
        for notification in to_present {
            self.notifier.present(notification);
        }
        if let Some(count) = badge_update {
            self.notifier.set_badge(count);
        }

        actions
    }
}

fn route_target(
    state: &mut CenterState,
    context: &DeliveryContext,
    target: NotificationTarget,
    now: Instant,
    actions: &mut Vec<ActivationAction>,
) {
    match target {
        NotificationTarget::Workspace { workspace } => {
            if context.active_workspace.as_ref() != Some(&workspace)
                && let Ok(key) = serde_json::to_string(&workspace)
            {
                actions.push(ActivationAction::SwitchWorkspace(key));
            }
        }
        NotificationTarget::Panel {
            workspace,
            resource,
        } => {
            if context.active_workspace.as_ref() == Some(&workspace) {
                actions.push(ActivationAction::OpenPanel {
                    kind: resource.kind.to_owned(),
                    resource: resource.to_string(),
                });
            } else if let Ok(key) = serde_json::to_string(&workspace) {
                state.pending_activation = Some((
                    NotificationTarget::Panel {
                        workspace,
                        resource,
                    },
                    now,
                ));
                actions.push(ActivationAction::SwitchWorkspace(key));
            }
        }
    }
}

fn project_member_inventory(snapshot: &Snapshot) -> MemberInventorySnapshot {
    let mut live_backends: HashSet<BackendId> = HashSet::new();
    let mut service_epochs: HashMap<BackendId, u128> = HashMap::new();
    for daemon in &snapshot.daemons {
        if daemon.connected
            && let Some(service) = &daemon.service
        {
            service_epochs.insert(service.backend.clone(), service.epoch);
            if daemon.member_feed == MemberFeedState::Live {
                live_backends.insert(service.backend.clone());
            }
        }
    }
    if snapshot.daemons.is_empty() && snapshot.connected {
        if let Some(service) = snapshot
            .registry_service
            .as_ref()
            .or(snapshot.service.as_ref())
        {
            service_epochs.insert(service.backend.clone(), service.epoch);
            if !snapshot.member_summaries.is_empty() {
                live_backends.insert(service.backend.clone());
            }
        }
    }
    let workspace_titles: HashMap<WorkspaceKey, String> = snapshot
        .all_connected_workspaces()
        .map(|row| (row.key.clone(), row.title.clone()))
        .collect();
    MemberInventorySnapshot {
        summaries: snapshot.member_summaries.clone(),
        live_backends: Arc::new(live_backends),
        service_epochs: Arc::new(service_epochs),
        workspace_titles: Arc::new(workspace_titles),
    }
}

fn build_delivery_context(
    link: &ClientLink,
    surface: &SurfaceCore,
    host_ui: &HostUiSignals,
) -> DeliveryContext {
    let app_foreground = host_ui.window_foreground.get();
    let active_workspace = link.model.with(|m| m.selected.clone());
    let visible_resources = surface
        .frame
        .try_borrow()
        .map(|frame| {
            let state = frame.state();
            if state.main_page().is_some() {
                return HashSet::new();
            }
            state
                .panes()
                .values()
                .filter_map(|pane| {
                    pane.selected
                        .as_ref()
                        .or_else(|| pane.items.first())
                        .cloned()
                })
                .collect()
        })
        .unwrap_or_default();
    DeliveryContext {
        app_foreground,
        active_workspace,
        visible_resources,
    }
}

fn dispatch_activation_actions(actions: Vec<ActivationAction>) {
    for action in actions {
        match action {
            ActivationAction::ActivateApp => {
                #[cfg(target_os = "macos")]
                crate::platform::tray::activate_app();
                crate::bridge::publish_notification_activation();
            }
            ActivationAction::SwitchWorkspace(workspace_key) => {
                crate::bridge::enqueue_host_action(
                    ActionKind::SwitchWorkspace,
                    json!({ "workspaceKey": workspace_key }),
                );
            }
            ActivationAction::OpenPanel { kind, resource } => {
                crate::bridge::enqueue_host_action(
                    ActionKind::OpenPanel,
                    json!({
                        "kind": kind,
                        "slot": "tiling",
                        "resource": resource,
                        "placement": "reuseOrActive",
                    }),
                );
            }
        }
    }
}

/// Wires multi-host `MemberSummariesCache` syncing and the cross-platform
/// `SystemNotificationCenter` delivery loop into the shared client core.
pub(super) fn install_system_notifications(
    link: &ClientLink,
    surface: &Rc<SurfaceCore>,
    host_ui: &HostUiSignals,
    locale_cell: Rc<RefCell<I18n>>,
) {
    let (member_cache, handle, locale_signal) = {
        let Ok(frame) = surface.frame.try_borrow() else {
            return;
        };
        let services = &frame.state().services().services;
        (
            services.service::<MemberSummariesCache>(),
            services.service::<SystemNotificationHandle>(),
            frame.state().snapshot().locale,
        )
    };

    let sync_owner = Owner::current();
    let cancelled = Rc::new(Cell::new(false));
    let cleanup_cancelled = cancelled.clone();
    nsh_core::prelude::cleanup(move || cleanup_cancelled.set(true));

    if let Some(member_cache) = member_cache {
        let model = link.model;
        let pending_inventory: Rc<RefCell<Option<MemberInventorySnapshot>>> = Rc::default();
        let inventory_scheduled = Rc::new(Cell::new(false));
        let cancelled = cancelled.clone();
        effect(move || {
            let next = model.with(project_member_inventory);
            *pending_inventory.borrow_mut() = Some(next);
            if inventory_scheduled.replace(true) {
                return;
            }
            let pending_inventory = pending_inventory.clone();
            let inventory_scheduled = inventory_scheduled.clone();
            let member_cache = member_cache.clone();
            let cancelled = cancelled.clone();
            sync_owner.run(move || {
                let _ = spawn(async move {
                    inventory_scheduled.set(false);
                    if cancelled.get() {
                        return;
                    }
                    if let Some(next) = pending_inventory.borrow_mut().take() {
                        member_cache.update(next);
                    }
                });
            });
        });
    }

    let Some(handle) = handle else {
        return;
    };

    let notifier = if crate::core::process::is_test_runner() {
        SystemNotifier::noop()
    } else {
        SystemNotifier::nsh()
    };
    let center = SystemNotificationCenter::new(notifier);
    center.start_system();

    let intent_wake = signal(0u64);
    let wake_scheduled = Rc::new(Cell::new(false));
    let wake_cancelled = cancelled.clone();
    handle.set_wake(Some(Rc::new(move || {
        if wake_scheduled.replace(true) {
            return;
        }
        let wake_scheduled = wake_scheduled.clone();
        let wake_cancelled = wake_cancelled.clone();
        sync_owner.run(move || {
            let _ = spawn(async move {
                wake_scheduled.set(false);
                if wake_cancelled.get() {
                    return;
                }
                untracked(|| intent_wake.update(|n| *n = n.wrapping_add(1)));
            });
        });
    })));
    let cleanup_handle = handle.clone();
    nsh_core::prelude::cleanup(move || cleanup_handle.set_wake(None));

    let sync_link = link.clone();
    let sync_surface = surface.clone();
    let sync_host_ui = *host_ui;
    let notifier_wake = center.notifier_wake();
    let frame_rev = surface.frame_revision_signal();
    effect(move || {
        let _ = intent_wake.get();
        let _ = notifier_wake.get();
        let _ = frame_rev.get();
        locale_signal.with(|_| {});
        let context = build_delivery_context(&sync_link, &sync_surface, &sync_host_ui);
        let actions = untracked(|| center.sync(&handle, &context, &locale_cell));
        if !actions.is_empty() {
            untracked(|| dispatch_activation_actions(actions));
        }
    });
}

#[cfg(test)]
mod tests {
    use morino_domain::settings::locale::SupportedLocale;
    use morino_domain::workspace::WorkspaceId;

    use super::*;

    fn workspace(name: &str) -> WorkspaceKey {
        WorkspaceKey {
            backend: BackendId::parse("b1").unwrap(),
            workspace: WorkspaceId::parse(name).unwrap(),
        }
    }

    fn locale() -> Rc<RefCell<I18n>> {
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)))
    }

    fn intent(
        dedupe: &str,
        kind: NotificationKind,
        target: NotificationTarget,
    ) -> morino_ui_surface::plugin::SystemNotificationIntent {
        morino_ui_surface::plugin::SystemNotificationIntent {
            plugin_id: "sessions".into(),
            dedupe_key: dedupe.into(),
            title: UiText::verbatim("Title"),
            body: UiText::verbatim("Body"),
            level: NotificationLevel::Success,
            kind,
            target,
        }
    }

    #[test]
    fn suppresses_when_target_is_visible_and_delivers_when_unfocused_or_elsewhere() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let notifier = SystemNotifier::recording(SystemAuthorization::Authorized);
        let center = SystemNotificationCenter::new(notifier.clone());
        let handle = SystemNotificationHandle::new();
        let copy = locale();

        let ws_a = workspace("ws-a");
        let panel_a = ResourceKey::new("session", "s1");
        let visible = DeliveryContext {
            app_foreground: true,
            active_workspace: Some(ws_a.clone()),
            visible_resources: [panel_a.clone()].into_iter().collect(),
        };

        handle.raise(intent(
            "visible-event",
            NotificationKind::Event,
            NotificationTarget::Panel {
                workspace: ws_a.clone(),
                resource: panel_a.clone(),
            },
        ));
        assert!(center.sync(&handle, &visible, &copy).is_empty());
        assert!(notifier.presented().is_empty());
        assert_eq!(notifier.badge(), Some(0));

        // Same panel while app is backgrounded delivers OS banner and increments badge.
        let background = DeliveryContext {
            app_foreground: false,
            active_workspace: Some(ws_a.clone()),
            visible_resources: [panel_a.clone()].into_iter().collect(),
        };
        handle.raise(intent(
            "bg-event",
            NotificationKind::Event,
            NotificationTarget::Panel {
                workspace: ws_a.clone(),
                resource: panel_a,
            },
        ));
        // Duplicate dedupe key is ignored.
        handle.raise(intent(
            "bg-event",
            NotificationKind::Event,
            NotificationTarget::Workspace {
                workspace: ws_a.clone(),
            },
        ));
        center.sync(&handle, &background, &copy);
        assert_eq!(notifier.presented().len(), 1);
        assert_eq!(notifier.badge(), Some(1));

        // Foreground on another workspace still delivers.
        let other_ws = DeliveryContext {
            app_foreground: true,
            active_workspace: Some(workspace("ws-b")),
            visible_resources: HashSet::new(),
        };
        handle.raise(intent(
            "other-ws-event",
            NotificationKind::Event,
            NotificationTarget::Workspace { workspace: ws_a },
        ));
        center.sync(&handle, &other_ws, &copy);
        assert_eq!(notifier.presented().len(), 2);
        assert_eq!(notifier.badge(), Some(2));
    }

    #[test]
    fn defers_while_not_determined_and_delivers_after_authorization() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let notifier = SystemNotifier::recording(SystemAuthorization::NotDetermined);
        let center = SystemNotificationCenter::new(notifier.clone());
        let handle = SystemNotificationHandle::new();
        let copy = locale();
        let bg = DeliveryContext::default();

        handle.raise(intent(
            "perm-1",
            NotificationKind::Task,
            NotificationTarget::Workspace {
                workspace: workspace("ws-a"),
            },
        ));
        center.sync(&handle, &bg, &copy);
        assert_eq!(notifier.auth_requests(), 1);
        assert!(notifier.presented().is_empty());

        // Second sync before answer does not spam permission prompt.
        center.sync(&handle, &bg, &copy);
        assert_eq!(notifier.auth_requests(), 1);

        // Once granted, queued intent delivers immediately.
        notifier.set_authorization(SystemAuthorization::Authorized);
        center.sync(&handle, &bg, &copy);
        assert_eq!(notifier.presented().len(), 1);
    }

    #[test]
    fn withdraws_on_resolve_and_on_target_becoming_visible() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let notifier = SystemNotifier::recording(SystemAuthorization::Authorized);
        let center = SystemNotificationCenter::new(notifier.clone());
        let handle = SystemNotificationHandle::new();
        let copy = locale();
        let ws_a = workspace("ws-a");
        let panel = ResourceKey::new("session", "s1");

        handle.raise(intent(
            "task-1",
            NotificationKind::Task,
            NotificationTarget::Panel {
                workspace: ws_a.clone(),
                resource: panel.clone(),
            },
        ));
        handle.raise(intent(
            "task-2",
            NotificationKind::Task,
            NotificationTarget::Workspace {
                workspace: ws_a.clone(),
            },
        ));
        center.sync(&handle, &DeliveryContext::default(), &copy);
        let shown = notifier.presented();
        assert_eq!(shown.len(), 2);
        assert_eq!(notifier.badge(), Some(2));

        // Resolve withdraws task-1.
        handle.resolve("sessions", "task-1");
        center.sync(&handle, &DeliveryContext::default(), &copy);
        assert_eq!(notifier.withdrawn(), vec![shown[0].id.clone()]);
        assert_eq!(notifier.badge(), Some(1));

        // Viewing ws-a marks task-2 read and withdraws it.
        let visible = DeliveryContext {
            app_foreground: true,
            active_workspace: Some(ws_a),
            visible_resources: [panel].into_iter().collect(),
        };
        center.sync(&handle, &visible, &copy);
        assert_eq!(
            notifier.withdrawn(),
            vec![shown[0].id.clone(), shown[1].id.clone()]
        );
        assert_eq!(notifier.badge(), Some(0));
    }

    #[test]
    fn click_routes_same_workspace_and_defers_cross_workspace_panel_open() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let notifier = SystemNotifier::recording(SystemAuthorization::Authorized);
        let center = SystemNotificationCenter::new(notifier.clone());
        let handle = SystemNotificationHandle::new();
        let copy = locale();
        let ws_a = workspace("ws-a");
        let ws_b = workspace("ws-b");
        let panel_a = ResourceKey::new("session", "sa");
        let panel_b = ResourceKey::new("session", "sb");

        handle.raise(intent(
            "same-ws",
            NotificationKind::Event,
            NotificationTarget::Panel {
                workspace: ws_a.clone(),
                resource: panel_a.clone(),
            },
        ));
        handle.raise(intent(
            "other-ws",
            NotificationKind::Event,
            NotificationTarget::Panel {
                workspace: ws_b.clone(),
                resource: panel_b.clone(),
            },
        ));
        center.sync(&handle, &DeliveryContext::default(), &copy);
        let shown = notifier.presented();
        assert_eq!(shown.len(), 2);

        let on_ws_a = DeliveryContext {
            app_foreground: true,
            active_workspace: Some(ws_a),
            visible_resources: HashSet::new(),
        };
        notifier.inject_press(&shown[0].id);
        let actions = center.sync(&handle, &on_ws_a, &copy);
        assert_eq!(
            actions,
            vec![
                ActivationAction::ActivateApp,
                ActivationAction::OpenPanel {
                    kind: "session".into(),
                    resource: panel_a.to_string(),
                }
            ]
        );

        notifier.inject_press(&shown[1].id);
        let actions = center.sync(&handle, &on_ws_a, &copy);
        assert_eq!(
            actions,
            vec![
                ActivationAction::ActivateApp,
                ActivationAction::SwitchWorkspace(serde_json::to_string(&ws_b).unwrap())
            ]
        );

        // Once workspace switches to ws_b, deferred OpenPanel fires.
        let on_ws_b = DeliveryContext {
            app_foreground: true,
            active_workspace: Some(ws_b),
            visible_resources: HashSet::new(),
        };
        let actions = center.sync(&handle, &on_ws_b, &copy);
        assert_eq!(
            actions,
            vec![ActivationAction::OpenPanel {
                kind: "session".into(),
                resource: panel_b.to_string(),
            }]
        );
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

            fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<()> {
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
            effect(move || {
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
