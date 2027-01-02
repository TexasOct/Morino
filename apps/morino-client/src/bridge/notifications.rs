//! Reactive notification event and Notification Center bridge exported as `MorinoNotifications`.

use std::{collections::VecDeque, sync::Mutex};

use morino_domain::notification::{NotificationDisposition, NotificationSeverity};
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
            if state.with_untracked(|cur| cur != &initial) {
                let _ = state.try_set(initial);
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
                        if state.with_untracked(|cur| cur != &next) {
                            let _ = state.try_set(next);
                        }
                    });
                });
                let cleanup_core = core.clone();
                cleanup(move || {
                    cleanup_core.bridge.notifications_center_started.set(false);
                });
            }
        }
        state
    }

    /// Marks one notification read or unread on its owning host (no replay).
    pub fn mark_read(backend: String, id: String, read: bool, _cx: &mut ModuleCx) {
        if let Some(svc) = center_service() {
            let _ = svc.mark_read(&backend, &id, read);
        }
    }

    /// Marks all unread notifications read across online hosts (no replay).
    pub fn mark_all_read(_cx: &mut ModuleCx) {
        if let Some(svc) = center_service() {
            let _ = svc.mark_all_read();
        }
    }

    /// Clears non-pending recent notifications across online hosts (keeps active pending tasks).
    pub fn clear_recent(_cx: &mut ModuleCx) {
        if let Some(svc) = center_service() {
            let _ = svc.clear_recent();
        }
    }

    /// Routes to a notification's target workspace/resource and marks it read.
    pub fn open_notification(backend: String, id: String, _cx: &mut ModuleCx) {
        if let Some(svc) = center_service() {
            let _ = svc.open_notification(&backend, &id);
        }
    }

    /// Requests OS notification permission following an explicit user click.
    pub fn request_permission(_cx: &mut ModuleCx) {
        if let Some(svc) = center_service() {
            svc.request_permission();
        }
    }

    /// Opens the OS notification settings pane.
    pub fn open_system_settings(_cx: &mut ModuleCx) {
        if let Some(svc) = center_service() {
            svc.open_system_settings();
        }
    }

    /// Publishes a toast event from TSX or native code.
    pub fn publish(message: String, level: String) -> bool {
        publish(message, level);
        true
    }
}
