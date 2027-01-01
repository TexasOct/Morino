//! Push gateway protocol, capability-token registry, rate limiting, and
//! privacy-minimized APNs/FCM payload builders shared by `morino-relay-server`.

use std::{
    collections::HashMap,
    fs,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::auth::{RelayRole, verify_authorization};

pub const PATH_PUSH_REGISTER: &str = "/v1/push/register";
pub const PATH_PUSH_SEND: &str = "/v1/push/send";
pub const PUSH_SCHEMA_VERSION: u32 = 1;
pub const MAX_PUSH_BODY_BYTES: usize = 4096;
pub const MAX_PUSH_DEVICE_TOKEN_LEN: usize = 512;
pub const PUSH_RATE_LIMIT_PER_MIN: u32 = 60;

/// Target push notification service for a registered mobile device.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayPushPlatform {
    Apns,
    Fcm,
}

impl RelayPushPlatform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apns => "apns",
            Self::Fcm => "fcm",
        }
    }
}

/// APNs endpoint environment selected when registering an iOS device token.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApnsEnvironment {
    #[default]
    Production,
    Sandbox,
}

impl ApnsEnvironment {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Sandbox => "sandbox",
        }
    }
}

/// Request body for `POST /v1/push/register`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushRegisterRequest {
    pub schema: u32,
    pub platform: RelayPushPlatform,
    pub device_token: String,
    #[serde(default)]
    pub environment: ApnsEnvironment,
    #[serde(default)]
    pub rotate_send_token: bool,
}

/// Response body for `POST /v1/push/register`.
///
/// On initial registration both `send_token` and `manage_token` are returned.
/// On an authenticated token refresh using `Bearer <manage_token>`,
/// `send_token` is returned only when `rotate_send_token` is `true`, and
/// `manage_token` is omitted since the caller already holds it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushRegisterResponse {
    pub schema: u32,
    pub registration_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manage_token: Option<String>,
}

/// Response body for `DELETE /v1/push/register`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushUnregisterResponse {
    pub schema: u32,
    pub deleted: bool,
}

/// Minimal privacy-safe payload sent by `morino-daemon` to `POST /v1/push/send`.
/// Mirrors `morino_wire::notifications::WirePushSendRequest` byte-for-byte.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushSendPayload {
    pub schema: u32,
    pub backend_id: String,
    pub notification_id: String,
    pub revision: u64,
    pub template: String,
    pub disposition: String,
    pub severity: String,
    pub collapse_id: String,
    pub created_at_ms: u64,
}

/// Response body for `POST /v1/push/send`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushSendResponse {
    pub schema: u32,
    pub delivered: bool,
}

/// Lock-screen safe generic notification copy derived strictly from template id.
pub fn generic_push_copy(template: &str) -> (&'static str, &'static str) {
    match template {
        "session_permission_needed" => ("Morino", "Approval required"),
        "session_input_needed" => ("Morino", "Input required"),
        "session_turn_completed" => ("Morino", "Session completed"),
        "session_turn_failed" => ("Morino", "Session failed"),
        "session_runtime_crashed" => ("Morino", "Session interrupted"),
        _ => ("Morino", "New notification"),
    }
}

/// Builds a minimal APNs alert payload carrying only routing metadata.
pub fn build_apns_payload(req: &PushSendPayload) -> serde_json::Value {
    let (title, body) = generic_push_copy(&req.template);
    serde_json::json!({
        "aps": {
            "alert": {
                "title": title,
                "body": body,
            },
            "sound": "default",
        },
        "morino": {
            "backend_id": req.backend_id,
            "notification_id": req.notification_id,
            "revision": req.revision,
            "template": req.template,
            "disposition": req.disposition,
        },
    })
}

/// Builds a minimal FCM HTTP v1 payload carrying only routing metadata.
pub fn build_fcm_payload(device_token: &str, req: &PushSendPayload) -> serde_json::Value {
    let (title, body) = generic_push_copy(&req.template);
    let priority = if req.disposition == "task" || req.severity == "error" {
        "HIGH"
    } else {
        "NORMAL"
    };
    serde_json::json!({
        "message": {
            "token": device_token,
            "notification": {
                "title": title,
                "body": body,
            },
            "android": {
                "priority": priority,
                "notification": {
                    "tag": req.collapse_id,
                    "channel_id": "morino_notifications",
                },
            },
            "data": {
                "morino_backend_id": req.backend_id,
                "morino_notification_id": req.notification_id,
                "morino_revision": req.revision.to_string(),
                "morino_template": req.template,
                "morino_disposition": req.disposition,
            },
        },
    })
}

/// Splits `<registration_id>.<secret>` capability tokens and checks character bounds.
pub fn split_capability_token(token: &str) -> Option<(&str, &str)> {
    let (id, secret) = token.split_once('.')?;
    if !(16..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if !(32..=128).contains(&secret.len()) || !secret.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return None;
    }
    Some((id, secret))
}

/// Extracts a `Bearer <token>` header value (case-insensitive scheme).
pub fn parse_bearer_token(header: &str) -> Option<&str> {
    let trimmed = header.trim();
    let (scheme, token) = trimmed.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

/// Computes lowercase hex SHA-256 of a capability token so raw tokens are never persisted.
pub fn hash_token_hex(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    hex_lower(&digest)
}

/// Constant-time comparison against a stored SHA-256 hex digest.
pub fn verify_token_hash(token: &str, expected_hex: &str) -> bool {
    let actual = hash_token_hex(token);
    if actual.len() != expected_hex.len() {
        return false;
    }
    actual.as_bytes().ct_eq(expected_hex.as_bytes()).into()
}

/// Generates `bytes` CSPRNG bytes formatted as lowercase hex.
pub fn generate_random_hex(bytes: usize) -> io::Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|err| io::Error::other(err.to_string()))?;
    Ok(hex_lower(&buf))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn validate_device_token(token: &str) -> Result<(), &'static str> {
    if token.is_empty()
        || token.len() > MAX_PUSH_DEVICE_TOKEN_LEN
        || !token.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return Err("invalid device_token");
    }
    Ok(())
}

fn validate_send_payload(payload: &PushSendPayload) -> Result<(), &'static str> {
    if payload.schema != PUSH_SCHEMA_VERSION {
        return Err("unsupported push send schema");
    }
    if payload.backend_id.is_empty()
        || payload.notification_id.is_empty()
        || payload.collapse_id.is_empty()
    {
        return Err("missing required notification identifiers");
    }
    Ok(())
}

fn error_json(message: &str) -> String {
    serde_json::json!({ "error": message }).to_string()
}

/// Result returned by a [`PushUpstream`] implementation after attempting delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PushUpstreamOutcome {
    Delivered,
    InvalidToken,
    RateLimited,
    UpstreamError(String),
}

/// Resolved target handed to [`PushUpstream::send`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegisteredPushTarget {
    pub registration_id: String,
    pub platform: RelayPushPlatform,
    pub device_token: String,
    pub environment: ApnsEnvironment,
}

/// Upstream push transport (APNs/FCM or test double).
pub trait PushUpstream: Send + Sync {
    fn send(&self, target: &RegisteredPushTarget, payload: &PushSendPayload) -> PushUpstreamOutcome;
}

/// Configuration for [`PushGateway`].
#[derive(Clone, Debug)]
pub struct PushGatewayConfig {
    pub state_path: Option<PathBuf>,
    pub require_relay_auth: bool,
    pub relay_secret: Option<Vec<u8>>,
    pub rate_limit_per_min: u32,
}

impl Default for PushGatewayConfig {
    fn default() -> Self {
        Self {
            state_path: None,
            require_relay_auth: false,
            relay_secret: None,
            rate_limit_per_min: PUSH_RATE_LIMIT_PER_MIN,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredPushRegistration {
    registration_id: String,
    send_token_hash: String,
    manage_token_hash: String,
    platform: RelayPushPlatform,
    device_token: String,
    environment: ApnsEnvironment,
    updated_at: u64,
    #[serde(default)]
    rate_window: u64,
    #[serde(default)]
    rate_count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedRegistry {
    schema: u32,
    entries: HashMap<String, StoredPushRegistration>,
}

/// Native capability-token push registry and delivery coordinator.
pub struct PushGateway {
    config: PushGatewayConfig,
    upstream: Arc<dyn PushUpstream>,
    entries: Mutex<HashMap<String, StoredPushRegistration>>,
}

impl std::fmt::Debug for PushGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushGateway")
            .field("require_relay_auth", &self.config.require_relay_auth)
            .field("rate_limit_per_min", &self.config.rate_limit_per_min)
            .field("state_path", &self.config.state_path)
            .finish_non_exhaustive()
    }
}

impl PushGateway {
    /// Creates a new push gateway, loading persisted entries if `state_path` exists.
    pub fn new(config: PushGatewayConfig, upstream: Arc<dyn PushUpstream>) -> io::Result<Self> {
        let entries = match &config.state_path {
            Some(path) if path.is_file() => {
                let bytes = fs::read(path)?;
                let parsed: PersistedRegistry = serde_json::from_slice(&bytes)
                    .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
                if parsed.schema != PUSH_SCHEMA_VERSION {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unsupported push registry schema version",
                    ));
                }
                parsed.entries
            }
            _ => HashMap::new(),
        };
        Ok(Self {
            config,
            upstream,
            entries: Mutex::new(entries),
        })
    }

    pub fn upstream(&self) -> Arc<dyn PushUpstream> {
        Arc::clone(&self.upstream)
    }

    pub fn registration_count(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Handles `POST /v1/push/register`.
    pub fn handle_register(&self, auth_header: &str, body: &[u8], now_unix: u64) -> (u16, String) {
        if body.len() > MAX_PUSH_BODY_BYTES {
            return (413, error_json("payload too large"));
        }
        let Ok(req) = serde_json::from_slice::<PushRegisterRequest>(body) else {
            return (400, error_json("invalid push register payload"));
        };
        if req.schema != PUSH_SCHEMA_VERSION {
            return (400, error_json("unsupported push register schema"));
        }
        if let Err(msg) = validate_device_token(&req.device_token) {
            return (400, error_json(msg));
        }

        if let Some(bearer) = parse_bearer_token(auth_header) {
            let Some((reg_id, _)) = split_capability_token(bearer) else {
                return (401, error_json("invalid manage token"));
            };
            let (resp, snapshot) = {
                let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
                let Some(existing) = entries.get_mut(reg_id) else {
                    return (401, error_json("unknown registration"));
                };
                if !verify_token_hash(bearer, &existing.manage_token_hash) {
                    return (401, error_json("invalid manage token"));
                }
                existing.platform = req.platform;
                existing.device_token = req.device_token;
                existing.environment = req.environment;
                existing.updated_at = now_unix;
                let rotated = if req.rotate_send_token {
                    let Ok(secret) = generate_random_hex(24) else {
                        return (500, error_json("token generation failed"));
                    };
                    let token = format!("{reg_id}.{secret}");
                    existing.send_token_hash = hash_token_hex(&token);
                    Some(token)
                } else {
                    None
                };
                let resp = PushRegisterResponse {
                    schema: PUSH_SCHEMA_VERSION,
                    registration_id: reg_id.to_owned(),
                    send_token: rotated,
                    manage_token: None,
                };
                let snapshot = self.config.state_path.is_some().then(|| entries.clone());
                (resp, snapshot)
            };
            if let Some(snapshot) = snapshot
                && let Err(err) = self.persist(&snapshot)
            {
                return (500, error_json(&format!("persist failed: {err}")));
            }
            return (200, serde_json::to_string(&resp).unwrap_or_default());
        }

        if self.config.require_relay_auth {
            let Some(secret) = self.config.relay_secret.as_deref() else {
                return (500, error_json("relay secret not configured"));
            };
            if verify_authorization(secret, auth_header, RelayRole::Client, now_unix).is_err() {
                return (401, error_json("relay authorization required"));
            }
        }

        let (Ok(reg_id), Ok(send_secret), Ok(manage_secret)) = (
            generate_random_hex(16),
            generate_random_hex(24),
            generate_random_hex(24),
        ) else {
            return (500, error_json("token generation failed"));
        };
        let send_token = format!("{reg_id}.{send_secret}");
        let manage_token = format!("{reg_id}.{manage_secret}");
        let entry = StoredPushRegistration {
            registration_id: reg_id.clone(),
            send_token_hash: hash_token_hex(&send_token),
            manage_token_hash: hash_token_hex(&manage_token),
            platform: req.platform,
            device_token: req.device_token,
            environment: req.environment,
            updated_at: now_unix,
            rate_window: now_unix / 60,
            rate_count: 0,
        };
        let snapshot = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.insert(reg_id.clone(), entry);
            self.config.state_path.is_some().then(|| entries.clone())
        };
        if let Some(snapshot) = snapshot
            && let Err(err) = self.persist(&snapshot)
        {
            return (500, error_json(&format!("persist failed: {err}")));
        }
        let resp = PushRegisterResponse {
            schema: PUSH_SCHEMA_VERSION,
            registration_id: reg_id,
            send_token: Some(send_token),
            manage_token: Some(manage_token),
        };
        (200, serde_json::to_string(&resp).unwrap_or_default())
    }

    /// Handles `DELETE /v1/push/register`.
    pub fn handle_unregister(&self, auth_header: &str) -> (u16, String) {
        let Some(bearer) = parse_bearer_token(auth_header) else {
            return (401, error_json("missing manage token"));
        };
        let Some((reg_id, _)) = split_capability_token(bearer) else {
            return (401, error_json("invalid manage token"));
        };
        let snapshot = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let Some(existing) = entries.get(reg_id) else {
                return (401, error_json("unknown registration"));
            };
            if !verify_token_hash(bearer, &existing.manage_token_hash) {
                return (401, error_json("invalid manage token"));
            }
            entries.remove(reg_id);
            self.config.state_path.is_some().then(|| entries.clone())
        };
        if let Some(snapshot) = snapshot
            && let Err(err) = self.persist(&snapshot)
        {
            return (500, error_json(&format!("persist failed: {err}")));
        }
        let resp = PushUnregisterResponse {
            schema: PUSH_SCHEMA_VERSION,
            deleted: true,
        };
        (200, serde_json::to_string(&resp).unwrap_or_default())
    }

    /// Validates `POST /v1/push/send`, verifies `send_token`, and checks rate limits.
    pub fn prepare_send(
        &self,
        auth_header: &str,
        body: &[u8],
        now_unix: u64,
    ) -> Result<(RegisteredPushTarget, PushSendPayload, String), (u16, String)> {
        if body.len() > MAX_PUSH_BODY_BYTES {
            return Err((413, error_json("payload too large")));
        }
        let Some(bearer) = parse_bearer_token(auth_header) else {
            return Err((401, error_json("missing send token")));
        };
        let Some((reg_id, _)) = split_capability_token(bearer) else {
            return Err((410, error_json("invalid or expired send token")));
        };
        let payload: PushSendPayload = serde_json::from_slice(body)
            .map_err(|_| (400, error_json("invalid push send payload")))?;
        validate_send_payload(&payload).map_err(|msg| (400, error_json(msg)))?;

        let window = now_unix / 60;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = entries.get_mut(reg_id) else {
            return Err((410, error_json("registration not found")));
        };
        if !verify_token_hash(bearer, &entry.send_token_hash) {
            return Err((410, error_json("send token revoked or rotated")));
        }
        if entry.rate_window != window {
            entry.rate_window = window;
            entry.rate_count = 0;
        }
        if entry.rate_count >= self.config.rate_limit_per_min {
            return Err((429, error_json("rate limit exceeded")));
        }
        entry.rate_count = entry.rate_count.saturating_add(1);
        let target = RegisteredPushTarget {
            registration_id: entry.registration_id.clone(),
            platform: entry.platform,
            device_token: entry.device_token.clone(),
            environment: entry.environment,
        };
        Ok((target, payload, entry.send_token_hash.clone()))
    }

    /// Finalizes a send attempt, CAS-pruning the registration on upstream `InvalidToken`.
    pub fn complete_send(
        &self,
        registration_id: &str,
        send_token_hash: &str,
        outcome: PushUpstreamOutcome,
    ) -> (u16, String) {
        match outcome {
            PushUpstreamOutcome::Delivered => {
                let resp = PushSendResponse {
                    schema: PUSH_SCHEMA_VERSION,
                    delivered: true,
                };
                (200, serde_json::to_string(&resp).unwrap_or_default())
            }
            PushUpstreamOutcome::InvalidToken => {
                let snapshot = {
                    let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
                    if entries
                        .get(registration_id)
                        .is_some_and(|e| e.send_token_hash == send_token_hash)
                    {
                        entries.remove(registration_id);
                        self.config.state_path.is_some().then(|| entries.clone())
                    } else {
                        None
                    }
                };
                if let Some(snapshot) = snapshot {
                    let _ = self.persist(&snapshot);
                }
                (410, error_json("device token unregistered"))
            }
            PushUpstreamOutcome::RateLimited => (429, error_json("upstream rate limited")),
            PushUpstreamOutcome::UpstreamError(msg) => (502, error_json(&msg)),
        }
    }

    fn persist(&self, entries: &HashMap<String, StoredPushRegistration>) -> io::Result<()> {
        let Some(path) = &self.config.state_path else {
            return Ok(());
        };
        write_private_atomic(
            path,
            &serde_json::to_vec(&PersistedRegistry {
                schema: PUSH_SCHEMA_VERSION,
                entries: entries.clone(),
            })
            .map_err(io::Error::other)?,
        )
    }
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    {
        use io::Write;
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::auth::{derive_device_key, sign_client_connect_header};

    #[derive(Default)]
    struct MockUpstream {
        outcome: Mutex<Option<PushUpstreamOutcome>>,
        sent: Mutex<Vec<(RegisteredPushTarget, PushSendPayload)>>,
    }

    impl MockUpstream {
        fn set_outcome(&self, outcome: PushUpstreamOutcome) {
            *self.outcome.lock().unwrap() = Some(outcome);
        }
    }

    impl PushUpstream for MockUpstream {
        fn send(
            &self,
            target: &RegisteredPushTarget,
            payload: &PushSendPayload,
        ) -> PushUpstreamOutcome {
            self.sent
                .lock()
                .unwrap()
                .push((target.clone(), payload.clone()));
            self.outcome
                .lock()
                .unwrap()
                .clone()
                .unwrap_or(PushUpstreamOutcome::Delivered)
        }
    }

    fn send_body() -> Vec<u8> {
        serde_json::to_vec(&PushSendPayload {
            schema: PUSH_SCHEMA_VERSION,
            backend_id: "b1".into(),
            notification_id: "n-1".into(),
            revision: 2,
            template: "session_permission_needed".into(),
            disposition: "task".into(),
            severity: "warning".into(),
            collapse_id: "morino:b1:n-1".into(),
            created_at_ms: 1234,
        })
        .unwrap()
    }

    #[test]
    fn register_refresh_rotate_unregister_and_prune_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let state_path = dir.path().join("push-registry.json");
        let upstream = Arc::new(MockUpstream::default());
        let gateway = PushGateway::new(
            PushGatewayConfig {
                state_path: Some(state_path.clone()),
                require_relay_auth: false,
                relay_secret: None,
                rate_limit_per_min: 3,
            },
            upstream.clone(),
        )
        .unwrap();

        let reg_body = serde_json::to_vec(&PushRegisterRequest {
            schema: PUSH_SCHEMA_VERSION,
            platform: RelayPushPlatform::Apns,
            device_token: "apns-tok-1".into(),
            environment: ApnsEnvironment::Sandbox,
            rotate_send_token: false,
        })
        .unwrap();
        let (code, body) = gateway.handle_register("", &reg_body, 1_000);
        assert_eq!(code, 200, "{body}");
        let reg: PushRegisterResponse = serde_json::from_str(&body).unwrap();
        let send_tok_1 = reg.send_token.clone().unwrap();
        let manage_tok = reg.manage_token.clone().unwrap();

        // Reload from disk and verify raw tokens are never stored.
        let persisted = fs::read_to_string(&state_path).unwrap();
        assert!(!persisted.contains(&send_tok_1));
        assert!(!persisted.contains(&manage_tok));
        let reloaded = PushGateway::new(
            PushGatewayConfig {
                state_path: Some(state_path),
                require_relay_auth: false,
                relay_secret: None,
                rate_limit_per_min: 3,
            },
            upstream.clone(),
        )
        .unwrap();
        assert_eq!(reloaded.registration_count(), 1);

        // Refresh device_token without rotating send_token.
        let refresh_body = serde_json::to_vec(&PushRegisterRequest {
            schema: PUSH_SCHEMA_VERSION,
            platform: RelayPushPlatform::Apns,
            device_token: "apns-tok-2".into(),
            environment: ApnsEnvironment::Production,
            rotate_send_token: false,
        })
        .unwrap();
        let (code, body) =
            reloaded.handle_register(&format!("Bearer {manage_tok}"), &refresh_body, 1_001);
        assert_eq!(code, 200, "{body}");
        let refreshed: PushRegisterResponse = serde_json::from_str(&body).unwrap();
        assert!(refreshed.send_token.is_none());
        assert!(refreshed.manage_token.is_none());

        // Original send_token still works and targets refreshed device_token.
        let (target, payload, hash) = reloaded
            .prepare_send(&format!("Bearer {send_tok_1}"), &send_body(), 1_002)
            .unwrap();
        assert_eq!(target.device_token, "apns-tok-2");
        assert_eq!(target.environment, ApnsEnvironment::Production);
        let outcome = upstream.send(&target, &payload);
        let (code, _) = reloaded.complete_send(&target.registration_id, &hash, outcome);
        assert_eq!(code, 200);

        // Rotate send_token invalidates old send_token (410).
        let rotate_body = serde_json::to_vec(&PushRegisterRequest {
            schema: PUSH_SCHEMA_VERSION,
            platform: RelayPushPlatform::Apns,
            device_token: "apns-tok-2".into(),
            environment: ApnsEnvironment::Production,
            rotate_send_token: true,
        })
        .unwrap();
        let (code, body) =
            reloaded.handle_register(&format!("Bearer {manage_tok}"), &rotate_body, 1_003);
        assert_eq!(code, 200);
        let rotated: PushRegisterResponse = serde_json::from_str(&body).unwrap();
        let send_tok_2 = rotated.send_token.unwrap();
        assert_ne!(send_tok_1, send_tok_2);
        assert_eq!(
            reloaded
                .prepare_send(&format!("Bearer {send_tok_1}"), &send_body(), 1_004)
                .unwrap_err()
                .0,
            410
        );

        // Rate limit enforced on the 3rd+ call within the same 60s window (count already 1? per-entry reset on reload -> 1, 2, 3 ok; 4th -> 429).
        assert!(
            reloaded
                .prepare_send(&format!("Bearer {send_tok_2}"), &send_body(), 1_005)
                .is_ok()
        );
        assert!(
            reloaded
                .prepare_send(&format!("Bearer {send_tok_2}"), &send_body(), 1_006)
                .is_ok()
        );
        assert_eq!(
            reloaded
                .prepare_send(&format!("Bearer {send_tok_2}"), &send_body(), 1_007)
                .unwrap_err()
                .0,
            429
        );

        // Next minute window resets; InvalidToken CAS-deletes registration and returns 410.
        upstream.set_outcome(PushUpstreamOutcome::InvalidToken);
        let (target, payload, hash) = reloaded
            .prepare_send(&format!("Bearer {send_tok_2}"), &send_body(), 1_065)
            .unwrap();
        let outcome = upstream.send(&target, &payload);
        let (code, _) = reloaded.complete_send(&target.registration_id, &hash, outcome);
        assert_eq!(code, 410);
        assert_eq!(reloaded.registration_count(), 0);

        // Re-register then DELETE with manage token.
        let (code, body) = reloaded.handle_register("", &reg_body, 1_070);
        assert_eq!(code, 200);
        let reg2: PushRegisterResponse = serde_json::from_str(&body).unwrap();
        let (code, _) =
            reloaded.handle_unregister(&format!("Bearer {}", reg2.manage_token.unwrap()));
        assert_eq!(code, 200);
        assert_eq!(
            reloaded
                .prepare_send(
                    &format!("Bearer {}", reg2.send_token.unwrap()),
                    &send_body(),
                    1_071
                )
                .unwrap_err()
                .0,
            410
        );
    }

    #[test]
    fn require_relay_auth_and_minimal_apns_fcm_payloads() {
        let secret = b"relay-push-auth-secret";
        let gateway = PushGateway::new(
            PushGatewayConfig {
                require_relay_auth: true,
                relay_secret: Some(secret.to_vec()),
                ..Default::default()
            },
            Arc::new(MockUpstream::default()),
        )
        .unwrap();
        let body = serde_json::to_vec(&PushRegisterRequest {
            schema: PUSH_SCHEMA_VERSION,
            platform: RelayPushPlatform::Fcm,
            device_token: "fcm-tok-1".into(),
            environment: ApnsEnvironment::Production,
            rotate_send_token: false,
        })
        .unwrap();
        assert_eq!(gateway.handle_register("", &body, 1000).0, 401);

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let host_id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let device_key = derive_device_key(secret, host_id, "dev-1");
        let header = sign_client_connect_header(&device_key, host_id, "dev-1").unwrap();
        assert_eq!(gateway.handle_register(&header, &body, now).0, 200);

        let payload: PushSendPayload = serde_json::from_slice(&send_body()).unwrap();
        let apns = build_apns_payload(&payload);
        assert_eq!(apns["aps"]["alert"]["title"], "Morino");
        assert_eq!(apns["aps"]["alert"]["body"], "Approval required");
        assert_eq!(apns["morino"]["backend_id"], "b1");
        assert_eq!(apns["morino"]["notification_id"], "n-1");

        let fcm = build_fcm_payload("fcm-tok-1", &payload);
        assert_eq!(fcm["message"]["token"], "fcm-tok-1");
        assert_eq!(fcm["message"]["android"]["priority"], "HIGH");
        assert_eq!(fcm["message"]["android"]["notification"]["tag"], "morino:b1:n-1");
        assert_eq!(fcm["message"]["data"]["morino_notification_id"], "n-1");
        assert_eq!(fcm["message"]["data"]["morino_revision"], "2");
    }
}
