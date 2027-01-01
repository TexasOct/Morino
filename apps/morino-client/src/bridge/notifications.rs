//! Reactive notification event bridge exported as `MorinoNotifications`.

use std::{collections::VecDeque, sync::Mutex};

use morino_api::WorkspaceKey;
use morino_i18n::message::UiText;
use morino_ui_surface::plugin::{
    NotificationKind, NotificationLevel, NotificationTarget, ResourceKey, SystemNotificationHandle,
    SystemNotificationIntent,
};
use nsh_core::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

use crate::core::client::ClientCore;

enum BridgeNotice {
    Toast { message: String, level: String },
    Activate,
}

static SENDER: Mutex<Option<UnboundedSender<BridgeNotice>>> = Mutex::new(None);
static QUEUE: Mutex<VecDeque<BridgeNotice>> = Mutex::new(VecDeque::new());

/// One notification event delivered to the TSX toast stack and activation listener.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct NotificationEvent {
    pub seq: u32,
    pub activate_seq: u32,
    pub message: Option<String>,
    pub level: Option<String>,
}

fn send_notice(notice: BridgeNotice) {
    if let Some(sender) = SENDER.lock().ok().and_then(|slot| slot.clone()) {
        let _ = sender.send(notice);
    } else if let Ok(mut queue) = QUEUE.lock() {
        queue.push_back(notice);
    }
}

/// Publishes one notification event to the TSX host (or queues it until start).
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

fn parse_level(raw: &str) -> NotificationLevel {
    match raw {
        "success" => NotificationLevel::Success,
        "warning" => NotificationLevel::Warning,
        "error" => NotificationLevel::Error,
        _ => NotificationLevel::Info,
    }
}

fn parse_kind(raw: &str) -> NotificationKind {
    match raw {
        "task" => NotificationKind::Task,
        _ => NotificationKind::Event,
    }
}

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

/// Notification bridge used by the TSX shell and Rust error paths.
#[module]
pub struct MorinoNotifications;

#[module]
impl MorinoNotifications {
    /// Starts the notification stream and flushes queued events.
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

    /// Publishes a notification event from TSX or native code.
    pub fn publish(message: String, level: String) -> bool {
        publish(message, level);
        true
    }

    /// Raises a system notification through the shared plugin notification handle.
    #[allow(clippy::too_many_arguments)]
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
    pub fn resolve_system(plugin_id: String, dedupe_key: String) -> bool {
        let Some(handle) = system_handle() else {
            return false;
        };
        handle.resolve(plugin_id, dedupe_key);
        true
    }
}
