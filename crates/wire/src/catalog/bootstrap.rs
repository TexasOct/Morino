//! Server capabilities, lifetime policy, and bootstrap payloads.

use octarium_api as api;

use super::{COMMAND_CATALOG, QUERY_CATALOG, operations::check};
use crate::error::WireBackendError;

/// Capabilities the daemon actually serves.
///
/// The booleans are conservative and copied from the served backend. Session,
/// settings, extension, file and registry areas are advertised only when the
/// backend reports them; `queries`/`commands` name the full closed catalog this
/// build can dispatch.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireCapabilities {
    pub backend: crate::ids::WireBackendId,
    #[serde(with = "crate::ids::u128_text")]
    pub epoch: u128,
    /// Lowest payload schema this host can decode.
    pub wire_schema_min: u32,
    /// Highest payload schema this host can decode.
    pub wire_schema_max: u32,
    /// Non-operation capabilities such as `git`, `pty` or `file.watch`.
    pub features: Vec<String>,
    pub sessions: bool,
    pub settings: bool,
    pub extensions: bool,
    pub files: bool,
    pub file_save: bool,
    pub workspace_registry: bool,
    pub request_capacity: u64,
    pub subscription_capacity: u64,
    pub lifetime: WireLifetimePolicy,
    pub queries: Vec<String>,
    pub commands: Vec<String>,
    pub streaming: bool,
}

/// Duration policy of the served backend, in milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireLifetimePolicy {
    pub idle_grace_ms: u64,
    pub stop_timeout_ms: u64,
    pub settings_deadline_ms: u64,
    pub persistence_coalescing_ms: u64,
    pub finalization_deadline_ms: u64,
}

impl WireCapabilities {
    /// Build the honest description of what this daemon process serves.
    pub fn served(
        backend: crate::ids::WireBackendId,
        epoch: u128,
        capabilities: &api::Capabilities,
    ) -> Self {
        let millis =
            |value: std::time::Duration| u64::try_from(value.as_millis()).unwrap_or(u64::MAX);
        Self {
            backend,
            epoch,
            wire_schema_min: crate::MIN_WIRE_SCHEMA_VERSION,
            wire_schema_max: crate::WIRE_SCHEMA_VERSION,
            features: Vec::new(),
            sessions: capabilities.sessions,
            settings: capabilities.settings,
            extensions: capabilities.extensions,
            files: capabilities.files,
            file_save: capabilities.file_save,
            workspace_registry: capabilities.workspace_registry,
            request_capacity: capabilities.request_capacity.get() as u64,
            subscription_capacity: capabilities.subscription_capacity.get() as u64,
            lifetime: WireLifetimePolicy {
                idle_grace_ms: millis(capabilities.lifetime.idle_grace),
                stop_timeout_ms: millis(capabilities.lifetime.stop_timeout),
                settings_deadline_ms: millis(capabilities.lifetime.settings_deadline),
                persistence_coalescing_ms: millis(capabilities.lifetime.persistence_coalescing),
                finalization_deadline_ms: millis(capabilities.lifetime.finalization_deadline),
            },
            queries: QUERY_CATALOG
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            commands: COMMAND_CATALOG
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            streaming: true,
        }
    }

    /// The product capability shape the served daemon reports.
    pub fn api_capabilities(&self) -> api::Capabilities {
        let nonzero = |value: u64| {
            std::num::NonZeroUsize::new(usize::try_from(value).unwrap_or(1))
                .unwrap_or(std::num::NonZeroUsize::MIN)
        };
        let millis = std::time::Duration::from_millis;
        api::Capabilities {
            sessions: self.sessions,
            settings: self.settings,
            extensions: self.extensions,
            files: self.files,
            file_save: self.file_save,
            workspace_registry: self.workspace_registry,
            request_capacity: nonzero(self.request_capacity),
            subscription_capacity: nonzero(self.subscription_capacity),
            lifetime: api::LocalLifetimePolicy {
                idle_grace: millis(self.lifetime.idle_grace_ms),
                stop_timeout: millis(self.lifetime.stop_timeout_ms),
                settings_deadline: millis(self.lifetime.settings_deadline_ms),
                persistence_coalescing: millis(self.lifetime.persistence_coalescing_ms),
                finalization_deadline: millis(self.lifetime.finalization_deadline_ms),
            },
        }
    }

    pub fn catalog() -> Self {
        Self::served(
            crate::ids::WireBackendId {
                value: "catalog".to_owned(),
            },
            0,
            &api::Capabilities {
                sessions: true,
                settings: true,
                extensions: true,
                files: true,
                file_save: true,
                workspace_registry: true,
                request_capacity: std::num::NonZeroUsize::new(64).expect("non-zero"),
                subscription_capacity: std::num::NonZeroUsize::new(64).expect("non-zero"),
                lifetime: api::LocalLifetimePolicy::desktop(),
            },
        )
    }
}

/// Served identity and capabilities, returned by [`OPERATION_BOOTSTRAP`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireBootstrap {
    pub schema: u32,
    pub service: crate::ids::WireServiceId,
    pub capabilities: WireCapabilities,
    #[serde(default)]
    pub can_manage_host: bool,
    #[serde(default)]
    pub can_manage_pairing: bool,
}

impl WireBootstrap {
    /// Refuse a daemon that speaks a schema this client cannot interpret.
    pub fn check_schema(&self) -> Result<(), WireBackendError> {
        check(self.schema)
    }
}
