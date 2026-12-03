//! Subscribe to verified directory snapshots and changes on the acquired workspace lane.
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use octarium_client_ipc::files::tree;
use octarium_sync::PoisonExt;
use octarium_ui_files::{DirectoryReplica, DirectoryUpdate, WorkspaceError, WorkspaceNode};
use octarium_wire::{files::WireFileFailure, lifecycle::WireSubscriptionEventBody};
use tokio::sync::Notify;

use super::RemoteFiles;
use crate::ipc::remote::SubscriptionFrame;

mod baseline;
#[cfg(all(test, unix))]
mod tests;

static WORKERS: AtomicUsize = AtomicUsize::new(0);
const MAX_WORKERS: usize = 64;
const MAX_READY: usize = 32;
const MAX_READY_BYTES: usize = 16 * 1024 * 1024;
type Interest = Vec<(PathBuf, u64)>;

impl RemoteFiles {
    pub(crate) fn directory_replica(self) -> Result<Box<dyn DirectoryReplica>, String> {
        if !self.directory_patches {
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
        let files = self;
        crate::async_runtime::spawn(async move {
            struct Slot;
            impl Drop for Slot {
                fn drop(&mut self) {
                    WORKERS.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let _slot = Slot;
            if let Err(error) = run_async(&files, &shared, &task_notify).await {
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
                    Err(WorkspaceError::Unreadable(detail)) => detail.len(),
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
    files: &RemoteFiles,
    shared: &Mutex<State>,
    notify: &Notify,
) -> Result<(), String> {
    if shared.lock_or_recover().stopped {
        return Ok(());
    }
    let stream = files
        .client
        .subscribe_files_async(files.workspace())
        .await
        .map_err(|e| e.to_string())?;
    let mut revision = 0;
    let mut active = BTreeMap::new();
    let mut baselines = baseline::Baselines::default();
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
            tree::set_interest(&files.client.requests, stream.id(), interest)
                .await
                .map_err(|error| crate::ipc::remote::RemoteError::from(error).to_string())?;
        }
        tokio::select! {
            _ = notify.notified() => {}
            frame = stream.next_async() => {
                match frame {
                    SubscriptionFrame::Event(event) if event.revision == revision + 1 => {
                        revision = event.revision;
                        let WireSubscriptionEventBody::FileDirectoryPatched { directory, change } =
                            event.event
                        else {
                            return Err("Unexpected Files subscription event".into());
                        };
                        let path = directory
                            .path
                            .map(|path| path.to_path_buf())
                            .unwrap_or_default();
                        if active.get(&path) != Some(&directory.token) {
                            continue;
                        }
                        let entries = baselines
                            .apply(&path, change)?
                            .map_err(|error| match error {
                                WireFileFailure::Denied => WorkspaceError::Denied,
                                WireFileFailure::Missing => WorkspaceError::Missing,
                                WireFileFailure::ReadFailed { detail } => {
                                    WorkspaceError::Unreadable(detail)
                                }
                                error => WorkspaceError::Unreadable(format!(
                                    "Directory read failed: {error:?}"
                                )),
                            })
                            .map(|nodes| {
                                nodes
                                    .into_iter()
                                    .map(|node| WorkspaceNode {
                                        name: node.name,
                                        relative_path: node.path.to_path_buf(),
                                        is_directory: node.is_directory,
                                        is_symlink: node.is_symlink,
                                        size: node.size,
                                        modified: node.modified,
                                    })
                                    .collect()
                            });
                        if !publish(
                            shared,
                            Ok(DirectoryUpdate {
                                path,
                                token: directory.token,
                                entries,
                            }),
                        ) {
                            return Ok(());
                        }
                    }
                    SubscriptionFrame::Event(_) => return Err("Files subscription revision gap".into()),
                    SubscriptionFrame::Resync(event) => return Err(event.reason),
                    SubscriptionFrame::Closed(reason) => return Err(reason),
                }
            }
        }
    }
}
