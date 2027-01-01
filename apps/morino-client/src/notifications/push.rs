//! Client-side remote push registration store, Push Gateway HTTP client,
//! multi-host capability/presence coordinator, and APNs/FCM tap payload parser.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use morino_api::{BackendId, notifications::NotificationCommand};
use morino_domain::{
    notification::{
        MAX_PUSH_GATEWAY_URL_LEN, NotificationId, PushClientActivity, PushPlatform,
    },
    settings::notifications::NotificationPreferences,
};
use morino_paths::private::{ensure_private_directory, validate_private_directory};
use morino_relay::{
    auth::{decode_device_key_b64, sign_client_connect_header},
    push::{
        ApnsEnvironment, PATH_PUSH_REGISTER, PUSH_SCHEMA_VERSION, PushRegisterRequest,
        PushRegisterResponse, PushUnregisterResponse, RelayPushPlatform,
    },
};
use morino_ui_core::runtime::activity::ClientActivityMode;
use morino_ui_workspace::snapshot::{DaemonRow, Snapshot};
use morino_wire::pairing::WireRelayGrantTarget;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    daemon::credentials::CredentialStore, platform::notifications::NotifierAvailability,
    runtime::Connection,
};

const STORE_SCHEMA_VERSION: u32 = 1;
const STORE_FILENAME: &str = "registrations.json";
const MAX_STORE_BYTES: usize = 64 * 1024;
const MAX_STORED_REGISTRATIONS: usize = 16;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const BASE_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);

/// OS-issued remote push token received from APNs or FCM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OsPushToken {
    pub(crate) platform: PushPlatform,
    pub(crate) token: String,
    pub(crate) environment: ApnsEnvironment,
}

/// Maps client lifecycle activity to the daemon's push presence arbitration state.
pub(crate) fn map_activity_to_push_presence(mode: ClientActivityMode) -> PushClientActivity {
    match mode {
        ClientActivityMode::ForegroundActive => PushClientActivity::ForegroundActive,
        ClientActivityMode::VisibleUnfocused => PushClientActivity::VisibleUnfocused,
        ClientActivityMode::Background => PushClientActivity::BackgroundGrace,
        ClientActivityMode::SystemSuspended => PushClientActivity::Parked,
    }
}

pub(crate) fn to_relay_platform(platform: PushPlatform) -> RelayPushPlatform {
    match platform {
        PushPlatform::Apns => RelayPushPlatform::Apns,
        PushPlatform::Fcm => RelayPushPlatform::Fcm,
    }
}

/// Parses `(BackendId, NotificationId)` from either an APNs payload dictionary
/// (`payload["morino"]["backend_id"]` / `["notification_id"]`) or FCM flat
/// intent extras (`extras["morino_backend_id"]` / `["morino_notification_id"]`).
#[cfg_attr(
    not(any(target_os = "ios", target_os = "android", test)),
    allow(dead_code)
)]
pub(crate) fn parse_remote_push_tap(payload: &Value) -> Option<(BackendId, NotificationId)> {
    let (backend_raw, notif_raw) = if let Some(morino) = payload.get("morino") {
        (
            morino.get("backend_id").and_then(Value::as_str)?,
            morino.get("notification_id").and_then(Value::as_str)?,
        )
    } else {
        (
            payload.get("morino_backend_id").and_then(Value::as_str)?,
            payload
                .get("morino_notification_id")
                .and_then(Value::as_str)?,
        )
    };
    let backend = BackendId::parse(backend_raw).ok()?;
    let notification_id = NotificationId::parse(notif_raw).ok()?;
    Some((backend, notification_id))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredGatewayRegistration {
    pub(crate) gateway_url: String,
    pub(crate) platform: PushPlatform,
    pub(crate) environment: ApnsEnvironment,
    pub(crate) registration_id: String,
    pub(crate) send_token: String,
    pub(crate) manage_token: String,
    pub(crate) last_os_token: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredRegistrationsFile {
    schema: u32,
    registrations: Vec<StoredGatewayRegistration>,
}

/// Owner-only (`0700` dir, `0600` file) atomic store for Push Gateway capability tokens.
#[derive(Clone, Debug)]
pub(crate) struct PushRegistrationStore {
    dir: PathBuf,
}

impl PushRegistrationStore {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self) -> PathBuf {
        self.dir.join(STORE_FILENAME)
    }

    pub(crate) fn load(&self) -> io::Result<Vec<StoredGatewayRegistration>> {
        let target = self.path();
        match validate_private_directory(&self.dir) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err),
        }
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(&target)
        {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        let metadata = file.metadata()?;
        // SAFETY: geteuid takes no arguments and owns no memory.
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.nlink() != 1
            || metadata.mode() & 0o022 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "push registration store must be a regular, single-link, owner-only file",
            ));
        }
        let mut bytes = Vec::new();
        file.take((MAX_STORE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "push registration store exceeds 64 KiB",
            ));
        }
        let parsed: StoredRegistrationsFile =
            serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if parsed.schema != STORE_SCHEMA_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported push registration store schema",
            ));
        }
        let mut list = parsed.registrations;
        list.truncate(MAX_STORED_REGISTRATIONS);
        Ok(list)
    }

    pub(crate) fn save(&self, registrations: &[StoredGatewayRegistration]) -> io::Result<()> {
        ensure_private_directory(&self.dir)?;
        let capped: Vec<StoredGatewayRegistration> = registrations
            .iter()
            .take(MAX_STORED_REGISTRATIONS)
            .cloned()
            .collect();
        let bytes = serde_json::to_vec_pretty(&StoredRegistrationsFile {
            schema: STORE_SCHEMA_VERSION,
            registrations: capped,
        })
        .map_err(io::Error::other)?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "push registration store exceeds 64 KiB",
            ));
        }
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|err| io::Error::other(err.to_string()))?;
        let mut suffix = String::with_capacity(24);
        for b in nonce {
            suffix.push_str(&format!("{b:02x}"));
        }
        let tmp = self.dir.join(format!(".registrations-{suffix}.tmp"));
        let target = self.path();
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&tmp)?;
        let result = (|| {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &target)?;
            File::open(&self.dir).and_then(|dir| dir.sync_all())
        })();
        let _ = fs::remove_file(&tmp);
        result
    }
}

/// Normalized Push Gateway target with optional `MorinoRelayV1` authorization header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedPushGateway {
    pub(crate) gateway_url: String,
    pub(crate) relay_auth_header: Option<String>,
}

/// Normalizes and validates a push gateway base URL (`https://`, or loopback `http://`
/// strictly when `allow_loopback_http` is enabled).
pub(crate) fn normalize_gateway_url(raw: &str, allow_loopback_http: bool) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > MAX_PUSH_GATEWAY_URL_LEN {
        return None;
    }
    let normalized = if let Some(rest) = trimmed.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        trimmed.to_owned()
    };
    if !normalized.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return None;
    }
    let parsed = url::Url::parse(&normalized).ok()?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    match parsed.scheme() {
        "https" => parsed.host_str()?,
        "http" if allow_loopback_http => {
            let host = parsed.host_str()?;
            if !matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]") {
                return None;
            }
            if parsed.port().is_none() {
                return None;
            }
            host
        }
        _ => return None,
    };
    let out = normalized.trim_end_matches('/').to_owned();
    (out.len() <= MAX_PUSH_GATEWAY_URL_LEN).then_some(out)
}

/// Resolves the Push Gateway URL and optional `MorinoRelayV1` authorization header
/// for a connected daemon.
pub(crate) fn resolve_gateway_for_daemon(
    daemon: Option<&DaemonRow>,
    credentials_dir: Option<&Path>,
    env_override: Option<&str>,
    allow_loopback_http: bool,
) -> Option<ResolvedPushGateway> {
    let paired_relay = daemon
        .and_then(|row| row.endpoint.paired_device_id())
        .zip(credentials_dir)
        .and_then(|(device_id, dir)| {
            let creds = CredentialStore::new(dir).load(device_id).ok()?;
            creds
                .effective_relays()
                .into_iter()
                .find_map(|grant| match grant.target {
                    WireRelayGrantTarget::MorinoRelay {
                        url,
                        host_id,
                        device_id,
                        device_relay_key_b64,
                        ..
                    } => {
                        let gateway_url = normalize_gateway_url(&url, allow_loopback_http)?;
                        let relay_auth_header = decode_device_key_b64(&device_relay_key_b64)
                            .ok()
                            .and_then(|key| {
                                sign_client_connect_header(&key, &host_id, &device_id).ok()
                            });
                        Some(ResolvedPushGateway {
                            gateway_url,
                            relay_auth_header,
                        })
                    }
                    WireRelayGrantTarget::Tailscale { .. } => None,
                })
        });

    if let Some(override_raw) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        let gateway_url = normalize_gateway_url(override_raw, allow_loopback_http)?;
        let relay_auth_header = paired_relay
            .as_ref()
            .and_then(|resolved| resolved.relay_auth_header.clone());
        return Some(ResolvedPushGateway {
            gateway_url,
            relay_auth_header,
        });
    }
    paired_relay
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GatewayHttpError {
    Status(u16, String),
    Transport(String),
    InvalidResponse(String),
}

fn push_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into()
}

fn send_register_once(
    agent: &ureq::Agent,
    endpoint: &str,
    auth_header: Option<&str>,
    body: &[u8],
) -> Result<(u16, String), GatewayHttpError> {
    let mut req = agent
        .post(endpoint)
        .header("Content-Type", "application/json");
    if let Some(auth) = auth_header {
        req = req.header("Authorization", auth);
    }
    let mut resp = req
        .send(body)
        .map_err(|err| GatewayHttpError::Transport(err.to_string()))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|err| GatewayHttpError::InvalidResponse(err.to_string()))?;
    Ok((status, text))
}

/// Registers or refreshes a device token with the Push Gateway.
///
/// If an existing `manage_token` is rejected with `401`/`404`/`410`, this falls
/// back immediately to a fresh unauthenticated registration (or `MorinoRelayV1`
/// header if configured).
pub(crate) fn register_with_gateway(
    gateway: &ResolvedPushGateway,
    os_token: &OsPushToken,
    existing: Option<&StoredGatewayRegistration>,
) -> Result<StoredGatewayRegistration, GatewayHttpError> {
    let agent = push_http_agent();
    let endpoint = format!("{}{PATH_PUSH_REGISTER}", gateway.gateway_url);
    let payload = PushRegisterRequest {
        schema: PUSH_SCHEMA_VERSION,
        platform: to_relay_platform(os_token.platform),
        device_token: os_token.token.clone(),
        environment: os_token.environment,
        rotate_send_token: false,
    };
    let body = serde_json::to_vec(&payload)
        .map_err(|err| GatewayHttpError::InvalidResponse(err.to_string()))?;

    if let Some(stored) = existing {
        let bearer = format!("Bearer {}", stored.manage_token);
        let (status, text) = send_register_once(&agent, &endpoint, Some(&bearer), &body)?;
        if status == 200 {
            let parsed: PushRegisterResponse = serde_json::from_str(&text)
                .map_err(|err| GatewayHttpError::InvalidResponse(err.to_string()))?;
            if parsed.schema != PUSH_SCHEMA_VERSION {
                return Err(GatewayHttpError::InvalidResponse(
                    "unsupported push register response schema".into(),
                ));
            }
            return Ok(StoredGatewayRegistration {
                gateway_url: gateway.gateway_url.clone(),
                platform: os_token.platform,
                environment: os_token.environment,
                registration_id: parsed.registration_id,
                send_token: parsed
                    .send_token
                    .unwrap_or_else(|| stored.send_token.clone()),
                manage_token: parsed
                    .manage_token
                    .unwrap_or_else(|| stored.manage_token.clone()),
                last_os_token: os_token.token.clone(),
            });
        }
        if !matches!(status, 401 | 404 | 410) {
            return Err(GatewayHttpError::Status(status, text));
        }
    }

    let (status, text) = send_register_once(
        &agent,
        &endpoint,
        gateway.relay_auth_header.as_deref(),
        &body,
    )?;
    if status != 200 {
        return Err(GatewayHttpError::Status(status, text));
    }
    let parsed: PushRegisterResponse = serde_json::from_str(&text)
        .map_err(|err| GatewayHttpError::InvalidResponse(err.to_string()))?;
    if parsed.schema != PUSH_SCHEMA_VERSION {
        return Err(GatewayHttpError::InvalidResponse(
            "unsupported push register response schema".into(),
        ));
    }
    let send_token = parsed
        .send_token
        .ok_or_else(|| GatewayHttpError::InvalidResponse("missing send_token".into()))?;
    let manage_token = parsed
        .manage_token
        .ok_or_else(|| GatewayHttpError::InvalidResponse("missing manage_token".into()))?;
    Ok(StoredGatewayRegistration {
        gateway_url: gateway.gateway_url.clone(),
        platform: os_token.platform,
        environment: os_token.environment,
        registration_id: parsed.registration_id,
        send_token,
        manage_token,
        last_os_token: os_token.token.clone(),
    })
}

/// Deletes a registration on the Push Gateway using `Bearer <manage_token>`.
/// `200`, `401`, `404`, and `410` all confirm the local record can be dropped.
pub(crate) fn unregister_with_gateway(
    gateway_url: &str,
    manage_token: &str,
) -> Result<bool, GatewayHttpError> {
    let agent = push_http_agent();
    let endpoint = format!("{gateway_url}{PATH_PUSH_REGISTER}");
    let bearer = format!("Bearer {manage_token}");
    let mut resp = agent
        .delete(&endpoint)
        .header("Authorization", &bearer)
        .call()
        .map_err(|err| GatewayHttpError::Transport(err.to_string()))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|err| GatewayHttpError::InvalidResponse(err.to_string()))?;
    match status {
        200 => {
            let parsed: PushUnregisterResponse = serde_json::from_str(&text)
                .map_err(|err| GatewayHttpError::InvalidResponse(err.to_string()))?;
            if parsed.schema != PUSH_SCHEMA_VERSION {
                return Err(GatewayHttpError::InvalidResponse(
                    "unsupported push unregister response schema".into(),
                ));
            }
            Ok(true)
        }
        401 | 404 | 410 => Ok(true),
        _ => Err(GatewayHttpError::Status(status, text)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SyncedDaemonPush {
    service_epoch: u128,
    gateway_url: String,
    send_token: String,
}

enum PushAsyncResult {
    GatewayRegistered {
        gateway_url: String,
        platform: PushPlatform,
        result: Result<StoredGatewayRegistration, GatewayHttpError>,
    },
    GatewayUnregistered {
        gateway_url: String,
        platform: PushPlatform,
        result: Result<bool, GatewayHttpError>,
    },
    DaemonRegistered {
        backend: BackendId,
        service_epoch: u128,
        gateway_url: String,
        send_token: String,
        ok: bool,
    },
}

fn next_backoff(attempts: u32) -> Duration {
    let shift = attempts.saturating_sub(1).min(6);
    let factor = 3u32.saturating_pow(shift);
    BASE_BACKOFF.saturating_mul(factor).min(MAX_BACKOFF)
}

/// Non-blocking coordinator for gateway registration, multi-host `RegisterPush`
/// / `UnregisterPush` syncing, and `ReportPresence` arbitration updates.
pub(crate) struct PushCoordinator {
    store: Option<PushRegistrationStore>,
    credentials_dir: Option<PathBuf>,
    allow_loopback_http: bool,
    gateway_override: Option<String>,
    stored: Vec<StoredGatewayRegistration>,
    os_token: Option<OsPushToken>,
    in_flight_gateways: HashSet<(String, PushPlatform)>,
    gateway_backoff: HashMap<(String, PushPlatform), (u32, Instant)>,
    synced_daemons: HashMap<BackendId, SyncedDaemonPush>,
    in_flight_daemons: HashSet<BackendId>,
    daemon_backoff: HashMap<BackendId, (u32, Instant)>,
    reported_presence: HashMap<BackendId, (u128, PushClientActivity)>,
    was_push_enabled: bool,
    completed_tx: mpsc::Sender<PushAsyncResult>,
    completed_rx: mpsc::Receiver<PushAsyncResult>,
}

impl PushCoordinator {
    pub(crate) fn new(store_dir: PathBuf, credentials_dir: PathBuf) -> Self {
        let store = PushRegistrationStore::new(store_dir);
        let stored = match store.load() {
            Ok(list) => list,
            Err(err) => {
                eprintln!("morino-client: failed to load push registrations store: {err}");
                Vec::new()
            }
        };
        let allow_loopback_http = std::env::var("MORINO_PUSH_ALLOW_LOOPBACK_HTTP")
            .ok()
            .as_deref()
            == Some("1");
        let gateway_override = std::env::var("MORINO_PUSH_GATEWAY_URL")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let (completed_tx, completed_rx) = mpsc::channel();
        Self {
            store: Some(store),
            credentials_dir: Some(credentials_dir),
            allow_loopback_http,
            gateway_override,
            stored,
            os_token: None,
            in_flight_gateways: HashSet::new(),
            gateway_backoff: HashMap::new(),
            synced_daemons: HashMap::new(),
            in_flight_daemons: HashSet::new(),
            daemon_backoff: HashMap::new(),
            reported_presence: HashMap::new(),
            was_push_enabled: false,
            completed_tx,
            completed_rx,
        }
    }

    /// Creates a coordinator that performs no disk I/O or gateway HTTP requests
    /// (still reports `ReportPresence` when a connection is supplied).
    pub(crate) fn disabled() -> Self {
        let (completed_tx, completed_rx) = mpsc::channel();
        Self {
            store: None,
            credentials_dir: None,
            allow_loopback_http: false,
            gateway_override: None,
            stored: Vec::new(),
            os_token: None,
            in_flight_gateways: HashSet::new(),
            gateway_backoff: HashMap::new(),
            synced_daemons: HashMap::new(),
            in_flight_daemons: HashSet::new(),
            daemon_backoff: HashMap::new(),
            reported_presence: HashMap::new(),
            was_push_enabled: false,
            completed_tx,
            completed_rx,
        }
    }

    pub(crate) fn set_os_token(&mut self, token: OsPushToken) {
        let trimmed = token.token.trim();
        if trimmed.is_empty() {
            return;
        }
        let next = OsPushToken {
            platform: token.platform,
            token: trimmed.to_owned(),
            environment: token.environment,
        };
        if self.os_token.as_ref() != Some(&next) {
            self.os_token = Some(next);
            self.gateway_backoff.clear();
        }
    }

    pub(crate) fn is_backend_registered(&self, backend: &BackendId) -> bool {
        self.synced_daemons.contains_key(backend)
    }

    fn persist(&self) {
        if let Some(store) = &self.store
            && let Err(err) = store.save(&self.stored)
        {
            eprintln!("morino-client: failed to persist push registrations store: {err}");
        }
    }

    pub(crate) fn drain_async_results(&mut self) -> bool {
        let mut changed = false;
        let now = Instant::now();
        while let Ok(msg) = self.completed_rx.try_recv() {
            changed = true;
            match msg {
                PushAsyncResult::GatewayRegistered {
                    gateway_url,
                    platform,
                    result,
                } => {
                    let key = (gateway_url, platform);
                    self.in_flight_gateways.remove(&key);
                    match result {
                        Ok(record) => {
                            self.gateway_backoff.remove(&key);
                            if let Some(existing) = self
                                .stored
                                .iter_mut()
                                .find(|item| {
                                    item.gateway_url == record.gateway_url
                                        && item.platform == record.platform
                                })
                            {
                                *existing = record;
                            } else {
                                if self.stored.len() >= MAX_STORED_REGISTRATIONS {
                                    self.stored.remove(0);
                                }
                                self.stored.push(record);
                            }
                            self.persist();
                        }
                        Err(err) => {
                            eprintln!(
                                "morino-client: push gateway registration failed for {}: {err:?}",
                                key.0
                            );
                            let attempts = self
                                .gateway_backoff
                                .get(&key)
                                .map_or(1, |(prev, _)| prev.saturating_add(1));
                            self.gateway_backoff
                                .insert(key, (attempts, now + next_backoff(attempts)));
                        }
                    }
                }
                PushAsyncResult::GatewayUnregistered {
                    gateway_url,
                    platform,
                    result,
                } => {
                    let key = (gateway_url.clone(), platform);
                    self.in_flight_gateways.remove(&key);
                    match result {
                        Ok(true) => {
                            self.gateway_backoff.remove(&key);
                            let before = self.stored.len();
                            self.stored.retain(|item| {
                                !(item.gateway_url == gateway_url && item.platform == platform)
                            });
                            if self.stored.len() != before {
                                self.persist();
                            }
                        }
                        Ok(false) => {}
                        Err(err) => {
                            eprintln!(
                                "morino-client: push gateway unregistration failed for {gateway_url}: {err:?}"
                            );
                            let attempts = self
                                .gateway_backoff
                                .get(&key)
                                .map_or(1, |(prev, _)| prev.saturating_add(1));
                            self.gateway_backoff
                                .insert(key, (attempts, now + next_backoff(attempts)));
                        }
                    }
                }
                PushAsyncResult::DaemonRegistered {
                    backend,
                    service_epoch,
                    gateway_url,
                    send_token,
                    ok,
                } => {
                    self.in_flight_daemons.remove(&backend);
                    if ok {
                        self.daemon_backoff.remove(&backend);
                        self.synced_daemons.insert(
                            backend,
                            SyncedDaemonPush {
                                service_epoch,
                                gateway_url,
                                send_token,
                            },
                        );
                    } else {
                        let attempts = self
                            .daemon_backoff
                            .get(&backend)
                            .map_or(1, |(prev, _)| prev.saturating_add(1));
                        self.daemon_backoff
                            .insert(backend, (attempts, now + next_backoff(attempts)));
                    }
                }
            }
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reconcile(
        &mut self,
        snapshot: &Snapshot,
        activity: ClientActivityMode,
        prefs: &NotificationPreferences,
        availability: NotifierAvailability,
        connection: Option<&Rc<Connection>>,
        wake: &Arc<dyn Fn() + Send + Sync>,
        now: Instant,
    ) {
        let push_backends = &snapshot.push_supported_backends;
        let service_epoch_for = |backend: &BackendId| -> Option<u128> {
            snapshot
                .daemon_for_backend(backend)
                .and_then(|row| row.service.as_ref().map(|s| s.epoch))
                .or_else(|| {
                    snapshot
                        .service
                        .as_ref()
                        .or(snapshot.registry_service.as_ref())
                        .filter(|s| &s.backend == backend)
                        .map(|s| s.epoch)
                })
        };

        // 1. Report presence on ALL platforms (desktop + mobile) for arbitration.
        let presence = map_activity_to_push_presence(activity);
        self.reported_presence
            .retain(|backend, _| push_backends.contains(backend));
        if let Some(conn) = connection {
            for backend in push_backends.iter() {
                let Some(epoch) = service_epoch_for(backend) else {
                    continue;
                };
                if self.reported_presence.get(backend) != Some(&(epoch, presence))
                    && conn
                        .send_notification_command(
                            backend.clone(),
                            NotificationCommand::ReportPresence { activity: presence },
                        )
                        .is_ok()
                {
                    self.reported_presence
                        .insert(backend.clone(), (epoch, presence));
                }
            }
        }

        // 2. Sync remote push registrations for connected `notifications.push.v1` hosts.
        self.synced_daemons
            .retain(|backend, _| push_backends.contains(backend));
        self.daemon_backoff
            .retain(|backend, _| push_backends.contains(backend));

        let push_allowed =
            prefs.system_enabled && availability == NotifierAvailability::Authorized;
        if push_allowed {
            self.was_push_enabled = true;
            if self.store.is_none() {
                return;
            }
            let Some(os_token) = self.os_token.clone() else {
                return;
            };
            for backend in push_backends.iter() {
                let Some(epoch) = service_epoch_for(backend) else {
                    continue;
                };
                let daemon = snapshot.daemon_for_backend(backend);
                let Some(gateway) = resolve_gateway_for_daemon(
                    daemon,
                    self.credentials_dir.as_deref(),
                    self.gateway_override.as_deref(),
                    self.allow_loopback_http,
                ) else {
                    continue;
                };
                let gw_key = (gateway.gateway_url.clone(), os_token.platform);
                let stored = self
                    .stored
                    .iter()
                    .find(|item| {
                        item.gateway_url == gateway.gateway_url
                            && item.platform == os_token.platform
                    })
                    .cloned();
                let needs_gateway_sync = stored.as_ref().is_none_or(|item| {
                    item.last_os_token != os_token.token || item.environment != os_token.environment
                });
                if needs_gateway_sync {
                    let blocked_by_backoff = self
                        .gateway_backoff
                        .get(&gw_key)
                        .is_some_and(|(_, retry_at)| now < *retry_at);
                    if !self.in_flight_gateways.contains(&gw_key) && !blocked_by_backoff {
                        self.in_flight_gateways.insert(gw_key.clone());
                        let tx = self.completed_tx.clone();
                        let wake = Arc::clone(wake);
                        let token_for_task = os_token.clone();
                        let _ = crate::async_runtime::spawn_blocking(move || {
                            let result =
                                register_with_gateway(&gateway, &token_for_task, stored.as_ref());
                            let _ = tx.send(PushAsyncResult::GatewayRegistered {
                                gateway_url: gw_key.0,
                                platform: gw_key.1,
                                result,
                            });
                            wake();
                        });
                    }
                    continue;
                }
                let Some(stored) = stored else {
                    continue;
                };
                let already_synced = self.synced_daemons.get(backend).is_some_and(|cur| {
                    cur.service_epoch == epoch
                        && cur.gateway_url == stored.gateway_url
                        && cur.send_token == stored.send_token
                });
                if already_synced
                    || self.in_flight_daemons.contains(backend)
                    || self
                        .daemon_backoff
                        .get(backend)
                        .is_some_and(|(_, retry_at)| now < *retry_at)
                {
                    continue;
                }
                let Some(conn) = connection else {
                    continue;
                };
                let Ok(reply_rx) = conn.send_notification_command(
                    backend.clone(),
                    NotificationCommand::RegisterPush {
                        platform: stored.platform,
                        gateway_url: stored.gateway_url.clone(),
                        send_token: stored.send_token.clone(),
                    },
                ) else {
                    continue;
                };
                self.in_flight_daemons.insert(backend.clone());
                let tx = self.completed_tx.clone();
                let wake = Arc::clone(wake);
                let backend_for_task = backend.clone();
                let gateway_url = stored.gateway_url;
                let send_token = stored.send_token;
                let _ = crate::async_runtime::spawn_blocking(move || {
                    let ok = matches!(reply_rx.recv(), Ok(Ok(_)));
                    let _ = tx.send(PushAsyncResult::DaemonRegistered {
                        backend: backend_for_task,
                        service_epoch: epoch,
                        gateway_url,
                        send_token,
                        ok,
                    });
                    wake();
                });
            }
        } else if !prefs.system_enabled || availability == NotifierAvailability::Denied {
            if self.was_push_enabled || !self.synced_daemons.is_empty() {
                self.was_push_enabled = false;
                if let Some(conn) = connection {
                    let to_unregister: Vec<BackendId> = self
                        .synced_daemons
                        .keys()
                        .filter(|backend| push_backends.contains(*backend))
                        .cloned()
                        .collect();
                    for backend in to_unregister {
                        let _ = conn.send_notification_command(
                            backend.clone(),
                            NotificationCommand::UnregisterPush,
                        );
                        self.synced_daemons.remove(&backend);
                    }
                } else {
                    self.synced_daemons.clear();
                }
            }
            if !prefs.system_enabled && self.store.is_some() {
                let pending: Vec<(String, PushPlatform, String)> = self
                    .stored
                    .iter()
                    .map(|item| {
                        (
                            item.gateway_url.clone(),
                            item.platform,
                            item.manage_token.clone(),
                        )
                    })
                    .collect();
                for (gateway_url, platform, manage_token) in pending {
                    let gw_key = (gateway_url.clone(), platform);
                    let blocked_by_backoff = self
                        .gateway_backoff
                        .get(&gw_key)
                        .is_some_and(|(_, retry_at)| now < *retry_at);
                    if self.in_flight_gateways.contains(&gw_key) || blocked_by_backoff {
                        continue;
                    }
                    self.in_flight_gateways.insert(gw_key);
                    let tx = self.completed_tx.clone();
                    let wake = Arc::clone(wake);
                    let _ = crate::async_runtime::spawn_blocking(move || {
                        let result = unregister_with_gateway(&gateway_url, &manage_token);
                        let _ = tx.send(PushAsyncResult::GatewayUnregistered {
                            gateway_url,
                            platform,
                            result,
                        });
                        wake();
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        os::unix::fs::PermissionsExt,
        sync::atomic::{AtomicBool, Ordering},
        thread,
    };

    use morino_relay::push::{
        PushGateway, PushGatewayConfig, PushSendPayload, PushUpstream, PushUpstreamOutcome,
        RegisteredPushTarget,
    };
    use serde_json::json;

    use super::*;

    struct NoopUpstream;

    impl PushUpstream for NoopUpstream {
        fn send(
            &self,
            _target: &RegisteredPushTarget,
            _payload: &PushSendPayload,
        ) -> PushUpstreamOutcome {
            PushUpstreamOutcome::Delivered
        }
    }

    fn spawn_mock_gateway(
        gateway: Arc<PushGateway>,
    ) -> (String, Arc<AtomicBool>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut request_line = String::new();
                        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                            continue;
                        }
                        let mut parts = request_line.split_whitespace();
                        let method = parts.next().unwrap_or("");
                        let path = parts.next().unwrap_or("");
                        let mut auth = String::new();
                        let mut content_len = 0usize;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0
                                || line == "\r\n"
                                || line == "\n"
                            {
                                break;
                            }
                            if let Some((k, v)) = line.split_once(':') {
                                let lower = k.trim().to_ascii_lowercase();
                                if lower == "authorization" {
                                    auth = v.trim().to_owned();
                                } else if lower == "content-length" {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                        let mut body = vec![0u8; content_len];
                        if content_len > 0 {
                            let _ = reader.read_exact(&mut body);
                        }
                        let (status, resp_body) = match (method, path) {
                            ("POST", PATH_PUSH_REGISTER) => gateway.handle_register(
                                &auth,
                                &body,
                                morino_relay::auth::unix_now(),
                            ),
                            ("DELETE", PATH_PUSH_REGISTER) => gateway.handle_unregister(&auth),
                            _ => (404, r#"{"error":"not found"}"#.to_owned()),
                        };
                        let resp = format!(
                            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                            resp_body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), stop, handle)
    }

    #[test]
    fn parse_remote_push_tap_supports_apns_and_fcm_payloads() {
        let apns = json!({
            "aps": { "alert": { "title": "Morino", "body": "Approval needed" } },
            "morino": {
                "backend_id": "host-1",
                "notification_id": "n-42",
                "revision": 3
            }
        });
        assert_eq!(
            parse_remote_push_tap(&apns),
            Some((
                BackendId::parse("host-1").unwrap(),
                NotificationId::parse("n-42").unwrap()
            ))
        );

        let fcm = json!({
            "morino_backend_id": "host-2",
            "morino_notification_id": "n-99",
            "morino_template": "session_permission_needed"
        });
        assert_eq!(
            parse_remote_push_tap(&fcm),
            Some((
                BackendId::parse("host-2").unwrap(),
                NotificationId::parse("n-99").unwrap()
            ))
        );

        assert_eq!(parse_remote_push_tap(&json!({})), None);
        assert_eq!(
            parse_remote_push_tap(&json!({ "morino": { "backend_id": "bad\nid", "notification_id": "n-1" } })),
            None
        );
    }

    #[test]
    fn registration_store_persists_with_0600_mode_and_overwrites_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path().join("push-credentials");
        let store = PushRegistrationStore::new(store_dir.clone());
        assert!(store.load().unwrap().is_empty());

        let item = StoredGatewayRegistration {
            gateway_url: "https://relay.example".into(),
            platform: PushPlatform::Apns,
            environment: ApnsEnvironment::Production,
            registration_id: "reg-1".into(),
            send_token: "reg-1.send".into(),
            manage_token: "reg-1.manage".into(),
            last_os_token: "deadbeef".into(),
        };
        store.save(std::slice::from_ref(&item)).unwrap();
        let mode = fs::metadata(store_dir.join(STORE_FILENAME))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(store.load().unwrap(), vec![item.clone()]);

        let mut updated = item;
        updated.last_os_token = "cafebabe".into();
        store.save(std::slice::from_ref(&updated)).unwrap();
        assert_eq!(store.load().unwrap(), vec![updated]);
    }

    #[test]
    fn gateway_http_register_refresh_401_fallback_and_unregister() {
        let gateway = Arc::new(
            PushGateway::new(PushGatewayConfig::default(), Arc::new(NoopUpstream)).unwrap(),
        );
        let (url, stop, handle) = spawn_mock_gateway(Arc::clone(&gateway));
        let resolved = ResolvedPushGateway {
            gateway_url: url.clone(),
            relay_auth_header: None,
        };

        let token1 = OsPushToken {
            platform: PushPlatform::Apns,
            token: "aa11bb22".into(),
            environment: ApnsEnvironment::Sandbox,
        };
        let initial = register_with_gateway(&resolved, &token1, None).unwrap();
        assert_eq!(initial.last_os_token, "aa11bb22");
        assert_eq!(gateway.registration_count(), 1);

        // Refreshing with valid manage_token keeps send_token stable.
        let token2 = OsPushToken {
            platform: PushPlatform::Apns,
            token: "cc33dd44".into(),
            environment: ApnsEnvironment::Sandbox,
        };
        let refreshed = register_with_gateway(&resolved, &token2, Some(&initial)).unwrap();
        assert_eq!(refreshed.registration_id, initial.registration_id);
        assert_eq!(refreshed.send_token, initial.send_token);
        assert_eq!(refreshed.manage_token, initial.manage_token);
        assert_eq!(refreshed.last_os_token, "cc33dd44");
        assert_eq!(gateway.registration_count(), 1);

        // Stale manage_token (401/404/410) falls back to fresh registration.
        let mut stale = refreshed.clone();
        stale.manage_token = "00000000000000000000000000000000.deadbeef".into();
        let recovered = register_with_gateway(&resolved, &token2, Some(&stale)).unwrap();
        assert_ne!(recovered.registration_id, refreshed.registration_id);
        assert_eq!(gateway.registration_count(), 2);

        // Unregister removes the registration.
        assert!(unregister_with_gateway(&url, &refreshed.manage_token).unwrap());
        assert_eq!(gateway.registration_count(), 1);
        // Repeated unregister is idempotent.
        assert!(unregister_with_gateway(&url, &refreshed.manage_token).unwrap());

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }

    #[test]
    fn normalize_gateway_url_enforces_https_and_optional_loopback() {
        assert_eq!(
            normalize_gateway_url("https://relay.morino.app/", false).as_deref(),
            Some("https://relay.morino.app")
        );
        assert_eq!(
            normalize_gateway_url("wss://relay.morino.app/", false).as_deref(),
            Some("https://relay.morino.app")
        );
        assert_eq!(
            normalize_gateway_url("http://127.0.0.1:8080/", false),
            None
        );
        assert_eq!(
            normalize_gateway_url("http://127.0.0.1:8080/", true).as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            normalize_gateway_url("http://example.com:8080/", true),
            None
        );
        assert_eq!(
            normalize_gateway_url("https://user:pass@relay.morino.app", false),
            None
        );
    }

    #[test]
    fn resolve_gateway_attaches_relay_auth_and_registers_when_required() {
        use morino_relay::auth::{derive_device_key, encode_device_key_b64};
        use morino_ui_workspace::snapshot::DaemonEndpointSummary;
        use morino_wire::pairing::WireRelayGrant;

        let dir = tempfile::tempdir().unwrap();
        let secret = b"super-secret-relay-key-for-test";
        let host_id = "ab".repeat(32);
        let device_id = "dev-push-1";
        let device_key = derive_device_key(secret, &host_id, device_id);
        let device_key_b64 = encode_device_key_b64(&device_key);

        let gateway = Arc::new(
            PushGateway::new(
                PushGatewayConfig {
                    require_relay_auth: true,
                    relay_secret: Some(secret.to_vec()),
                    ..PushGatewayConfig::default()
                },
                Arc::new(NoopUpstream),
            )
            .unwrap(),
        );
        let (url, stop, handle) = spawn_mock_gateway(Arc::clone(&gateway));

        let creds = crate::daemon::credentials::PairedCredentials {
            device_id: device_id.into(),
            server_pin: format!("sha256:{host_id}"),
            client_cert_der_b64: "AQID".into(),
            client_key_der_b64: "BAUG".into(),
            route_revision: 1,
            direct: None,
            relays: vec![WireRelayGrant {
                endpoint_id: "relay-1".into(),
                label: "Mock Relay".into(),
                priority: 100,
                enrollment: Default::default(),
                target: WireRelayGrantTarget::MorinoRelay {
                    url: url.clone(),
                    host_id,
                    device_id: device_id.into(),
                    device_relay_key_b64: device_key_b64,
                    allow_p2p: false,
                },
            }],
            relay: None,
        };
        CredentialStore::new(dir.path()).save(&creds).unwrap();

        let daemon = DaemonRow {
            id: None,
            key: "dev-push-1".into(),
            label: "Mac".into(),
            primary: false,
            endpoint: DaemonEndpointSummary::PairedTls {
                host: "127.0.0.1".into(),
                port: 9999,
                device_id: device_id.into(),
            },
            service: None,
            hostname: None,
            verified_backend: None,
            connecting: false,
            connected: true,
            connect_supported: true,
            can_manage_host: true,
            can_manage_pairing: true,
            member_feed: Default::default(),
            link_health: None,
            reconnect: Default::default(),
            error: None,
            color: None,
            app_version: None,
            install_mode: None,
            can_upgrade: false,
            update_channel: None,
            upstream_auth_endpoint_id: None,
            upstream_auth_label: None,
            upstream_auth_url: None,
            registry_version: None,
            projects: vec![],
            workspaces: vec![],
        };

        let resolved =
            resolve_gateway_for_daemon(Some(&daemon), Some(dir.path()), None, true).unwrap();
        assert_eq!(resolved.gateway_url, url);
        assert!(
            resolved
                .relay_auth_header
                .as_deref()
                .is_some_and(|h| h.starts_with("MorinoRelayV1 "))
        );

        let token = OsPushToken {
            platform: PushPlatform::Fcm,
            token: "fcm-token-1".into(),
            environment: ApnsEnvironment::Production,
        };
        // Without relay_auth_header, gateway rejects with 401.
        let unauth = ResolvedPushGateway {
            gateway_url: url,
            relay_auth_header: None,
        };
        assert!(matches!(
            register_with_gateway(&unauth, &token, None),
            Err(GatewayHttpError::Status(401, _))
        ));
        // With relay_auth_header, live HTTP register succeeds.
        let registered = register_with_gateway(&resolved, &token, None).unwrap();
        assert_eq!(registered.last_os_token, "fcm-token-1");
        assert_eq!(gateway.registration_count(), 1);

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }
}
