//! Backend ownership inside the daemon process.
//!
//! The daemon is the process that owns Pi execution, retentions and host state.
//! A client connects to it; it does not open the backend itself. Construction
//! uses the same public composition the desktop used in-process, so no store
//! format changes when the owner moves.
use std::{num::NonZeroUsize, time::Duration};

use anyhow::Result;
use morino_host::{LocalBackendOwner, RuntimeDependencies, StartupConfig};
use morino_protocol::{BackendInfo, Epoch, LifetimePolicy};
use morino_store::persistence::SplitStorePaths;
use morino_wire::{
    catalog::{FEATURE_SHARED_WORKSPACE_OBSERVATION, WireCapabilities},
    conversation::FEATURE_HISTORY_PAGE_STRICT_ANCHOR,
    files::{FEATURE_FILES_TREE_DELTA, FEATURE_FILES_TREE_STREAM},
    host_agents::{FEATURE_HOST_AGENTS_SYNC, FEATURE_HOST_NAMING},
    ids::WireBackendId,
    lifecycle::{FEATURE_CLIENT_PRESENCE, FEATURE_CROSS_CONNECTION_INTENT},
    observe::FEATURE_LIVE_BASELINE,
    notifications::{FEATURE_NOTIFICATIONS, FEATURE_NOTIFICATIONS_PUSH},
    pty::FEATURE_PTY_BINARY_OUTPUT,
    surface::FEATURE_WORKSPACE_SURFACE_SYNC,
    workspace::provisioning::{
        FEATURE_WORKSPACE_EXECUTION, FEATURE_WORKSPACE_IMAGE_EXECUTION,
        FEATURE_WORKSPACE_PROVISIONING_RESERVE, FEATURE_WORKSPACE_PROVISIONING_WORKTREE,
    },
};

pub(crate) mod lock;

/// Workspaces a daemon admits at once; the owner does the admission.
const WORKSPACE_CAPACITY: usize = 64;

/// The backend this process owns.
pub struct Host {
    /// Kept alive for the whole process: it owns storage, workers and reuse.
    owner: LocalBackendOwner,
    info: BackendInfo,
    capabilities: WireCapabilities,
}

impl Host {
    /// Open the persisted store and the backend that owns it.
    pub fn open(
        config: StartupConfig,
        epoch: Epoch,
        runtime_dependencies: RuntimeDependencies,
    ) -> Result<Self> {
        let mut paths = SplitStorePaths::new(&config.data_dir);
        if let Some(directory) = config.runtime_history_dir {
            paths = paths.with_durable_history_dir(directory);
        }
        let capacity = NonZeroUsize::new(WORKSPACE_CAPACITY).expect("non-zero workspace capacity");
        let owner = LocalBackendOwner::open(
            &paths,
            config.session_root_override,
            runtime_dependencies,
            capacity,
        )
        .map_err(|error| anyhow::anyhow!("{error}"))?;
        let api = morino_host::desktop();
        let mut capabilities = WireCapabilities::served(
            WireBackendId {
                value: owner.backend_id().as_str().to_owned(),
            },
            epoch.0,
            &api,
        );
        capabilities
            .features
            .push(FEATURE_PTY_BINARY_OUTPUT.to_owned());
        capabilities
            .features
            .push(FEATURE_SHARED_WORKSPACE_OBSERVATION.to_owned());
        capabilities
            .features
            .push(FEATURE_WORKSPACE_PROVISIONING_WORKTREE.to_owned());
        capabilities
            .features
            .push(FEATURE_WORKSPACE_PROVISIONING_RESERVE.to_owned());
        capabilities
            .features
            .push(FEATURE_WORKSPACE_EXECUTION.to_owned());
        capabilities
            .features
            .push(FEATURE_WORKSPACE_IMAGE_EXECUTION.to_owned());
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        capabilities
            .features
            .push(morino_wire::files::create::FEATURE_FILE_CREATE.to_owned());
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        capabilities
            .features
            .push(morino_wire::files::create::FEATURE_DIRECTORY_CREATE.to_owned());
        capabilities
            .features
            .push(FEATURE_FILES_TREE_STREAM.to_owned());
        capabilities
            .features
            .push(FEATURE_FILES_TREE_DELTA.to_owned());
        capabilities
            .features
            .push(FEATURE_HISTORY_PAGE_STRICT_ANCHOR.to_owned());
        capabilities
            .features
            .push(FEATURE_WORKSPACE_SURFACE_SYNC.to_owned());
        capabilities
            .features
            .push(FEATURE_HOST_AGENTS_SYNC.to_owned());
        capabilities.features.push(FEATURE_HOST_NAMING.to_owned());
        capabilities
            .features
            .push(FEATURE_NOTIFICATIONS.to_owned());
        capabilities
            .features
            .push(FEATURE_NOTIFICATIONS_PUSH.to_owned());
        capabilities
            .features
            .push(FEATURE_CLIENT_PRESENCE.to_owned());
        capabilities
            .features
            .push(FEATURE_LIVE_BASELINE.to_owned());
        capabilities
            .features
            .push(FEATURE_CROSS_CONNECTION_INTENT.to_owned());
        let served = capabilities.api_capabilities();
        let info = BackendInfo {
            backend_id: owner.backend_id().as_str().to_owned(),
            epoch,
            capabilities: protocol_capabilities(&served),
        };
        Ok(Self {
            owner,
            info,
            capabilities,
        })
    }

    /// Hand the owned backend to the daemon state that serves it.
    pub fn into_parts(self) -> (LocalBackendOwner, BackendInfo, WireCapabilities) {
        (self.owner, self.info, self.capabilities)
    }
}

fn protocol_capabilities(capabilities: &morino_api::Capabilities) -> morino_protocol::Capabilities {
    let capacity = |value: NonZeroUsize| u32::try_from(value.get()).unwrap_or(u32::MAX);
    morino_protocol::Capabilities {
        sessions: capabilities.sessions,
        settings: capabilities.settings,
        extensions: capabilities.extensions,
        files: capabilities.files,
        file_save: capabilities.file_save,
        workspace_registry: capabilities.workspace_registry,
        request_capacity: capacity(capabilities.request_capacity),
        subscription_capacity: capacity(capabilities.subscription_capacity),
        lifetime: LifetimePolicy {
            idle_grace_ms: millis(capabilities.lifetime.idle_grace),
            stop_timeout_ms: millis(capabilities.lifetime.stop_timeout),
            settings_deadline_ms: millis(capabilities.lifetime.settings_deadline),
            persistence_coalescing_ms: millis(capabilities.lifetime.persistence_coalescing),
            finalization_deadline_ms: millis(capabilities.lifetime.finalization_deadline),
        },
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
