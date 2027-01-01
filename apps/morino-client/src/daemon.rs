//! Offline daemon registrations and explicit, worker-only connection flow.
//!
//! Registrations grant no process-management authority. Local entries are
//! attach-only; remote entries can be saved but cannot connect yet. Runtime
//! receipts and workspace leases never live in the persisted document.
use std::{collections::HashMap, fmt, io, path::PathBuf};

use morino_api::{BackendId, ServiceId, snapshots::RegistrySnapshot};
use morino_bootstrap::remote::{RemoteEndpoint, ServerPin};
use serde::{Deserialize, Serialize};

use crate::{ClientControl, RemoteError, management::LocalProfile};

pub(crate) mod credentials;
pub(crate) mod dial;
pub(crate) mod link;
mod storage;
pub(crate) mod target;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use link::DEAD_LINK_MISSES;
pub(crate) use link::{DaemonLink, is_dead_link};
pub(crate) use target::DaemonTarget;
pub use target::default_socket_path;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use target::ios_offline_preview;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use target::managed_profile_from_environment;

const MAX_PROFILES: usize = 64;

pub use morino_ui_core::runtime::profile::{InvalidProfileId, ProfileId};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectEndpointOverride {
    pub host: String,
    pub port: u16,
}

impl DirectEndpointOverride {
    pub fn validate(&self) -> Result<(), ProfileError> {
        validate_remote_host(&self.host, self.port)
    }
}

/// Client-local host identification color (`preset:<id>` or lowercase `#rrggbb`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HostColor(String);

impl HostColor {
    pub const PRESETS: [&'static str; 6] = [
        "preset:green",
        "preset:blue",
        "preset:amber",
        "preset:cyan",
        "preset:violet",
        "preset:rose",
    ];

    pub fn parse(raw: &str) -> Result<Self, ProfileError> {
        let trimmed = raw.trim();
        if let Some(preset) = trimmed.strip_prefix("preset:") {
            let normalized = format!("preset:{}", preset.to_ascii_lowercase());
            if Self::PRESETS.contains(&normalized.as_str()) {
                return Ok(Self(normalized));
            }
            return Err(ProfileError::Invalid("unknown host color preset"));
        }
        if let Some(hex) = trimmed.strip_prefix('#')
            && hex.len() == 6
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(Self(format!("#{}", hex.to_ascii_lowercase())));
        }
        Err(ProfileError::Invalid(
            "host color must be preset:<green|blue|amber|cyan|violet|rose> or #RRGGBB",
        ))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProfileEndpoint {
    Unix {
        socket: PathBuf,
    },
    Remote {
        host: String,
        port: u16,
        server_pin: Option<String>,
    },
    PairedTls {
        #[serde(default)]
        host: String,
        #[serde(default)]
        port: u16,
        server_pin: String,
        device_id: String,
        #[serde(default)]
        endpoints: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_override: Option<DirectEndpointOverride>,
    },
    Url {
        url: String,
    },
}
impl ProfileEndpoint {
    /// Parse a simple `scheme://host:port` (or `unix:///abs/path`) endpoint URL.
    pub fn parse_url(raw: &str) -> Result<Self, ProfileError> {
        let trimmed = raw.trim();
        if trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
            return Err(ProfileError::Invalid(
                "endpoint URL must be at most 512 bytes without control characters",
            ));
        }
        let (scheme, rest) = trimmed.split_once("://").ok_or(ProfileError::Invalid(
            "endpoint URL must start with scheme://",
        ))?;
        let scheme = scheme.to_ascii_lowercase();
        match scheme.as_str() {
            "unix" => {
                let endpoint = Self::Unix {
                    socket: PathBuf::from(rest),
                };
                endpoint.validate()?;
                Ok(endpoint)
            }
            "tcp" | "morino" => {
                let (host, port) = parse_host_port(rest)?;
                let remote = RemoteEndpoint::new(&host, port)
                    .map_err(|_| ProfileError::Invalid("invalid remote host or port"))?;
                Ok(Self::Url {
                    url: format!("{scheme}://{}", remote.authority()),
                })
            }
            _ => Err(ProfileError::Invalid(
                "unsupported URL scheme; expected tcp://host:port, morino://host:port, or unix:///path",
            )),
        }
    }

    pub(crate) fn remote_tcp(&self) -> Option<(String, String, u16)> {
        match self {
            Self::Remote {
                host,
                port,
                server_pin: None,
            } => Some(("tcp".to_owned(), host.clone(), *port)),
            Self::Url { url } => {
                let (scheme, rest) = url.split_once("://")?;
                let (host, port) = parse_host_port(rest).ok()?;
                Some((scheme.to_ascii_lowercase(), host, port))
            }
            Self::Unix { .. }
            | Self::PairedTls { .. }
            | Self::Remote {
                server_pin: Some(_),
                ..
            } => None,
        }
    }

    pub(crate) fn is_unsupported(&self) -> bool {
        matches!(
            self,
            Self::Remote {
                server_pin: Some(_),
                ..
            }
        )
    }

    fn validate(&self) -> Result<(), ProfileError> {
        match self {
            Self::Unix { socket } => {
                if !socket.is_absolute()
                    || socket.to_str().is_none()
                    || socket.as_os_str().len() > 4096
                    || socket
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                    || socket.to_string_lossy().chars().any(char::is_control)
                {
                    return Err(ProfileError::Invalid(
                        "socket must be an absolute UTF-8 path without parent traversal",
                    ));
                }
            }
            Self::Remote {
                host,
                port,
                server_pin,
            } => {
                validate_remote_host(host, *port)?;
                if let Some(pin) = server_pin {
                    ServerPin::from_hex(pin)
                        .map_err(|_| ProfileError::Invalid("invalid server SPKI pin"))?;
                }
            }
            Self::PairedTls {
                host,
                port,
                server_pin,
                device_id,
                endpoints,
                user_override,
            } => {
                // PairedTls identity lives in server_pin + device_id; live routes live
                // in PairedCredentials. Legacy host/port/endpoints remain optional cache
                // fields and validate strictly whenever populated.
                if *port != 0 {
                    if !host.trim().is_empty() && host != "relay" {
                        validate_remote_host(host, *port)?;
                    }
                    for endpoint in endpoints {
                        if !endpoint.trim().is_empty() {
                            validate_remote_host(endpoint, *port)?;
                        }
                    }
                }
                if let Some(override_ep) = user_override {
                    override_ep.validate()?;
                }
                morino_transport::remote_tls::parse_pin_hex(server_pin)
                    .map_err(|_| ProfileError::Invalid("invalid server SPKI pin"))?;
                credentials::validate_device_id(device_id).map_err(ProfileError::Invalid)?;
            }
            Self::Url { url } => {
                let parsed = Self::parse_url(url)?;
                if !matches!(parsed, Self::Url { url: normalized } if normalized == *url) {
                    return Err(ProfileError::Invalid(
                        "URL must be normalized as scheme://host:port",
                    ));
                }
            }
        }
        Ok(())
    }
}

fn validate_remote_host(host: &str, port: u16) -> Result<(), ProfileError> {
    if host.len() > 253
        || host.trim() != host
        || host.chars().any(|c| c.is_control() || "/@?#\\".contains(c))
    {
        return Err(ProfileError::Invalid(
            "remote host must be a host name or IP, not a URL or credential",
        ));
    }
    RemoteEndpoint::new(host, port)
        .map_err(|_| ProfileError::Invalid("invalid remote host or port"))?;
    Ok(())
}

fn parse_host_port(rest: &str) -> Result<(String, u16), ProfileError> {
    if rest.is_empty()
        || rest.trim() != rest
        || rest.chars().any(|c| c.is_control() || "/@?#\\".contains(c))
    {
        return Err(ProfileError::Invalid(
            "remote URL must be scheme://host:port without path, query, or credentials",
        ));
    }
    let (host, port_text) = if let Some(inner) = rest.strip_prefix('[') {
        inner
            .split_once("]:")
            .ok_or(ProfileError::Invalid("IPv6 URL must be [host]:port"))?
    } else {
        rest.rsplit_once(':')
            .ok_or(ProfileError::Invalid("remote URL must include :port"))?
    };
    let port: u16 = port_text
        .parse()
        .map_err(|_| ProfileError::Invalid("remote port must be an integer in 1..65535"))?;
    validate_remote_host(host, port)?;
    Ok((host.to_owned(), port))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileDraft {
    pub label: String,
    pub endpoint: ProfileEndpoint,
}
impl ProfileDraft {
    pub fn from_url(label: impl Into<String>, url: &str) -> Result<Self, ProfileError> {
        let draft = Self {
            label: label.into(),
            endpoint: ProfileEndpoint::parse_url(url)?,
        };
        draft.validate()?;
        Ok(draft)
    }

    fn validate(&self) -> Result<(), ProfileError> {
        if self.label.trim().is_empty()
            || self.label.len() > 128
            || self.label.chars().any(char::is_control)
        {
            return Err(ProfileError::Invalid(
                "profile label must be nonempty, at most 128 bytes, without control characters",
            ));
        }
        self.endpoint.validate()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRecord {
    pub id: ProfileId,
    pub revision: u64,
    pub configuration: ProfileDraft,
    pub expected_backend: Option<BackendId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<HostColor>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileCatalog {
    version: u32,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_color: Option<HostColor>,
    pub profiles: Vec<ProfileRecord>,
}
impl Default for ProfileCatalog {
    fn default() -> Self {
        Self {
            version: 1,
            revision: 0,
            local_color: None,
            profiles: Vec::new(),
        }
    }
}
impl ProfileCatalog {
    pub fn get(&self, id: &ProfileId) -> Option<&ProfileRecord> {
        self.profiles.iter().find(|p| &p.id == id)
    }
    fn validate(&self) -> Result<(), ProfileError> {
        if self.version != 1 {
            return Err(ProfileError::Invalid(
                "unsupported daemon profile document version; original preserved",
            ));
        }
        if self.profiles.len() > MAX_PROFILES {
            return Err(ProfileError::Invalid(
                "at most 64 daemon profiles are allowed",
            ));
        }
        for (i, record) in self.profiles.iter().enumerate() {
            record.configuration.validate()?;
            if record.revision == 0 || record.revision > self.revision {
                return Err(ProfileError::Invalid("invalid profile revision"));
            }
            if self.profiles[..i].iter().any(|p| {
                p.id == record.id || p.configuration.endpoint == record.configuration.endpoint
            }) {
                return Err(ProfileError::Invalid("duplicate profile id or endpoint"));
            }
            if record.expected_backend.as_ref().is_some_and(|backend| {
                self.profiles[..i]
                    .iter()
                    .any(|p| p.expected_backend.as_ref() == Some(backend))
            }) {
                return Err(ProfileError::DuplicateBackend);
            }
        }
        Ok(())
    }
}

pub enum ProfileEdit {
    Add {
        id: ProfileId,
        configuration: ProfileDraft,
    },
    Update {
        id: ProfileId,
        configuration: ProfileDraft,
    },
    UpdateAppearance {
        id: ProfileId,
        label: Option<String>,
        color: Option<Option<HostColor>>,
    },
    SetLocalColor {
        color: Option<HostColor>,
    },
    Remove {
        id: ProfileId,
    },
}

#[derive(Debug)]
pub enum ProfileError {
    Invalid(&'static str),
    Io(io::Error),
    /// Rename succeeded but directory sync failed: reload before deciding outcome.
    SaveUncertain(io::Error),
    Conflict,
    NotFound,
    Unsupported,
    WrongBackend,
    DuplicateBackend,
    Connection(RemoteError),
}
impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => f.write_str(message),
            Self::Io(error) => write!(f, "daemon profile storage: {error}"),
            Self::SaveUncertain(error) => write!(
                f,
                "profile save durability is uncertain; reload before retrying: {error}"
            ),
            Self::Conflict => f.write_str("daemon profiles changed; reload before retrying"),
            Self::NotFound => f.write_str("daemon profile not found"),
            Self::Unsupported => {
                f.write_str("remote profile saved; remote daemon transport is not available yet")
            }
            Self::WrongBackend => f.write_str(
                "endpoint belongs to another backend; registration identity was not changed",
            ),
            Self::DuplicateBackend => f.write_str(
                "backend already belongs to another registration; permissions are not merged",
            ),
            Self::Connection(error) => write!(f, "daemon connection: {error}"),
        }
    }
}
impl std::error::Error for ProfileError {}
impl From<io::Error> for ProfileError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<InvalidProfileId> for ProfileError {
    fn from(error: InvalidProfileId) -> Self {
        Self::Invalid(error.0)
    }
}

/// Captured client directory. Each edit reloads under a cross-process lock and
/// compares the catalog revision, so stale writers cannot replace newer edits.
#[derive(Clone)]
pub struct ProfileStore {
    directory: PathBuf,
    credentials_dir: PathBuf,
}
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn profile_store() -> Result<ProfileStore, ProfileError> {
    ProfileStore::new(crate::persistence::preferences::hosts_directory()).map(|store| {
        store.with_credentials_dir(crate::persistence::preferences::paired_credentials_directory())
    })
}

impl ProfileStore {
    pub fn new(directory: PathBuf) -> Result<Self, ProfileError> {
        if !directory.is_absolute()
            || directory
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(ProfileError::Invalid(
                "client profile directory must be absolute without parent traversal",
            ));
        }
        let credentials_dir = directory.join("paired-credentials");
        Ok(Self {
            directory,
            credentials_dir,
        })
    }
    pub(crate) fn with_credentials_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.credentials_dir = directory.into();
        self
    }
    pub fn load(&self) -> Result<ProfileCatalog, ProfileError> {
        storage::read(&self.directory)
    }
    /// Resolve only a previously verified registration. `check` must establish
    /// and persist first trust before a profile may become a desktop authority.
    pub fn local_profile(&self, id: &ProfileId) -> Result<LocalProfile, ProfileError> {
        let catalog = self.load()?;
        let record = catalog.get(id).ok_or(ProfileError::NotFound)?;
        let ProfileEndpoint::Unix { socket } = &record.configuration.endpoint else {
            return Err(ProfileError::Unsupported);
        };
        let backend = record
            .expected_backend
            .as_ref()
            .ok_or(ProfileError::Invalid(
                "registration has not been verified; run daemons check ID first",
            ))?;
        Ok(LocalProfile::attach(socket).with_expected_backend(backend.as_str()))
    }
    pub fn edit(
        &self,
        expected_revision: u64,
        edit: ProfileEdit,
    ) -> Result<ProfileCatalog, ProfileError> {
        let mut removed_device_id = None;
        let catalog = self.change(expected_revision, |catalog, revision| {
            match edit {
                ProfileEdit::Add { id, configuration } => {
                    if catalog.get(&id).is_some() { return Err(ProfileError::Invalid("profile id already exists")); }
                    catalog.profiles.push(ProfileRecord { id, revision, configuration, expected_backend: None, color: None });
                }
                ProfileEdit::Update { id, configuration } => {
                    let record = catalog.profiles.iter_mut().find(|p| p.id == id).ok_or(ProfileError::NotFound)?;
                    if record.expected_backend.is_some() && record.configuration.endpoint != configuration.endpoint {
                        return Err(ProfileError::Invalid("a pinned endpoint cannot be changed; remove and explicitly register a new profile"));
                    }
                    record.configuration = configuration;
                    record.revision = revision;
                }
                ProfileEdit::UpdateAppearance { id, label, color } => {
                    let record = catalog.profiles.iter_mut().find(|p| p.id == id).ok_or(ProfileError::NotFound)?;
                    if let Some(next_label) = label {
                        let trimmed = next_label.trim();
                        if trimmed.is_empty() || trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
                            return Err(ProfileError::Invalid("profile label must be nonempty, at most 128 bytes, without control characters"));
                        }
                        record.configuration.label = trimmed.to_owned();
                    }
                    if let Some(next_color) = color {
                        record.color = next_color;
                    }
                    record.revision = revision;
                }
                ProfileEdit::SetLocalColor { color } => {
                    catalog.local_color = color;
                }
                ProfileEdit::Remove { id } => {
                    let Some(pos) = catalog.profiles.iter().position(|p| p.id == id) else {
                        return Err(ProfileError::NotFound);
                    };
                    let removed = catalog.profiles.remove(pos);
                    if let ProfileEndpoint::PairedTls { device_id, .. } =
                        removed.configuration.endpoint
                    {
                        removed_device_id = Some(device_id);
                    }
                }
            }
            Ok(())
        })?;
        if let Some(device_id) = removed_device_id {
            let _ = credentials::CredentialStore::new(&self.credentials_dir).remove(&device_id);
        }
        Ok(catalog)
    }

    /// Persist a freshly paired remote host and its verified backend identity.
    /// Re-pairing the same backend or endpoint replaces the previous profile entry
    /// in place and removes any superseded client credential file after save.
    pub(crate) fn add_paired(
        &self,
        configuration: ProfileDraft,
        expected_backend: BackendId,
    ) -> Result<(ProfileId, ProfileCatalog), ProfileError> {
        configuration.validate()?;
        let new_device_id = match &configuration.endpoint {
            ProfileEndpoint::PairedTls { device_id, .. } => device_id.clone(),
            _ => {
                return Err(ProfileError::Invalid(
                    "paired profile requires a paired TLS endpoint",
                ));
            }
        };
        let _lock = storage::lock(&self.directory)?;
        let mut catalog = self.load()?;
        let revision = catalog
            .revision
            .checked_add(1)
            .ok_or(ProfileError::Invalid("profile revision exhausted"))?;
        let mut superseded_device_id = None;
        let id = if let Some(existing) = catalog.profiles.iter_mut().find(|p| {
            p.expected_backend.as_ref() == Some(&expected_backend)
                || p.configuration.endpoint == configuration.endpoint
        }) {
            if let ProfileEndpoint::PairedTls { device_id, .. } = &existing.configuration.endpoint
                && device_id != &new_device_id
            {
                superseded_device_id = Some(device_id.clone());
            }
            existing.configuration = configuration;
            existing.expected_backend = Some(expected_backend);
            existing.revision = revision;
            existing.id.clone()
        } else {
            let mut suffix = 0;
            let id = loop {
                let candidate = ProfileId::parse(format!("pair-{revision}-{suffix}"))?;
                if catalog.get(&candidate).is_none() {
                    break candidate;
                }
                suffix += 1;
            };
            catalog.profiles.push(ProfileRecord {
                id: id.clone(),
                revision,
                configuration,
                expected_backend: Some(expected_backend),
                color: None,
            });
            id
        };
        catalog.revision = revision;
        catalog.validate()?;
        storage::write(&self.directory, &catalog)?;
        if let Some(device_id) = superseded_device_id {
            let _ = credentials::CredentialStore::new(&self.credentials_dir).remove(&device_id);
        }
        Ok((id, catalog))
    }
    /// Validate the registration used to dial before granting the result authority.
    /// An unrelated edit may advance the catalog without changing this record.
    pub(crate) fn validate_dial(
        &self,
        attempted: &ProfileRecord,
        backend: &BackendId,
    ) -> Result<ProfileRecord, ProfileError> {
        let current = self.load()?;
        if current.get(&attempted.id) != Some(attempted) {
            return Err(ProfileError::Conflict);
        }
        if let Some(expected) = &attempted.expected_backend {
            return if expected == backend {
                Ok(attempted.clone())
            } else {
                Err(ProfileError::WrongBackend)
            };
        }
        // The CAS protects the window between validating and persisting first trust.
        self.bind(current.revision, &attempted.id, backend)?
            .get(&attempted.id)
            .cloned()
            .ok_or(ProfileError::Conflict)
    }

    fn bind(
        &self,
        expected_revision: u64,
        id: &ProfileId,
        backend: &BackendId,
    ) -> Result<ProfileCatalog, ProfileError> {
        self.change(expected_revision, |catalog, revision| {
            let record = catalog
                .profiles
                .iter_mut()
                .find(|p| &p.id == id)
                .ok_or(ProfileError::NotFound)?;
            if record
                .expected_backend
                .as_ref()
                .is_some_and(|expected| expected != backend)
            {
                return Err(ProfileError::WrongBackend);
            }
            record.expected_backend = Some(backend.clone());
            record.revision = revision;
            Ok(())
        })
    }
    fn change(
        &self,
        expected_revision: u64,
        change: impl FnOnce(&mut ProfileCatalog, u64) -> Result<(), ProfileError>,
    ) -> Result<ProfileCatalog, ProfileError> {
        let _lock = storage::lock(&self.directory)?;
        let mut catalog = self.load()?;
        if catalog.revision != expected_revision {
            return Err(ProfileError::Conflict);
        }
        let revision = catalog
            .revision
            .checked_add(1)
            .ok_or(ProfileError::Invalid("profile revision exhausted"))?;
        change(&mut catalog, revision)?;
        catalog.revision = revision;
        catalog.validate()?;
        storage::write(&self.directory, &catalog)?;
        Ok(catalog)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProfileStatus {
    Disconnected,
    Connected(ServiceId),
    Failed,
    Unsupported,
}
struct ConnectedProfile {
    revision: u64,
    service: ServiceId,
    control: ClientControl,
}

/// Explicit synchronous flow for a background owner, never a UI callback.
/// Disconnect/remove drops this owner's control, not original receipts or any
/// other profile, and never stops the daemon or deletes backend data.
pub struct ProfileConnections {
    store: ProfileStore,
    connected: HashMap<ProfileId, ConnectedProfile>,
    failed: HashMap<ProfileId, u64>,
}
impl ProfileConnections {
    pub fn new(store: ProfileStore) -> Self {
        Self {
            store,
            connected: HashMap::new(),
            failed: HashMap::new(),
        }
    }
    pub fn disconnect(&mut self, id: &ProfileId) {
        self.connected.remove(id);
        self.failed.remove(id);
    }
    /// Durable edits withdraw this owner's old authority only after save succeeds.
    pub fn edit(
        &mut self,
        expected_revision: u64,
        edit: ProfileEdit,
    ) -> Result<ProfileCatalog, ProfileError> {
        let catalog = self.store.edit(expected_revision, edit)?;
        self.snapshot()?;
        Ok(catalog)
    }
    pub fn snapshot(&mut self) -> Result<Vec<(ProfileRecord, ProfileStatus)>, ProfileError> {
        let catalog = self.store.load()?;
        self.connected.retain(|id, owner| {
            catalog
                .get(id)
                .is_some_and(|p| p.revision == owner.revision)
        });
        self.failed
            .retain(|id, revision| catalog.get(id).is_some_and(|p| p.revision == *revision));
        Ok(catalog
            .profiles
            .into_iter()
            .map(|record| {
                let status = if let Some(owner) = self.connected.get(&record.id) {
                    if owner.control.client().closed_reason().is_some() {
                        ProfileStatus::Failed
                    } else {
                        ProfileStatus::Connected(owner.service.clone())
                    }
                } else if self.failed.contains_key(&record.id) {
                    ProfileStatus::Failed
                } else if record.configuration.endpoint.is_unsupported() {
                    ProfileStatus::Unsupported
                } else {
                    ProfileStatus::Disconnected
                };
                (record, status)
            })
            .collect())
    }
    pub fn connect(&mut self, id: &ProfileId) -> Result<RegistrySnapshot, ProfileError> {
        self.disconnect(id);
        let catalog = self.store.load()?;
        let record = catalog.get(id).ok_or(ProfileError::NotFound)?;
        let result = self.open(record);
        if result
            .as_ref()
            .is_err_and(|error| !matches!(error, ProfileError::Unsupported))
        {
            self.failed.insert(id.clone(), record.revision);
        }
        result
    }
    fn open(&mut self, record: &ProfileRecord) -> Result<RegistrySnapshot, ProfileError> {
        if self.connected.len() >= 8 {
            return Err(ProfileError::Invalid(
                "at most 8 daemon connections may be open",
            ));
        }
        let target = DaemonTarget::from_profile_record_in(record, &self.store.directory)?;
        let dial::AdmittedConnection { control, service } =
            dial::connect_target(&target, "morino-ui", env!("CARGO_PKG_VERSION"))
                .map_err(ProfileError::Connection)?;
        let registry = control
            .registry_snapshot_at(&service)
            .map_err(ProfileError::Connection)?;
        let installed = self.store.validate_dial(record, &service.backend)?;
        self.connected.insert(
            record.id.clone(),
            ConnectedProfile {
                revision: installed.revision,
                service,
                control,
            },
        );
        Ok(registry)
    }
    /// A new caller must revalidate the registration before obtaining authority.
    /// Returned clones retain their own original-lane custody across navigation.
    pub fn control(&mut self, id: &ProfileId) -> Result<ClientControl, ProfileError> {
        self.snapshot()?;
        self.connected
            .get(id)
            .filter(|owner| owner.control.client().closed_reason().is_none())
            .map(|owner| owner.control.clone())
            .ok_or(ProfileError::NotFound)
    }
}
