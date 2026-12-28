//! Persisted v2 host-level multi-transport configuration, legacy migration,
//! environment overlay merging, and canonical deduplication helpers.
use std::{
    fs::{self, OpenOptions},
    io,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use morino_relay::{
    MAX_ACTIVE_RELAYS, MAX_HOST_TRANSPORTS, RelayHostConfig, StandbyPolicy, compute_canonical_key,
    validate_endpoint_id,
};
use morino_wire::pairing::{WireRelayProviderConfig, WireStandbyPolicy};
use serde::{Deserialize, Serialize};

pub(super) const TRANSPORT_FILE: &str = "transport.json";
pub(super) const LEGACY_RELAY_FILE: &str = "relay.json";
pub(super) const ENV_ENDPOINT_ID: &str = "env-default";

fn default_true() -> bool {
    true
}

fn default_v2() -> u32 {
    2
}

fn default_revision() -> u64 {
    1
}

/// Persisted `transport.json` v2: host-level deduplicated transport entries
/// with a single monotonically increasing broadcast `route_revision`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct PersistedTransportConfigV2 {
    #[serde(default = "default_v2")]
    pub(super) version: u32,
    #[serde(default = "default_revision")]
    pub(super) route_revision: u64,
    #[serde(default)]
    pub(super) direct: PersistedDirectConfig,
    #[serde(default)]
    pub(super) transports: Vec<HostTransportEntry>,
}

impl Default for PersistedTransportConfigV2 {
    fn default() -> Self {
        Self {
            version: 2,
            route_revision: 1,
            direct: PersistedDirectConfig::default(),
            transports: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct PersistedDirectConfig {
    #[serde(default = "default_true")]
    pub(super) enabled: bool,
    #[serde(default)]
    pub(super) advertise_hosts: Vec<String>,
}

impl Default for PersistedDirectConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            advertise_hosts: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct HostTransportEntry {
    pub(super) id: String,
    pub(super) canonical_key: String,
    pub(super) label: String,
    #[serde(default = "default_true")]
    pub(super) enabled: bool,
    #[serde(default = "default_true")]
    pub(super) allow_p2p: bool,
    #[serde(default = "default_priority")]
    pub(super) priority: u16,
    #[serde(default)]
    pub(super) standby_policy: StandbyPolicy,
    pub(super) config: RelayHostConfig,
}

fn default_priority() -> u16 {
    100
}

#[derive(Clone, Debug, Deserialize)]
struct LegacyTransportConfigV1 {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    advertise_hosts: Vec<String>,
    #[serde(default)]
    relay: Option<RelayHostConfig>,
}

fn migrate_relay_entry(relay: RelayHostConfig, enabled: bool) -> Option<HostTransportEntry> {
    let canonical_key = compute_canonical_key(&relay).ok()?;
    let label = default_label_for_config(&relay);
    Some(HostTransportEntry {
        id: "relay-primary".to_owned(),
        canonical_key,
        label,
        enabled,
        allow_p2p: true,
        priority: 100,
        standby_policy: StandbyPolicy::Auto,
        config: relay,
    })
}

pub(super) fn default_label_for_config(config: &RelayHostConfig) -> String {
    match config {
        RelayHostConfig::MorinoRelay {
            url, public_url, ..
        } => {
            let candidate = public_url.as_deref().unwrap_or(url.as_str());
            candidate
                .split_once("://")
                .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
                .filter(|host| !host.is_empty())
                .unwrap_or("Morino Relay")
                .to_owned()
        }
        RelayHostConfig::Tailscale { hostname, .. } => {
            if hostname.trim().is_empty() {
                "Tailscale".to_owned()
            } else {
                format!("Tailscale ({})", hostname.trim())
            }
        }
    }
}

pub(super) fn load_or_migrate(dir: &Path) -> (PersistedTransportConfigV2, bool) {
    let transport_path = dir.join(TRANSPORT_FILE);
    if let Ok(meta) = fs::symlink_metadata(&transport_path)
        && meta.is_file()
        && meta.permissions().mode() & 0o022 == 0
        && let Ok(bytes) = fs::read(&transport_path)
    {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            if value.get("version").and_then(|v| v.as_u64()) == Some(2)
                && let Ok(mut parsed) = serde_json::from_value::<PersistedTransportConfigV2>(value)
            {
                if parsed.route_revision == 0 {
                    parsed.route_revision = 1;
                }
                return (parsed, false);
            }
            if let Ok(legacy) = serde_json::from_slice::<LegacyTransportConfigV1>(&bytes) {
                let is_relay_mode = legacy.mode.eq_ignore_ascii_case("relay");
                let relay_cfg = legacy.relay.or_else(|| read_legacy_relay_file(dir));
                let mut transports = Vec::new();
                if let Some(cfg) = relay_cfg
                    && let Some(entry) = migrate_relay_entry(cfg, is_relay_mode)
                {
                    transports.push(entry);
                }
                return (
                    PersistedTransportConfigV2 {
                        version: 2,
                        route_revision: 1,
                        direct: PersistedDirectConfig {
                            enabled: !is_relay_mode,
                            advertise_hosts: legacy.advertise_hosts,
                        },
                        transports,
                    },
                    true,
                );
            }
        }
    }

    if let Some(cfg) = read_legacy_relay_file(dir) {
        let mut transports = Vec::new();
        if let Some(entry) = migrate_relay_entry(cfg, true) {
            transports.push(entry);
        }
        return (
            PersistedTransportConfigV2 {
                version: 2,
                route_revision: 1,
                direct: PersistedDirectConfig {
                    enabled: true,
                    advertise_hosts: Vec::new(),
                },
                transports,
            },
            true,
        );
    }

    (PersistedTransportConfigV2::default(), false)
}

fn read_legacy_relay_file(dir: &Path) -> Option<RelayHostConfig> {
    let path = dir.join(LEGACY_RELAY_FILE);
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o022 != 0 {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    serde_json::from_slice::<RelayHostConfig>(&bytes).ok()
}

pub(super) fn save(dir: &Path, config: &PersistedTransportConfigV2) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    let path = dir.join(TRANSPORT_FILE);
    let tmp = dir.join(format!(
        ".transport-{}-{}.tmp",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let bytes = serde_json::to_vec_pretty(config).map_err(io::Error::other)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        io::Write::write_all(&mut file, &bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub(super) fn env_relay_entry() -> Option<HostTransportEntry> {
    let url = std::env::var("MORINO_RELAY_URL").ok()?;
    let secret = std::env::var("MORINO_RELAY_SECRET").ok()?;
    let url = url.trim().to_owned();
    let secret = secret.trim().to_owned();
    if url.is_empty() || secret.is_empty() {
        return None;
    }
    let public_url = std::env::var("MORINO_RELAY_PUBLIC_URL")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let config = RelayHostConfig::MorinoRelay {
        url,
        public_url,
        secret,
    };
    let canonical_key = compute_canonical_key(&config).ok()?;
    Some(HostTransportEntry {
        id: ENV_ENDPOINT_ID.to_owned(),
        canonical_key,
        label: default_label_for_config(&config),
        enabled: true,
        allow_p2p: true,
        priority: 50,
        standby_policy: StandbyPolicy::Auto,
        config,
    })
}

pub(super) fn short_canonical_key(key: &str) -> String {
    key.chars().take(12).collect()
}

pub(super) fn allocate_endpoint_id(
    existing: &[HostTransportEntry],
    provider: &RelayHostConfig,
) -> String {
    let prefix = match provider {
        RelayHostConfig::MorinoRelay { .. } => "relay",
        RelayHostConfig::Tailscale { .. } => "tailscale",
    };
    for idx in 1..=999 {
        let candidate = format!("{prefix}-{idx}");
        if candidate != ENV_ENDPOINT_ID
            && validate_endpoint_id(&candidate).is_ok()
            && !existing.iter().any(|entry| entry.id == candidate)
        {
            return candidate;
        }
    }
    format!("{prefix}-x")
}

pub(super) fn count_enabled_relays(
    entries: &[HostTransportEntry],
    env_entry: Option<&HostTransportEntry>,
) -> usize {
    let user_enabled = entries.iter().filter(|entry| entry.enabled).count();
    let env_enabled = usize::from(env_entry.is_some());
    user_enabled + env_enabled
}

pub(super) fn check_capacity_for_new_entry(
    entries: &[HostTransportEntry],
    env_entry: Option<&HostTransportEntry>,
    will_enable: bool,
) -> Result<(), &'static str> {
    if entries.len() >= MAX_HOST_TRANSPORTS {
        return Err("maximum host transport limit reached (12)");
    }
    if will_enable && count_enabled_relays(entries, env_entry) >= MAX_ACTIVE_RELAYS {
        return Err("maximum active relay limit reached (4)");
    }
    Ok(())
}

pub(super) fn wire_standby_to_model(policy: WireStandbyPolicy) -> StandbyPolicy {
    match policy {
        WireStandbyPolicy::Auto => StandbyPolicy::Auto,
        WireStandbyPolicy::Disabled => StandbyPolicy::Disabled,
        WireStandbyPolicy::Custom { cap } => StandbyPolicy::Custom { cap },
    }
}

pub(super) fn model_standby_to_wire(policy: StandbyPolicy) -> WireStandbyPolicy {
    match policy {
        StandbyPolicy::Auto => WireStandbyPolicy::Auto,
        StandbyPolicy::Disabled => WireStandbyPolicy::Disabled,
        StandbyPolicy::Custom { cap } => WireStandbyPolicy::Custom { cap },
    }
}

pub(super) fn config_from_wire(
    wire: WireRelayProviderConfig,
    state_dir: &Path,
) -> Result<(RelayHostConfig, bool), &'static str> {
    match wire {
        WireRelayProviderConfig::MorinoRelay {
            url,
            public_url,
            secret,
            allow_p2p,
        } => {
            let clean_url = url.trim().trim_end_matches('/').to_owned();
            if !super::is_valid_relay_url(&clean_url) {
                return Err(
                    "relay URL must use https:// or wss:// (or http://localhost for local testing)",
                );
            }
            let clean_public = public_url
                .map(|value| value.trim().trim_end_matches('/').to_owned())
                .filter(|value| !value.is_empty());
            if let Some(pub_u) = &clean_public
                && !super::is_valid_relay_url(pub_u)
            {
                return Err("public relay URL must use https:// or wss://");
            }
            let Some(clean_secret) = secret
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
            else {
                return Err("relay secret is required");
            };
            Ok((
                RelayHostConfig::MorinoRelay {
                    url: clean_url,
                    public_url: clean_public,
                    secret: clean_secret,
                },
                allow_p2p,
            ))
        }
        WireRelayProviderConfig::Tailscale {
            hostname,
            tailnet_id,
            auth_key,
        } => {
            let clean_host = hostname.trim().to_owned();
            if clean_host.is_empty() || clean_host.chars().any(char::is_control) {
                return Err("Tailscale hostname is required");
            }
            let clean_tailnet = tailnet_id
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty());
            let clean_key = auth_key
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty());
            Ok((
                RelayHostConfig::Tailscale {
                    auth_key: clean_key,
                    hostname: clean_host,
                    tailnet_id: clean_tailnet,
                    state_dir: state_dir.join("tailscale").display().to_string(),
                },
                false,
            ))
        }
    }
}
