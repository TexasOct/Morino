//! Server capabilities, lifetime policy, and bootstrap payloads.

use std::{num::NonZeroUsize, time::Duration};

use morino_api::{Capabilities, LocalLifetimePolicy};
use serde::{Deserialize, Serialize};

use super::{COMMAND_CATALOG, QUERY_CATALOG, operations::check};
use crate::{
    MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
    error::WireBackendError,
    host_update::WireHostAppInfo,
    ids::{WireBackendId, WireServiceId},
};

/// Release update channel reported by a host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireUpdateChannel {
    #[default]
    Stable,
    Nightly,
}

/// Capabilities the daemon actually serves.
///
/// The booleans are conservative and copied from the served backend. Session,
/// settings, extension, file and registry areas are advertised only when the
/// backend reports them; `queries`/`commands` name the full closed catalog this
/// build can dispatch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCapabilities {
    pub backend: WireBackendId,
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireLifetimePolicy {
    pub idle_grace_ms: u64,
    pub stop_timeout_ms: u64,
    pub settings_deadline_ms: u64,
    pub persistence_coalescing_ms: u64,
    pub finalization_deadline_ms: u64,
}

impl WireCapabilities {
    /// Build the honest description of what this daemon process serves.
    pub fn served(backend: WireBackendId, epoch: u128, capabilities: &Capabilities) -> Self {
        let millis = |value: Duration| u64::try_from(value.as_millis()).unwrap_or(u64::MAX);
        Self {
            backend,
            epoch,
            wire_schema_min: MIN_WIRE_SCHEMA_VERSION,
            wire_schema_max: WIRE_SCHEMA_VERSION,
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
    pub fn api_capabilities(&self) -> Capabilities {
        let nonzero = |value: u64| {
            NonZeroUsize::new(usize::try_from(value).unwrap_or(1)).unwrap_or(NonZeroUsize::MIN)
        };
        let millis = Duration::from_millis;
        Capabilities {
            sessions: self.sessions,
            settings: self.settings,
            extensions: self.extensions,
            files: self.files,
            file_save: self.file_save,
            workspace_registry: self.workspace_registry,
            request_capacity: nonzero(self.request_capacity),
            subscription_capacity: nonzero(self.subscription_capacity),
            lifetime: LocalLifetimePolicy {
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
            WireBackendId {
                value: "catalog".to_owned(),
            },
            0,
            &Capabilities {
                sessions: true,
                settings: true,
                extensions: true,
                files: true,
                file_save: true,
                workspace_registry: true,
                request_capacity: NonZeroUsize::new(64).expect("non-zero"),
                subscription_capacity: NonZeroUsize::new(64).expect("non-zero"),
                lifetime: LocalLifetimePolicy::desktop(),
            },
        )
    }
}

/// Served identity and capabilities, returned by [`OPERATION_BOOTSTRAP`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireBootstrap {
    pub schema: u32,
    pub service: WireServiceId,
    pub capabilities: WireCapabilities,
    #[serde(default)]
    pub can_manage_host: bool,
    #[serde(default)]
    pub can_manage_pairing: bool,
    #[serde(default)]
    pub route_revision: u64,
    #[serde(default)]
    pub host_info: WireHostAppInfo,
}

impl WireBootstrap {
    /// Refuse a daemon that speaks a schema this client cannot interpret.
    pub fn check_schema(&self) -> Result<(), WireBackendError> {
        check(self.schema)
    }
}
