//! Per-origin workspace observations. The driver owns an acquisition until it
//! can hand off the lease or settle it, even when selection no longer needs it.
use std::{
    collections::HashMap,
    sync::{
        Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use super::*;

const ACQUIRE_DEADLINE: Duration = Duration::from_secs(65);
const RELEASE_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(in crate::ipc) struct SharedObservations {
    slots: Mutex<HashMap<WorkspaceKey, Weak<Slot>>>,
}

#[derive(Default)]
struct Slot {
    opening: AsyncMutex<Weak<RemoteWorkspace>>,
    archived: AtomicBool,
    // Held until the last owner acknowledges release or invalidates the lane.
    lifetime: Arc<AsyncMutex<()>>,
}

pub(super) struct Lease {
    slot: Arc<Slot>,
    _lifetime: OwnedMutexGuard<()>,
}

impl Lease {
    pub(super) fn mark_archived(&self) {
        self.slot.archived.store(true, Ordering::Release);
    }

    pub(super) fn release(
        self,
        backend: Arc<RemoteBackend>,
        client: Arc<RemoteClient>,
        key: WorkspaceKey,
    ) {
        crate::async_runtime::spawn(async move {
            backend.shutdown_async().await;
            // The daemon removed this lease during archive. A key-only release
            // could withdraw an observation acquired after restore.
            if !self.slot.archived.load(Ordering::Acquire) {
                release(&client, &WireWorkspaceKey::from(&key)).await;
            }
            drop(self);
        });
    }
}

async fn release(client: &RemoteClient, key: &WireWorkspaceKey) {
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

impl SharedObservations {
    pub(in crate::ipc) async fn open(
        &self,
        client: Arc<RemoteClient>,
        bootstrap: WireBootstrap,
        connector: Arc<dyn BusinessConnector>,
        key: WorkspaceKey,
        project: Option<ProjectId>,
        selection_id: u64,
    ) -> Result<Arc<RemoteWorkspace>, RemoteError> {
        let slot = {
            let mut slots = self.slots.lock_or_recover();
            slots.retain(|_, slot| slot.strong_count() > 0);
            let entry = slots.entry(key.clone()).or_default();
            entry
                .upgrade()
                .filter(|slot| !slot.archived.load(Ordering::Acquire))
                .unwrap_or_else(|| {
                    let slot = Arc::new(Slot::default());
                    *entry = Arc::downgrade(&slot);
                    slot
                })
        };
        let (send, result) = tokio::sync::oneshot::channel();
        crate::async_runtime::spawn(async move {
            // When the receiver goes away, sending a completed workspace drops
            // it here and releases the original lease. Queued opens can stop
            // before touching the wire.
            let mut observed = slot.opening.lock().await;
            if !send.is_closed() {
                let opened = open(
                    &slot,
                    &observed,
                    client,
                    bootstrap,
                    connector,
                    key,
                    project,
                    selection_id,
                )
                .await;
                if let Ok(workspace) = &opened {
                    *observed = Arc::downgrade(workspace);
                }
                let _ = send.send(opened);
            }
        });
        result
            .await
            .map_err(|_| RemoteError::Closed("workspace observation driver stopped".into()))?
    }
}

#[allow(clippy::too_many_arguments)]
async fn open(
    slot: &Arc<Slot>,
    observed: &Weak<RemoteWorkspace>,
    client: Arc<RemoteClient>,
    bootstrap: WireBootstrap,
    connector: Arc<dyn BusinessConnector>,
    key: WorkspaceKey,
    project: Option<ProjectId>,
    selection_id: u64,
) -> Result<Arc<RemoteWorkspace>, RemoteError> {
    if let Some(reason) = client.closed_reason() {
        return Err(RemoteError::Closed(reason));
    }
    let options = KeyAcquisition {
        project: project.as_ref(),
        retry_busy: true,
        selection_id: Some(selection_id),
    };
    let root = tokio::time::timeout(
        RELEASE_DEADLINE,
        RemoteWorkspace::resolve_key_async(&client, &bootstrap, &key, options, tokio::time::sleep),
    )
    .await
    .map_err(|_| RemoteError::Closed("workspace registry snapshot deadline expired".into()))??;
    if slot.archived.load(Ordering::Acquire) {
        return Err(RemoteError::Closed(
            "workspace observation was archived".into(),
        ));
    }
    if let Some(workspace) = observed.upgrade() {
        if root == workspace.root && workspace.invalidation().is_none() {
            return Ok(workspace);
        }
        client.disconnect("retained workspace observation became stale");
        return Err(RemoteError::Closed(
            "retained workspace observation became stale".into(),
        ));
    }
    let lifetime = slot.lifetime.clone().lock_owned().await;
    if slot.archived.load(Ordering::Acquire) {
        return Err(RemoteError::Closed(
            "workspace observation was archived".into(),
        ));
    }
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
    workspace.shared = Some(Lease {
        slot: slot.clone(),
        _lifetime: lifetime,
    });
    Ok(Arc::new(workspace))
}
