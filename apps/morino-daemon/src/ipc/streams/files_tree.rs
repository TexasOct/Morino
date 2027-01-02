//! The daemon owns both enumeration and the native change feed. This worker
//! sends directory baselines and patches, never a hint requiring a second client read.
use std::{
    collections::{BTreeMap, BTreeSet, hash_map::DefaultHasher},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use morino_api::WorkspaceKey;
use morino_protocol::{FrameKind, OperationRequest};
use morino_store::files::{WorkspaceError, WorkspaceService};
use morino_sync::PoisonExt;
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    files::{
        MAX_FILE_WATCH_DIRECTORIES, MAX_FILES_DELTA_BASE_BYTES, WireDirectoryChange,
        WireDirectoryInterest, WireFileDirectoryUpdate, WireFileFailure, WireFileNode,
        WireFilesTreeAction, WireFilesTreeRequest, file_delta_weight,
    },
    ids::WirePath,
    lifecycle::{WireResync, WireSubscriptionEvent, WireSubscriptionEventBody},
};
use tokio::sync::Notify;

use super::{
    StreamRegistry,
    presence::{OriginPresenceHandle, wait_with_presence},
    task,
};
use crate::{
    backend::state::DaemonState,
    ipc::control::writer::{CloseReason, PreparedPayload, Writer},
};

type Interest = BTreeMap<PathBuf, WireDirectoryInterest>;
const QUEUE_WAIT: Duration = Duration::from_millis(20);
/// A workspace transition fences listings only while its own admission runs.
const ADMISSION_RETRY: Duration = Duration::from_millis(25);
/// An idle subscription rechecks its lease; both sources publish their own wake.
const IDLE_RECHECK: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub(super) struct InterestMailbox {
    scope: Arc<Scope>,
    pending: Arc<Mutex<Option<Interest>>>,
    notify: Arc<Notify>,
}

struct Scope {
    origin: u64,
    workspace: WorkspaceKey,
    generation: u64,
}

impl Scope {
    fn with_current<T>(
        &self,
        state: &DaemonState,
        action: impl FnOnce() -> T,
    ) -> Result<T, WireBackendError> {
        state
            .files
            .with_current_scope(self.origin, &self.workspace, self.generation, action)
            .ok_or_else(|| WireBackendError::new(WireErrorCode::NotOpen, "Files scope has ended"))
    }
}

impl InterestMailbox {
    fn new(scope: Scope) -> Self {
        Self {
            scope: Arc::new(scope),
            pending: Arc::default(),
            notify: Arc::default(),
        }
    }

    /// One coalescing wake for interest replacement, native file changes and
    /// subscription teardown. A notification published while the worker is
    /// busy stays ready, so the wait that follows cannot miss it.
    pub(super) fn wake(&self) {
        self.notify.notify_one();
    }

    fn replace(&self, interest: Interest) {
        *self.pending.lock_or_recover() = Some(interest);
        self.wake();
    }

    fn take_pending(&self) -> Option<Interest> {
        self.pending.lock_or_recover().take()
    }
}

pub(super) fn route(
    state: &Arc<DaemonState>,
    origin: u64,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
) {
    let id = request.id;
    if id.backend != state.info().backend_id || id.epoch != state.info().epoch {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::StaleEpoch,
                "Files stream names a different daemon",
            ),
        );
    }
    let payload: WireFilesTreeRequest = match serde_json::from_value(request.arguments) {
        Ok(payload) => payload,
        Err(e) => {
            return writer.send_failed(
                id,
                WireBackendError::invalid(format!("invalid Files stream request: {e}")),
            );
        }
    };
    if payload.subscription == 0 || !morino_wire::schema_is_supported(payload.schema) {
        return writer.send_failed(
            id,
            WireBackendError::invalid("invalid Files stream identity or schema"),
        );
    }
    let subscription = payload.subscription;
    match payload.action {
        WireFilesTreeAction::SetInterest { directories } => {
            let result = parse_interest(directories).and_then(|interest| {
                streams
                    .with_files_mailbox(subscription, |mailbox| {
                        mailbox
                            .scope
                            .with_current(state, || mailbox.replace(interest))
                    })
                    .ok_or_else(|| {
                        WireBackendError::new(WireErrorCode::NotOpen, "Files stream is closed")
                    })?
            });
            match result {
                Ok(()) => {
                    writer.deliver_completed(id, subscription);
                }
                Err(error) => writer.send_failed(id, error),
            }
        }
        WireFilesTreeAction::Open {
            workspace,
            entry_deltas,
        } => {
            let workspace = match workspace.to_api() {
                Ok(workspace) => workspace,
                Err(error) => return writer.send_failed(id, error),
            };
            let generation = match state.handle(origin, &workspace) {
                Ok(_) => state.files.scope_generation(origin, &workspace),
                Err(error) => return writer.send_failed(id, error),
            };
            let Some(generation) = generation else {
                return writer.send_failed(
                    id,
                    WireBackendError::new(WireErrorCode::NotOpen, "Files scope has ended"),
                );
            };
            let mailbox = InterestMailbox::new(Scope {
                origin,
                workspace,
                generation,
            });
            let stop = Arc::new(AtomicBool::new(false));
            if streams
                .reserve_files(subscription, stop.clone(), mailbox.clone())
                .is_err()
            {
                return writer.send_failed(
                    id,
                    WireBackendError::new(
                        WireErrorCode::Backpressure,
                        "Files subscription slot unavailable",
                    ),
                );
            }
            let worker = Producer {
                state: state.clone(),
                subscription,
                entry_deltas,
                mailbox,
                writer: writer.clone(),
                stop: stop.clone(),
                presence: state.origin_presence(origin),
            };
            let slots = streams.clone();
            if !writer.deliver_completed(id, subscription) {
                slots.remove_if_same(subscription, &stop);
                return;
            }
            tokio::spawn(async move {
                worker.run(&slots).await;
                slots.remove_if_same(subscription, &stop);
            });
        }
    }
}

fn parse_interest(directories: Vec<WireDirectoryInterest>) -> Result<Interest, WireBackendError> {
    if directories.len() > MAX_FILE_WATCH_DIRECTORIES {
        return Err(WireBackendError::invalid(
            "Files subscription has too many directories",
        ));
    }
    let mut result = BTreeMap::new();
    for directory in directories {
        let path = directory
            .path
            .as_ref()
            .map(WirePath::to_path_buf)
            .unwrap_or_default();
        if directory.token == 0
            || (directory.path.is_some()
                && (path.as_os_str().is_empty()
                    || !path
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))))
            || result.insert(path, directory).is_some()
        {
            return Err(WireBackendError::invalid(
                "Files interest must identify distinct workspace-relative directories",
            ));
        }
    }
    Ok(result)
}

struct Producer {
    state: Arc<DaemonState>,
    subscription: u64,
    entry_deltas: bool,
    mailbox: InterestMailbox,
    writer: Writer,
    stop: Arc<AtomicBool>,
    presence: OriginPresenceHandle,
}
impl Producer {
    fn current(&self) -> bool {
        !self.stop.load(Ordering::Acquire)
            && !self.writer.is_closed()
            && self.mailbox.scope.with_current(&self.state, || ()).is_ok()
    }

    fn delivery(&self, slots: &StreamRegistry) -> Delivery {
        Delivery {
            state: self.state.clone(),
            slots: slots.clone(),
            subscription: self.subscription,
            scope: self.mailbox.scope.clone(),
            stop: self.stop.clone(),
            writer: self.writer.clone(),
        }
    }

    /// Both wake sources publish through the mailbox notification, so one wait
    /// observes interest replacement, file changes, teardown and lane closure.
    async fn wait_for_wake(&self, retry: Duration) -> bool {
        task::wait(&self.stop, &self.writer, &self.mailbox.notify, Some(retry)).await
    }

    async fn run(self, slots: &StreamRegistry) {
        let mut revision = 0;
        if let Err(reason) = self.produce(slots, &mut revision).await {
            // Discard any partial transfer without requiring a live workspace
            // scope or targeting a replacement subscription's ID.
            let lost = self
                .delivery(slots)
                .resync_barrier(revision, reason, &self.mailbox.notify)
                .await;
            if lost {
                self.writer.close(CloseReason::SubscriptionLoss);
            }
        }
    }

    async fn produce(&self, slots: &StreamRegistry, revision: &mut u64) -> Result<(), String> {
        let scope = &self.mailbox.scope;
        let workspace = &scope.workspace;
        // Only archive/removal admission and scope registration share a guard.
        // The producer releases it before any filesystem or writer work.
        let _hold = {
            let _admission = self
                .state
                .workspace_operation()
                .map_err(|error| error.detail)?;
            self.state
                .files
                .hold_tree(scope.origin, workspace, scope.generation)
                .ok_or("Files workspace subscription ended")?
        };
        if !self.current() {
            return Err("Files workspace subscription ended".into());
        }
        // Root resolution, service construction and native watcher registration
        // are all filesystem work; none of them may hold the reactor.
        let setup = {
            let state = self.state.clone();
            let workspace = workspace.clone();
            let entry_deltas = self.entry_deltas;
            task::blocking(move || {
                let root = state
                    .file_workspace_root(&workspace)
                    .map_err(|error| error.detail)?;
                let service = WorkspaceService::for_workspace(root, workspace.workspace)
                    .map_err(|error| error.to_string())?;
                let watch = state
                    .files
                    .watches
                    .subscribe(service.clone(), entry_deltas)?;
                Ok::<_, String>((service, watch))
            })
            .await
        };
        let Some(Ok((service, mut watch))) = setup else {
            return Err("Files watch setup failed".into());
        };
        watch.set_wake(task::callback(&self.mailbox.notify));
        let mut interest = Interest::new();
        let mut sent = BTreeMap::<PathBuf, SentDirectory>::new();
        let mut dirty = BTreeSet::new();
        while self.current() {
            if let Some(next) = self.mailbox.take_pending() {
                dirty.retain(|path| next.contains_key(path));
                sent.retain(|path, _| next.get(path) == interest.get(path));
                dirty.extend(
                    next.keys()
                        .filter(|path| next.get(*path) != interest.get(*path))
                        .cloned(),
                );
                watch.set_directories(next.keys().cloned().collect());
                interest = next;
            }
            if let Some(change) = watch.take_changes() {
                if let Some(error) = change.failure() {
                    return Err(error.to_owned());
                }
                dirty.extend(
                    interest
                        .keys()
                        .filter(|path| {
                            change.is_full()
                                || change
                                    .directories()
                                    .any(|changed| changed == path.as_path())
                        })
                        .cloned(),
                );
                if !change.is_full() {
                    let candidates: Vec<PathBuf> = interest
                        .keys()
                        .filter(|path| !path.as_os_str().is_empty())
                        .cloned()
                        .collect();
                    let changed: Vec<PathBuf> =
                        change.directories().map(Path::to_path_buf).collect();
                    if !candidates.is_empty() && !changed.is_empty() {
                        let service = service.clone();
                        // Canonicalizing every alias is filesystem work.
                        if let Some(aliases) = task::blocking(move || {
                            alias_invalidations(&service, &candidates, &changed)
                        })
                        .await
                        {
                            dirty.extend(aliases);
                        }
                    }
                }
            }
            if !sent.is_empty()
                && self.presence.get() == morino_wire::lifecycle::WireClientPresence::Parked
            {
                if !wait_with_presence(
                    &self.stop,
                    &self.writer,
                    &self.mailbox.notify,
                    &self.presence,
                    Some(IDLE_RECHECK),
                )
                .await
                {
                    break;
                }
                continue;
            }
            let Some(mut path) = dirty.pop_first() else {
                // Only recheck lease lifetime; no filesystem reads or network
                // requests occur while the subscription is idle.
                if !self.wait_for_wake(IDLE_RECHECK).await {
                    break;
                }
                continue;
            };
            if !sent.is_empty()
                && self.presence.get() == morino_wire::lifecycle::WireClientPresence::Background
            {
                // Keep coalescing dirty directory updates inside the background window.
                dirty.insert(path);
                let window = self.presence.coalesce_window();
                if !wait_with_presence(
                    &self.stop,
                    &self.writer,
                    &self.mailbox.notify,
                    &self.presence,
                    Some(window),
                )
                .await
                {
                    break;
                }
                if !self.current() {
                    break;
                }
                if let Some(change) = watch.take_changes() {
                    if let Some(error) = change.failure() {
                        return Err(error.to_owned());
                    }
                    dirty.extend(
                        interest
                            .keys()
                            .filter(|p| {
                                change.is_full()
                                    || change.directories().any(|changed| changed == p.as_path())
                            })
                            .cloned(),
                    );
                }
                let Some(next_path) = dirty.pop_first() else {
                    continue;
                };
                path = next_path;
            }
            let listed = {
                let service = service.clone();
                let target = path.clone();
                let state = self.state.clone();
                let scope = self.mailbox.scope.clone();
                let stop = self.stop.clone();
                task::blocking(move || {
                    // Take the admission fence only once the blocking step runs.
                    let entries = {
                        let Ok(_admission) = state.workspace_operation() else {
                            return Ok(None);
                        };
                        if stop.load(Ordering::Acquire)
                            || scope.with_current(&state, || ()).is_err()
                        {
                            return Ok(None);
                        }
                        listing(&service, &target)
                    };
                    let fingerprint = fingerprint(&entries)?;
                    Ok::<_, String>(Some((entries, fingerprint)))
                })
                .await
            };
            let Some(Ok(listed)) = listed else {
                return Err("Files directory read failed".into());
            };
            let Some((entries, fingerprint)) = listed else {
                // A surviving scope (including a same-root neighbor) can retry.
                dirty.insert(path);
                if !self.current() || !self.wait_for_wake(ADMISSION_RETRY).await {
                    break;
                }
                continue;
            };
            if !self.current() {
                break;
            }
            let previous = sent.get(&path);
            if previous.is_some_and(|old| old.fingerprint == fingerprint) {
                continue;
            }
            let directory = interest[&path].clone();
            let mut baseline = None;
            let event = if self.entry_deltas {
                let retained: usize = sent
                    .iter()
                    .filter(|(key, _)| *key != &path)
                    .filter_map(|(_, old)| old.baseline.as_ref().map(|base| base.weight))
                    .sum();
                baseline = entries.as_ref().ok().and_then(|nodes| {
                    Baseline::new(nodes, MAX_FILES_DELTA_BASE_BYTES.saturating_sub(retained))
                });
                let change = match (previous.and_then(|old| old.baseline.as_ref()), &baseline) {
                    (Some(old), Some(next)) => next.diff_from(old),
                    _ => WireDirectoryChange::Snapshot {
                        entries,
                        delta_base: baseline.is_some(),
                    },
                };
                WireSubscriptionEventBody::FileDirectoryPatched { directory, change }
            } else {
                WireSubscriptionEventBody::FileDirectoryChanged {
                    update: WireFileDirectoryUpdate { directory, entries },
                }
            };
            let next_revision = revision.checked_add(1).ok_or("Files revision exhausted")?;
            let delivery = self.delivery(slots);
            let writer = self.writer.clone();
            let subscription = self.subscription;
            let payload = task::blocking(move || {
                writer.prepare_payload(
                    FrameKind::Event,
                    WireSubscriptionEvent {
                        subscription,
                        revision: next_revision,
                        event,
                    },
                )
            })
            .await
            .ok_or("Files event step failed")?
            .map_err(|error| error.to_string())?;
            delivery
                .sender(&self.mailbox.notify)
                .event(
                    subscription,
                    payload,
                    QUEUE_WAIT,
                    task::ChunkFailure::Resync,
                    |pending| delivery.queue(pending, false),
                )
                .await
                .map_err(|error| error.detail)?;
            *revision = next_revision;
            sent.insert(
                path,
                SentDirectory {
                    fingerprint,
                    baseline,
                },
            );
        }
        Err("Files workspace subscription ended".into())
    }
}

/// Owned custody for one subscription's frames. Every enqueue rechecks the
/// registry slot, the stop flag and the original workspace scope before
/// publishing bytes, so neither a retry nor a blocking step holds a lock.
struct Delivery {
    state: Arc<DaemonState>,
    slots: StreamRegistry,
    subscription: u64,
    scope: Arc<Scope>,
    stop: Arc<AtomicBool>,
    writer: Writer,
}

impl Delivery {
    /// Keep the subscription slot current even for a terminal barrier. Event
    /// fragments additionally require the original workspace scope.
    fn queue(&self, pending: &mut Option<Vec<u8>>, terminal: bool) -> Result<(), WireBackendError> {
        self.slots
            .with_matching(self.subscription, &self.stop, || {
                let mut queue = move || task::queue(&self.writer, pending);
                if terminal {
                    queue();
                    Ok(())
                } else {
                    self.scope.with_current(&self.state, queue)
                }
            })
            .ok_or_else(|| {
                WireBackendError::new(WireErrorCode::NotOpen, "Files stream is closed")
            })?
    }

    fn sender<'a>(&'a self, wake: &'a Notify) -> task::Delivery<'a> {
        task::Delivery {
            writer: &self.writer,
            stop: &self.stop,
            wake,
        }
    }

    fn slot(&self) -> Result<(), WireBackendError> {
        self.slots
            .with_matching(self.subscription, &self.stop, || ())
            .ok_or_else(|| WireBackendError::new(WireErrorCode::NotOpen, "Files stream is closed"))
    }

    /// `true` when the terminal barrier never reached the writer queue.
    async fn resync_barrier(&self, revision: u64, reason: String, wake: &Notify) -> bool {
        let prepared = self.writer.prepare_payload(
            FrameKind::Resync,
            WireResync {
                subscription: self.subscription,
                revision,
                reason,
            },
        );
        match prepared {
            Ok(PreparedPayload::Frame(frame)) => self
                .sender(wake)
                .frame(frame, QUEUE_WAIT, |pending| self.queue(pending, true))
                .await
                .is_err_and(|error| error.code == WireErrorCode::Backpressure),
            // A barrier that cannot be framed is lost while the slot still exists.
            _ => self.slot().is_ok(),
        }
    }
}

struct SentDirectory {
    fingerprint: u64,
    baseline: Option<Baseline>,
}

struct Baseline {
    nodes: BTreeMap<String, WireFileNode>,
    weight: usize,
}

impl Baseline {
    fn new(nodes: &[WireFileNode], budget: usize) -> Option<Self> {
        let weight = nodes.iter().map(file_delta_weight).sum();
        if weight > budget {
            return None;
        }
        Some(Self {
            nodes: nodes
                .iter()
                .map(|node| (node.path.as_str().to_owned(), node.clone()))
                .collect(),
            weight,
        })
    }

    fn diff_from(&self, old: &Self) -> WireDirectoryChange {
        let upserts = self
            .nodes
            .iter()
            .filter(|(key, node)| old.nodes.get(*key) != Some(*node))
            .map(|(_, node)| node.clone())
            .collect();
        let removes = old
            .nodes
            .iter()
            .filter(|(key, _)| !self.nodes.contains_key(*key))
            .map(|(_, node)| node.path.clone())
            .collect();
        WireDirectoryChange::Delta { upserts, removes }
    }
}

/// Normalize Windows extended-length drive paths (`\\?\C:\...`) before comparing
/// canonicalized entries against lexical workspace-relative paths.
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    if let Some(rest) = raw.strip_prefix(r"\\?\")
        && rest.len() >= 3
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest.as_bytes()[1] == b':'
        && (rest.as_bytes()[2] == b'\\' || rest.as_bytes()[2] == b'/')
    {
        return PathBuf::from(rest);
    }
    path
}

/// Lexical directory aliases can be invalidated by canonical events.
fn alias_invalidations(
    service: &WorkspaceService,
    candidates: &[PathBuf],
    changed: &[PathBuf],
) -> Vec<PathBuf> {
    let root = service.root();
    candidates
        .iter()
        .filter(|path| {
            root.join(path)
                .canonicalize()
                .map(strip_windows_verbatim)
                .is_ok_and(|canonical| {
                    canonical != strip_windows_verbatim(root.join(path))
                        && changed
                            .iter()
                            .any(|changed| canonical == strip_windows_verbatim(root.join(changed)))
                })
        })
        .cloned()
        .collect()
}

fn fingerprint(entries: &Result<Vec<WireFileNode>, WireFileFailure>) -> Result<u64, String> {
    use std::hash::Hasher;
    struct Sink(DefaultHasher);
    impl std::io::Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.write(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut sink = Sink(Default::default());
    serde_json::to_writer(&mut sink, entries).map_err(|e| e.to_string())?;
    Ok(sink.0.finish())
}

fn listing(service: &WorkspaceService, path: &Path) -> Result<Vec<WireFileNode>, WireFileFailure> {
    service
        .list_dir(path)
        .map_err(|error| match error {
            WorkspaceError::Denied => WireFileFailure::Denied,
            WorkspaceError::Missing => WireFileFailure::Missing,
            WorkspaceError::Unreadable(detail) => WireFileFailure::ReadFailed { detail },
        })
        .and_then(|nodes| {
            nodes
                .into_iter()
                .filter_map(|node| {
                    node.relative_path.to_str()?;
                    Some(
                        WirePath::from_path(&node.relative_path)
                            .map(|path| WireFileNode {
                                name: node.name,
                                path,
                                is_directory: node.is_directory,
                                is_symlink: node.is_symlink,
                                size: node.size,
                                modified: node.modified,
                            })
                            .map_err(|error| WireFileFailure::ReadFailed {
                                detail: error.detail,
                            }),
                    )
                })
                .collect()
        })
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };

    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::workspace::WorkspaceId;
    use morino_protocol::Limits;
    use morino_store::files::WorkspaceService;

    use super::{InterestMailbox, Scope, alias_invalidations};
    use crate::ipc::{control::writer::Writer, streams::task};

    fn mailbox() -> InterestMailbox {
        InterestMailbox::new(Scope {
            origin: 1,
            workspace: WorkspaceKey {
                backend: BackendId::parse("files-tree-test").expect("a backend identity"),
                workspace: WorkspaceId::parse("workspace").expect("a workspace identity"),
            },
            generation: 1,
        })
    }

    /// The receiving half is returned so it outlives the writer.
    fn writer() -> (Writer, mpsc::Receiver<Vec<u8>>) {
        let (sender, frames) = mpsc::sync_channel(8);
        (Writer::for_test(sender, Limits::default()), frames)
    }

    /// A change published while the worker is still busy must not be dropped: the
    /// coalescing notification keeps a permit for the wait installed afterwards.
    #[tokio::test]
    async fn a_change_published_before_the_wait_still_wakes_it() {
        let mailbox = mailbox();
        let (writer, _frames) = writer();
        let stop = AtomicBool::new(false);
        mailbox.wake();
        assert!(
            task::wait(
                &stop,
                &writer,
                &mailbox.notify,
                Some(Duration::from_secs(30))
            )
            .await
        );
    }

    /// The native filesystem watcher and teardown share that one wake, so an idle
    /// producer leaves its wait immediately instead of after the idle recheck.
    #[tokio::test]
    async fn a_watcher_wake_releases_an_installed_idle_wait() {
        let mailbox = mailbox();
        let (writer, _frames) = writer();
        let stop = Arc::new(AtomicBool::new(false));
        let mut wait = Box::pin(task::wait(
            &stop,
            &writer,
            &mailbox.notify,
            Some(Duration::from_secs(30)),
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut wait)
                .await
                .is_err(),
            "the wait must be pending before the wake is published"
        );
        let watcher = task::callback(&mailbox.notify);
        watcher();
        assert!(
            tokio::time::timeout(Duration::from_secs(5), wait)
                .await
                .expect("a published wake, not the retry deadline")
        );
    }

    /// Teardown stops the loop through the flag and still releases a pending wait.
    #[tokio::test]
    async fn teardown_wakes_the_idle_producer() {
        let mailbox = mailbox();
        let (writer, _frames) = writer();
        let stop = Arc::new(AtomicBool::new(false));
        let mut wait = Box::pin(task::wait(
            &stop,
            &writer,
            &mailbox.notify,
            Some(Duration::from_secs(30)),
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut wait)
                .await
                .is_err()
        );
        stop.store(true, Ordering::Release);
        mailbox.wake();
        assert!(
            !tokio::time::timeout(Duration::from_secs(5), wait)
                .await
                .expect("a teardown wake, not the retry deadline")
        );
    }

    /// A canonical event for the real directory invalidates the lexical aliases
    /// that resolve to it, and an unrelated change invalidates nothing.
    #[cfg(unix)]
    #[test]
    fn canonical_events_invalidate_lexical_directory_aliases() {
        let root = tempfile::tempdir().expect("a temporary workspace root");
        std::fs::create_dir(root.path().join("real")).expect("a real directory");
        std::os::unix::fs::symlink(root.path().join("real"), root.path().join("alias"))
            .expect("a directory alias");
        let service = WorkspaceService::new(root.path()).expect("a workspace service");
        let candidates = vec![PathBuf::from("alias"), PathBuf::from("real")];

        assert_eq!(
            alias_invalidations(&service, &candidates, &[PathBuf::from("real")]),
            vec![PathBuf::from("alias")]
        );
        assert!(
            alias_invalidations(&service, &candidates, &[PathBuf::from("unrelated")]).is_empty()
        );
    }

    #[test]
    fn strip_windows_verbatim_normalizes_drive_paths_only() {
        assert_eq!(
            super::strip_windows_verbatim(PathBuf::from(r"\\?\C:\repo\src")),
            PathBuf::from(r"C:\repo\src")
        );
        assert_eq!(
            super::strip_windows_verbatim(PathBuf::from(r"\\?\UNC\server\share\repo")),
            PathBuf::from(r"\\?\UNC\server\share\repo")
        );
        assert_eq!(
            super::strip_windows_verbatim(PathBuf::from("/Users/dev/repo")),
            PathBuf::from("/Users/dev/repo")
        );
    }
}
