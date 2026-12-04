//! Nonblocking, cancellable response registration. Only validated guards publish
//! authority; cleanup and replacement registration share one ordered IO worker.
#[cfg(all(test, unix))]
pub(super) mod tests;

#[cfg(test)]
use std::sync::mpsc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use octarium_api::{BackendError, ErrorCode, PermissionConsumerRequest, Wake};
use octarium_client_ipc::permission;
use octarium_domain::session::permission::{
    PermissionConsumer, PermissionConsumerGuard, PermissionConsumerLease,
};
use octarium_wire::ids::WireWorkspaceKey;
use tokio::sync::mpsc as async_mpsc;

use super::{RemoteClient, remote_failed};

enum Registration {
    Pending,
    Ready(PermissionConsumerGuard),
    Failed(BackendError),
    Withdrawn,
}

enum Operation {
    Acquire(Arc<Mutex<Registration>>, Option<Wake>),
    Flush,
    Stop,
}

pub(super) struct Permissions {
    sender: async_mpsc::UnboundedSender<Operation>,
    active: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl Permissions {
    pub(super) fn start(
        client: Arc<RemoteClient>,
        workspace: WireWorkspaceKey,
        consumer: PermissionConsumer,
        stop: Arc<AtomicBool>,
    ) -> Result<Self, super::RemoteError> {
        let (sender, mut receiver) = async_mpsc::unbounded_channel();
        let active = Arc::new(AtomicU64::new(0));
        let releases = Arc::new(Mutex::new(Vec::new()));
        let task_sender = sender.clone();
        let task_active = active.clone();
        let task_stop = stop.clone();
        crate::async_runtime::spawn(async move {
            while let Some(operation) = receiver.recv().await {
                flush_releases_async(&client, &releases).await;
                if matches!(operation, Operation::Stop) {
                    consumer.revoke();
                    flush_releases_async(&client, &releases).await;
                    break;
                }
                let Operation::Acquire(state, wake) = operation else {
                    continue;
                };
                if matches!(
                    *state.lock().unwrap_or_else(|e| e.into_inner()),
                    Registration::Withdrawn
                ) {
                    continue;
                }
                let result = if task_stop.load(Ordering::Acquire) {
                    Err(closed())
                } else if let Ok(guard) =
                    consumer.try_acquire_with(|| Err::<PermissionConsumerLease, _>(()))
                {
                    // Concurrent controllers share the validated responding epoch.
                    Ok(guard)
                } else {
                    // Recheck withdrawals from final-guard Drop before IO;
                    // no consumer lifecycle or registration lock spans RPC.
                    flush_releases_async(&client, &releases).await;
                    match register_async(&client, &workspace).await {
                        Ok(grant) => {
                            let releases = releases.clone();
                            let sender = task_sender.clone();
                            let release_active = task_active.clone();
                            let client = client.clone();
                            let lease = PermissionConsumerLease::new(move || {
                                release_active.store(0, Ordering::Release);
                                releases
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .push(grant);
                                if sender.send(Operation::Flush).is_err() {
                                    client.disconnect("permission cleanup worker was lost");
                                }
                            });
                            if matches!(
                                *state.lock().unwrap_or_else(|e| e.into_inner()),
                                Registration::Withdrawn
                            ) {
                                Err(closed())
                            } else {
                                consumer.try_acquire_with(|| {
                                    if task_stop.load(Ordering::Acquire) {
                                        return Err(closed());
                                    }
                                    task_active.store(grant, Ordering::Release);
                                    Ok(lease)
                                })
                            }
                        }
                        Err(error) => Err(error),
                    }
                };
                let unclaimed = {
                    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                    if matches!(*state, Registration::Withdrawn) {
                        Some(result)
                    } else {
                        *state = match result {
                            Ok(guard) => Registration::Ready(guard),
                            Err(error) => Registration::Failed(error),
                        };
                        None
                    }
                };
                // A completed-but-unclaimed result is RAII custody, never a
                // raw grant lost in a buffered reply. Drop outside the lock.
                drop(unclaimed);
                flush_releases_async(&client, &releases).await;
                if let Some(wake) = wake {
                    wake();
                }
            }
            flush_releases_async(&client, &releases).await;
        });
        Ok(Self {
            sender,
            active,
            stop,
        })
    }

    pub(super) fn request(
        &self,
        wake: Option<Wake>,
    ) -> Result<PermissionConsumerRequest, BackendError> {
        let state = Arc::new(Mutex::new(Registration::Pending));
        self.sender
            .send(Operation::Acquire(state.clone(), wake))
            .map_err(|_| closed())?;
        let pending = state.clone();
        let stop = self.stop.clone();
        Ok(PermissionConsumerRequest::new(
            move || {
                if stop.load(Ordering::Acquire) {
                    return Err(closed());
                }
                let mut state = pending.lock().unwrap_or_else(|e| e.into_inner());
                match &*state {
                    Registration::Pending => Ok(None),
                    Registration::Failed(error) => Err(error.clone()),
                    Registration::Withdrawn => Err(closed()),
                    Registration::Ready(_) => {
                        let Registration::Ready(guard) =
                            std::mem::replace(&mut *state, Registration::Withdrawn)
                        else {
                            unreachable!()
                        };
                        Ok(Some(guard))
                    }
                }
            },
            move || {
                let unclaimed = std::mem::replace(
                    &mut *state.lock().unwrap_or_else(|e| e.into_inner()),
                    Registration::Withdrawn,
                );
                drop(unclaimed);
            },
        ))
    }

    pub(super) fn current(&self) -> Option<u64> {
        let grant = self.active.load(Ordering::Acquire);
        (grant != 0).then_some(grant)
    }
}

impl Drop for Permissions {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.sender.send(Operation::Stop);
    }
}

async fn register_async(
    client: &RemoteClient,
    workspace: &WireWorkspaceKey,
) -> Result<u64, BackendError> {
    let result = permission::acquire_async(&client.requests, workspace).await;
    let result = match result {
        Ok(grant) if grant.grant != 0 && grant.workspace == *workspace => Ok(grant.grant),
        Ok(_) => Err(BackendError::new(
            ErrorCode::InvalidInput,
            "permission registration returned a mismatched grant",
        )),
        Err(error) => Err(remote_failed(error.into())),
    };
    if result.is_err() {
        client.disconnect("permission registration did not complete");
    }
    result
}

async fn flush_releases_async(client: &RemoteClient, releases: &Mutex<Vec<u64>>) {
    let pending = std::mem::take(&mut *releases.lock().unwrap_or_else(|e| e.into_inner()));
    for grant in pending {
        let result = permission::release_async(&client.requests, grant).await;
        if !matches!(result, Ok(reply) if reply.grant == grant) {
            client.disconnect("permission withdrawal could not be acknowledged");
        }
    }
}

fn closed() -> BackendError {
    BackendError::new(ErrorCode::Closed, "the permission control lane is closed")
}
