//! Per-origin custody of shared observations, from acquisition through the last release.
use std::{
    collections::HashMap,
    future::Future,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use octarium_api::WorkspaceKey;
use octarium_sync::PoisonExt;
use tokio::{
    runtime::Handle,
    sync::{OwnedMutexGuard, oneshot},
};

pub struct SharedObservations<W> {
    slots: Mutex<HashMap<WorkspaceKey, Weak<Slot<W>>>>,
}

impl<W> Default for SharedObservations<W> {
    fn default() -> Self {
        Self {
            slots: Mutex::default(),
        }
    }
}

struct Slot<W> {
    opening: tokio::sync::Mutex<Weak<W>>,
    archived: AtomicBool,
    lifetime: Arc<tokio::sync::Mutex<()>>,
}

pub struct Lease<W> {
    slot: Arc<Slot<W>>,
    _lifetime: OwnedMutexGuard<()>,
}

impl<W: Send + Sync + 'static> Lease<W> {
    pub fn mark_archived(&self) {
        self.slot.archived.store(true, Ordering::Release);
    }

    pub fn release(
        self,
        runtime: &Handle,
        shutdown: impl Future<Output = ()> + Send + 'static,
        release: impl Future<Output = ()> + Send + 'static,
    ) {
        runtime.spawn(async move {
            shutdown.await;
            // The daemon removed this lease during archive. A key-only release
            // could withdraw an observation acquired after restore.
            if !self.slot.archived.load(Ordering::Acquire) {
                release.await;
            }
            drop(self);
        });
    }
}

#[derive(Debug)]
pub enum OpenError<E> {
    DriverStopped,
    Archived,
    Backend(E),
}

impl<W: Send + Sync + 'static> SharedObservations<W> {
    pub async fn open<R: Send + 'static, E: Send + 'static, A>(
        &self,
        runtime: &Handle,
        key: WorkspaceKey,
        resolve: impl Future<Output = Result<R, E>> + Send + 'static,
        validate_retained: impl FnOnce(&W, &R) -> Result<(), E> + Send + 'static,
        acquire: impl FnOnce(R, Lease<W>) -> A + Send + 'static,
    ) -> Result<Arc<W>, OpenError<E>>
    where
        A: Future<Output = Result<Arc<W>, E>> + Send + 'static,
    {
        let slot = {
            let mut slots = self.slots.lock_or_recover();
            slots.retain(|_, slot| slot.strong_count() > 0);
            let entry = slots.entry(key).or_default();
            entry
                .upgrade()
                .filter(|slot| !slot.archived.load(Ordering::Acquire))
                .unwrap_or_else(|| {
                    let slot = Arc::new(Slot {
                        opening: tokio::sync::Mutex::default(),
                        archived: AtomicBool::default(),
                        lifetime: Arc::default(),
                    });
                    *entry = Arc::downgrade(&slot);
                    slot
                })
        };
        let (send, result) = oneshot::channel();
        runtime.spawn(async move {
            let mut observed = slot.opening.lock().await;
            if send.is_closed() {
                return;
            }
            let opened = async {
                let root = resolve.await.map_err(OpenError::Backend)?;
                if slot.archived.load(Ordering::Acquire) {
                    return Err(OpenError::Archived);
                }
                if let Some(workspace) = observed.upgrade() {
                    validate_retained(&workspace, &root).map_err(OpenError::Backend)?;
                    return Ok(workspace);
                }
                let lifetime = slot.lifetime.clone().lock_owned().await;
                if slot.archived.load(Ordering::Acquire) {
                    return Err(OpenError::Archived);
                }
                acquire(
                    root,
                    Lease {
                        slot: slot.clone(),
                        _lifetime: lifetime,
                    },
                )
                .await
                .map_err(OpenError::Backend)
            }
            .await;
            if let Ok(workspace) = &opened {
                *observed = Arc::downgrade(workspace);
            }
            // If selection was withdrawn after admission, dropping the result
            // here still releases the original lease.
            let _ = send.send(opened);
        });
        result.await.map_err(|_| OpenError::DriverStopped)?
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;

    struct Observation(Option<Lease<Self>>);

    #[tokio::test(flavor = "current_thread")]
    async fn same_key_acquire_waits_for_the_original_release_acknowledgement() {
        let runtime = Handle::current();
        let owner = SharedObservations::default();
        let key = WorkspaceKey {
            backend: BackendId::parse("shared-workspace").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let first = owner
            .open(
                &runtime,
                key.clone(),
                async { Ok::<_, ()>(()) },
                |_, _| Ok(()),
                |(), lease| async { Ok(Arc::new(Observation(Some(lease)))) },
            )
            .await
            .unwrap();
        let retained = owner
            .open(
                &runtime,
                key.clone(),
                async { Ok(()) },
                |_, _| Ok::<_, ()>(()),
                |(), _| async { panic!("retained observation acquired twice") },
            )
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&first, &retained));
        drop(retained);

        let lease = Arc::try_unwrap(first).ok().unwrap().0.unwrap();
        let (acknowledge, ack) = oneshot::channel();
        lease.release(&runtime, async {}, async { ack.await.unwrap() });

        let (resolved, resolution) = oneshot::channel();
        let (acquired, mut acquisition) = oneshot::channel();
        let reopening = runtime.spawn(async move {
            owner
                .open(
                    &Handle::current(),
                    key,
                    async {
                        resolved.send(()).unwrap();
                        Ok(())
                    },
                    |_, _| Ok::<_, ()>(()),
                    |(), lease| async {
                        acquired.send(()).unwrap();
                        Ok(Arc::new(Observation(Some(lease))))
                    },
                )
                .await
                .unwrap()
        });
        resolution.await.unwrap();
        assert!(matches!(
            acquisition.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        acknowledge.send(()).unwrap();
        acquisition.await.unwrap();
        reopening.await.unwrap();
    }
}
