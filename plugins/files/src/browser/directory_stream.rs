//! Subscribe to verified directory snapshots and changes on the acquired workspace lane.
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use octarium_api::WorkspaceKey;
use octarium_sync::PoisonExt;
use octarium_ui_core::ipc::{async_runtime, request::Requests};
use tokio::sync::Notify;

use crate::DirectoryReplica;

mod wire;
use wire::{DirectoryBaselines, DirectoryStream};
pub use wire::{
    DirectoryEntry, DirectoryFailure, DirectoryUpdate, open_directory_stream,
    supports_directory_patches,
};

static WORKERS: AtomicUsize = AtomicUsize::new(0);
const MAX_WORKERS: usize = 64;
const MAX_READY: usize = 32;
const MAX_READY_BYTES: usize = 16 * 1024 * 1024;
type Interest = Vec<(PathBuf, u64)>;

#[derive(Clone)]
pub struct DirectoryLane {
    requests: Arc<Requests>,
    workspace: WorkspaceKey,
    supported: bool,
}

impl DirectoryLane {
    pub fn supports_patches(&self) -> bool {
        self.supported
    }

    pub fn new(requests: Arc<Requests>, workspace: WorkspaceKey, supported: bool) -> Self {
        Self {
            requests,
            workspace,
            supported,
        }
    }

    pub fn replica(&self) -> Result<Box<dyn DirectoryReplica>, String> {
        if !self.supported {
            return Err(
                "This daemon does not support Files directory patches; update the daemon".into(),
            );
        }
        WORKERS
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_WORKERS).then_some(n + 1)
            })
            .map_err(|_| "Files subscription worker limit reached")?;
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let notify = Arc::new(Notify::new());
        let task_notify = notify.clone();
        let lane = self.clone();
        async_runtime::spawn(async move {
            struct Slot;
            impl Drop for Slot {
                fn drop(&mut self) {
                    WORKERS.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let _slot = Slot;
            if let Err(error) = run_async(&lane, &shared, &task_notify).await {
                publish(&shared, Err(error));
            }
        });
        Ok(Box::new(Replica { state, notify }))
    }
}

#[derive(Default)]
struct State {
    stopped: bool,
    interest: Option<Interest>,
    updates: Vec<DirectoryUpdate>,
    ready_bytes: usize,
    error: Option<String>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}
struct Replica {
    state: Arc<Mutex<State>>,
    notify: Arc<Notify>,
}
impl DirectoryReplica for Replica {
    fn set_interest(&mut self, interest: Interest) {
        self.state.lock_or_recover().interest = Some(interest);
        self.notify.notify_one();
    }
    fn take_updates(&mut self) -> Result<Vec<DirectoryUpdate>, String> {
        let mut state = self.state.lock_or_recover();
        if let Some(error) = &state.error {
            return Err(error.clone());
        }
        state.ready_bytes = 0;
        Ok(std::mem::take(&mut state.updates))
    }
    fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        let mut state = self.state.lock_or_recover();
        state.wake = Some(wake.clone());
        if state.error.is_some() || !state.updates.is_empty() {
            drop(state);
            wake();
        }
    }
}
impl Drop for Replica {
    fn drop(&mut self) {
        let mut state = self.state.lock_or_recover();
        state.stopped = true;
        state.wake = None;
        self.notify.notify_one();
    }
}

fn publish(shared: &Mutex<State>, result: Result<DirectoryUpdate, String>) -> bool {
    let mut state = shared.lock_or_recover();
    if state.stopped {
        return false;
    }
    match result {
        Ok(update) => {
            let weight = update.path.as_os_str().len()
                + match &update.entries {
                    Ok(entries) => entries
                        .iter()
                        .map(|entry| 128 + entry.name.len() + entry.relative_path.as_os_str().len())
                        .sum::<usize>(),
                    Err(DirectoryFailure::Unreadable(detail)) => detail.len(),
                    Err(_) => 0,
                };
            if state.updates.len() < MAX_READY && weight <= MAX_READY_BYTES - state.ready_bytes {
                state.ready_bytes += weight;
                state.updates.push(update);
            } else {
                state.error =
                    Some("Files replica fell behind; a fresh subscription is required".into());
            }
        }
        Err(error) => state.error = Some(error),
    }
    if state.error.is_some() {
        state.updates.clear();
        state.ready_bytes = 0;
    }
    let keep_running = state.error.is_none();
    let wake = state.wake.clone();
    drop(state);
    if let Some(wake) = wake {
        wake();
    }
    keep_running
}

async fn run_async(
    lane: &DirectoryLane,
    shared: &Mutex<State>,
    notify: &Notify,
) -> Result<(), String> {
    if shared.lock_or_recover().stopped {
        return Ok(());
    }
    let stream = DirectoryStream::open(lane.requests.clone(), &lane.workspace)
        .await
        .map_err(|e| e.to_string())?;
    let mut revision = 0;
    let mut active = BTreeMap::new();
    let mut baselines = DirectoryBaselines::default();
    loop {
        let pending = {
            let mut state = shared.lock_or_recover();
            if state.stopped {
                return Ok(());
            }
            state.interest.take()
        };
        if let Some(interest) = pending {
            let next: BTreeMap<_, _> = interest.iter().cloned().collect();
            baselines.retain(|path| next.get(path) == active.get(path) && next.contains_key(path));
            active = next;
            stream
                .set_interest(interest)
                .await
                .map_err(|error| error.to_string())?;
        }
        tokio::select! {
            _ = notify.notified() => {}
            event = stream.next() => {
                let event = event?;
                if event.revision != revision + 1 {
                    return Err("Files subscription revision gap".into());
                }
                revision = event.revision;
                let patch = event.patch.ok_or("Unexpected Files subscription event")?;
                if active.get(&patch.path) != Some(&patch.token) {
                    continue;
                }
                let update = baselines.apply(patch)?;
                if !publish(shared, Ok(update)) {
                    return Ok(());
                }
            }
        }
    }
}
