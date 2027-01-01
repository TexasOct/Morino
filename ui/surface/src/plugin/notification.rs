//! Host-agnostic system notification intent queue shared through `ServiceContainer`.
//!
//! DEPRECATED(notifications-legacy): fallback channel kept only for daemons that
//! do not advertise `notifications.v1`. Remove once pre-`notifications.v1`
//! fallback support is retired; use daemon-authoritative `observe.notifications`.
//!
//! Feature plugins emit typed intents and resolve keys here without depending
//! on NSH notification APIs or client-level delivery policies.

#![allow(deprecated)]

use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::{Arc, Mutex},
};

use morino_api::WorkspaceKey;
use morino_i18n::message::UiText;

use super::ResourceKey;

/// Semantic severity/tone for a system notification.
#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback channel for daemons without notifications.v1; use daemon observe.notifications instead"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotificationLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// Delivery lifecycle category for a system notification.
#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback channel for daemons without notifications.v1; use daemon observe.notifications instead"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotificationKind {
    /// One-shot outcome (completed, failed, crashed).
    Event,
    /// Ongoing attention item that can be withdrawn once resolved.
    Task,
}

/// Destination opened when the user presses a system notification.
#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback channel for daemons without notifications.v1; use daemon observe.notifications instead"
)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NotificationTarget {
    Workspace {
        workspace: WorkspaceKey,
    },
    Panel {
        workspace: WorkspaceKey,
        resource: ResourceKey,
    },
}

impl NotificationTarget {
    pub fn workspace(&self) -> &WorkspaceKey {
        match self {
            Self::Workspace { workspace } | Self::Panel { workspace, .. } => workspace,
        }
    }
}

/// One system notification raised by a plugin.
#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback channel for daemons without notifications.v1; use daemon observe.notifications instead"
)]
#[derive(Clone, Debug, PartialEq)]
pub struct SystemNotificationIntent {
    pub plugin_id: String,
    pub dedupe_key: String,
    pub title: UiText,
    pub body: UiText,
    pub level: NotificationLevel,
    pub kind: NotificationKind,
    pub target: NotificationTarget,
}

/// Commands queued from plugins to the host system-notification engine.
#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback channel for daemons without notifications.v1; use daemon observe.notifications instead"
)]
#[derive(Clone, Debug, PartialEq)]
pub enum SystemNotificationCommand {
    Raise(SystemNotificationIntent),
    Resolve {
        plugin_id: String,
        dedupe_key: String,
    },
}

/// Cloneable producer handle registered in `ServiceContainer`.
#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback channel for daemons without notifications.v1; use daemon observe.notifications instead"
)]
#[derive(Clone, Default)]
pub struct SystemNotificationHandle {
    queue: Arc<Mutex<VecDeque<SystemNotificationCommand>>>,
    wake: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl SystemNotificationHandle {
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs the host wake callback fired whenever a command is enqueued.
    pub fn set_wake(&self, wake: Option<Rc<dyn Fn()>>) {
        *self.wake.borrow_mut() = wake;
    }

    /// Enqueues a system notification intent.
    pub fn raise(&self, intent: SystemNotificationIntent) {
        if intent.plugin_id.is_empty() || intent.dedupe_key.is_empty() {
            return;
        }
        if let Ok(mut queue) = self.queue.lock() {
            queue.push_back(SystemNotificationCommand::Raise(intent));
        }
        self.notify();
    }

    /// Marks an earlier notification resolved and withdraws any active OS banner.
    pub fn resolve(&self, plugin_id: impl Into<String>, dedupe_key: impl Into<String>) {
        let plugin_id = plugin_id.into();
        let dedupe_key = dedupe_key.into();
        if plugin_id.is_empty() || dedupe_key.is_empty() {
            return;
        }
        if let Ok(mut queue) = self.queue.lock() {
            queue.push_back(SystemNotificationCommand::Resolve {
                plugin_id,
                dedupe_key,
            });
        }
        self.notify();
    }

    /// Drains all queued commands in FIFO order.
    pub fn drain(&self) -> Vec<SystemNotificationCommand> {
        self.queue
            .lock()
            .map(|mut queue| queue.drain(..).collect())
            .unwrap_or_default()
    }

    fn notify(&self) {
        let wake = self.wake.borrow().clone();
        if let Some(wake) = wake {
            wake();
        }
    }
}
