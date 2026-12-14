//! Bind shared lease custody to one daemon origin.
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::ProjectId;
use octarium_ui_workspace::shared_observation::{Lease, OpenError, SharedObservations};
use octarium_wire::{catalog::WireBootstrap, ids::WireWorkspaceKey};

use super::{
    RemoteWorkspace,
    remote_backend::all_subscription_resources,
    workspace::{KeyAcquisition, log_selection_result},
};
use crate::ipc::{
    connect::BusinessConnector,
    remote::{RemoteClient, RemoteError},
};

const ACQUIRE_DEADLINE: Duration = Duration::from_secs(65);
const RELEASE_DEADLINE: Duration = Duration::from_secs(5);

pub(super) async fn release(client: &RemoteClient, key: &WireWorkspaceKey) {
    if client.closed_reason().is_none()
        && !matches!(
            tokio::time::timeout(RELEASE_DEADLINE, client.release_workspace_async(key)).await,
            Ok(Ok(()))
        )
    {
        // A later acquire on this origin cannot disambiguate a lost release.
        client.disconnect("shared workspace release was not acknowledged");
    }
}

pub(in crate::ipc) async fn open(
    observations: &SharedObservations<RemoteWorkspace>,
    client: Arc<RemoteClient>,
    bootstrap: WireBootstrap,
    connector: Arc<dyn BusinessConnector>,
    key: WorkspaceKey,
    project: Option<ProjectId>,
    selection_id: u64,
) -> Result<Arc<RemoteWorkspace>, RemoteError> {
    let resolve_client = client.clone();
    let resolve_bootstrap = bootstrap.clone();
    let resolve_key = key.clone();
    let retained_client = client.clone();
    observations
        .open(
            crate::async_runtime::runtime(),
            key.clone(),
            async move {
                if let Some(reason) = resolve_client.closed_reason() {
                    return Err(RemoteError::Closed(reason));
                }
                let options = KeyAcquisition {
                    project: project.as_ref(),
                    retry_busy: true,
                    selection_id: Some(selection_id),
                };
                tokio::time::timeout(
                    RELEASE_DEADLINE,
                    RemoteWorkspace::resolve_key_async(
                        &resolve_client,
                        &resolve_bootstrap,
                        &resolve_key,
                        options,
                        tokio::time::sleep,
                    ),
                )
                .await
                .map_err(|_| {
                    RemoteError::Closed("workspace registry snapshot deadline expired".into())
                })?
            },
            move |workspace, root| {
                if *root == workspace.root && workspace.invalidation().is_none() {
                    return Ok(());
                }
                retained_client.disconnect("retained workspace observation became stale");
                Err(RemoteError::Closed(
                    "retained workspace observation became stale".into(),
                ))
            },
            move |root, lease| {
                acquire(client, bootstrap, connector, key, root, selection_id, lease)
            },
        )
        .await
        .map_err(|error| match error {
            OpenError::DriverStopped => {
                RemoteError::Closed("workspace observation driver stopped".into())
            }
            OpenError::Archived => RemoteError::Closed("workspace observation was archived".into()),
            OpenError::Backend(error) => error,
        })
}

async fn acquire(
    client: Arc<RemoteClient>,
    bootstrap: WireBootstrap,
    connector: Arc<dyn BusinessConnector>,
    key: WorkspaceKey,
    root: PathBuf,
    selection_id: u64,
    lease: Lease<RemoteWorkspace>,
) -> Result<Arc<RemoteWorkspace>, RemoteError> {
    let wire_key = WireWorkspaceKey::from(&key);
    let mut may_have_interest = false;
    let started = Instant::now();
    let service = match tokio::time::timeout(
        ACQUIRE_DEADLINE,
        client.acquire_workspace_tracked(&wire_key, tokio::time::sleep, &mut may_have_interest),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err(RemoteError::ComposeTimeout {
            workspace: wire_key.workspace.clone(),
            seconds: ACQUIRE_DEADLINE.as_secs(),
        }),
    };
    log_selection_result(Some(selection_id), "acquire", started, &service);
    let service = match service {
        Ok(service) => service,
        Err(error) => {
            if may_have_interest {
                client.disconnect("shared workspace acquisition did not settle");
            }
            return Err(error);
        }
    };
    let started = Instant::now();
    let subscribed = match tokio::time::timeout(
        RELEASE_DEADLINE,
        client.subscribe_workspace_control_async(&wire_key, all_subscription_resources(&wire_key)),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            client.disconnect("shared workspace subscription did not settle");
            Err(RemoteError::Closed(
                "workspace subscription deadline expired".into(),
            ))
        }
    };
    log_selection_result(
        Some(selection_id),
        "subscribe_snapshot",
        started,
        &subscribed,
    );
    let subscribed = match subscribed {
        Ok(subscribed) => subscribed,
        Err(error) => {
            release(&client, &wire_key).await;
            return Err(error);
        }
    };
    let mut workspace = match RemoteWorkspace::finish_acquire(
        client.clone(),
        bootstrap,
        key,
        root,
        connector,
        service,
        subscribed,
    ) {
        Ok(workspace) => workspace,
        Err(error) => {
            client.disconnect("shared workspace initial snapshot was rejected");
            return Err(error);
        }
    };
    workspace.shared = Some(lease);
    Ok(Arc::new(workspace))
}
