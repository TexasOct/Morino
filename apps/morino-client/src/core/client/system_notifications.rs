//! Host-owned notification coordinator bridging multi-host authoritative
//! streams, legacy plugin fallback intents, the delivery matrix (§6.2), OS
//! banners/badges via `platform::notifications::SystemNotifier`, and the
//! reactive `NotificationCenterView` consumed by the in-app drawer.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use morino_api::{
    BackendId, WorkspaceKey, notifications::NotificationCommand,
};
use morino_domain::{
    notification::{
        NotificationId, NotificationRecord, NotificationResource, NotificationTemplate,
    },
    settings::notifications::NotificationPreferences,
};
use morino_i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};
use morino_plugin_sdk::contracts::ActionKind;
use morino_ui_core::runtime::activity::ClientActivityMode;
use morino_ui_settings::view::{
    notifications::{NotificationSystemBridge, NotificationSystemStatus},
    panel::SettingsPanel,
};
use morino_ui_surface::plugin::{MemberInventorySnapshot, MemberSummariesCache, ResourceKey};
// DEPRECATED(notifications-legacy): fallback plugin notification queue for daemons without `notifications.v1`.
#[allow(deprecated)]
use morino_ui_surface::plugin::{
    NotificationTarget as LegacyNotificationTarget, SystemNotificationHandle,
};
use morino_ui_workspace::snapshot::{MemberFeedState, Snapshot};
use nsh_core::prelude::{Owner, ReadSignal, Signal, cleanup, effect, signal, spawn, untracked};
use serde_json::json;

use super::{ClientLink, HostUiSignals};
use crate::{
    core::surface::SurfaceCore,
    notifications::{
        model::{
            IncomingNotificationEvent, NotificationAggregator, NotificationCenterView,
            RoutingNotice,
        },
        policy::{DeliveryTracker, desired_badge_count, evaluate_delivery},
        push::{OsPushToken, PushCoordinator},
        router::{ActivationAction, NotificationRouter, session_resource_key},
    },
    platform::{
        notifications::{
            NotifierAvailability, ParsedSystemNotificationId, SystemNotificationId,
            SystemNotificationRequest, SystemNotifier, open_system_settings,
        },
        push::{RemotePushEvent, RemotePushPort},
    },
    runtime::Connection,
};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn map_status(availability: NotifierAvailability) -> NotificationSystemStatus {
    match availability {
        NotifierAvailability::Unsupported => NotificationSystemStatus::Unsupported,
        NotifierAvailability::NeedsBundle => NotificationSystemStatus::NeedsBundle,
        NotifierAvailability::NotDetermined => NotificationSystemStatus::NotDetermined,
        NotifierAvailability::Denied => NotificationSystemStatus::Denied,
        NotifierAvailability::Authorized => NotificationSystemStatus::Authorized,
    }
}

fn parse_activity_mode(raw: &str) -> ClientActivityMode {
    match raw {
        "foregroundActive" | "foreground_active" => ClientActivityMode::ForegroundActive,
        "visibleUnfocused" | "visible_unfocused" => ClientActivityMode::VisibleUnfocused,
        "background" => ClientActivityMode::Background,
        "systemSuspended" | "system_suspended" => ClientActivityMode::SystemSuspended,
        _ => ClientActivityMode::ForegroundActive,
    }
}

fn render_record_copy(
    record: &NotificationRecord,
    workspace_label: Option<&str>,
    i18n: &mut I18n,
) -> (String, String) {
    let ws = workspace_label
        .or(record.args.workspace_label.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| record.target.workspace_id.as_str());
    let session = record
        .args
        .session_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let summary = record
        .args
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (title_msg, body_with_session, body_workspace) = match record.template {
        NotificationTemplate::SessionPermissionNeeded => (
            MessageId::NotificationsTemplatePermissionTitle,
            MessageId::NotificationsTemplatePermissionBody,
            MessageId::NotificationsTemplatePermissionWorkspaceBody,
        ),
        NotificationTemplate::SessionInputNeeded => (
            MessageId::NotificationsTemplateInputTitle,
            MessageId::NotificationsTemplateInputBody,
            MessageId::NotificationsTemplateInputWorkspaceBody,
        ),
        NotificationTemplate::SessionTurnCompleted => (
            MessageId::NotificationsTemplateCompletedTitle,
            MessageId::NotificationsTemplateCompletedBody,
            MessageId::NotificationsTemplateCompletedWorkspaceBody,
        ),
        NotificationTemplate::SessionTurnFailed => (
            MessageId::NotificationsTemplateFailedTitle,
            MessageId::NotificationsTemplateFailedBody,
            MessageId::NotificationsTemplateFailedWorkspaceBody,
        ),
        NotificationTemplate::SessionRuntimeCrashed => (
            MessageId::NotificationsTemplateCrashedTitle,
            MessageId::NotificationsTemplateCrashedBody,
            MessageId::NotificationsTemplateCrashedWorkspaceBody,
        ),
        NotificationTemplate::GenericNotice => (
            MessageId::NotificationsTemplateGenericTitle,
            MessageId::NotificationsTemplateCompletedBody,
            MessageId::NotificationsTemplateCompletedWorkspaceBody,
        ),
    };
    let title = i18n.render(&UiText::message(title_msg));
    let body = if let Some(text) = summary {
        text.to_owned()
    } else if let Some(session_name) = session {
        i18n.render(
            &UiText::message(body_with_session)
                .with_arg("session", UiValue::Text(session_name.to_owned()))
                .with_arg("workspace", UiValue::Text(ws.to_owned())),
        )
    } else {
        i18n.render(
            &UiText::message(body_workspace).with_arg("workspace", UiValue::Text(ws.to_owned())),
        )
    };
    (title, body)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DeliveryContext {
    activity: ClientActivityMode,
    active_workspace: Option<WorkspaceKey>,
    surface_workspace: Option<WorkspaceKey>,
    visible_resources: HashSet<ResourceKey>,
}

impl DeliveryContext {
    fn authoritative_target_visible(&self, backend: &BackendId, record: &NotificationRecord) -> bool {
        if self.activity != ClientActivityMode::ForegroundActive {
            return false;
        }
        let ws = WorkspaceKey {
            backend: backend.clone(),
            workspace: record.target.workspace_id.clone(),
        };
        if self.active_workspace.as_ref() != Some(&ws)
            || self.surface_workspace.as_ref() != Some(&ws)
        {
            return false;
        }
        match &record.target.resource {
            NotificationResource::Workspace => true,
            NotificationResource::Session { session_id } => self
                .visible_resources
                .contains(&session_resource_key(&ws, session_id)),
            NotificationResource::External { resource_kind, id } => self
                .visible_resources
                .iter()
                .any(|res| res.kind == resource_kind.as_str() && res.key == *id),
        }
    }

    #[deprecated(
        note = "DEPRECATED(notifications-legacy): fallback visibility check for daemons without notifications.v1"
    )]
    #[allow(deprecated)]
    fn legacy_target_visible(&self, target: &LegacyNotificationTarget) -> bool {
        if self.activity != ClientActivityMode::ForegroundActive {
            return false;
        }
        match target {
            LegacyNotificationTarget::Workspace { workspace } => {
                self.active_workspace.as_ref() == Some(workspace)
                    && self.surface_workspace.as_ref() == Some(workspace)
            }
            LegacyNotificationTarget::Panel {
                workspace,
                resource,
            } => {
                self.active_workspace.as_ref() == Some(workspace)
                    && self.surface_workspace.as_ref() == Some(workspace)
                    && self.visible_resources.contains(resource)
            }
        }
    }
}

struct EngineInner {
    aggregator: NotificationAggregator,
    tracker: DeliveryTracker,
    router: NotificationRouter,
    push: PushCoordinator,
    // DEPRECATED(notifications-legacy): tracks OS banners emitted from legacy plugin intents.
    legacy_delivered: HashSet<u64>,
    highlight: Option<(BackendId, NotificationId)>,
    notice: Option<RoutingNotice>,
    open_center_seq: u64,
}

impl Default for EngineInner {
    fn default() -> Self {
        Self {
            aggregator: NotificationAggregator::default(),
            tracker: DeliveryTracker::default(),
            router: NotificationRouter::default(),
            push: PushCoordinator::disabled(),
            legacy_delivered: HashSet::new(),
            highlight: None,
            notice: None,
            open_center_seq: 0,
        }
    }
}

/// Shared service owned by `ClientCore` and queried by `MorinoNotifications`.
pub(crate) struct NotificationCenterService {
    inner: RefCell<EngineInner>,
    notifier: SystemNotifier,
    remote_push: RemotePushPort,
    push_wake_fn: Arc<dyn Fn() + Send + Sync>,
    locale: Rc<RefCell<I18n>>,
    connection: Option<Rc<Connection>>,
    link_model: Signal<Snapshot>,
    surface: Option<Rc<SurfaceCore>>,
    view: Signal<NotificationCenterView>,
    system_status: Signal<NotificationSystemStatus>,
    prefs_signal: Option<nsh_core::prelude::Memo<NotificationPreferences>>,
}

impl NotificationCenterService {
    pub(crate) fn view(&self) -> ReadSignal<NotificationCenterView> {
        self.view.read_only()
    }

    #[allow(dead_code)]
    pub(crate) fn system_status_signal(&self) -> Signal<NotificationSystemStatus> {
        self.system_status
    }

    pub(crate) fn render_item(
        &self,
        record: &NotificationRecord,
        workspace_label: Option<&str>,
    ) -> (String, String) {
        // DEPRECATED(notifications-legacy): render fallback legacy notice copy.
        #[allow(deprecated)]
        if let Some(legacy_num) = record
            .id
            .as_str()
            .strip_prefix("legacy-")
            .and_then(|s| s.parse::<u64>().ok())
            && let Some(notice) = self.inner.borrow().aggregator.legacy_notice(legacy_num)
            && let Ok(mut i18n) = self.locale.try_borrow_mut()
        {
            return (i18n.render(&notice.title), i18n.render(&notice.body));
        }
        match self.locale.try_borrow_mut() {
            Ok(mut i18n) => render_record_copy(record, workspace_label, &mut i18n),
            Err(_) => (String::new(), String::new()),
        }
    }

    pub(crate) fn request_permission(&self) {
        self.notifier.request_permission();
    }

    pub(crate) fn open_system_settings(&self) {
        open_system_settings();
    }

    pub(crate) fn refresh_availability(&self) {
        self.notifier.refresh_availability();
    }

    pub(crate) fn mark_read(&self, backend_str: &str, id_str: &str, read: bool) -> bool {
        // DEPRECATED(notifications-legacy): mark fallback legacy notice read/unread.
        #[allow(deprecated)]
        if let Some(legacy_num) = id_str
            .strip_prefix("legacy-")
            .and_then(|s| s.parse::<u64>().ok())
        {
            let mut inner = self.inner.borrow_mut();
            let changed = inner.aggregator.mark_legacy_read(legacy_num, read);
            if changed && read && inner.legacy_delivered.remove(&legacy_num) {
                self.notifier
                    .withdraw(&[SystemNotificationId::legacy(legacy_num)]);
            }
            drop(inner);
            if changed {
                self.publish_view();
            }
            return changed;
        }
        let Ok(backend) = BackendId::parse(backend_str) else {
            return false;
        };
        let Ok(id) = NotificationId::parse(id_str) else {
            return false;
        };
        let Some(connection) = &self.connection else {
            return false;
        };
        if connection
            .send_notification_command(
                backend.clone(),
                NotificationCommand::MarkRead {
                    id: id.clone(),
                    read,
                },
            )
            .is_err()
        {
            return false;
        }
        if read {
            let withdraw = {
                let mut inner = self.inner.borrow_mut();
                inner.aggregator.optimistic_mark_read(&backend, &id, true, now_ms());
                inner.tracker.take_withdrawal(&backend, &id)
            };
            if let Some(sys_id) = withdraw {
                self.notifier.withdraw(&[sys_id]);
            }
        } else {
            self.inner
                .borrow_mut()
                .aggregator
                .optimistic_mark_read(&backend, &id, false, now_ms());
        }
        self.publish_view();
        true
    }

    pub(crate) fn mark_all_read(&self) -> bool {
        let mut dispatched = false;
        let backends = {
            let mut inner = self.inner.borrow_mut();
            // DEPRECATED(notifications-legacy): clear fallback legacy unread notices.
            #[allow(deprecated)]
            if inner.aggregator.mark_all_legacy_read() > 0 {
                let legacy_ids: Vec<SystemNotificationId> = inner
                    .legacy_delivered
                    .drain()
                    .map(SystemNotificationId::legacy)
                    .collect();
                if !legacy_ids.is_empty() {
                    self.notifier.withdraw(&legacy_ids);
                }
                dispatched = true;
            }
            inner.aggregator.online_authoritative_backends()
        };
        if let Some(connection) = &self.connection {
            for backend in backends {
                if connection
                    .send_notification_command(backend, NotificationCommand::MarkAllRead)
                    .is_ok()
                {
                    dispatched = true;
                }
            }
        }
        self.publish_view();
        dispatched
    }

    pub(crate) fn clear_recent(&self) -> bool {
        let mut dispatched = false;
        let mut to_withdraw = Vec::new();
        let backends = {
            let mut inner = self.inner.borrow_mut();
            // DEPRECATED(notifications-legacy): clear fallback legacy non-pending notices.
            #[allow(deprecated)]
            let removed_legacy = inner.aggregator.clear_legacy_recent();
            #[allow(deprecated)]
            if !removed_legacy.is_empty() {
                for legacy_id in removed_legacy {
                    if inner.legacy_delivered.remove(&legacy_id) {
                        to_withdraw.push(SystemNotificationId::legacy(legacy_id));
                    }
                }
                dispatched = true;
            }
            inner.aggregator.online_authoritative_backends()
        };
        if let Some(connection) = &self.connection {
            for backend in backends {
                if connection
                    .send_notification_command(backend.clone(), NotificationCommand::ClearRecent)
                    .is_ok()
                {
                    let mut inner = self.inner.borrow_mut();
                    let removed = inner.aggregator.optimistic_clear_recent(&backend);
                    for id in removed {
                        if let Some(sys_id) = inner.tracker.take_withdrawal(&backend, &id) {
                            to_withdraw.push(sys_id);
                        }
                    }
                    dispatched = true;
                }
            }
        }
        if !to_withdraw.is_empty() {
            self.notifier.withdraw(&to_withdraw);
        }
        self.publish_view();
        dispatched
    }

    pub(crate) fn open_notification(&self, backend_str: &str, id_str: &str) -> bool {
        let active_ws = self.link_model.with_untracked(|m| m.selected.clone());
        let surface_ws = self
            .surface
            .as_deref()
            .map(surface_workspace_key)
            .unwrap_or_else(|| active_ws.clone());
        let now = Instant::now();
        // DEPRECATED(notifications-legacy): route click on fallback legacy notice.
        #[allow(deprecated)]
        if let Some(legacy_num) = id_str
            .strip_prefix("legacy-")
            .and_then(|s| s.parse::<u64>().ok())
        {
            let target = {
                let mut inner = self.inner.borrow_mut();
                inner.aggregator.mark_legacy_read(legacy_num, true);
                inner
                    .aggregator
                    .legacy_notice(legacy_num)
                    .map(|n| n.target.clone())
            };
            if let Some(target) = target {
                let ws = target.workspace().clone();
                let res = match target {
                    LegacyNotificationTarget::Workspace { .. } => None,
                    LegacyNotificationTarget::Panel { resource, .. } => {
                        Some(crate::notifications::router::legacy_resource_to_domain(&resource))
                    }
                };
                let actions = self.inner.borrow_mut().router.route_legacy_target(
                    ws.backend,
                    ws.workspace,
                    res,
                    active_ws.as_ref(),
                    surface_ws.as_ref(),
                    now,
                );
                self.dispatch_actions(actions);
                self.publish_view();
                return true;
            }
            return false;
        }
        let Ok(backend) = BackendId::parse(backend_str) else {
            return false;
        };
        let Ok(id) = NotificationId::parse(id_str) else {
            return false;
        };
        let actions = {
            let mut inner = self.inner.borrow_mut();
            inner.highlight = None;
            inner.notice = None;
            let EngineInner {
                aggregator, router, ..
            } = &mut *inner;
            router.route_authoritative(
                backend,
                id,
                aggregator,
                active_ws.as_ref(),
                surface_ws.as_ref(),
                now,
            )
        };
        self.dispatch_actions(actions);
        self.publish_view();
        true
    }

    fn current_prefs(&self) -> NotificationPreferences {
        self.prefs_signal
            .map(|p| p.get_untracked())
            .unwrap_or_default()
    }

    fn publish_view(&self) {
        let availability = self.notifier.availability();
        let status = map_status(availability);
        if self.system_status.get_untracked() != status {
            untracked(|| self.system_status.set(status));
        }
        let next = {
            let inner = self.inner.borrow();
            inner.aggregator.build_view(
                availability,
                inner.highlight.clone(),
                inner.notice,
                inner.open_center_seq,
            )
        };
        let badge = desired_badge_count(next.unread_count, &self.current_prefs());
        let badge_change = self.inner.borrow_mut().tracker.badge_update(badge);
        if let Some(count) = badge_change {
            self.notifier.set_badge(count);
        }
        if self.view.with_untracked(|cur| *cur != next) {
            untracked(|| self.view.set(next));
        }
    }

    fn dispatch_actions(&self, actions: Vec<ActivationAction>) {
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
                ActivationAction::OpenNotificationCenter { highlight, notice } => {
                    let mut inner = self.inner.borrow_mut();
                    inner.highlight = highlight;
                    inner.notice = notice;
                    inner.open_center_seq = inner.open_center_seq.wrapping_add(1);
                }
                ActivationAction::MarkRead { backend, id } => {
                    let _ = self.mark_read(backend.as_str(), id.as_str(), true);
                }
            }
        }
    }

    // DEPRECATED(notifications-legacy): `handle` feeds fallback intents for daemons without `notifications.v1`.
    #[allow(deprecated)]
    fn sync_tick(
        &self,
        snapshot: &Snapshot,
        handle: &SystemNotificationHandle,
        context: &DeliveryContext,
        prefs: &NotificationPreferences,
    ) {
        let availability = self.notifier.availability();
        self.remote_push
            .set_foreground_active(context.activity == ClientActivityMode::ForegroundActive);
        if prefs.system_enabled && availability == NotifierAvailability::Authorized {
            self.remote_push.ensure_registered();
        } else if !prefs.system_enabled {
            self.remote_push.mark_unregistered();
        }
        let now = Instant::now();
        let now_millis = now_ms();
        let mut to_present = Vec::new();
        let mut to_withdraw = Vec::new();
        let mut actions = Vec::new();
        let mut auto_mark_reads: Vec<(BackendId, NotificationId)> = Vec::new();

        {
            let mut inner = self.inner.borrow_mut();
            let _ = inner.push.drain_async_results();
            for event in self.remote_push.take_events() {
                match event {
                    RemotePushEvent::Token {
                        platform,
                        token,
                        environment,
                    } => {
                        inner.push.set_os_token(OsPushToken {
                            platform,
                            token,
                            environment,
                        });
                    }
                    RemotePushEvent::Tap {
                        backend,
                        notification_id,
                    } => {
                        if let Some(sys_id) =
                            inner.tracker.take_withdrawal(&backend, &notification_id)
                        {
                            to_withdraw.push(sys_id);
                        }
                        let EngineInner {
                            aggregator, router, ..
                        } = &mut *inner;
                        actions.extend(router.route_authoritative(
                            backend,
                            notification_id,
                            aggregator,
                            context.active_workspace.as_ref(),
                            context.surface_workspace.as_ref(),
                            now,
                        ));
                    }
                    RemotePushEvent::TokenError(err) => {
                        eprintln!(
                            "morino-client: failed to register device for remote push notifications: {err}"
                        );
                    }
                }
            }
            inner.push.reconcile(
                snapshot,
                context.activity,
                prefs,
                availability,
                self.connection.as_ref(),
                &self.push_wake_fn,
                now,
            );
            let events = inner.aggregator.sync_snapshot(snapshot);
            for event in events {
                match event {
                    IncomingNotificationEvent::Upsert {
                        backend,
                        record,
                        deliverable,
                    } => {
                        let visible = context.authoritative_target_visible(&backend, &record);
                        let remote_push_registered = inner.push.is_backend_registered(&backend);
                        let decision = evaluate_delivery(
                            &record,
                            deliverable,
                            context.activity,
                            visible,
                            prefs,
                            availability,
                            remote_push_registered,
                        );
                        if decision.auto_mark_read {
                            auto_mark_reads.push((backend.clone(), record.id.clone()));
                            if let Some(sys_id) = inner.tracker.take_withdrawal(&backend, &record.id)
                            {
                                to_withdraw.push(sys_id);
                            }
                        } else if decision.show_banner
                            && inner
                                .tracker
                                .record_delivered(&backend, &record.id, record.revision)
                            && let Ok(mut i18n) = self.locale.try_borrow_mut()
                        {
                            let ws_label = snapshot
                                .workspaces_for_backend(&backend)
                                .iter()
                                .find(|w| {
                                    w.key.workspace.as_str() == record.target.workspace_id.as_str()
                                })
                                .map(|w| w.title.as_str());
                            let (title, body) = render_record_copy(&record, ws_label, &mut i18n);
                            to_present.push(SystemNotificationRequest {
                                id: SystemNotificationId::authoritative(&backend, &record.id),
                                title,
                                body,
                                sound: prefs.sound_enabled,
                            });
                        }
                    }
                    IncomingNotificationEvent::Resolved { backend, id }
                    | IncomingNotificationEvent::ReadChanged {
                        backend,
                        id,
                        read: true,
                    } => {
                        if let Some(sys_id) = inner.tracker.take_withdrawal(&backend, &id) {
                            to_withdraw.push(sys_id);
                        }
                    }
                    IncomingNotificationEvent::ReadChanged { read: false, .. } => {}
                    IncomingNotificationEvent::Pruned { backend, ids } => {
                        for id in ids {
                            if let Some(sys_id) = inner.tracker.take_withdrawal(&backend, &id) {
                                to_withdraw.push(sys_id);
                            }
                        }
                    }
                }
            }

            // DEPRECATED(notifications-legacy): legacy plugin intents for daemons that do not advertise `notifications.v1`.
            #[allow(deprecated)]
            let legacy_events = inner
                .aggregator
                .apply_legacy_commands(handle.drain(), now_millis);
            #[allow(deprecated)]
            for (notice, is_raise) in legacy_events {
                if !is_raise {
                    if inner.legacy_delivered.remove(&notice.id) {
                        to_withdraw.push(SystemNotificationId::legacy(notice.id));
                    }
                    continue;
                }
                let visible = context.legacy_target_visible(&notice.target);
                if context.activity == ClientActivityMode::ForegroundActive && visible {
                    inner.aggregator.mark_legacy_read(notice.id, true);
                    continue;
                }
                let show_banner = prefs.system_enabled
                    && availability == NotifierAvailability::Authorized
                    && (notice.disposition == morino_domain::notification::NotificationDisposition::Task
                        || matches!(
                            notice.severity,
                            morino_domain::notification::NotificationSeverity::Error
                                | morino_domain::notification::NotificationSeverity::Warning
                        )
                        || context.activity != ClientActivityMode::ForegroundActive
                            && prefs.notify_on_completion);
                if show_banner
                    && inner.legacy_delivered.insert(notice.id)
                    && let Ok(mut i18n) = self.locale.try_borrow_mut()
                {
                    to_present.push(SystemNotificationRequest {
                        id: SystemNotificationId::legacy(notice.id),
                        title: i18n.render(&notice.title),
                        body: i18n.render(&notice.body),
                        sound: prefs.sound_enabled,
                    });
                }
            }

            // Auto-read authoritative records when user is currently looking at the target.
            if context.activity == ClientActivityMode::ForegroundActive {
                let mut visible_auth = Vec::new();
                for backend in inner.aggregator.online_authoritative_backends() {
                    let view = inner.aggregator.build_view(availability, None, None, 0);
                    for item in view.items {
                        if item.backend == backend
                            && !item.record.is_read()
                            && !item.record.is_resolved()
                            && context.authoritative_target_visible(&backend, &item.record)
                        {
                            visible_auth.push((backend.clone(), item.record.id.clone()));
                        }
                    }
                }
                for (backend, id) in visible_auth {
                    auto_mark_reads.push((backend.clone(), id.clone()));
                    if let Some(sys_id) = inner.tracker.take_withdrawal(&backend, &id) {
                        to_withdraw.push(sys_id);
                    }
                }
            }

            // Process OS notification clicks.
            for raw_id in self.notifier.take_responses() {
                match SystemNotificationId::parse(&raw_id) {
                    Some(ParsedSystemNotificationId::Authoritative { backend, id }) => {
                        if let Some(sys_id) = inner.tracker.take_withdrawal(&backend, &id) {
                            to_withdraw.push(sys_id);
                        }
                        let EngineInner {
                            aggregator, router, ..
                        } = &mut *inner;
                        actions.extend(router.route_authoritative(
                            backend,
                            id,
                            aggregator,
                            context.active_workspace.as_ref(),
                            context.surface_workspace.as_ref(),
                            now,
                        ));
                    }
                    // DEPRECATED(notifications-legacy): OS press response for fallback legacy banner.
                    #[allow(deprecated)]
                    Some(ParsedSystemNotificationId::Legacy(legacy_id)) => {
                        inner.aggregator.mark_legacy_read(legacy_id, true);
                        if inner.legacy_delivered.remove(&legacy_id) {
                            to_withdraw.push(SystemNotificationId::legacy(legacy_id));
                        }
                        actions.push(ActivationAction::ActivateApp);
                        if let Some(target) = inner
                            .aggregator
                            .legacy_notice(legacy_id)
                            .map(|n| n.target.clone())
                        {
                            let ws = target.workspace().clone();
                            let res = match target {
                                LegacyNotificationTarget::Workspace { .. } => None,
                                LegacyNotificationTarget::Panel { resource, .. } => {
                                    Some(crate::notifications::router::legacy_resource_to_domain(
                                        &resource,
                                    ))
                                }
                            };
                            actions.extend(inner.router.route_legacy_target(
                                ws.backend,
                                ws.workspace,
                                res,
                                context.active_workspace.as_ref(),
                                context.surface_workspace.as_ref(),
                                now,
                            ));
                        }
                    }
                    None => actions.push(ActivationAction::ActivateApp),
                }
            }

            let EngineInner {
                aggregator, router, ..
            } = &mut *inner;
            actions.extend(router.poll_pending(
                aggregator,
                context.active_workspace.as_ref(),
                context.surface_workspace.as_ref(),
                now,
            ));
        }

        for sys_id in to_withdraw {
            self.notifier.withdraw(&[sys_id]);
        }
        for req in to_present {
            self.notifier.present(req);
        }
        for (backend, id) in auto_mark_reads {
            let _ = self.mark_read(backend.as_str(), id.as_str(), true);
        }
        if !actions.is_empty() {
            self.dispatch_actions(actions);
        }
        self.publish_view();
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
        authoritative_notification_backends: snapshot.authoritative_notification_backends.clone(),
        service_epochs: Arc::new(service_epochs),
        workspace_titles: Arc::new(workspace_titles),
    }
}

fn surface_workspace_key(surface: &SurfaceCore) -> Option<WorkspaceKey> {
    surface
        .active_layout_scope()
        .and_then(|raw| serde_json::from_str::<WorkspaceKey>(&raw).ok())
}

fn build_delivery_context(
    link: &ClientLink,
    surface: &SurfaceCore,
    activity_mode: Signal<String>,
) -> DeliveryContext {
    let activity = activity_mode.with(|raw| parse_activity_mode(raw));
    let active_workspace = link.model.with(|m| m.selected.clone());
    let surface_workspace = surface_workspace_key(surface);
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
        activity,
        active_workspace,
        surface_workspace,
        visible_resources,
    }
}

/// Wires multi-host `MemberSummariesCache`, `NotificationCenterService`,
/// `SystemNotifier`, and `SettingsPanel`'s live OS status bridge.
pub(super) fn install_system_notifications(
    link: &ClientLink,
    surface: &Rc<SurfaceCore>,
    host_ui: &HostUiSignals,
    activity_mode: Signal<String>,
    settings: Option<&SettingsPanel>,
    locale_cell: Rc<RefCell<I18n>>,
) -> Option<Rc<NotificationCenterService>> {
    let (member_cache, handle, locale_signal) = {
        let Ok(frame) = surface.frame.try_borrow() else {
            return None;
        };
        let services = &frame.state().services().services;
        (
            services.service::<MemberSummariesCache>(),
            // DEPRECATED(notifications-legacy): fallback notification handle lookup.
            #[allow(deprecated)]
            services.service::<SystemNotificationHandle>(),
            frame.state().snapshot().locale,
        )
    };

    let sync_owner = Owner::current();
    let cancelled = Rc::new(Cell::new(false));
    let cleanup_cancelled = cancelled.clone();
    cleanup(move || cleanup_cancelled.set(true));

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

    let handle = handle?;
    let (notifier, remote_push, push) = if crate::core::process::is_test_runner() {
        (
            SystemNotifier::noop(),
            RemotePushPort::noop(),
            PushCoordinator::disabled(),
        )
    } else {
        (
            SystemNotifier::nsh(),
            RemotePushPort::platform(),
            PushCoordinator::new(
                morino_paths::UserPaths::discover().push_credentials(),
                crate::persistence::preferences::paired_credentials_directory(),
            ),
        )
    };
    notifier.start();
    remote_push.start();

    let push_async_notify = Arc::new(tokio::sync::Notify::new());
    let push_async_wake = signal(0u64);
    let push_wake_notify = Arc::clone(&push_async_notify);
    let push_wake_fn: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        push_wake_notify.notify_one();
    });
    let push_wake_cancelled = cancelled.clone();
    sync_owner.run(move || {
        let _ = spawn(async move {
            loop {
                push_async_notify.notified().await;
                if push_wake_cancelled.get() {
                    break;
                }
                untracked(|| push_async_wake.update(|n| *n = n.wrapping_add(1)));
            }
        });
    });

    let system_status = signal(map_status(notifier.availability()));
    let prefs_signal = settings.map(SettingsPanel::notification_preferences);
    let service = Rc::new(NotificationCenterService {
        inner: RefCell::new(EngineInner {
            push,
            ..EngineInner::default()
        }),
        notifier: notifier.clone(),
        remote_push: remote_push.clone(),
        push_wake_fn,
        locale: locale_cell,
        connection: link.connection.clone(),
        link_model: link.model,
        surface: Some(surface.clone()),
        view: signal(NotificationCenterView::default()),
        system_status,
        prefs_signal,
    });

    if let Some(settings) = settings {
        let req_notifier = notifier.clone();
        settings.attach_notification_bridge(NotificationSystemBridge {
            status: system_status,
            request_permission: Rc::new(move || req_notifier.request_permission()),
            open_system_settings: Rc::new(open_system_settings),
        });
    }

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
    cleanup(move || cleanup_handle.set_wake(None));

    let refresh_svc = Rc::clone(&service);
    let fg = host_ui.window_foreground;
    effect(move || {
        if fg.get() {
            refresh_svc.refresh_availability();
        }
    });

    let sync_link = link.clone();
    let sync_surface = surface.clone();
    let sync_service = Rc::clone(&service);
    let notifier_wake = notifier.wake_signal();
    let remote_push_wake = remote_push.wake_signal();
    let frame_rev = surface.frame_revision_signal();
    effect(move || {
        let _ = intent_wake.get();
        let _ = notifier_wake.get();
        let _ = remote_push_wake.get();
        let _ = push_async_wake.get();
        let _ = frame_rev.get();
        if let Some(prefs) = prefs_signal {
            prefs.with(|_| {});
        }
        locale_signal.with(|_| {});
        let context = build_delivery_context(&sync_link, &sync_surface, activity_mode);
        let prefs = prefs_signal.map(|p| p.get()).unwrap_or_default();
        sync_link.model.with(|snapshot| {
            untracked(|| sync_service.sync_tick(snapshot, &handle, &context, &prefs));
        });
    });

    Some(service)
}

#[cfg(test)]
mod tests {
    use morino_domain::{
        notification::{
            NotificationArgs, NotificationDisposition, NotificationId, NotificationKey,
            NotificationProducer, NotificationSeverity, NotificationTarget,
        },
        settings::locale::SupportedLocale,
        workspace::WorkspaceId,
    };

    use super::*;

    #[test]
    fn delivers_background_notification_without_frame_rendering_ticks() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let notifier = SystemNotifier::recording(NotifierAvailability::Authorized);
        let model = signal(Snapshot::connecting(1));
        let svc = NotificationCenterService {
            inner: RefCell::new(EngineInner::default()),
            notifier: notifier.clone(),
            remote_push: RemotePushPort::recording(),
            push_wake_fn: Arc::new(|| {}),
            locale: Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            connection: None,
            link_model: model,
            surface: None,
            view: signal(NotificationCenterView::default()),
            system_status: signal(NotificationSystemStatus::Authorized),
            prefs_signal: None,
        };
        // DEPRECATED(notifications-legacy): fallback handle test fixture.
        #[allow(deprecated)]
        let handle = SystemNotificationHandle::new();
        let ws = WorkspaceKey {
            backend: BackendId::parse("b1").unwrap(),
            workspace: WorkspaceId::parse("ws-bg").unwrap(),
        };
        let mut snap = Snapshot::connecting(1);
        let rec = NotificationRecord {
            id: NotificationId::parse("n-bg").unwrap(),
            key: NotificationKey::new(NotificationProducer::sessions(), "k-bg").unwrap(),
            template: NotificationTemplate::SessionTurnCompleted,
            args: NotificationArgs {
                workspace_label: Some("Alpha".into()),
                session_label: Some("Job".into()),
                summary: None,
                detail_code: None,
            },
            severity: NotificationSeverity::Success,
            disposition: NotificationDisposition::Event,
            target: NotificationTarget {
                workspace_id: ws.workspace.clone(),
                resource: NotificationResource::Workspace,
                focus: None,
            },
            service_epoch: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
            revision: 1,
            read_at_ms: None,
            resolved_at_ms: None,
            resolution: None,
        };
        snap.notification_baselines = Arc::new(
            [(
                ws.backend.clone(),
                Arc::new(morino_api::notifications::NotificationBaseline {
                    backend: ws.backend.clone(),
                    service_epoch: 1,
                    records: vec![rec.clone()],
                    unread_count: 1,
                    pending_count: 0,
                }),
            )]
            .into_iter()
            .collect(),
        );
        snap.notification_deltas = Arc::new(vec![
            morino_ui_workspace::snapshot::SequencedNotificationDelta {
                seq: 1,
                backend: ws.backend.clone(),
                delta: morino_api::notifications::NotificationDelta::Upsert {
                    record: rec,
                    deliverable: true,
                },
            },
        ]);
        let context = DeliveryContext {
            activity: ClientActivityMode::Background,
            active_workspace: Some(ws.clone()),
            surface_workspace: Some(ws),
            visible_resources: HashSet::new(),
        };
        svc.sync_tick(&snap, &handle, &context, &NotificationPreferences::default());
        assert_eq!(notifier.presented().len(), 1);
        assert_eq!(notifier.badge(), Some(1));
    }

    #[test]
    fn authoritative_target_visible_requires_canonical_session_resource_and_surface_workspace() {
        let backend = BackendId::parse("b1").unwrap();
        let ws = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-1").unwrap(),
        };
        let other_ws = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-2").unwrap(),
        };
        let session_id = morino_domain::SessionId::new("sess-1");
        let rec = NotificationRecord {
            id: NotificationId::parse("n-vis").unwrap(),
            key: NotificationKey::new(NotificationProducer::sessions(), "k-vis").unwrap(),
            template: NotificationTemplate::SessionTurnCompleted,
            args: NotificationArgs {
                workspace_label: Some("Alpha".into()),
                session_label: Some("Build".into()),
                summary: None,
                detail_code: None,
            },
            severity: NotificationSeverity::Success,
            disposition: NotificationDisposition::Event,
            target: NotificationTarget {
                workspace_id: ws.workspace.clone(),
                resource: NotificationResource::Session {
                    session_id: session_id.clone(),
                },
                focus: None,
            },
            service_epoch: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
            revision: 1,
            read_at_ms: None,
            resolved_at_ms: None,
            resolution: None,
        };
        let canonical = session_resource_key(&ws, &session_id);
        let bare = ResourceKey::new("session", session_id.0.clone());

        let matching = DeliveryContext {
            activity: ClientActivityMode::ForegroundActive,
            active_workspace: Some(ws.clone()),
            surface_workspace: Some(ws.clone()),
            visible_resources: HashSet::from([canonical.clone()]),
        };
        assert!(matching.authoritative_target_visible(&backend, &rec));

        let bare_only = DeliveryContext {
            activity: ClientActivityMode::ForegroundActive,
            active_workspace: Some(ws.clone()),
            surface_workspace: Some(ws.clone()),
            visible_resources: HashSet::from([bare]),
        };
        assert!(!bare_only.authoritative_target_visible(&backend, &rec));

        let stale_surface = DeliveryContext {
            activity: ClientActivityMode::ForegroundActive,
            active_workspace: Some(ws),
            surface_workspace: Some(other_ws),
            visible_resources: HashSet::from([canonical]),
        };
        assert!(!stale_surface.authoritative_target_visible(&backend, &rec));
    }

    #[test]
    fn parse_activity_mode_accepts_camel_and_snake_case_tags() {
        assert_eq!(
            parse_activity_mode("foregroundActive"),
            ClientActivityMode::ForegroundActive
        );
        assert_eq!(
            parse_activity_mode("foreground_active"),
            ClientActivityMode::ForegroundActive
        );
        assert_eq!(
            parse_activity_mode("visibleUnfocused"),
            ClientActivityMode::VisibleUnfocused
        );
        assert_eq!(
            parse_activity_mode("visible_unfocused"),
            ClientActivityMode::VisibleUnfocused
        );
        assert_eq!(parse_activity_mode("background"), ClientActivityMode::Background);
        assert_eq!(
            parse_activity_mode("systemSuspended"),
            ClientActivityMode::SystemSuspended
        );
        assert_eq!(
            parse_activity_mode("system_suspended"),
            ClientActivityMode::SystemSuspended
        );
    }

    #[test]
    fn remote_push_tap_routes_cold_start_and_resolves_once_baseline_arrives() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let notifier = SystemNotifier::recording(NotifierAvailability::Authorized);
        let remote_push = RemotePushPort::recording();
        let model = signal(Snapshot::connecting(1));
        let svc = NotificationCenterService {
            inner: RefCell::new(EngineInner::default()),
            notifier,
            remote_push: remote_push.clone(),
            push_wake_fn: Arc::new(|| {}),
            locale: Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            connection: None,
            link_model: model,
            surface: None,
            view: signal(NotificationCenterView::default()),
            system_status: signal(NotificationSystemStatus::Authorized),
            prefs_signal: None,
        };
        // DEPRECATED(notifications-legacy): fallback handle test fixture.
        #[allow(deprecated)]
        let handle = SystemNotificationHandle::new();
        let backend = BackendId::parse("b-cold").unwrap();
        let nid = NotificationId::parse("n-cold").unwrap();
        let ws = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-cold").unwrap(),
        };

        // Cold-start tap arrives while host is still offline.
        remote_push.inject_event(RemotePushEvent::Tap {
            backend: backend.clone(),
            notification_id: nid.clone(),
        });
        let offline = Snapshot::connecting(1);
        let context = DeliveryContext {
            activity: ClientActivityMode::ForegroundActive,
            active_workspace: None,
            surface_workspace: None,
            visible_resources: HashSet::new(),
        };
        svc.sync_tick(&offline, &handle, &context, &NotificationPreferences::default());
        // Pending cold-start tap should wait while host is offline (no fallback center notice yet).
        assert_eq!(svc.inner.borrow().open_center_seq, 0);
        assert!(
            svc.inner
                .borrow()
                .router
                .has_pending_for_test(),
            "cold-start tap must stay pending while host is offline"
        );

        // Once baseline arrives, pending cold-start tap resolves and transitions to SwitchWorkspace
        // (keeping workspace target pending until UI switches into `ws`).
        let mut online = Snapshot::connecting(2);
        online.authoritative_notification_backends = Arc::new(HashSet::from([backend.clone()]));
        let rec = NotificationRecord {
            id: nid,
            key: NotificationKey::new(NotificationProducer::sessions(), "k-cold").unwrap(),
            template: NotificationTemplate::SessionPermissionNeeded,
            args: NotificationArgs::default(),
            severity: NotificationSeverity::Warning,
            disposition: NotificationDisposition::Task,
            target: NotificationTarget {
                workspace_id: ws.workspace.clone(),
                resource: NotificationResource::Workspace,
                focus: None,
            },
            service_epoch: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
            revision: 1,
            read_at_ms: None,
            resolved_at_ms: None,
            resolution: None,
        };
        online.notification_baselines = Arc::new(HashMap::from([(
            backend.clone(),
            Arc::new(morino_api::notifications::NotificationBaseline {
                backend,
                service_epoch: 1,
                records: vec![rec],
                unread_count: 1,
                pending_count: 1,
            }),
        )]));
        // Switch straight into matching workspace so pending resolves completely with no fallback notice.
        let matching_context = DeliveryContext {
            activity: ClientActivityMode::ForegroundActive,
            active_workspace: Some(ws.clone()),
            surface_workspace: Some(ws),
            visible_resources: HashSet::new(),
        };
        svc.sync_tick(
            &online,
            &handle,
            &matching_context,
            &NotificationPreferences::default(),
        );
        assert!(!svc.inner.borrow().router.has_pending_for_test());
        assert_eq!(svc.inner.borrow().open_center_seq, 0);
    }

    #[test]
    fn pruned_delta_withdraws_delivered_os_banner() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let notifier = SystemNotifier::recording(NotifierAvailability::Authorized);
        let model = signal(Snapshot::connecting(1));
        let svc = NotificationCenterService {
            inner: RefCell::new(EngineInner::default()),
            notifier: notifier.clone(),
            remote_push: RemotePushPort::recording(),
            push_wake_fn: Arc::new(|| {}),
            locale: Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            connection: None,
            link_model: model,
            surface: None,
            view: signal(NotificationCenterView::default()),
            system_status: signal(NotificationSystemStatus::Authorized),
            prefs_signal: None,
        };
        // DEPRECATED(notifications-legacy): fallback handle test fixture.
        #[allow(deprecated)]
        let handle = SystemNotificationHandle::new();
        let backend = BackendId::parse("b1").unwrap();
        let ws = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-1").unwrap(),
        };
        let rec = NotificationRecord {
            id: NotificationId::parse("n-prune").unwrap(),
            key: NotificationKey::new(NotificationProducer::sessions(), "k-prune").unwrap(),
            template: NotificationTemplate::SessionTurnCompleted,
            args: NotificationArgs::default(),
            severity: NotificationSeverity::Success,
            disposition: NotificationDisposition::Event,
            target: NotificationTarget {
                workspace_id: ws.workspace.clone(),
                resource: NotificationResource::Workspace,
                focus: None,
            },
            service_epoch: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
            revision: 1,
            read_at_ms: None,
            resolved_at_ms: None,
            resolution: None,
        };
        let mut snap = Snapshot::connecting(1);
        snap.notification_baselines = Arc::new(HashMap::from([(
            backend.clone(),
            Arc::new(morino_api::notifications::NotificationBaseline {
                backend: backend.clone(),
                service_epoch: 1,
                records: vec![rec.clone()],
                unread_count: 1,
                pending_count: 0,
            }),
        )]));
        snap.notification_deltas = Arc::new(vec![
            morino_ui_workspace::snapshot::SequencedNotificationDelta {
                seq: 1,
                backend: backend.clone(),
                delta: morino_api::notifications::NotificationDelta::Upsert {
                    record: rec.clone(),
                    deliverable: true,
                },
            },
        ]);
        let context = DeliveryContext {
            activity: ClientActivityMode::Background,
            active_workspace: Some(ws.clone()),
            surface_workspace: Some(ws),
            visible_resources: HashSet::new(),
        };
        svc.sync_tick(&snap, &handle, &context, &NotificationPreferences::default());
        assert_eq!(notifier.presented().len(), 1);

        snap.notification_deltas = Arc::new(vec![
            morino_ui_workspace::snapshot::SequencedNotificationDelta {
                seq: 2,
                backend: backend.clone(),
                delta: morino_api::notifications::NotificationDelta::Pruned {
                    ids: vec![rec.id.clone()],
                },
            },
        ]);
        svc.sync_tick(&snap, &handle, &context, &NotificationPreferences::default());
        assert_eq!(
            notifier.withdrawn(),
            vec![SystemNotificationId::authoritative(&backend, &rec.id).as_str()]
        );
    }
}
