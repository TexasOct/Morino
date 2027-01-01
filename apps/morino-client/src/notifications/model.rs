//! Multi-host notification aggregator keyed by `(BackendId, NotificationId)`.

use std::collections::{HashMap, HashSet};

use morino_api::{
    BackendId,
    notifications::{NotificationBaseline, NotificationDelta},
};
use morino_domain::notification::{
    NotificationArgs, NotificationDisposition, NotificationId, NotificationKey,
    NotificationProducer, NotificationRecord, NotificationResolution, NotificationResource,
    NotificationSeverity, NotificationTarget, NotificationTemplate,
};
use morino_i18n::message::UiText;
// DEPRECATED(notifications-legacy): fallback plugin intent types for daemons without `notifications.v1`.
#[allow(deprecated)]
use morino_ui_surface::plugin::{
    NotificationKind, NotificationLevel, NotificationTarget as LegacyNotificationTarget,
    SystemNotificationCommand, SystemNotificationIntent,
};
use morino_ui_workspace::snapshot::Snapshot;
use morino_wire::notifications::apply_delta;

// DEPRECATED(notifications-legacy): fallback legacy ResourceKey decoder.
#[allow(deprecated)]
use super::router::legacy_resource_to_domain;
use crate::platform::notifications::NotifierAvailability;

/// Reason a notification activation fell back to the in-app Notification Center.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoutingNotice {
    HostOffline,
    TargetUnavailable,
}

impl RoutingNotice {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::HostOffline => "host_offline",
            Self::TargetUnavailable => "target_unavailable",
        }
    }
}

/// One aggregated business notification across live and offline cached hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AggregatedNotification {
    pub(crate) backend: BackendId,
    pub(crate) host_label: String,
    pub(crate) workspace_label: Option<String>,
    pub(crate) record: NotificationRecord,
    pub(crate) host_online: bool,
}

/// Read-only view published to the Notification Center drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NotificationCenterView {
    pub(crate) items: Vec<AggregatedNotification>,
    pub(crate) unread_count: usize,
    pub(crate) pending_count: usize,
    pub(crate) any_host_offline: bool,
    pub(crate) any_host_connecting: bool,
    pub(crate) availability: NotifierAvailability,
    pub(crate) highlight: Option<(BackendId, NotificationId)>,
    pub(crate) notice: Option<RoutingNotice>,
    pub(crate) open_center_seq: u64,
}

impl Default for NotificationCenterView {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            unread_count: 0,
            pending_count: 0,
            any_host_offline: false,
            any_host_connecting: false,
            availability: NotifierAvailability::NotDetermined,
            highlight: None,
            notice: None,
            open_center_seq: 0,
        }
    }
}

/// One deliverable event observed after baseline (or a legacy plugin intent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IncomingNotificationEvent {
    Upsert {
        backend: BackendId,
        record: NotificationRecord,
        deliverable: bool,
    },
    Resolved {
        backend: BackendId,
        id: NotificationId,
    },
    ReadChanged {
        backend: BackendId,
        id: NotificationId,
        read: bool,
    },
    Pruned {
        backend: BackendId,
        ids: Vec<NotificationId>,
    },
}

/// Fallback notification raised by legacy plugins for non-authoritative daemons.
#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback notification record for daemons without notifications.v1"
)]
#[derive(Clone, Debug)]
pub(crate) struct LegacyNotice {
    pub(crate) id: u64,
    pub(crate) title: UiText,
    pub(crate) body: UiText,
    pub(crate) severity: NotificationSeverity,
    pub(crate) disposition: NotificationDisposition,
    #[allow(deprecated)]
    pub(crate) target: LegacyNotificationTarget,
    pub(crate) read: bool,
    pub(crate) resolved: bool,
    pub(crate) updated_at_ms: u64,
}

#[derive(Default)]
struct HostBucket {
    host_label: String,
    online: bool,
    baseline: Option<NotificationBaseline>,
}

/// Aggregates authoritative per-backend streams and legacy plugin fallback notices.
#[derive(Default)]
pub(crate) struct NotificationAggregator {
    hosts: HashMap<BackendId, HostBucket>,
    workspace_labels: HashMap<(BackendId, String), String>,
    last_processed_seq: u64,
    // DEPRECATED(notifications-legacy): fallback aggregator state for daemons without `notifications.v1`.
    next_legacy_id: u64,
    #[allow(deprecated)]
    legacy_records: Vec<LegacyNotice>,
    legacy_index: HashMap<(String, String), u64>,
    legacy_seq: u64,
    any_host_offline: bool,
    any_host_connecting: bool,
}

impl NotificationAggregator {
    /// Syncs multi-host authoritative baselines and sequenced deltas from a `Snapshot`.
    pub(crate) fn sync_snapshot(&mut self, snapshot: &Snapshot) -> Vec<IncomingNotificationEvent> {
        let mut events = Vec::new();
        let mut present_backends = HashSet::new();
        let mut any_offline = false;
        let mut any_connecting = false;

        for daemon in &snapshot.daemons {
            if daemon.connecting {
                any_connecting = true;
            }
            if !daemon.connected && !daemon.connecting {
                any_offline = true;
            }
            let Some(backend) = daemon
                .service
                .as_ref()
                .map(|s| s.backend.clone())
                .or_else(|| daemon.verified_backend.clone())
            else {
                continue;
            };
            present_backends.insert(backend.clone());
            let host_label = daemon
                .hostname
                .clone()
                .unwrap_or_else(|| daemon.label.clone());
            let bucket = self.hosts.entry(backend.clone()).or_default();
            bucket.host_label = host_label;
            bucket.online = daemon.connected;
            for ws in &daemon.workspaces {
                self.workspace_labels.insert(
                    (backend.clone(), ws.key.workspace.as_str().to_owned()),
                    ws.title.clone(),
                );
            }
        }

        if snapshot.daemons.is_empty() {
            if snapshot.connected {
                if let Some(service) = snapshot
                    .registry_service
                    .as_ref()
                    .or(snapshot.service.as_ref())
                {
                    let backend = service.backend.clone();
                    present_backends.insert(backend.clone());
                    let bucket = self.hosts.entry(backend.clone()).or_default();
                    bucket.host_label = snapshot
                        .server_hostname
                        .clone()
                        .unwrap_or_else(|| backend.as_str().to_owned());
                    bucket.online = true;
                    for ws in &snapshot.workspaces {
                        self.workspace_labels.insert(
                            (backend.clone(), ws.key.workspace.as_str().to_owned()),
                            ws.title.clone(),
                        );
                    }
                }
            } else {
                any_connecting = true;
            }
        }

        self.any_host_offline = any_offline;
        self.any_host_connecting = any_connecting;

        // Mark hosts absent from `daemons` offline only if they have cached records;
        // drop them only once explicitly removed from the configured daemon list.
        if !snapshot.daemons.is_empty() {
            self.hosts
                .retain(|backend, _| present_backends.contains(backend));
        }

        for (backend, baseline) in snapshot.notification_baselines.iter() {
            let bucket = self.hosts.entry(backend.clone()).or_default();
            if bucket.host_label.is_empty() {
                bucket.host_label = snapshot.daemon_display_name(backend);
            }
            bucket.online = true;
            // Reconnect/reset baselines never produce deliverable OS banners.
            bucket.baseline = Some((**baseline).clone());
        }

        for entry in snapshot.notification_deltas.iter() {
            if entry.seq <= self.last_processed_seq {
                continue;
            }
            self.last_processed_seq = entry.seq;
            if let Some(bucket) = self.hosts.get_mut(&entry.backend)
                && let Some(baseline) = &mut bucket.baseline
            {
                apply_delta(baseline, &entry.delta);
            }
            match &entry.delta {
                NotificationDelta::Upsert {
                    record,
                    deliverable,
                } => {
                    events.push(IncomingNotificationEvent::Upsert {
                        backend: entry.backend.clone(),
                        record: record.clone(),
                        deliverable: *deliverable,
                    });
                }
                NotificationDelta::Resolved { id, .. } => {
                    events.push(IncomingNotificationEvent::Resolved {
                        backend: entry.backend.clone(),
                        id: id.clone(),
                    });
                }
                NotificationDelta::ReadChanged { id, read_at_ms, .. } => {
                    events.push(IncomingNotificationEvent::ReadChanged {
                        backend: entry.backend.clone(),
                        id: id.clone(),
                        read: read_at_ms.is_some(),
                    });
                }
                NotificationDelta::Pruned { ids } => {
                    if !ids.is_empty() {
                        events.push(IncomingNotificationEvent::Pruned {
                            backend: entry.backend.clone(),
                            ids: ids.clone(),
                        });
                    }
                }
            }
        }

        events
    }

    /// Applies one batch of legacy plugin intents (only non-authoritative daemons emit here).
    #[deprecated(
        note = "DEPRECATED(notifications-legacy): fallback notification record for daemons without notifications.v1"
    )]
    #[allow(deprecated)]
    pub(crate) fn apply_legacy_commands(
        &mut self,
        commands: Vec<SystemNotificationCommand>,
        now_ms: u64,
    ) -> Vec<(LegacyNotice, bool)> {
        let mut raised_or_resolved = Vec::new();
        for command in commands {
            match command {
                SystemNotificationCommand::Raise(intent) => {
                    if let Some(notice) = self.insert_legacy(intent, now_ms) {
                        raised_or_resolved.push((notice, true));
                    }
                }
                SystemNotificationCommand::Resolve {
                    plugin_id,
                    dedupe_key,
                } => {
                    let key = (plugin_id, dedupe_key);
                    if let Some(&id) = self.legacy_index.get(&key)
                        && let Some(record) = self.legacy_records.iter_mut().find(|r| r.id == id)
                    {
                        record.resolved = true;
                        record.read = true;
                        record.updated_at_ms = now_ms;
                        raised_or_resolved.push((record.clone(), false));
                    }
                }
            }
        }
        raised_or_resolved
    }

    #[deprecated(
        note = "DEPRECATED(notifications-legacy): fallback notification record for daemons without notifications.v1"
    )]
    #[allow(deprecated)]
    fn insert_legacy(
        &mut self,
        intent: SystemNotificationIntent,
        now_ms: u64,
    ) -> Option<LegacyNotice> {
        let key = (intent.plugin_id.clone(), intent.dedupe_key.clone());
        if self.legacy_index.contains_key(&key) {
            return None;
        }
        self.next_legacy_id = self.next_legacy_id.wrapping_add(1).max(1);
        let id = self.next_legacy_id;
        let severity = match intent.level {
            NotificationLevel::Info => NotificationSeverity::Info,
            NotificationLevel::Success => NotificationSeverity::Success,
            NotificationLevel::Warning => NotificationSeverity::Warning,
            NotificationLevel::Error => NotificationSeverity::Error,
        };
        let disposition = match intent.kind {
            NotificationKind::Event => NotificationDisposition::Event,
            NotificationKind::Task => NotificationDisposition::Task,
        };
        let notice = LegacyNotice {
            id,
            title: intent.title,
            body: intent.body,
            severity,
            disposition,
            target: intent.target,
            read: false,
            resolved: false,
            updated_at_ms: now_ms,
        };
        self.legacy_index.insert(key, id);
        self.legacy_records.push(notice.clone());
        self.legacy_seq = self.legacy_seq.wrapping_add(1);
        if self.legacy_records.len() > 256 {
            let mut removed = HashSet::new();
            let excess = self.legacy_records.len() - 256;
            let mut count = 0;
            self.legacy_records.retain(|r| {
                if count < excess && (r.resolved || r.read) {
                    count += 1;
                    removed.insert(r.id);
                    false
                } else {
                    true
                }
            });
            self.legacy_index.retain(|_, v| !removed.contains(v));
        }
        Some(notice)
    }

    #[deprecated(
        note = "DEPRECATED(notifications-legacy): fallback notification record for daemons without notifications.v1"
    )]
    #[allow(deprecated)]
    pub(crate) fn legacy_notice(&self, id: u64) -> Option<&LegacyNotice> {
        self.legacy_records.iter().find(|r| r.id == id)
    }

    #[deprecated(
        note = "DEPRECATED(notifications-legacy): fallback notification record for daemons without notifications.v1"
    )]
    #[allow(deprecated)]
    pub(crate) fn mark_legacy_read(&mut self, id: u64, read: bool) -> bool {
        if let Some(notice) = self.legacy_records.iter_mut().find(|r| r.id == id)
            && notice.read != read
        {
            notice.read = read;
            return true;
        }
        false
    }

    #[deprecated(
        note = "DEPRECATED(notifications-legacy): fallback notification record for daemons without notifications.v1"
    )]
    #[allow(deprecated)]
    pub(crate) fn mark_all_legacy_read(&mut self) -> usize {
        let mut changed = 0;
        for notice in &mut self.legacy_records {
            if !notice.read && !notice.resolved {
                notice.read = true;
                changed += 1;
            }
        }
        changed
    }

    #[deprecated(
        note = "DEPRECATED(notifications-legacy): fallback notification record for daemons without notifications.v1"
    )]
    #[allow(deprecated)]
    pub(crate) fn clear_legacy_recent(&mut self) -> Vec<u64> {
        let mut removed = HashSet::new();
        self.legacy_records.retain(|notice| {
            let keep = notice.disposition == NotificationDisposition::Task && !notice.resolved;
            if !keep {
                removed.insert(notice.id);
            }
            keep
        });
        if !removed.is_empty() {
            self.legacy_index.retain(|_, id| !removed.contains(id));
        }
        removed.into_iter().collect()
    }

    #[deprecated(
        note = "DEPRECATED(notifications-legacy): fallback notification record for daemons without notifications.v1"
    )]
    #[allow(dead_code, deprecated)]
    pub(crate) fn legacy_notices(&self) -> &[LegacyNotice] {
        &self.legacy_records
    }

    pub(crate) fn find_record(
        &self,
        backend: &BackendId,
        id: &NotificationId,
    ) -> Option<(NotificationRecord, bool)> {
        let bucket = self.hosts.get(backend)?;
        let record = bucket
            .baseline
            .as_ref()?
            .records
            .iter()
            .find(|r| &r.id == id)?
            .clone();
        Some((record, bucket.online))
    }

    pub(crate) fn is_host_online(&self, backend: &BackendId) -> bool {
        self.hosts.get(backend).is_some_and(|b| b.online)
    }

    pub(crate) fn optimistic_mark_read(
        &mut self,
        backend: &BackendId,
        id: &NotificationId,
        read: bool,
        now_ms: u64,
    ) {
        if let Some(bucket) = self.hosts.get_mut(backend)
            && let Some(baseline) = &mut bucket.baseline
            && let Some(record) = baseline.records.iter_mut().find(|r| &r.id == id)
        {
            record.read_at_ms = read.then_some(now_ms);
            baseline.unread_count = baseline
                .records
                .iter()
                .filter(|r| !r.is_read() && !r.is_resolved())
                .count();
        }
    }

    pub(crate) fn optimistic_clear_recent(&mut self, backend: &BackendId) -> Vec<NotificationId> {
        let Some(bucket) = self.hosts.get_mut(backend) else {
            return Vec::new();
        };
        let Some(baseline) = &mut bucket.baseline else {
            return Vec::new();
        };
        let mut removed = Vec::new();
        baseline.records.retain(|record| {
            if record.is_pending_task() {
                true
            } else {
                removed.push(record.id.clone());
                false
            }
        });
        if !removed.is_empty() {
            baseline.unread_count = baseline
                .records
                .iter()
                .filter(|r| !r.is_read() && !r.is_resolved())
                .count();
            baseline.pending_count = baseline
                .records
                .iter()
                .filter(|r| r.is_pending_task())
                .count();
        }
        removed
    }

    pub(crate) fn online_authoritative_backends(&self) -> Vec<BackendId> {
        self.hosts
            .iter()
            .filter(|(_, bucket)| bucket.online && bucket.baseline.is_some())
            .map(|(backend, _)| backend.clone())
            .collect()
    }

    pub(crate) fn build_view(
        &self,
        availability: NotifierAvailability,
        highlight: Option<(BackendId, NotificationId)>,
        notice: Option<RoutingNotice>,
        open_center_seq: u64,
    ) -> NotificationCenterView {
        let mut items = Vec::new();
        for (backend, bucket) in &self.hosts {
            let Some(baseline) = &bucket.baseline else {
                continue;
            };
            for record in &baseline.records {
                let ws_label = self
                    .workspace_labels
                    .get(&(backend.clone(), record.target.workspace_id.as_str().to_owned()))
                    .cloned()
                    .or_else(|| record.args.workspace_label.clone());
                items.push(AggregatedNotification {
                    backend: backend.clone(),
                    host_label: bucket.host_label.clone(),
                    workspace_label: ws_label,
                    record: record.clone(),
                    host_online: bucket.online,
                });
            }
        }
        // DEPRECATED(notifications-legacy): project fallback legacy records as `legacy-{id}`.
        #[allow(deprecated)]
        for legacy in &self.legacy_records {
            let workspace = legacy.target.workspace();
            let ws_label = self
                .workspace_labels
                .get(&(
                    workspace.backend.clone(),
                    workspace.workspace.as_str().to_owned(),
                ))
                .cloned();
            let resource = match &legacy.target {
                LegacyNotificationTarget::Workspace { .. } => NotificationResource::Workspace,
                LegacyNotificationTarget::Panel { resource, .. } => {
                    legacy_resource_to_domain(resource)
                }
            };
            let record = NotificationRecord {
                id: NotificationId::parse(format!("legacy-{}", legacy.id))
                    .expect("valid legacy id"),
                key: NotificationKey::new(
                    NotificationProducer::sessions(),
                    format!("legacy:{}", legacy.id),
                )
                .expect("valid legacy key"),
                template: NotificationTemplate::GenericNotice,
                args: NotificationArgs {
                    workspace_label: ws_label.clone(),
                    session_label: None,
                    summary: None,
                    detail_code: None,
                },
                severity: legacy.severity,
                disposition: legacy.disposition,
                target: NotificationTarget {
                    workspace_id: workspace.workspace.clone(),
                    resource,
                    focus: None,
                },
                service_epoch: 0,
                created_at_ms: legacy.updated_at_ms,
                updated_at_ms: legacy.updated_at_ms,
                revision: 1,
                read_at_ms: legacy.read.then_some(legacy.updated_at_ms),
                resolved_at_ms: legacy.resolved.then_some(legacy.updated_at_ms),
                resolution: legacy.resolved.then_some(NotificationResolution::SourceResolved),
            };
            items.push(AggregatedNotification {
                backend: workspace.backend.clone(),
                host_label: self
                    .hosts
                    .get(&workspace.backend)
                    .map(|b| b.host_label.clone())
                    .unwrap_or_else(|| workspace.backend.as_str().to_owned()),
                workspace_label: ws_label,
                record,
                host_online: self.is_host_online(&workspace.backend),
            });
        }
        items.sort_by(|a, b| {
            b.record
                .is_pending_task()
                .cmp(&a.record.is_pending_task())
                .then_with(|| b.record.updated_at_ms.cmp(&a.record.updated_at_ms))
                .then_with(|| b.record.revision.cmp(&a.record.revision))
        });
        let unread_count = items
            .iter()
            .filter(|i| !i.record.is_read() && !i.record.is_resolved())
            .count();
        let pending_count = items.iter().filter(|i| i.record.is_pending_task()).count();
        NotificationCenterView {
            items,
            unread_count,
            pending_count,
            any_host_offline: self.any_host_offline,
            any_host_connecting: self.any_host_connecting,
            availability,
            highlight,
            notice,
            open_center_seq,
        }
    }
}
