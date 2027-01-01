//! Pure domain value types for daemon-owned business notifications.
//!
//! Business notifications represent persistent, deduplicated, user-facing
//! records (distinct from ephemeral window-level toasts). They carry typed
//! localization templates and sanitized snapshot arguments — never raw prompts,
//! shell command arguments, file contents, credentials, or translated strings.

use std::fmt::{Display, Formatter};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{session::identity::SessionId, workspace::WorkspaceId};

pub const MAX_NOTIFICATION_ID_LEN: usize = 128;
pub const MAX_NOTIFICATION_PRODUCER_LEN: usize = 64;
pub const MAX_NOTIFICATION_DEDUPE_KEY_LEN: usize = 256;
pub const MAX_NOTIFICATION_LABEL_CHARS: usize = 120;
pub const MAX_NOTIFICATION_SUMMARY_CHARS: usize = 160;
pub const MAX_NOTIFICATION_DETAIL_CODE_LEN: usize = 64;
pub const MAX_NOTIFICATION_FOCUS_ID_LEN: usize = 128;
pub const MAX_NOTIFICATION_EXTERNAL_LEN: usize = 128;

fn is_valid_text_token(value: &str, max_len: usize) -> bool {
    !value.is_empty() && value.len() <= max_len && !value.chars().any(char::is_control)
}

fn sanitize_bounded(raw: &str, max_chars: usize) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let count = collapsed.chars().count();
    if count <= max_chars {
        Some(collapsed)
    } else {
        let mut out: String = collapsed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        Some(out)
    }
}

/// Daemon-assigned identifier stable across the record's lifecycle.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct NotificationId(String);

impl NotificationId {
    pub fn parse(value: impl Into<String>) -> Result<Self, String> {
        let value = value.into();
        if !is_valid_text_token(&value, MAX_NOTIFICATION_ID_LEN) {
            return Err("notification id must be 1..=128 non-control UTF-8 bytes".into());
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for NotificationId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for NotificationId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for NotificationId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

/// Stable identifier of the business domain producing a notification.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct NotificationProducer(String);

impl NotificationProducer {
    pub const SESSIONS: &'static str = "sessions";

    pub fn parse(value: impl Into<String>) -> Result<Self, String> {
        let value = value.into();
        if value.is_empty()
            || value.len() > MAX_NOTIFICATION_PRODUCER_LEN
            || !value
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err("notification producer must be a lowercase ASCII slug (1..=64 bytes)".into());
        }
        Ok(Self(value))
    }

    pub fn sessions() -> Self {
        Self(Self::SESSIONS.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for NotificationProducer {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for NotificationProducer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for NotificationProducer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

/// Logical deduplication key owned by the producing domain.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationKey {
    pub producer: NotificationProducer,
    pub dedupe_key: String,
}

impl NotificationKey {
    pub fn new(
        producer: NotificationProducer,
        dedupe_key: impl Into<String>,
    ) -> Result<Self, String> {
        let dedupe_key = dedupe_key.into();
        if !is_valid_text_token(&dedupe_key, MAX_NOTIFICATION_DEDUPE_KEY_LEN) {
            return Err("notification dedupe_key must be 1..=256 non-control UTF-8 bytes".into());
        }
        Ok(Self {
            producer,
            dedupe_key,
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        if !is_valid_text_token(&self.dedupe_key, MAX_NOTIFICATION_DEDUPE_KEY_LEN) {
            return Err("notification dedupe_key must be 1..=256 non-control UTF-8 bytes".into());
        }
        Ok(())
    }
}

/// Typed localization template. Clients render this via `morino-i18n`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationTemplate {
    SessionPermissionNeeded,
    SessionInputNeeded,
    SessionTurnCompleted,
    SessionTurnFailed,
    SessionRuntimeCrashed,
    GenericNotice,
}

/// Bounded display snapshot parameters captured at notification emission time.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_code: Option<String>,
}

impl NotificationArgs {
    /// Trims, strips control characters, and caps every display field.
    pub fn sanitize(&self) -> Self {
        Self {
            workspace_label: self
                .workspace_label
                .as_deref()
                .and_then(|s| sanitize_bounded(s, MAX_NOTIFICATION_LABEL_CHARS)),
            session_label: self
                .session_label
                .as_deref()
                .and_then(|s| sanitize_bounded(s, MAX_NOTIFICATION_LABEL_CHARS)),
            summary: self
                .summary
                .as_deref()
                .and_then(|s| sanitize_bounded(s, MAX_NOTIFICATION_SUMMARY_CHARS)),
            detail_code: self
                .detail_code
                .as_deref()
                .and_then(|s| sanitize_bounded(s, MAX_NOTIFICATION_DETAIL_CODE_LEN)),
        }
    }
}

/// Semantic severity matching `FeedbackLevel` styling tokens on clients.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSeverity {
    Info,
    Success,
    Warning,
    Error,
}

/// Lifecycle disposition: one-shot event or ongoing actionable task.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationDisposition {
    Event,
    Task,
}

/// Destination resource opened when the user selects a notification.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NotificationResource {
    Workspace,
    Session { session_id: SessionId },
    External { resource_kind: String, id: String },
}

impl NotificationResource {
    pub fn validate(&self) -> Result<(), String> {
        if let Self::External { resource_kind, id } = self
            && (!is_valid_text_token(resource_kind, MAX_NOTIFICATION_EXTERNAL_LEN)
                || !is_valid_text_token(id, MAX_NOTIFICATION_EXTERNAL_LEN))
        {
            return Err("external notification resource fields must be bounded non-control text".into());
        }
        Ok(())
    }
}

/// Optional focus hint within the opened target (never an authorization token).
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NotificationFocus {
    Permission { request_id: String },
    Extension { request_id: String },
    Message { message_id: String },
}

impl NotificationFocus {
    pub fn validate(&self) -> Result<(), String> {
        let id = match self {
            Self::Permission { request_id } | Self::Extension { request_id } => request_id,
            Self::Message { message_id } => message_id,
        };
        if !is_valid_text_token(id, MAX_NOTIFICATION_FOCUS_ID_LEN) {
            return Err("notification focus id must be 1..=128 non-control UTF-8 bytes".into());
        }
        Ok(())
    }
}

/// Target workspace, resource, and optional focus hint within one backend.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationTarget {
    pub workspace_id: WorkspaceId,
    pub resource: NotificationResource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<NotificationFocus>,
}

impl NotificationTarget {
    pub fn validate(&self) -> Result<(), String> {
        self.resource.validate()?;
        if let Some(focus) = &self.focus {
            focus.validate()?;
        }
        Ok(())
    }
}

/// Why a notification stopped being active.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationResolution {
    SourceResolved,
    SessionReleased,
    ReconciledStale,
    Superseded,
}

mod u128_text {
    use serde::{Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(value: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u128, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = u128;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a u128 service epoch string or integer")
            }
            fn visit_str<E: Error>(self, v: &str) -> Result<u128, E> {
                v.parse().map_err(|e| E::custom(format!("service epoch: {e}")))
            }
            fn visit_u64<E: Error>(self, v: u64) -> Result<u128, E> {
                Ok(u128::from(v))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Durable daemon-owned business notification record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationRecord {
    pub id: NotificationId,
    pub key: NotificationKey,
    pub template: NotificationTemplate,
    pub args: NotificationArgs,
    pub severity: NotificationSeverity,
    pub disposition: NotificationDisposition,
    pub target: NotificationTarget,
    #[serde(with = "u128_text")]
    pub service_epoch: u128,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<NotificationResolution>,
}

impl NotificationRecord {
    pub fn is_read(&self) -> bool {
        self.read_at_ms.is_some()
    }

    pub fn is_resolved(&self) -> bool {
        self.resolved_at_ms.is_some()
    }

    pub fn is_pending_task(&self) -> bool {
        self.disposition == NotificationDisposition::Task && !self.is_resolved()
    }

    /// Compares substantive notification content (ignoring timestamps, read, and resolution).
    pub fn substantive_eq(
        &self,
        template: NotificationTemplate,
        args: &NotificationArgs,
        severity: NotificationSeverity,
        disposition: NotificationDisposition,
        target: &NotificationTarget,
    ) -> bool {
        self.template == template
            && &self.args == args
            && self.severity == severity
            && self.disposition == disposition
            && &self.target == target
    }
}

/// Maximum push registrations stored per daemon journal.
pub const MAX_PUSH_REGISTRATIONS: usize = 64;
/// Maximum byte length for a paired device identifier in a push registration.
pub const MAX_PUSH_DEVICE_ID_LEN: usize = 128;
/// Maximum byte length for a gateway `send_token`.
pub const MAX_PUSH_TOKEN_LEN: usize = 512;
/// Maximum byte length for a push gateway base URL.
pub const MAX_PUSH_GATEWAY_URL_LEN: usize = 512;

/// Client activity state reported for push/local delivery arbitration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushClientActivity {
    ForegroundActive,
    VisibleUnfocused,
    BackgroundGrace,
    Parked,
}

/// Mobile remote push platform for forward-compatible journal persistence.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushPlatform {
    Apns,
    Fcm,
}

/// Registered mobile push send capability bound to a paired device.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushRegistration {
    pub device_id: String,
    pub platform: PushPlatform,
    pub gateway_url: String,
    pub send_token: String,
    pub updated_at_ms: u64,
}

impl PushRegistration {
    /// Validates field bounds, header safety, and HTTPS transport policy.
    pub fn validate(&self, allow_loopback_http: bool) -> Result<(), String> {
        if self.device_id.is_empty()
            || self.device_id.len() > MAX_PUSH_DEVICE_ID_LEN
            || self
                .device_id
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err("invalid push registration device_id".into());
        }
        if self.send_token.is_empty()
            || self.send_token.len() > MAX_PUSH_TOKEN_LEN
            || !self
                .send_token
                .bytes()
                .all(|b| (0x21..=0x7e).contains(&b))
        {
            return Err("invalid push registration send_token".into());
        }
        if self.gateway_url.is_empty()
            || self.gateway_url.len() > MAX_PUSH_GATEWAY_URL_LEN
            || !self
                .gateway_url
                .bytes()
                .all(|b| (0x21..=0x7e).contains(&b))
        {
            return Err("invalid push registration gateway_url".into());
        }
        let valid_scheme = if let Some(rest) = self.gateway_url.strip_prefix("https://") {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
            !authority.is_empty()
        } else if allow_loopback_http {
            let rest = self
                .gateway_url
                .strip_prefix("http://127.0.0.1:")
                .or_else(|| self.gateway_url.strip_prefix("http://localhost:"))
                .or_else(|| self.gateway_url.strip_prefix("http://[::1]:"));
            rest.is_some_and(|after_colon| {
                let port = after_colon.split(['/', '?', '#']).next().unwrap_or("");
                !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
            })
        } else {
            false
        };
        if !valid_scheme {
            return Err("push gateway_url must use https://".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ids_producers_keys_and_sanitizes_args() {
        assert!(NotificationId::parse("").is_err());
        assert!(NotificationId::parse("bad\nid").is_err());
        assert_eq!(NotificationId::parse("n-1").unwrap().as_str(), "n-1");

        assert!(NotificationProducer::parse("Sessions").is_err());
        assert!(NotificationProducer::parse("bad producer").is_err());
        assert_eq!(
            NotificationProducer::parse("drawing-v1").unwrap().as_str(),
            "drawing-v1"
        );

        let key = NotificationKey::new(NotificationProducer::sessions(), "perm:1").unwrap();
        assert!(key.validate().is_ok());
        assert!(NotificationKey::new(NotificationProducer::sessions(), "").is_err());

        let dirty = NotificationArgs {
            workspace_label: Some("  Alpha\tProject\n ".into()),
            session_label: Some("   ".into()),
            summary: Some("x".repeat(MAX_NOTIFICATION_SUMMARY_CHARS + 20)),
            detail_code: Some("err\0code".into()),
        };
        let clean = dirty.sanitize();
        assert_eq!(clean.workspace_label.as_deref(), Some("Alpha Project"));
        assert_eq!(clean.session_label, None);
        assert_eq!(
            clean.summary.as_ref().unwrap().chars().count(),
            MAX_NOTIFICATION_SUMMARY_CHARS
        );
        assert_eq!(clean.detail_code.as_deref(), Some("err code"));
    }

    #[test]
    fn notification_record_roundtrips_and_tracks_substantive_equality() {
        let target = NotificationTarget {
            workspace_id: WorkspaceId::parse("ws-1").unwrap(),
            resource: NotificationResource::Session {
                session_id: SessionId::new("s-1"),
            },
            focus: Some(NotificationFocus::Permission {
                request_id: "req-1".into(),
            }),
        };
        target.validate().unwrap();
        let record = NotificationRecord {
            id: NotificationId::parse("n-42").unwrap(),
            key: NotificationKey::new(NotificationProducer::sessions(), "session:ws-1:s-1:perm:req-1")
                .unwrap(),
            template: NotificationTemplate::SessionPermissionNeeded,
            args: NotificationArgs {
                workspace_label: Some("Alpha".into()),
                session_label: Some("Fix bug".into()),
                summary: None,
                detail_code: None,
            },
            severity: NotificationSeverity::Warning,
            disposition: NotificationDisposition::Task,
            target: target.clone(),
            service_epoch: 9,
            created_at_ms: 100,
            updated_at_ms: 100,
            revision: 1,
            read_at_ms: None,
            resolved_at_ms: None,
            resolution: None,
        };
        let encoded = serde_json::to_string(&record).unwrap();
        let decoded: NotificationRecord = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, record);
        assert!(decoded.is_pending_task());
        assert!(decoded.substantive_eq(
            record.template,
            &record.args,
            record.severity,
            record.disposition,
            &target,
        ));
        assert!(!decoded.substantive_eq(
            NotificationTemplate::SessionInputNeeded,
            &record.args,
            record.severity,
            record.disposition,
            &target,
        ));
    }

    #[test]
    fn push_registration_validates_bounds_headers_and_scheme() {
        let valid = PushRegistration {
            device_id: "dev-1".into(),
            platform: PushPlatform::Apns,
            gateway_url: "https://relay.example.com".into(),
            send_token: "tok_abc-123".into(),
            updated_at_ms: 1,
        };
        assert!(valid.validate(false).is_ok());

        let loopback = PushRegistration {
            gateway_url: "http://127.0.0.1:8787".into(),
            ..valid.clone()
        };
        assert!(loopback.validate(false).is_err());
        assert!(loopback.validate(true).is_ok());

        let ipv6_loopback = PushRegistration {
            gateway_url: "http://[::1]:9000/prefix".into(),
            ..valid.clone()
        };
        assert!(ipv6_loopback.validate(false).is_err());
        assert!(ipv6_loopback.validate(true).is_ok());

        let crlf_token = PushRegistration {
            send_token: "tok\r\nX-Injected: 1".into(),
            ..valid.clone()
        };
        assert!(crlf_token.validate(true).is_err());

        let bad_device = PushRegistration {
            device_id: "bad device".into(),
            ..valid.clone()
        };
        assert!(bad_device.validate(true).is_err());

        let empty_https = PushRegistration {
            gateway_url: "https://".into(),
            ..valid.clone()
        };
        assert!(empty_https.validate(true).is_err());

        let remote_http = PushRegistration {
            gateway_url: "http://evil.example.com:8080".into(),
            ..valid
        };
        assert!(remote_http.validate(true).is_err());

        for activity in [
            PushClientActivity::ForegroundActive,
            PushClientActivity::VisibleUnfocused,
            PushClientActivity::BackgroundGrace,
            PushClientActivity::Parked,
        ] {
            let encoded = serde_json::to_string(&activity).unwrap();
            let decoded: PushClientActivity = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, activity);
        }
    }
}
