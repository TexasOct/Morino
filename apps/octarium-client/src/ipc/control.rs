//! UI-free daemon control before a workspace is selected.
//!
//! Starting a desktop needs to discover a daemon, list and register projects
//! and workspaces, read project agent settings and hold a permission interest
//! before any workspace backend exists. Those operations live here so the
//! desktop never opens the backend store itself.
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use octarium_api::ErrorCode;
use octarium_wire::{
    catalog::{
        WireProjectRegistered, WireRegistrySnapshot, WireWorkspaceDefinition,
        WireWorkspaceRegistered,
    },
    ids::{WirePath, WireWorkspaceKey},
    lifecycle::{
        WireCancelReply, WireProjectAgentSelected, WireProjectAgentSettings, WireRetainedOutcome,
        WireSubscribeReply, WireSubscriptionResource, WireUnsubscribed,
    },
};

use super::{BusinessConnector, RemoteClient, RemoteError, RemoteSubscription, RemoteWorkspace};

mod permission;
mod provisioning;
mod registry;
pub use permission::PermissionLease;
pub use provisioning::{
    PreparedWorkspaceExecution, PreparedWorkspaceReservation, WorkspaceExecutionOriginal,
    WorkspaceExecutionOutcome, WorkspaceNativeAcceptance, WorkspaceProvisioningOutcome,
    WorkspaceReservation, WorkspaceReservationOriginal,
};
pub use registry::{PreparedRegistryCommand, RegistryCommandObservation, RegistryCommandOutcome};

#[cfg(test)]
mod tests;

/// A daemon connection that exists before any workspace is chosen.
#[derive(Clone)]
pub struct ClientControl {
    client: Arc<RemoteClient>,
    control_lane: Arc<Mutex<Arc<RemoteClient>>>,
    bootstrap: octarium_wire::catalog::WireBootstrap,
    connector: Arc<dyn BusinessConnector>,
    observations:
        Arc<octarium_client_workspace::shared_observation::SharedObservations<RemoteWorkspace>>,
}

impl ClientControl {
    /// Capture connection authority without knowing the native carrier.
    pub fn connect_with_connector(
        connector: Arc<dyn BusinessConnector>,
    ) -> Result<Self, RemoteError> {
        let connection = connector.connect()?;
        Ok(Self {
            control_lane: Arc::new(Mutex::new(connection.client.clone())),
            client: connection.client,
            bootstrap: connection.bootstrap,
            connector,
            observations: Arc::default(),
        })
    }

    #[cfg(test)]
    pub(super) fn connector_for_test(&self) -> Arc<dyn BusinessConnector> {
        self.connector.clone()
    }

    pub fn bootstrap(&self) -> &octarium_wire::catalog::WireBootstrap {
        &self.bootstrap
    }

    /// Identity of the daemon control lane, not an acquired workspace service.
    pub fn daemon_service_id(&self) -> Result<octarium_api::ServiceId, RemoteError> {
        self.bootstrap
            .service
            .to_api()
            .map_err(|error| RemoteError::Closed(error.to_string()))
    }

    /// Original-lane display metadata, not backend identity or connection health.
    pub fn server_hostname(&self) -> Option<&str> {
        self.client.server().hostname.as_deref()
    }

    /// Last admitted control lane metadata without dialing or waiting for a dial.
    /// Outer None means temporarily unavailable; Some(None) is an unknown hostname
    /// and must clear any previous display value. Original request custody stays
    /// attached to `client`, even when this display snapshot changes.
    pub(crate) fn server_hostname_snapshot(&self) -> Option<Option<String>> {
        self.control_lane
            .try_lock()
            .ok()
            .map(|lane| lane.server().hostname.clone())
    }

    /// The original lane, retained for connection-scoped request outcomes,
    /// subscriptions and grants. Those identities never migrate to a new epoch.
    pub fn client(&self) -> &Arc<RemoteClient> {
        &self.client
    }

    /// Fetch the migration artifact through the original control lane.
    pub fn client_import(&self, backend: &octarium_api::BackendId) -> Result<Vec<u8>, RemoteError> {
        Ok(octarium_client_store::client_import::fetch(
            &self.client.requests,
            backend,
        )?)
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) async fn client_import_async(
        &self,
        backend: &octarium_api::BackendId,
    ) -> Result<Vec<u8>, RemoteError> {
        Ok(
            octarium_client_store::client_import::fetch_async(&self.client.requests, backend)
                .await?,
        )
    }

    /// Select a live control lane before admitting a NEW operation. This is a
    /// background-only handshake, shared across clones. No failed call is replayed.
    pub(crate) fn control_client(&self) -> Result<Arc<RemoteClient>, RemoteError> {
        let mut lane = self
            .control_lane
            .lock()
            .map_err(|_| RemoteError::Closed("the control connection state is poisoned".into()))?;
        if lane.closed_reason().is_none() {
            return Ok(lane.clone());
        }
        let replacement = self.connector.connect()?.client;
        if replacement.server().backend_id != self.client.server().backend_id {
            return Err(RemoteError::Closed(
                "the replacement connection belongs to another backend; reopen the client".into(),
            ));
        }
        *lane = replacement.clone();
        Ok(replacement)
    }

    /// List registered projects and workspaces without composing one.
    pub fn registry(&self) -> Result<WireRegistrySnapshot, RemoteError> {
        self.control_client()?.registry()
    }

    /// Read the registry without exposing its transport representation.
    pub fn registry_snapshot(
        &self,
    ) -> Result<octarium_api::snapshots::RegistrySnapshot, RemoteError> {
        self.registry()?
            .to_api()
            .map_err(|error| RemoteError::Closed(error.to_string()))
    }

    /// Pin a captured registry action to its original lane. No reconnect or replay.
    pub(crate) fn registry_client_at(
        &self,
        expected: &octarium_api::ServiceId,
    ) -> Result<&RemoteClient, RemoteError> {
        if &self.daemon_service_id()? != expected
            || self.client.server().backend_id != expected.backend.as_str()
            || self.client.server().epoch.0 != expected.epoch
        {
            return Err(RemoteError::Operation(octarium_api::BackendError::new(
                octarium_api::ErrorCode::StaleService,
                "registry belongs to a different daemon service",
            )));
        }
        Ok(&self.client)
    }

    /// Read the registry on the original control lane without reconnecting.
    /// The daemon refuses a contended registry instead of blocking its backend;
    /// this read-only operation retains no authority and may back off briefly.
    pub(crate) fn registry_snapshot_at(
        &self,
        expected: &octarium_api::ServiceId,
    ) -> Result<octarium_api::snapshots::RegistrySnapshot, RemoteError> {
        const BUSY_BUDGET: Duration = Duration::from_millis(250);
        const BUSY_INTERVAL: Duration = Duration::from_millis(5);
        let client = self.registry_client_at(expected)?;
        retry_registry_busy(|| client.registry(), BUSY_BUDGET, BUSY_INTERVAL)
            .and_then(|registry| Ok(registry.to_api()?))
    }

    /// Capture daemon registry identity for a background transaction. A UI may
    /// retain this value, but the daemon revalidates it before any mutation.
    pub fn registry_authority(
        &self,
    ) -> Result<octarium_api::commands::CapturedRegistryAuthority, RemoteError> {
        let client = self.control_client()?;
        Self::read_registry_authority(&client)
    }

    fn read_registry_authority(
        client: &RemoteClient,
    ) -> Result<octarium_api::commands::CapturedRegistryAuthority, RemoteError> {
        let authority = client.registry_authority()?;
        Ok(authority.to_api()?)
    }

    /// Validate retained preferences against all registered definitions, not the
    /// active-only navigation snapshot. Archiving does not remove definitions.
    pub(crate) fn preference_registry(
        &self,
        backend: &octarium_api::BackendId,
        pinned: bool,
    ) -> Result<octarium_api::snapshots::RegistrySnapshot, RemoteError> {
        let authority = if pinned {
            Self::read_registry_authority(self.registry_client_at(&self.daemon_service_id()?)?)?
        } else {
            self.registry_authority()?
        };
        if &authority.backend_id != backend
            || authority.projects.iter().any(|(id, row)| id != &row.id)
            || authority.workspaces.iter().any(|(id, row)| id != &row.id)
        {
            return Err(RemoteError::Closed(
                "invalid preference registry identity".into(),
            ));
        }
        Ok(octarium_api::snapshots::RegistrySnapshot {
            version: Some(octarium_api::snapshots::RegistryVersion {
                generation: authority.generation,
                revision: authority.revision,
            }),
            projects: authority.projects.into_values().collect(),
            archived_projects: Default::default(),
            host_name: None,
            workspaces: authority.workspaces.into_values().collect(),
            workspace_naming: Default::default(),
        })
    }

    /// Mutate registry definitions before any workspace has been selected.
    /// The daemon rejects runtime and unfenced removal commands here.
    pub fn registry_command(
        &self,
        command: &octarium_api::Command,
    ) -> Result<octarium_api::CommandResult, RemoteError> {
        self.control_client()?.registry_command(command)
    }

    /// Validate a chosen directory without registering it or reading its files here.
    pub fn validate_project(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<octarium_domain::workspace::ProjectMetadata, RemoteError> {
        self.control_client()?.validate_project(path.as_ref())
    }

    /// Register a project root. The daemon owns the store write.
    pub fn register_project(
        &self,
        root: impl AsRef<Path>,
        display_name: impl Into<String>,
        description: Option<String>,
    ) -> Result<WireProjectRegistered, RemoteError> {
        self.control_client()?
            .register_project(root.as_ref(), display_name.into(), description)
    }
}

impl RemoteClient {
    pub(crate) fn registry_command(
        &self,
        command: &octarium_api::Command,
    ) -> Result<octarium_api::CommandResult, RemoteError> {
        let result = octarium_client_workspace::registry::RegistryCommand::encode(command)?
            .call(&self.requests)?;
        Ok(result.to_api()?)
    }

    pub(crate) fn validate_project(
        &self,
        path: &Path,
    ) -> Result<octarium_domain::workspace::ProjectMetadata, RemoteError> {
        let project = octarium_client_workspace::registry::validate_project(
            &self.requests,
            WirePath::from_path(path)?,
        )?;
        Ok(project.to_api()?)
    }

    pub(crate) fn register_project(
        &self,
        root: &Path,
        display_name: String,
        description: Option<String>,
    ) -> Result<WireProjectRegistered, RemoteError> {
        octarium_client_workspace::registry::register_project_on_lane(
            &self.requests,
            WirePath::from_path(root)?,
            display_name,
            description,
        )
        .map_err(RemoteError::from)
    }
}

impl ClientControl {
    /// Register a workspace inside a registered project.
    pub fn register_workspace(
        &self,
        definition: WireWorkspaceDefinition,
    ) -> Result<WireWorkspaceRegistered, RemoteError> {
        let client = self.control_client()?;
        octarium_client_workspace::registry::register_workspace(&client.requests, definition, None)
            .map_err(RemoteError::from)
    }

    /// Register a project and decode its authoritative metadata at the IPC seam.
    pub fn register_project_metadata(
        &self,
        root: impl AsRef<Path>,
        display_name: impl Into<String>,
        description: Option<String>,
    ) -> Result<octarium_domain::workspace::ProjectMetadata, RemoteError> {
        self.register_project(root, display_name, description)?
            .project
            .to_api()
            .map_err(|error| RemoteError::Closed(error.to_string()))
    }

    /// Register a domain definition without making callers encode Wire values.
    pub fn register_workspace_definition(
        &self,
        definition: &octarium_domain::workspace::WorkspaceDefinition,
    ) -> Result<octarium_api::WorkspaceKey, RemoteError> {
        self.register_workspace(definition.into())?
            .workspace
            .to_api()
            .map_err(|error| RemoteError::Closed(error.to_string()))
    }

    pub(crate) fn project_branches_at(
        &self,
        expected: &octarium_api::ServiceId,
        project: &octarium_domain::workspace::ProjectId,
    ) -> Result<Vec<octarium_api::git::GitBranch>, RemoteError> {
        if &self.daemon_service_id()? != expected {
            return Err(RemoteError::Operation(octarium_api::BackendError::new(
                octarium_api::ErrorCode::StaleService,
                "project branches belong to a different daemon service",
            )));
        }
        Ok(octarium_client_workspace::registry::project_branches(
            &self.client.requests,
            project,
        )?)
    }

    /// Register on the captured daemon lane; never reconnect a stale mutation.
    pub(crate) fn register_workspace_at(
        &self,
        expected: &octarium_api::ServiceId,
        definition: &octarium_domain::workspace::WorkspaceDefinition,
        worktree_base: Option<String>,
    ) -> Result<octarium_api::WorkspaceKey, RemoteError> {
        if &self.daemon_service_id()? != expected {
            return Err(RemoteError::Operation(octarium_api::BackendError::new(
                octarium_api::ErrorCode::StaleService,
                "workspace registry belongs to a different daemon service",
            )));
        }
        let registered = octarium_client_workspace::registry::register_workspace(
            &self.client.requests,
            definition.into(),
            worktree_base,
        )?;
        Ok(registered.workspace.to_api()?)
    }

    /// Read the agent settings and available agents of a project.
    pub fn project_settings(
        &self,
        project: impl AsRef<Path>,
        agent: Option<String>,
    ) -> Result<WireProjectAgentSettings, RemoteError> {
        let project = WirePath::from_path(project.as_ref())?;
        let client = self.control_client()?;
        octarium_client_workspace::registry::project_settings(&client.requests, project, agent)
            .map_err(RemoteError::from)
    }

    pub(crate) fn project_settings_at(
        &self,
        expected: &octarium_api::ServiceId,
        project: &Path,
        agent: Option<String>,
    ) -> Result<octarium_api::snapshots::ProjectAgentSettings, RemoteError> {
        let lane = self.registry_client_at(expected)?;
        let project = WirePath::from_path(project)?;
        Ok(
            octarium_client_workspace::registry::project_settings(&lane.requests, project, agent)?
                .to_api()?,
        )
    }

    /// Decode the project read model at the IPC seam without acquiring a workspace.
    pub fn project_settings_snapshot(
        &self,
        project: impl AsRef<Path>,
        agent: Option<String>,
    ) -> Result<octarium_api::snapshots::ProjectAgentSettings, RemoteError> {
        self.project_settings(project, agent)?
            .to_api()
            .map_err(|error| RemoteError::Closed(error.to_string()))
    }

    /// Choose the agent a project uses. This does not acquire a workspace.
    pub fn select_project_agent(
        &self,
        project: impl AsRef<Path>,
        agent: impl Into<String>,
    ) -> Result<WireProjectAgentSelected, RemoteError> {
        let project = WirePath::from_path(project.as_ref())?;
        let agent = agent.into();
        let client = self.control_client()?;
        octarium_client_workspace::registry::select_project_agent(&client.requests, project, agent)
            .map_err(RemoteError::from)
    }

    /// Retain a workspace scope; returns the service that owns it.
    pub fn acquire_workspace(
        &self,
        workspace: &WireWorkspaceKey,
    ) -> Result<octarium_api::ServiceId, RemoteError> {
        self.client.acquire_workspace(workspace)
    }

    /// Release one retained workspace scope.
    pub fn retire_workspace(&self, workspace: &WireWorkspaceKey) -> Result<(), RemoteError> {
        self.client.retire_workspace(workspace)
    }

    /// Open the exact registered workspace, including when roots are shared.
    pub fn open_workspace_key(
        &self,
        key: octarium_api::WorkspaceKey,
    ) -> Result<crate::RemoteWorkspace, RemoteError> {
        crate::RemoteWorkspace::open_key_with_connector(self.connector.clone(), key)
    }

    pub(crate) async fn open_workspace_key_async<F: std::future::Future<Output = ()>>(
        &self,
        key: octarium_api::WorkspaceKey,
        selection_id: Option<u64>,
        sleep: impl FnMut(std::time::Duration) -> F,
    ) -> Result<crate::RemoteWorkspace, RemoteError> {
        crate::RemoteWorkspace::open_key_with_connector_async(
            self.connector.clone(),
            key,
            selection_id,
            sleep,
        )
        .await
    }

    pub(crate) async fn open_workspace_key_at_async<F: std::future::Future<Output = ()>>(
        &self,
        key: octarium_api::WorkspaceKey,
        expected: &octarium_api::ServiceId,
        project: &octarium_domain::workspace::ProjectId,
        selection_id: u64,
        sleep: impl FnMut(std::time::Duration) -> F,
    ) -> Result<crate::RemoteWorkspace, RemoteError> {
        crate::RemoteWorkspace::open_key_at_async(
            self.connector.clone(),
            key,
            expected,
            project,
            selection_id,
            sleep,
        )
        .await
    }

    pub(crate) async fn select_workspace_async<F: std::future::Future<Output = ()>>(
        &self,
        key: octarium_api::WorkspaceKey,
        expected: Option<(
            &octarium_api::ServiceId,
            &octarium_domain::workspace::ProjectId,
        )>,
        selection_id: u64,
        sleep: impl FnMut(std::time::Duration) -> F,
    ) -> Result<Arc<crate::RemoteWorkspace>, RemoteError> {
        if !self
            .bootstrap
            .capabilities
            .features
            .iter()
            .any(|feature| feature == octarium_wire::catalog::FEATURE_SHARED_WORKSPACE_OBSERVATION)
        {
            return match expected {
                Some((daemon, project)) => {
                    self.open_workspace_key_at_async(key, daemon, project, selection_id, sleep)
                        .await
                }
                None => {
                    self.open_workspace_key_async(key, Some(selection_id), sleep)
                        .await
                }
            }
            .map(Arc::new);
        }
        if let Some((expected, _)) = expected
            && self.daemon_service_id()? != *expected
        {
            return Err(RemoteError::Operation(octarium_api::BackendError::new(
                octarium_api::ErrorCode::StaleService,
                "workspace destination belongs to a different daemon service",
            )));
        }
        super::backend::shared_observation::open(
            &self.observations,
            self.client.clone(),
            self.bootstrap.clone(),
            self.connector.clone(),
            key,
            expected.map(|(_, project)| project.clone()),
            selection_id,
        )
        .await
    }

    /// Hold a permission consumer interest for this connection until released.
    pub fn acquire_permission(
        &self,
        workspace: &WireWorkspaceKey,
    ) -> Result<PermissionLease, RemoteError> {
        let grant = octarium_ui_sessions::transport::permissions::acquire(
            &self.client.requests,
            workspace,
        )?;
        Ok(PermissionLease {
            client: self.client.clone(),
            grant,
            released: false,
        })
    }

    /// Retained outcome of an operation this connection sent earlier.
    pub fn request_outcome(&self, sequence: u64) -> Result<WireRetainedOutcome, RemoteError> {
        self.client
            .requests
            .retained_outcome(sequence)
            .map_err(RemoteError::from)
    }

    /// Ask the daemon to cancel an operation this connection sent earlier.
    pub fn cancel(&self, sequence: u64) -> Result<WireCancelReply, RemoteError> {
        self.client
            .requests
            .cancel(sequence)
            .map_err(RemoteError::from)
    }

    /// Stream the registry, terminal-agent and queue-recovery resources.
    ///
    /// The reply carries the initial snapshot; the handle drains revisioned
    /// events and resync notifications that arrive later on the same lane.
    pub fn subscribe(
        &self,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        self.client.subscribe(workspace, resources)
    }

    /// Explicitly stop a subscription and wait for its acknowledgement.
    pub fn unsubscribe(
        &self,
        subscription: &mut RemoteSubscription,
    ) -> Result<WireUnsubscribed, RemoteError> {
        subscription.unsubscribe()
    }
}

/// A contended registry read retains no authority, so it may be repeated
/// briefly. The operation and its lane stay fixed; nothing is reconnected.
fn retry_registry_busy<T>(
    mut read: impl FnMut() -> Result<T, RemoteError>,
    budget: Duration,
    interval: Duration,
) -> Result<T, RemoteError> {
    let deadline = Instant::now() + budget;
    loop {
        match read() {
            Err(RemoteError::Operation(error)) if error.code == ErrorCode::Busy => {
                if Instant::now() >= deadline {
                    return Err(RemoteError::Operation(error));
                }
                std::thread::sleep(interval);
            }
            result => return result,
        }
    }
}
