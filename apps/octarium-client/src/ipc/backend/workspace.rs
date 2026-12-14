//! Connection-scoped `RemoteWorkspace` handle, lease acquisition, and retirement.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use octarium_api::{BackendError, BackendHandle, ErrorCode, ServiceId, WorkspaceKey};
use octarium_domain::workspace::{ProjectId, WorkspaceId};
use octarium_sync::PoisonExt;
use octarium_ui_core::ipc::lease::LeaseScope;
use octarium_wire::{
    catalog::WireBootstrap, ids::WireWorkspaceKey, lifecycle::WireSubscribeResult,
};

use super::{remote_backend::RemoteBackend, shared_observation};
use crate::ipc::{
    connect::BusinessConnector,
    remote::{Invalidation, RemoteClient, RemoteError, RemoteSubscription},
};

/// A connection-scoped handle to one workspace served by a daemon.
pub struct RemoteWorkspace {
    client: Arc<RemoteClient>,
    key: WorkspaceKey,
    backend: Arc<RemoteBackend>,
    pub(super) root: PathBuf,
    connector: Arc<dyn BusinessConnector>,
    retired: bool,
    pub(super) shared: Option<octarium_ui_workspace::shared_observation::Lease<Self>>,
}

#[derive(Clone, Copy)]
pub(super) struct KeyAcquisition<'a> {
    pub(super) project: Option<&'a ProjectId>,
    pub(super) retry_busy: bool,
    pub(super) selection_id: Option<u64>,
}

pub(super) fn log_selection_result<T>(
    selection_id: Option<u64>,
    stage: &'static str,
    started: Instant,
    result: &Result<T, RemoteError>,
) {
    if let Some(selection_id) = selection_id {
        let outcome = if result.is_ok() { "ready" } else { "error" };
        crate::logging::workspace_selection(selection_id, stage, outcome, started.elapsed());
    }
}

impl octarium_ui_workspace::WorkspaceLease for RemoteWorkspace {
    type Error = RemoteError;

    fn key(&self) -> &WorkspaceKey {
        self.key()
    }
    fn daemon_service(&self) -> Result<ServiceId, RemoteError> {
        self.daemon_service_id()
    }
    fn is_invalidated(&self) -> bool {
        self.invalidation().is_some()
    }
}

impl octarium_ui_core::runtime::scope::WorkspaceAccess for RemoteWorkspace {
    fn key(&self) -> &WorkspaceKey {
        self.key()
    }

    fn workspace_root(&self) -> &Path {
        self.workspace_root()
    }

    fn service_id(&self) -> &ServiceId {
        self.service_id()
    }

    fn daemon_service_id(&self) -> Result<ServiceId, String> {
        RemoteWorkspace::daemon_service_id(self).map_err(|error| error.to_string())
    }

    fn retired(&self) -> bool {
        self.retired()
    }

    fn is_live(&self) -> bool {
        self.invalidation().is_none()
    }

    fn is_invalidated(&self) -> bool {
        self.invalidation().is_some()
    }

    fn output_scope(&self) -> &Arc<octarium_ui_core::ipc::lease::LeaseScope> {
        self.output_scope()
    }

    fn requests(&self) -> &Arc<octarium_ui_core::ipc::request::Requests> {
        self.requests()
    }

    fn bootstrap(&self) -> WireBootstrap {
        self.bootstrap()
    }

    fn backend(&self) -> BackendHandle {
        self.backend()
    }

    fn cached_session_keys(&self) -> Vec<octarium_api::SessionKey> {
        self.cached_session_keys()
    }

    fn client_shared_resource(
        &self,
        type_id: std::any::TypeId,
        init: octarium_ui_core::runtime::scope::SharedResourceInit,
    ) -> Arc<dyn std::any::Any + Send + Sync> {
        self.client().shared_resource_any(type_id, init)
    }
}

impl RemoteWorkspace {
    pub fn client(&self) -> &Arc<RemoteClient> {
        &self.client
    }

    pub(crate) fn service_id(&self) -> &ServiceId {
        &self.backend.service
    }

    pub(crate) fn retired(&self) -> bool {
        self.retired
    }

    pub(crate) fn output_scope(&self) -> &Arc<LeaseScope> {
        &self.backend.output_scope
    }

    /// Daemon identity captured by this lane, distinct from the workspace epoch.
    pub fn daemon_service_id(&self) -> Result<ServiceId, RemoteError> {
        self.bootstrap()
            .service
            .to_api()
            .map_err(|error| RemoteError::Closed(error.to_string()))
    }

    /// Filesystem work is evaluated by the daemon on this acquired lane.
    pub fn requests(&self) -> &Arc<octarium_ui_core::ipc::request::Requests> {
        &self.client.requests
    }

    pub(crate) fn revoke_pty_observation(&self) {
        self.backend
            .output_scope
            .revoke("workspace observation released locally");
    }

    pub(crate) fn mark_archived(&self) {
        if let Some(lease) = &self.shared {
            lease.mark_archived();
        }
        self.revoke_pty_observation();
    }

    /// Resolve a root and acquire its workspace through captured connection authority.
    pub fn open_with_connector(
        connector: Arc<dyn BusinessConnector>,
        root: impl AsRef<Path>,
    ) -> Result<Self, RemoteError> {
        let connection = connector.connect()?;
        let backend_id = connection.bootstrap.service.backend.to_api()?;
        let definition = connection.client.resolve_workspace(root.as_ref())?;
        let root = definition.project.to_path_buf();
        let key = WorkspaceKey {
            backend: backend_id,
            workspace: WorkspaceId::parse(definition.id.clone()).map_err(|error| {
                RemoteError::Unsupported(format!(
                    "the daemon returned an invalid workspace id: {error}"
                ))
            })?,
        };
        Self::acquire(
            connection.client,
            connection.bootstrap,
            key,
            root,
            connector,
        )
    }

    /// Acquire an exact registered workspace, not the first workspace sharing
    /// its project root. Workspace identity is authoritative on the daemon.
    pub fn open_key_with_connector(
        connector: Arc<dyn BusinessConnector>,
        key: WorkspaceKey,
    ) -> Result<Self, RemoteError> {
        let connection = connector.connect()?;
        Self::acquire_key(
            connection.client,
            connection.bootstrap,
            key,
            connector,
            None,
        )
    }

    pub(crate) async fn open_key_with_connector_async<F: std::future::Future<Output = ()>>(
        connector: Arc<dyn BusinessConnector>,
        key: WorkspaceKey,
        selection_id: Option<u64>,
        sleep: impl FnMut(Duration) -> F,
    ) -> Result<Self, RemoteError> {
        let started = Instant::now();
        let connection = connector.connect();
        log_selection_result(selection_id, "connect_bootstrap", started, &connection);
        let connection = connection?;
        Self::acquire_key_async(
            connection.client,
            connection.bootstrap,
            key,
            connector,
            KeyAcquisition {
                project: None,
                retry_busy: true,
                selection_id,
            },
            sleep,
        )
        .await
    }

    pub(crate) async fn open_key_at_async<F: std::future::Future<Output = ()>>(
        connector: Arc<dyn BusinessConnector>,
        key: WorkspaceKey,
        expected: &ServiceId,
        project: &ProjectId,
        selection_id: u64,
        sleep: impl FnMut(Duration) -> F,
    ) -> Result<Self, RemoteError> {
        let started = Instant::now();
        let connection = connector.connect();
        log_selection_result(
            Some(selection_id),
            "connect_bootstrap",
            started,
            &connection,
        );
        let connection = connection?;
        if connection.bootstrap.service.to_api()? != *expected
            || connection.client.server().epoch.0 != expected.epoch
            || connection.client.server().backend_id != expected.backend.as_str()
        {
            return Err(RemoteError::Operation(BackendError::new(
                ErrorCode::StaleService,
                "workspace destination belongs to a different daemon service",
            )));
        }
        Self::acquire_key_async(
            connection.client,
            connection.bootstrap,
            key,
            connector,
            KeyAcquisition {
                project: Some(project),
                retry_busy: true,
                selection_id: Some(selection_id),
            },
            sleep,
        )
        .await
    }

    async fn acquire_key_async<F: std::future::Future<Output = ()>>(
        client: Arc<RemoteClient>,
        bootstrap: WireBootstrap,
        key: WorkspaceKey,
        connector: Arc<dyn BusinessConnector>,
        options: KeyAcquisition<'_>,
        mut sleep: impl FnMut(Duration) -> F,
    ) -> Result<Self, RemoteError> {
        let root = Self::resolve_key_async(&client, &bootstrap, &key, options, &mut sleep).await?;
        Self::acquire_async(
            client,
            bootstrap,
            key,
            root,
            connector,
            options.selection_id,
            sleep,
        )
        .await
    }

    pub(super) async fn resolve_key_async<F: std::future::Future<Output = ()>>(
        client: &RemoteClient,
        bootstrap: &WireBootstrap,
        key: &WorkspaceKey,
        options: KeyAcquisition<'_>,
        mut sleep: impl FnMut(Duration) -> F,
    ) -> Result<PathBuf, RemoteError> {
        if key.backend != bootstrap.service.backend.to_api()? {
            return Err(RemoteError::Operation(BackendError::new(
                ErrorCode::WrongBackend,
                "workspace belongs to a different daemon backend",
            )));
        }
        let started = Instant::now();
        let registry_deadline = started + Duration::from_secs(5);
        let root = loop {
            match client.registry_async().await {
                Ok(snapshot) => {
                    break snapshot
                        .to_api()
                        .map_err(RemoteError::from)
                        .and_then(|registry| {
                            octarium_ui_workspace::resolve_root(&registry, key, options.project)
                                .map_err(RemoteError::Operation)
                        });
                }
                Err(RemoteError::Operation(error))
                    if options.retry_busy
                        && error.code == ErrorCode::Busy
                        && Instant::now() < registry_deadline =>
                {
                    sleep(Duration::from_millis(10)).await;
                }
                Err(error) => break Err(error),
            }
        };
        log_selection_result(options.selection_id, "registry_snapshot", started, &root);
        root
    }

    fn acquire_key(
        client: Arc<RemoteClient>,
        bootstrap: WireBootstrap,
        key: WorkspaceKey,
        connector: Arc<dyn BusinessConnector>,
        project: Option<&ProjectId>,
    ) -> Result<Self, RemoteError> {
        crate::async_runtime::block_on(Self::acquire_key_async(
            client,
            bootstrap,
            key,
            connector,
            KeyAcquisition {
                project,
                retry_busy: false,
                selection_id: None,
            },
            tokio::time::sleep,
        ))
    }

    async fn acquire_async<F: std::future::Future<Output = ()>>(
        client: Arc<RemoteClient>,
        bootstrap: WireBootstrap,
        key: WorkspaceKey,
        root: PathBuf,
        connector: Arc<dyn BusinessConnector>,
        selection_id: Option<u64>,
        sleep: impl FnMut(Duration) -> F,
    ) -> Result<Self, RemoteError> {
        let wire_key = WireWorkspaceKey::from(&key);
        let started = Instant::now();
        let service = client.acquire_workspace_async(&wire_key, sleep).await;
        log_selection_result(selection_id, "acquire", started, &service);
        let service = service?;
        let started = Instant::now();
        let subscribed = client
            .subscribe_workspace_control_async(
                &wire_key,
                super::remote_backend::all_subscription_resources(&wire_key),
            )
            .await;
        log_selection_result(selection_id, "subscribe_snapshot", started, &subscribed);
        let (reply, subscription) = match subscribed {
            Ok(subscribed) => subscribed,
            Err(error) => {
                let _ = client.release_workspace_async(&wire_key).await;
                return Err(error);
            }
        };
        let result = Self::finish_acquire(
            client.clone(),
            bootstrap,
            key,
            root,
            connector,
            service,
            (reply, subscription),
        );
        if result.is_err() {
            let _ = client.release_workspace_async(&wire_key).await;
        }
        result
    }

    fn acquire(
        client: Arc<RemoteClient>,
        bootstrap: WireBootstrap,
        key: WorkspaceKey,
        root: PathBuf,
        connector: Arc<dyn BusinessConnector>,
    ) -> Result<Self, RemoteError> {
        crate::async_runtime::block_on(Self::acquire_async(
            client,
            bootstrap,
            key,
            root,
            connector,
            None,
            tokio::time::sleep,
        ))
    }

    pub(super) fn finish_acquire(
        client: Arc<RemoteClient>,
        bootstrap: WireBootstrap,
        key: WorkspaceKey,
        root: PathBuf,
        connector: Arc<dyn BusinessConnector>,
        service: ServiceId,
        subscribed: (
            octarium_wire::lifecycle::WireSubscribeReply,
            RemoteSubscription,
        ),
    ) -> Result<Self, RemoteError> {
        let (reply, subscription) = subscribed;
        let snapshot = match reply.result {
            WireSubscribeResult::MetadataSnapshot { .. } => {
                return Err(RemoteError::Unsupported(
                    "metadata is not a full workspace snapshot".into(),
                ));
            }
            WireSubscribeResult::Snapshot { snapshot } => snapshot
                .to_api()
                .map_err(|error| RemoteError::Operation(error.to_api()))?,
            WireSubscribeResult::Failed { error } => {
                return Err(RemoteError::Operation(error.to_api()));
            }
        };
        let backend = Arc::new(RemoteBackend::start(
            client.clone(),
            service,
            key.clone(),
            snapshot,
            subscription,
            &bootstrap,
        )?);
        Ok(Self {
            client,
            key,
            backend,
            root,
            connector,
            retired: false,
            shared: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn acquire_for_test(
        control: &crate::ClientControl,
        key: WorkspaceKey,
        root: PathBuf,
    ) -> Result<Self, RemoteError> {
        Self::acquire(
            control.client().clone(),
            control.bootstrap().clone(),
            key,
            root,
            control.connector_for_test(),
        )
    }

    pub fn key(&self) -> &WorkspaceKey {
        &self.key
    }

    pub fn workspace_root(&self) -> &Path {
        &self.root
    }

    /// Read session ownership from the acquired lane without waiting for UI
    /// projection or opening a second subscription.
    pub(crate) fn cached_session_keys(&self) -> Vec<octarium_api::SessionKey> {
        let snapshot = self.backend.snapshot.lock_or_recover();
        let mut keys: Vec<_> = snapshot
            .sessions
            .iter()
            .filter(|session| session.key.workspace == self.key)
            .map(|session| session.key.clone())
            .collect();
        if let Some(workspace) = snapshot
            .registry
            .workspaces
            .iter()
            .find(|workspace| workspace.id == self.key.workspace)
        {
            // Durable membership can arrive before the session rows. Put it
            // first so callers preferring the newest live row still find it.
            let mut registered: Vec<_> = workspace
                .session_ids
                .iter()
                .filter(|id| !keys.iter().any(|key| &key.session == *id))
                .map(|id| octarium_api::SessionKey {
                    workspace: self.key.clone(),
                    session: id.clone(),
                })
                .collect();
            registered.append(&mut keys);
            return registered;
        }
        keys
    }

    pub fn backend(&self) -> BackendHandle {
        self.backend.clone()
    }

    pub fn bootstrap(&self) -> WireBootstrap {
        self.backend.bootstrap.clone()
    }

    /// The typed reason this workspace connection became unusable, if any.
    pub fn invalidation(&self) -> Option<Invalidation> {
        self.client.invalidation().or_else(|| {
            self.backend
                .observation_invalidation
                .lock_or_recover()
                .clone()
        })
    }

    /// Replace read state with a fresh snapshot over the live connection.
    /// Commands are never replayed automatically.
    pub fn resnapshot(&self) -> Result<(), BackendError> {
        self.backend.resnapshot()
    }

    /// Establish a replacement through the captured connection authority. The
    /// old workspace remains usable until dropped; no operation is replayed.
    pub fn replacement(&self) -> Result<Self, RemoteError> {
        Self::open_key_with_connector(self.connector.clone(), self.key.clone())
    }

    /// Release the daemon-side slot. Already accepted execution continues on
    /// the daemon even when this call drops the client connection afterwards.
    pub fn shutdown(mut self) -> Result<(), RemoteError> {
        self.retired = true;
        self.backend.shutdown();
        self.client
            .release_workspace(&WireWorkspaceKey::from(&self.key))
    }

    /// Explicit destructive workspace retirement. Closing a view should use
    /// `shutdown` (observation release), never this operation.
    pub fn retire(mut self) -> Result<(), RemoteError> {
        self.retired = true;
        self.backend.shutdown();
        self.client
            .retire_workspace(&WireWorkspaceKey::from(&self.key))
    }
}

impl Drop for RemoteWorkspace {
    fn drop(&mut self) {
        if self.retired {
            return;
        }
        self.retired = true;
        if let Some(lease) = self.shared.take() {
            let backend = self.backend.clone();
            let client = self.client.clone();
            let key = WireWorkspaceKey::from(&self.key);
            lease.release(
                crate::async_runtime::runtime(),
                async move { backend.shutdown_async().await },
                async move { shared_observation::release(&client, &key).await },
            );
            return;
        }
        self.backend.shutdown();
        let _ = self
            .client
            .release_workspace(&WireWorkspaceKey::from(&self.key));
    }
}
