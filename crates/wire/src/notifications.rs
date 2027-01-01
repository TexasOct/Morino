//! Cross-process contracts for daemon-owned business notification streams
//! (`observe.notifications`) and backend-scoped read-state commands
//! (`notifications.command`).

use morino_api::{
    BackendId,
    notifications::{
        NotificationBaseline, NotificationCommand, NotificationCommandOutcome, NotificationDelta,
        PushDeliveryJob,
    },
};
use morino_domain::notification::{
    NotificationDisposition, NotificationId, NotificationRecord, NotificationResolution,
    NotificationSeverity, NotificationTemplate, PushClientActivity, PushPlatform,
};
use serde::{Deserialize, Serialize};

use crate::{
    error::WireBackendError,
    ids::{WireBackendId, WireServiceId},
};

pub const FEATURE_NOTIFICATIONS: &str = "notifications.v1";
pub const FEATURE_NOTIFICATIONS_PUSH: &str = "notifications.push.v1";
pub const PUSH_SEND_SCHEMA_VERSION: u32 = 1;
pub const OPERATION_OBSERVE_NOTIFICATIONS: &str = "observe.notifications";
pub const OPERATION_NOTIFICATIONS_COMMAND: &str = "notifications.command";

/// Full baseline snapshot sent when opening `observe.notifications`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireNotificationBaseline {
    pub backend: WireBackendId,
    #[serde(with = "crate::ids::u128_text")]
    pub service_epoch: u128,
    pub records: Vec<NotificationRecord>,
    pub unread_count: usize,
    pub pending_count: usize,
}

impl From<&NotificationBaseline> for WireNotificationBaseline {
    fn from(value: &NotificationBaseline) -> Self {
        Self {
            backend: WireBackendId::from_api(&value.backend),
            service_epoch: value.service_epoch,
            records: value.records.clone(),
            unread_count: value.unread_count,
            pending_count: value.pending_count,
        }
    }
}

impl WireNotificationBaseline {
    pub fn to_api(&self, expected_backend: &BackendId) -> Result<NotificationBaseline, WireBackendError> {
        let backend = self.backend.to_api()?;
        if &backend != expected_backend {
            return Err(WireBackendError::invalid(
                "notification baseline backend does not match stream interest",
            ));
        }
        let unread_count = self
            .records
            .iter()
            .filter(|r| !r.is_read() && !r.is_resolved())
            .count();
        let pending_count = self.records.iter().filter(|r| r.is_pending_task()).count();
        Ok(NotificationBaseline {
            backend,
            service_epoch: self.service_epoch,
            records: self.records.clone(),
            unread_count,
            pending_count,
        })
    }
}

/// Incremental update delivered on an open `observe.notifications` stream.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireNotificationDelta {
    Upsert {
        record: NotificationRecord,
        deliverable: bool,
    },
    Resolved {
        id: NotificationId,
        revision: u64,
        resolved_at_ms: u64,
        resolution: NotificationResolution,
    },
    ReadChanged {
        id: NotificationId,
        revision: u64,
        read_at_ms: Option<u64>,
    },
    Pruned {
        ids: Vec<NotificationId>,
    },
}

impl From<&NotificationDelta> for WireNotificationDelta {
    fn from(value: &NotificationDelta) -> Self {
        match value {
            NotificationDelta::Upsert {
                record,
                deliverable,
            } => Self::Upsert {
                record: record.clone(),
                deliverable: *deliverable,
            },
            NotificationDelta::Resolved {
                id,
                revision,
                resolved_at_ms,
                resolution,
            } => Self::Resolved {
                id: id.clone(),
                revision: *revision,
                resolved_at_ms: *resolved_at_ms,
                resolution: *resolution,
            },
            NotificationDelta::ReadChanged {
                id,
                revision,
                read_at_ms,
            } => Self::ReadChanged {
                id: id.clone(),
                revision: *revision,
                read_at_ms: *read_at_ms,
            },
            NotificationDelta::Pruned { ids } => Self::Pruned { ids: ids.clone() },
        }
    }
}

impl WireNotificationDelta {
    pub fn into_api(self) -> NotificationDelta {
        match self {
            Self::Upsert {
                record,
                deliverable,
            } => NotificationDelta::Upsert {
                record,
                deliverable,
            },
            Self::Resolved {
                id,
                revision,
                resolved_at_ms,
                resolution,
            } => NotificationDelta::Resolved {
                id,
                revision,
                resolved_at_ms,
                resolution,
            },
            Self::ReadChanged {
                id,
                revision,
                read_at_ms,
            } => NotificationDelta::ReadChanged {
                id,
                revision,
                read_at_ms,
            },
            Self::Pruned { ids } => NotificationDelta::Pruned { ids },
        }
    }
}

/// Applies one incremental delta to a baseline snapshot, keeping sort order and counts consistent.
pub fn apply_delta(baseline: &mut NotificationBaseline, delta: &NotificationDelta) {
    match delta {
        NotificationDelta::Upsert { record, .. } => {
            if let Some(existing) = baseline.records.iter_mut().find(|r| r.id == record.id) {
                if record.revision >= existing.revision {
                    *existing = record.clone();
                }
            } else {
                baseline.records.push(record.clone());
            }
        }
        NotificationDelta::Resolved {
            id,
            revision,
            resolved_at_ms,
            resolution,
        } => {
            if let Some(existing) = baseline.records.iter_mut().find(|r| &r.id == id)
                && *revision >= existing.revision
            {
                existing.resolved_at_ms = Some(*resolved_at_ms);
                existing.resolution = Some(*resolution);
                existing.updated_at_ms = existing.updated_at_ms.max(*resolved_at_ms);
                existing.revision = *revision;
            }
        }
        NotificationDelta::ReadChanged {
            id,
            revision,
            read_at_ms,
        } => {
            if let Some(existing) = baseline.records.iter_mut().find(|r| &r.id == id)
                && *revision >= existing.revision
            {
                existing.read_at_ms = *read_at_ms;
                existing.revision = *revision;
            }
        }
        NotificationDelta::Pruned { ids } => {
            baseline.records.retain(|r| !ids.contains(&r.id));
        }
    }
    baseline.records.sort_by(|a, b| {
        b.is_pending_task()
            .cmp(&a.is_pending_task())
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
            .then_with(|| b.revision.cmp(&a.revision))
    });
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

/// Backend-scoped notification read-state and mobile push command payload.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireNotificationCommand {
    MarkRead {
        id: NotificationId,
        read: bool,
    },
    MarkAllRead,
    ClearRecent,
    RegisterPush {
        platform: PushPlatform,
        gateway_url: String,
        send_token: String,
    },
    UnregisterPush,
    ReportPresence {
        activity: PushClientActivity,
    },
}

impl From<&NotificationCommand> for WireNotificationCommand {
    fn from(value: &NotificationCommand) -> Self {
        match value {
            NotificationCommand::MarkRead { id, read } => Self::MarkRead {
                id: id.clone(),
                read: *read,
            },
            NotificationCommand::MarkAllRead => Self::MarkAllRead,
            NotificationCommand::ClearRecent => Self::ClearRecent,
            NotificationCommand::RegisterPush {
                platform,
                gateway_url,
                send_token,
            } => Self::RegisterPush {
                platform: *platform,
                gateway_url: gateway_url.clone(),
                send_token: send_token.clone(),
            },
            NotificationCommand::UnregisterPush => Self::UnregisterPush,
            NotificationCommand::ReportPresence { activity } => Self::ReportPresence {
                activity: *activity,
            },
        }
    }
}

impl WireNotificationCommand {
    pub fn into_api(self) -> NotificationCommand {
        match self {
            Self::MarkRead { id, read } => NotificationCommand::MarkRead { id, read },
            Self::MarkAllRead => NotificationCommand::MarkAllRead,
            Self::ClearRecent => NotificationCommand::ClearRecent,
            Self::RegisterPush {
                platform,
                gateway_url,
                send_token,
            } => NotificationCommand::RegisterPush {
                platform,
                gateway_url,
                send_token,
            },
            Self::UnregisterPush => NotificationCommand::UnregisterPush,
            Self::ReportPresence { activity } => NotificationCommand::ReportPresence { activity },
        }
    }
}

/// Minimal privacy-safe HTTP payload sent by daemon to `POST /v1/push/send`.
/// Intentionally omits workspace labels, session labels, summaries, and approval credentials.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePushSendRequest {
    pub schema: u32,
    pub backend_id: String,
    pub notification_id: NotificationId,
    pub revision: u64,
    pub template: NotificationTemplate,
    pub disposition: NotificationDisposition,
    pub severity: NotificationSeverity,
    pub collapse_id: String,
    pub created_at_ms: u64,
}

impl From<&PushDeliveryJob> for WirePushSendRequest {
    fn from(job: &PushDeliveryJob) -> Self {
        Self {
            schema: PUSH_SEND_SCHEMA_VERSION,
            backend_id: job.backend_id.as_str().to_owned(),
            notification_id: job.notification_id.clone(),
            revision: job.revision,
            template: job.template,
            disposition: job.disposition,
            severity: job.severity,
            collapse_id: job.collapse_id(),
            created_at_ms: job.created_at_ms,
        }
    }
}

/// Request envelope for `notifications.command`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireNotificationCommandRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub command: WireNotificationCommand,
}

/// Reply payload for `notifications.command`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireNotificationCommandReply {
    pub changed: usize,
}

impl From<NotificationCommandOutcome> for WireNotificationCommandReply {
    fn from(value: NotificationCommandOutcome) -> Self {
        Self {
            changed: value.changed,
        }
    }
}

#[cfg(test)]
mod tests {
    use morino_domain::{
        notification::{
            NotificationArgs, NotificationDisposition, NotificationKey, NotificationProducer,
            NotificationResource, NotificationSeverity, NotificationTarget, NotificationTemplate,
        },
        workspace::WorkspaceId,
    };

    use super::*;

    #[test]
    fn wire_notification_baseline_and_deltas_roundtrip() {
        let backend = BackendId::parse("b1").unwrap();
        let record = NotificationRecord {
            id: NotificationId::parse("n-1").unwrap(),
            key: NotificationKey::new(NotificationProducer::sessions(), "k1").unwrap(),
            template: NotificationTemplate::SessionPermissionNeeded,
            args: NotificationArgs::default(),
            severity: NotificationSeverity::Warning,
            disposition: NotificationDisposition::Task,
            target: NotificationTarget {
                workspace_id: WorkspaceId::parse("ws-1").unwrap(),
                resource: NotificationResource::Workspace,
                focus: None,
            },
            service_epoch: 5,
            created_at_ms: 10,
            updated_at_ms: 10,
            revision: 1,
            read_at_ms: None,
            resolved_at_ms: None,
            resolution: None,
        };
        let mut baseline = NotificationBaseline {
            backend: backend.clone(),
            service_epoch: (1u128 << 80) + 5,
            records: vec![record.clone()],
            unread_count: 1,
            pending_count: 1,
        };
        let wire_base = WireNotificationBaseline::from(&baseline);
        let json = serde_json::to_value(&wire_base).unwrap();
        let decoded: WireNotificationBaseline = serde_json::from_value(json).unwrap();
        assert_eq!(decoded.to_api(&backend).unwrap(), baseline);

        let read_delta = NotificationDelta::ReadChanged {
            id: record.id.clone(),
            revision: 2,
            read_at_ms: Some(20),
        };
        let wire_delta = WireNotificationDelta::from(&read_delta);
        let decoded_delta: WireNotificationDelta =
            serde_json::from_value(serde_json::to_value(&wire_delta).unwrap()).unwrap();
        apply_delta(&mut baseline, &decoded_delta.into_api());
        assert_eq!(baseline.unread_count, 0);
        assert_eq!(baseline.pending_count, 1);

        let wrong_backend = BackendId::parse("b2").unwrap();
        assert!(decoded.to_api(&wrong_backend).is_err());
    }

    #[test]
    fn wire_push_commands_and_send_request_roundtrip_with_minimal_fields() {
        let commands = [
            NotificationCommand::ClearRecent,
            NotificationCommand::RegisterPush {
                platform: PushPlatform::Fcm,
                gateway_url: "https://relay.example.com".into(),
                send_token: "tok-123".into(),
            },
            NotificationCommand::UnregisterPush,
            NotificationCommand::ReportPresence {
                activity: PushClientActivity::BackgroundGrace,
            },
        ];
        for cmd in &commands {
            let wire = WireNotificationCommand::from(cmd);
            let encoded = serde_json::to_value(&wire).unwrap();
            let decoded: WireNotificationCommand = serde_json::from_value(encoded).unwrap();
            assert_eq!(&decoded.into_api(), cmd);
        }

        let job = PushDeliveryJob {
            registration: morino_domain::notification::PushRegistration {
                device_id: "dev-1".into(),
                platform: PushPlatform::Apns,
                gateway_url: "https://relay.example.com".into(),
                send_token: "secret-send-token".into(),
                updated_at_ms: 100,
            },
            backend_id: BackendId::parse("b1").unwrap(),
            notification_id: NotificationId::parse("n-7").unwrap(),
            revision: 3,
            template: NotificationTemplate::SessionPermissionNeeded,
            disposition: NotificationDisposition::Task,
            severity: NotificationSeverity::Warning,
            created_at_ms: 999,
        };
        let req = WirePushSendRequest::from(&job);
        let json = serde_json::to_value(&req).unwrap();
        let obj = json.as_object().unwrap();
        assert_eq!(obj.len(), 9);
        assert_eq!(req.collapse_id, "morino:b1:n-7");
        for forbidden in ["workspace_label", "session_label", "summary", "send_token", "device_id"] {
            assert!(!obj.contains_key(forbidden), "unexpected field {forbidden}");
        }
        let decoded: WirePushSendRequest = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, req);
    }
}
