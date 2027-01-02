//! Multi-host notification aggregator keyed by `(BackendId, NotificationId)`.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use morino_api::{
    BackendId,
    notifications::{NotificationBaseline, NotificationDelta},
};
use morino_domain::notification::{NotificationId, NotificationRecord};
use morino_ui_workspace::snapshot::Snapshot;
use morino_wire::notifications::apply_delta;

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

/// One deliverable event observed after baseline.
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

#[derive(Default)]
struct HostBucket {
    host_label: String,
    online: bool,
    baseline: Option<NotificationBaseline>,
    synced_baseline: Option<Arc<NotificationBaseline>>,
}

/// Aggregates authoritative per-backend notification streams.
#[derive(Default)]
pub(crate) struct NotificationAggregator {
    hosts: HashMap<BackendId, HostBucket>,
    workspace_labels: HashMap<(BackendId, String), String>,
    last_processed_seq: u64,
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

        // Clear the synced pointer for hosts without a live baseline so
        // reconnects always resync cleanly while retaining offline cached records.
        for (backend, bucket) in &mut self.hosts {
            if !snapshot.notification_baselines.contains_key(backend) {
                bucket.synced_baseline = None;
            }
        }

        for (backend, baseline) in snapshot.notification_baselines.iter() {
            let bucket = self.hosts.entry(backend.clone()).or_default();
            if bucket.host_label.is_empty() {
                bucket.host_label = snapshot.daemon_display_name(backend);
            }
            bucket.online = true;
            // Reconnect/reset baselines never produce deliverable OS banners.
            // Only replace local (possibly optimistically updated) state when
            // the runtime publishes a new baseline `Arc`.
            if !bucket
                .synced_baseline
                .as_ref()
                .is_some_and(|prev| Arc::ptr_eq(prev, baseline))
            {
                bucket.synced_baseline = Some(Arc::clone(baseline));
                bucket.baseline = Some((**baseline).clone());
            }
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

    pub(crate) fn optimistic_mark_all_read(
        &mut self,
        backend: &BackendId,
        now_ms: u64,
    ) -> Vec<NotificationId> {
        let Some(bucket) = self.hosts.get_mut(backend) else {
            return Vec::new();
        };
        let Some(baseline) = &mut bucket.baseline else {
            return Vec::new();
        };
        let mut marked = Vec::new();
        for record in &mut baseline.records {
            if !record.is_read() && !record.is_resolved() {
                record.read_at_ms = Some(now_ms);
                marked.push(record.id.clone());
            }
        }
        if !marked.is_empty() {
            baseline.unread_count = 0;
        }
        marked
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
