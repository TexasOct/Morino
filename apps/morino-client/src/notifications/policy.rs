//! Delivery matrix (§6.2), deduplication, withdrawal, and badge computation.

use std::collections::HashMap;

use morino_api::BackendId;
use morino_domain::{
    notification::{NotificationDisposition, NotificationId, NotificationRecord, NotificationSeverity},
    settings::notifications::NotificationPreferences,
};
use morino_ui_core::runtime::activity::ClientActivityMode;

use crate::platform::notifications::{NotifierAvailability, SystemNotificationId};

/// Decision produced by the §6.2 delivery matrix for one notification event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeliveryDecision {
    pub(crate) show_banner: bool,
    pub(crate) auto_mark_read: bool,
}

/// Evaluates §6.2 delivery policy without touching OS or UI APIs.
///
/// When `remote_push_registered` is `true` for the target backend on a device
/// receiving APNs/FCM push, `Task` banners during `Background` /
/// `SystemSuspended` are suppressed locally so the daemon's immediate remote
/// push does not produce a duplicate banner.
pub(crate) fn evaluate_delivery(
    record: &NotificationRecord,
    deliverable: bool,
    activity: ClientActivityMode,
    target_visible: bool,
    prefs: &NotificationPreferences,
    availability: NotifierAvailability,
    remote_push_registered: bool,
) -> DeliveryDecision {
    if record.is_resolved() {
        return DeliveryDecision {
            show_banner: false,
            auto_mark_read: false,
        };
    }
    if activity == ClientActivityMode::ForegroundActive && target_visible {
        return DeliveryDecision {
            show_banner: false,
            auto_mark_read: !record.is_read(),
        };
    }
    if !deliverable
        || record.is_read()
        || !prefs.system_enabled
        || availability != NotifierAvailability::Authorized
    {
        return DeliveryDecision {
            show_banner: false,
            auto_mark_read: false,
        };
    }
    let is_urgent = record.disposition == NotificationDisposition::Task
        || matches!(
            record.severity,
            NotificationSeverity::Error | NotificationSeverity::Warning
        );
    let show_banner = match activity {
        ClientActivityMode::ForegroundActive => is_urgent,
        ClientActivityMode::VisibleUnfocused => is_urgent || prefs.notify_on_completion,
        ClientActivityMode::Background | ClientActivityMode::SystemSuspended => {
            if remote_push_registered && record.disposition == NotificationDisposition::Task {
                false
            } else {
                is_urgent || prefs.notify_on_completion
            }
        }
    };
    DeliveryDecision {
        show_banner,
        auto_mark_read: false,
    }
}

/// Computes the Dock / app badge count respecting user preference.
pub(crate) fn desired_badge_count(unread_count: usize, prefs: &NotificationPreferences) -> usize {
    if prefs.badge_enabled { unread_count } else { 0 }
}

/// Tracks delivered OS notifications per `(BackendId, NotificationId)` to prevent
/// duplicate banners for the same revision and emit withdrawals cleanly.
#[derive(Default)]
pub(crate) struct DeliveryTracker {
    delivered_revisions: HashMap<(BackendId, NotificationId), u64>,
    last_badge: Option<usize>,
}

impl DeliveryTracker {
    /// Returns `true` when `(backend, id, revision)` has not yet been presented.
    pub(crate) fn record_delivered(
        &mut self,
        backend: &BackendId,
        id: &NotificationId,
        revision: u64,
    ) -> bool {
        let key = (backend.clone(), id.clone());
        match self.delivered_revisions.get(&key).copied() {
            Some(prev) if prev >= revision => false,
            _ => {
                self.delivered_revisions.insert(key, revision);
                true
            }
        }
    }

    /// Removes tracking and returns the OS notification ID to withdraw, if delivered.
    pub(crate) fn take_withdrawal(
        &mut self,
        backend: &BackendId,
        id: &NotificationId,
    ) -> Option<SystemNotificationId> {
        self.delivered_revisions
            .remove(&(backend.clone(), id.clone()))
            .map(|_| SystemNotificationId::authoritative(backend, id))
    }

    /// Returns `Some(count)` only when the badge value changed.
    pub(crate) fn badge_update(&mut self, count: usize) -> Option<usize> {
        if self.last_badge == Some(count) {
            None
        } else {
            self.last_badge = Some(count);
            Some(count)
        }
    }
}
