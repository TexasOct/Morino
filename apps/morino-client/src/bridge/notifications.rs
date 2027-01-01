//! Reactive notification event and Notification Center bridge exported as `MorinoNotifications`.

use std::{collections::VecDeque, sync::Mutex};

use morino_api::WorkspaceKey;
use morino_domain::notification::{NotificationDisposition, NotificationSeverity};
use morino_i18n::message::UiText;
use morino_ui_surface::plugin::ResourceKey;
// DEPRECATED(notifications-legacy): fallback plugin notification bridge types.
#[allow(deprecated)]
use morino_ui_surface::plugin::{
    NotificationKind, NotificationLevel, NotificationTarget, SystemNotificationHandle,
    SystemNotificationIntent,
};
use nsh_core::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    core::client::{ClientCore, system_notifications::NotificationCenterService},
    notifications::model::NotificationCenterView,
};

enum BridgeNotice {
    Toast { message: String, level: String },
    Activate,
}

static SENDER: Mutex<Option<UnboundedSender<BridgeNotice>>> = Mutex::new(None);
static QUEUE: Mutex<VecDeque<BridgeNotice>> = Mutex::new(VecDeque::new());

/// One toast/activation event delivered to the TSX host.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct NotificationEvent {
    pub seq: u32,
    pub activate_seq: u32,
    pub message: Option<String>,
    pub level: Option<String>,
}

/// One aggregated notification row projected for the TSX Notification Center drawer.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct NotificationItemView {
    pub key: String,
    pub backend: String,
    pub id: String,
    pub host_label: String,
    pub workspace_label: Option<String>,
    pub title: String,
    pub body: String,
    pub severity: String,
    pub pending: bool,
    pub read: bool,
    pub resolved: bool,
    pub host_online: bool,
    pub updated_at_ms: f64,
    pub highlighted: bool,
}

/// Reactive Notification Center snapshot consumed by the TSX drawer and sidebar bell badge.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct NotificationCenterSnapshot {
    pub items: Vec<NotificationItemView>,
    pub unread_count: u32,
    pub pending_count: u32,
    pub any_host_offline: bool,
    pub any_host_connecting: bool,
    pub availability: String,
    pub notice: Option<String>,
    pub open_center_seq: u32,
}

fn send_notice(notice: BridgeNotice) {
    if let Some(sender) = SENDER.lock().ok().and_then(|slot| slot.clone()) {
        let _ = sender.send(notice);
    } else if let Ok(mut queue) = QUEUE.lock() {
        queue.push_back(notice);
    }
}

/// Publishes one toast event to the TSX host (or queues it until start).
pub fn publish(message: String, level: String) {
    if message.is_empty() {
        return;
    }
    send_notice(BridgeNotice::Toast { message, level });
}

/// Requests that the TSX host show and focus the main window after an OS notification click.
pub fn publish_activation() {
    send_notice(BridgeNotice::Activate);
}

#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback plugin bridge helper for daemons without notifications.v1"
)]
#[allow(deprecated)]
fn parse_level(raw: &str) -> NotificationLevel {
    match raw {
        "success" => NotificationLevel::Success,
        "warning" => NotificationLevel::Warning,
        "error" => NotificationLevel::Error,
        _ => NotificationLevel::Info,
    }
}

#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback plugin bridge helper for daemons without notifications.v1"
)]
#[allow(deprecated)]
fn parse_kind(raw: &str) -> NotificationKind {
    match raw {
        "task" => NotificationKind::Task,
        _ => NotificationKind::Event,
    }
}

#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback plugin bridge helper for daemons without notifications.v1"
)]
fn parse_resource_key(raw: &str) -> Option<ResourceKey> {
    let (kind, key) = raw.split_once(':')?;
    if kind.is_empty() || key.is_empty() {
        return None;
    }
    let static_kind: &'static str = match kind {
        "session" => "session",
        "subagent" => "subagent",
        "terminal" => "terminal",
        "files" => "files",
        "git" => "git",
        _ => return None,
    };
    Some(ResourceKey::new(static_kind, key.to_owned()))
}

#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback plugin bridge helper for daemons without notifications.v1"
)]
#[allow(deprecated)]
fn system_handle() -> Option<SystemNotificationHandle> {
    let core = ClientCore::current()?;
    let frame = core.surface.frame.try_borrow().ok()?;
    frame
        .state()
        .services()
        .services
        .service::<SystemNotificationHandle>()
        .as_deref()
        .cloned()
}

fn center_service() -> Option<std::rc::Rc<NotificationCenterService>> {
    let core = ClientCore::current()?;
    core.bridge.notification_center.borrow().clone()
}

fn project_center(
    service: &NotificationCenterService,
    view: &NotificationCenterView,
) -> NotificationCenterSnapshot {
    let items = view
        .items
        .iter()
        .map(|entry| {
            let (title, body) =
                service.render_item(&entry.record, entry.workspace_label.as_deref());
            let severity = match entry.record.severity {
                NotificationSeverity::Info => "info",
                NotificationSeverity::Success => "success",
                NotificationSeverity::Warning => "warning",
                NotificationSeverity::Error => "error",
            };
            let highlighted = view
                .highlight
                .as_ref()
                .is_some_and(|(b, id)| b == &entry.backend && id == &entry.record.id);
            NotificationItemView {
                key: format!("{}:{}", entry.backend.as_str(), entry.record.id),
                backend: entry.backend.as_str().to_owned(),
                id: entry.record.id.as_str().to_owned(),
                host_label: entry.host_label.clone(),
                workspace_label: entry.workspace_label.clone(),
                title,
                body,
                severity: severity.to_owned(),
                pending: entry.record.disposition == NotificationDisposition::Task
                    && !entry.record.is_resolved(),
                read: entry.record.is_read(),
                resolved: entry.record.is_resolved(),
                host_online: entry.host_online,
                updated_at_ms: entry.record.updated_at_ms as f64,
                highlighted,
            }
        })
        .collect();
    NotificationCenterSnapshot {
        items,
        unread_count: u32::try_from(view.unread_count).unwrap_or(u32::MAX),
        pending_count: u32::try_from(view.pending_count).unwrap_or(u32::MAX),
        any_host_offline: view.any_host_offline,
        any_host_connecting: view.any_host_connecting,
        availability: view.availability.as_str().to_owned(),
        notice: view.notice.map(|n| n.as_str().to_owned()),
        open_center_seq: view.open_center_seq as u32,
    }
}

/// Notification and Notification Center bridge used by the TSX shell and Rust error paths.
#[module]
pub struct MorinoNotifications;

#[module]
impl MorinoNotifications {
    /// Starts the toast/activation event stream and flushes queued events.
    pub fn start(_cx: &mut ModuleCx) -> Signal<NotificationEvent> {
        let state = global::<NotificationEvent>();
        state.set(NotificationEvent::default());
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<BridgeNotice>();
        if let Ok(mut slot) = SENDER.lock() {
            *slot = Some(sender.clone());
        }
        if let Ok(mut queue) = QUEUE.lock() {
            while let Some(notice) = queue.pop_front() {
                let _ = sender.send(notice);
            }
        }
        spawn(async move {
            while let Some(notice) = receiver.recv().await {
                match notice {
                    BridgeNotice::Toast { message, level } => {
                        state.update(|event| {
                            event.seq = event.seq.wrapping_add(1);
                            event.message = Some(message);
                            event.level = Some(level);
                        });
                    }
                    BridgeNotice::Activate => {
                        state.update(|event| {
                            event.activate_seq = event.activate_seq.wrapping_add(1);
                        });
                    }
                }
            }
        });
        state
    }

    /// Subscribes to the per-core reactive Notification Center snapshot.
    pub fn center_state(_cx: &mut ModuleCx) -> Signal<NotificationCenterSnapshot> {
        let state = global::<NotificationCenterSnapshot>();
        let core = ClientCore::ensure_for_tsx();
        if let Some(service) = core.bridge.notification_center.borrow().clone() {
            let initial = service.view().with_untracked(|v| project_center(&service, v));
            if state.get_untracked() != initial {
                state.set(initial);
            }
            if !core.bridge.notifications_center_started.replace(true) {
                let locale_signal = core.surface.frame.try_borrow().ok().map(|f| {
                    f.state().snapshot().locale
                });
                effect(move || {
                    if let Some(locale) = locale_signal {
                        locale.with(|_| {});
                    }
                    let next = service.view().with(|v| project_center(&service, v));
                    nsh_core::element::spawn(async move {
                        if state.get_untracked() != next {
                            state.set(next);
                        }
                    });
                });
            }
        }
        state
    }

    /// Marks one notification read or unread on its owning host (no replay).
    pub fn mark_read(backend: String, id: String, read: bool) -> bool {
        center_service().is_some_and(|svc| svc.mark_read(&backend, &id, read))
    }

    /// Marks all unread notifications read across online hosts (no replay).
    pub fn mark_all_read() -> bool {
        center_service().is_some_and(|svc| svc.mark_all_read())
    }

    /// Clears non-pending recent notifications across online hosts (keeps active pending tasks).
    pub fn clear_recent() -> bool {
        center_service().is_some_and(|svc| svc.clear_recent())
    }

    /// Routes to a notification's target workspace/resource and marks it read.
    pub fn open_notification(backend: String, id: String) -> bool {
        center_service().is_some_and(|svc| svc.open_notification(&backend, &id))
    }

    /// Requests OS notification permission following an explicit user click.
    pub fn request_permission() -> bool {
        if let Some(svc) = center_service() {
            svc.request_permission();
            true
        } else {
            false
        }
    }

    /// Opens the OS notification settings pane.
    pub fn open_system_settings() -> bool {
        if let Some(svc) = center_service() {
            svc.open_system_settings();
            true
        } else {
            false
        }
    }

    /// Publishes a toast event from TSX or native code.
    pub fn publish(message: String, level: String) -> bool {
        publish(message, level);
        true
    }

    /// Raises a system notification through the shared plugin notification handle.
    ///
    /// @deprecated DEPRECATED(notifications-legacy): fallback plugin notification bridge for daemons without notifications.v1 (currently zero callers); use daemon-authoritative notifications instead.
    #[allow(clippy::too_many_arguments, deprecated)]
    pub fn raise_system(
        plugin_id: String,
        dedupe_key: String,
        title: String,
        body: String,
        level: String,
        kind: String,
        workspace_key_json: String,
        resource_key: Option<String>,
    ) -> bool {
        let Ok(workspace) = serde_json::from_str::<WorkspaceKey>(&workspace_key_json) else {
            return false;
        };
        let Some(handle) = system_handle() else {
            return false;
        };
        let target = match resource_key.and_then(|raw| parse_resource_key(&raw)) {
            Some(resource) => NotificationTarget::Panel {
                workspace,
                resource,
            },
            None => NotificationTarget::Workspace { workspace },
        };
        handle.raise(SystemNotificationIntent {
            plugin_id,
            dedupe_key,
            title: UiText::verbatim(title),
            body: UiText::verbatim(body),
            level: parse_level(&level),
            kind: parse_kind(&kind),
            target,
        });
        true
    }

    /// Resolves and withdraws a previously raised plugin system notification.
    ///
    /// @deprecated DEPRECATED(notifications-legacy): fallback plugin notification bridge for daemons without notifications.v1 (currently zero callers); use daemon-authoritative notifications instead.
    #[allow(deprecated)]
    pub fn resolve_system(plugin_id: String, dedupe_key: String) -> bool {
        let Some(handle) = system_handle() else {
            return false;
        };
        handle.resolve(plugin_id, dedupe_key);
        true
    }
}
