use std::{
    fs::File,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Condvar, Mutex, Weak, mpsc},
    time::{Duration, Instant},
};

use octarium_api::{BackendError, ErrorCode};
use octarium_sync::PoisonExt;
use tokio::{runtime::Handle, sync::Notify};

use super::{Patch, Revision, Selector, Versioned, document::Document};
use octarium_client_store::base::Directory;

const NAMESPACE: &str = "client-presentation";
const STEM: &str = "presentation";
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WriteFailure {
    pub revision: Revision,
    pub error: BackendError,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SaveStatus {
    pub accepted: Revision,
    pub durable: Revision,
    pub writing: Option<Revision>,
    pub failure: Option<WriteFailure>,
}

impl SaveStatus {
    pub fn is_dirty(&self) -> bool {
        self.accepted > self.durable
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FlushOutcome {
    Durable { through: Revision },
    Failed(WriteFailure),
    TimedOut,
    Closed,
}

/// Receipt of local admission. A later full snapshot can durably cover this and
/// other tickets; this is not evidence that every intermediate snapshot was written.
#[derive(Clone)]
pub struct SaveTicket {
    revision: Revision,
    shared: Arc<Shared>,
}

impl SaveTicket {
    pub fn accepted_revision(&self) -> Revision {
        self.revision
    }

    pub fn wait(&self, timeout: Duration) -> FlushOutcome {
        self.shared.wait(self.revision, timeout)
    }
}

/// Locked and validated presentation state ready to attach to a runtime.
pub struct PreparedClientStore {
    document: Document,
    path: PathBuf,
    directory: Directory,
    lock: File,
}

impl PreparedClientStore {
    /// Attach the writer task to `runtime` without leaving an idle writer thread parked.
    pub fn start_on(self, runtime: &Handle) -> Result<ClientStore, BackendError> {
        let Self {
            document,
            path,
            directory,
            lock,
        } = self;
        ClientStore::start_on(document, runtime, move |doc| {
            let _lock = &lock;
            let mut bytes = BoundedBytes(Vec::new());
            serde_json::to_writer(&mut bytes, doc).map_err(|error| {
                if error.io_error_kind() == Some(std::io::ErrorKind::FileTooLarge) {
                    oversized()
                } else {
                    BackendError::new(ErrorCode::WriteFailed, error.to_string())
                }
            })?;
            directory.verify_path(&path)?;
            directory.write(STEM, &bytes.0)?;
            directory.verify_path(&path)
        })
    }
}

/// Per-process presentation owner. Open once per directory and clone the handle
/// for windows/Settings. Disk work is confined to the writer after `open`.
#[derive(Clone)]
pub struct ClientStore(Arc<Owner>);

impl ClientStore {
    /// Blocking lock and document validation, without starting the background writer yet.
    /// Hosts can call this before their shared Tokio runtime is adopted, then finish
    /// startup with `PreparedClientStore::start_on`.
    pub fn prepare(data_dir: &Path) -> Result<PreparedClientStore, BackendError> {
        if !data_dir.is_absolute() || data_dir.components().any(|c| c == Component::ParentDir) {
            return Err(super::document::invalid(
                "presentation data directory must be absolute and contain no parent traversal",
            ));
        }
        let path = data_dir.join(NAMESPACE);
        let directory = Directory::open(&path)?;
        let lock = directory.lock(STEM, true)?.ok_or_else(|| {
            BackendError::new(
                ErrorCode::WriteFailed,
                "presentation writer lock is missing",
            )
        })?;
        let document = if let Some(mut file) = directory.read(STEM)? {
            let mut bytes = Vec::new();
            (&mut file)
                .take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| BackendError::new(ErrorCode::ReadFailed, error.to_string()))?;
            if bytes.len() > MAX_BYTES {
                return Err(oversized());
            }
            let mut doc: Document = serde_json::from_slice(&bytes)
                .map_err(|error| BackendError::new(ErrorCode::ReadFailed, error.to_string()))?;
            doc.validate()?;
            doc.normalize_untouched_defaults();
            // A previous process may have renamed successfully but not synced.
            directory.sync(&file)?;
            doc
        } else {
            Document::default()
        };
        directory.verify_path(&path)?;
        Ok(PreparedClientStore {
            document,
            path,
            directory,
            lock,
        })
    }

    /// Blocking startup using the caller's runtime for writes. Opens only the
    /// dedicated presentation namespace under the absolute client data root.
    pub fn open_on(data_dir: &Path, runtime: &Handle) -> Result<Self, BackendError> {
        Self::prepare(data_dir)?.start_on(runtime)
    }

    #[cfg(test)]
    pub(super) fn start(
        document: Document,
        save: impl FnMut(&Document) -> Result<(), BackendError> + Send + 'static,
    ) -> Result<Self, BackendError> {
        Self::start_on(document, crate::store::tests::runtime(), save)
    }

    pub(super) fn start_on(
        document: Document,
        runtime: &Handle,
        save: impl FnMut(&Document) -> Result<(), BackendError> + Send + 'static,
    ) -> Result<Self, BackendError> {
        let revision = document.revision;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                document: Arc::new(document),
                receipts: Receipts {
                    durable: revision,
                    writing: None,
                    failure: None,
                },
                watchers: Default::default(),
                closing: false,
                closed: false,
            }),
            changed: Condvar::new(),
            wake: Notify::new(),
        });
        let worker_shared = shared.clone();
        runtime.spawn(worker(worker_shared, runtime.clone(), save));
        Ok(Self(Arc::new(Owner { shared })))
    }

    pub fn read<T>(&self, selector: &Selector<T>) -> Versioned<T> {
        let state = self.0.shared.state.lock_or_recover();
        (selector.read)(&state.document, &selector.key)
    }

    /// Register and read the initial value at the same boundary. Later signals
    /// coalesce to the latest accepted value, and never include unrelated keys.
    pub fn watch<T>(&self, selector: Selector<T>) -> (Versioned<T>, Watch<T>) {
        let shared = &self.0.shared;
        let mut state = shared.state.lock_or_recover();
        let initial = (selector.read)(&state.document, &selector.key);
        let (tx, rx) = mpsc::sync_channel(1);
        let signal = Arc::new(tx);
        state
            .watchers
            .entry(selector.key.clone())
            .or_default()
            .push(Arc::downgrade(&signal));
        let watch = Watch {
            shared: Arc::downgrade(shared),
            selector,
            rx,
            signal,
            seen: initial.revision,
        };
        (initial, watch)
    }

    /// Immediate in-memory admission. No writer lock or disk wait. Mutations
    /// touching multiple keys are reduced and notified at one revision.
    pub fn submit(&self, patch: Patch) -> Result<SaveTicket, BackendError> {
        let shared = &self.0.shared;
        let mut state = shared.state.lock_or_recover();
        if state.closing || state.closed {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "presentation writer is closed",
            ));
        }
        let keys = Arc::make_mut(&mut state.document).reduce(patch)?;
        for key in &keys {
            if let Some(watches) = state.watchers.get_mut(key) {
                watches.retain(|entry| {
                    if let Some(tx) = entry.upgrade() {
                        let _ = tx.try_send(());
                        true
                    } else {
                        false
                    }
                });
            }
        }
        if !keys.is_empty() {
            shared.changed.notify_all();
            shared.wake.notify_one();
        }
        Ok(SaveTicket {
            revision: state.document.revision,
            shared: shared.clone(),
        })
    }

    pub fn save_status(&self) -> SaveStatus {
        let state = self.0.shared.state.lock_or_recover();
        SaveStatus {
            accepted: state.document.revision,
            durable: state.receipts.durable,
            writing: state.receipts.writing,
            failure: state.receipts.failure.clone(),
        }
    }

    /// Request a write of the latest accepted state; no patch or resource action is replayed.
    pub fn retry(&self) -> SaveTicket {
        let shared = &self.0.shared;
        let mut state = shared.state.lock_or_recover();
        if !state.closing && !state.closed {
            state.receipts.failure = None;
            shared.changed.notify_all();
            shared.wake.notify_one();
        }
        SaveTicket {
            revision: state.document.revision,
            shared: shared.clone(),
        }
    }

    /// Barrier through the accepted revision captured on entry, not through future submissions.
    /// For exit, stop the controller's submissions first. Timeout never claims durability.
    pub fn flush(&self, timeout: Duration) -> FlushOutcome {
        let shared = &self.0.shared;
        let target = shared.state.lock_or_recover().document.revision;
        shared.wait(target, timeout)
    }

    /// Permanently stop admission on every handle, then wait for the last
    /// accepted revision. A timeout does not reopen admission.
    #[cfg(any(test, target_os = "macos"))]
    pub fn freeze_and_flush(&self, timeout: Duration) -> FlushOutcome {
        let shared = &self.0.shared;
        let target = {
            let mut state = shared.state.lock_or_recover();
            state.closing = true;
            state.document.revision
        };
        shared.wake.notify_one();
        shared.wait(target, timeout)
    }
}

/// Latest-value watch. `recv_timeout` blocks the calling thread, not the writer.
/// Controllers may use `try_changed` from a nonblocking update loop.
pub struct Watch<T> {
    shared: Weak<Shared>,
    selector: Selector<T>,
    rx: mpsc::Receiver<()>,
    signal: Arc<mpsc::SyncSender<()>>,
    seen: Revision,
}

impl<T> Watch<T> {
    pub fn try_changed(&mut self) -> Result<Option<Versioned<T>>, mpsc::TryRecvError> {
        loop {
            match self.rx.try_recv() {
                Ok(()) => {
                    if let Some(value) = self
                        .latest()
                        .map_err(|_| mpsc::TryRecvError::Disconnected)?
                    {
                        return Ok(Some(value));
                    }
                }
                Err(mpsc::TryRecvError::Empty)
                    if self
                        .shared
                        .upgrade()
                        .is_some_and(|shared| !shared.state.lock_or_recover().closed) =>
                {
                    return Ok(None);
                }
                Err(_) => return Err(mpsc::TryRecvError::Disconnected),
            }
        }
    }

    pub fn recv_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Versioned<T>, mpsc::RecvTimeoutError> {
        let start = Instant::now();
        loop {
            if let Some(value) = self
                .try_changed()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)?
            {
                return Ok(value);
            }
            self.rx
                .recv_timeout(timeout.saturating_sub(start.elapsed()))?;
            if let Some(value) = self.latest()? {
                return Ok(value);
            }
        }
    }

    fn latest(&mut self) -> Result<Option<Versioned<T>>, mpsc::RecvTimeoutError> {
        let shared = self
            .shared
            .upgrade()
            .ok_or(mpsc::RecvTimeoutError::Disconnected)?;
        let state = shared.state.lock_or_recover();
        let row = (self.selector.read)(&state.document, &self.selector.key);
        if row.revision > self.seen {
            self.seen = row.revision;
            Ok(Some(row))
        } else if state.closed {
            Err(mpsc::RecvTimeoutError::Disconnected)
        } else {
            Ok(None)
        }
    }
}

impl<T> Drop for Watch<T> {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            let mut state = shared.state.lock_or_recover();
            if let Some(watches) = state.watchers.get_mut(&self.selector.key) {
                let signal = Arc::downgrade(&self.signal);
                watches.retain(|entry| !entry.ptr_eq(&signal));
                if watches.is_empty() {
                    state.watchers.remove(&self.selector.key);
                }
            }
        }
    }
}

struct Owner {
    shared: Arc<Shared>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.shared.state.lock_or_recover().closing = true;
        self.shared.changed.notify_all();
        self.shared.wake.notify_one();
    }
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    wake: Notify,
}

impl Shared {
    fn wait(&self, target: Revision, timeout: Duration) -> FlushOutcome {
        let state = self.state.lock_or_recover();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| {
                state.receipts.durable < target && state.receipts.failure.is_none() && !state.closed
            })
            .unwrap_or_else(|poison| poison.into_inner());
        if state.receipts.durable >= target {
            FlushOutcome::Durable {
                through: state.receipts.durable,
            }
        } else if let Some(failure) = &state.receipts.failure {
            FlushOutcome::Failed(failure.clone())
        } else if state.closed {
            FlushOutcome::Closed
        } else {
            FlushOutcome::TimedOut
        }
    }
}

struct BoundedBytes(Vec<u8>);

impl Write for BoundedBytes {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.len() > MAX_BYTES - self.0.len() {
            return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn oversized() -> BackendError {
    BackendError::new(
        ErrorCode::Oversized,
        "presentation document exceeds its byte budget",
    )
}

struct State {
    document: Arc<Document>,
    receipts: Receipts,
    watchers: std::collections::HashMap<super::document::Key, Vec<Weak<mpsc::SyncSender<()>>>>,
    closing: bool,
    closed: bool,
}

struct Receipts {
    durable: Revision,
    writing: Option<Revision>,
    failure: Option<WriteFailure>,
}

impl Receipts {
    /// Pure receipt reducer. Only the exact active write can confirm durability
    /// or install a failure; neither can change the accepted document.
    fn complete(&mut self, revision: Revision, outcome: Result<(), BackendError>) {
        if self.writing != Some(revision) {
            return;
        }
        self.writing = None;
        match outcome {
            Ok(()) => self.durable = revision,
            Err(error) => self.failure = Some(WriteFailure { revision, error }),
        }
    }
}

async fn worker(
    shared: Arc<Shared>,
    runtime: Handle,
    save: impl FnMut(&Document) -> Result<(), BackendError> + Send + 'static,
) {
    // Close receipt/watcher waits even if the worker unwinds. Release the writer
    // resource first so a new owner can open as soon as closure is visible.
    struct Close(Arc<Shared>);
    impl Drop for Close {
        fn drop(&mut self) {
            let mut state = self.0.state.lock_or_recover();
            state.closed = true;
            state.receipts.writing = None;
            for tx in state
                .watchers
                .drain()
                .flat_map(|(_, signals)| signals)
                .filter_map(|signal| signal.upgrade())
            {
                let _ = tx.try_send(());
            }
            self.0.changed.notify_all();
        }
    }
    let _close = Close(shared.clone());
    let mut save = Some(save);
    loop {
        let notified = shared.wake.notified();
        let next = {
            let mut state = shared.state.lock_or_recover();
            let ready = state.receipts.failure.is_none()
                && state.document.revision > state.receipts.durable;
            if ready {
                let snapshot = state.document.clone();
                let revision = snapshot.revision;
                state.receipts.writing = Some(revision);
                Some((snapshot, revision))
            } else if state.closing {
                return;
            } else {
                None
            }
        };
        let Some((snapshot, revision)) = next else {
            notified.await;
            continue;
        };
        let mut writer = save.take().expect("presentation save closure");
        match runtime
            .spawn_blocking(move || {
                let outcome = writer(&snapshot);
                (writer, outcome)
            })
            .await
        {
            Ok((writer, outcome)) => {
                save = Some(writer);
                shared
                    .state
                    .lock_or_recover()
                    .receipts
                    .complete(revision, outcome);
                shared.changed.notify_all();
            }
            Err(join_error) => {
                let error = if join_error.is_panic() {
                    BackendError::new(ErrorCode::WorkerFailed, "presentation writer panicked")
                } else {
                    BackendError::new(ErrorCode::Closed, "presentation writer cancelled")
                };
                shared
                    .state
                    .lock_or_recover()
                    .receipts
                    .complete(revision, Err(error));
                shared.changed.notify_all();
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        LayoutEpoch, LayoutRecord,
        tests::{WAIT, workspace},
    };
    use octarium_api::WorkspaceKey;

    fn disclosure_patch(ws: &WorkspaceKey, epoch: LayoutEpoch, label: &str) -> Patch {
        Patch::Disclosure {
            workspace: ws.clone(),
            epoch,
            opened: vec![octarium_domain::workspace::WorkspaceFileId::new(label).unwrap()],
            closed: vec![],
        }
    }

    fn has_dir(record: &LayoutRecord, label: &str) -> bool {
        let id = octarium_domain::workspace::WorkspaceFileId::new(label).unwrap();
        record.layout.expanded_directories.contains(&id)
    }

    #[test]
    fn stale_ack_does_not_clear_newer_inflight_attempt_or_failure() {
        let mut receipts = Receipts {
            durable: Revision(1),
            writing: Some(Revision(3)),
            failure: None,
        };
        let failed = BackendError::new(ErrorCode::WriteFailed, "test write failure");
        receipts.complete(Revision(2), Ok(()));
        assert_eq!(receipts.durable, Revision(1));
        assert_eq!(receipts.writing, Some(Revision(3)));
        receipts.complete(Revision(3), Err(failed.clone()));
        receipts.complete(Revision(2), Ok(()));
        assert_eq!(
            receipts.failure,
            Some(WriteFailure {
                revision: Revision(3),
                error: failed
            })
        );
        assert_eq!(receipts.durable, Revision(1));
    }

    #[test]
    fn blocked_write_keeps_latest_layout_visible_and_older_ack_leaves_it_dirty() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let store = ClientStore::start(Document::default(), move |doc| {
            entered_tx.send(doc.revision).unwrap();
            release_rx.recv_timeout(WAIT).unwrap();
            Ok(())
        })
        .unwrap();
        let a = workspace("local", "a");
        let b = workspace("local", "b");
        let selector = Selector::layout(a.clone());
        let (initial, mut watch) = store.watch(selector.clone());
        let first = store
            .submit(disclosure_patch(&a, initial.value.epoch, "dir-a1"))
            .unwrap();
        assert_eq!(
            entered_rx.recv_timeout(WAIT).unwrap(),
            first.accepted_revision()
        );
        store
            .submit(disclosure_patch(
                &b,
                store.read(&Selector::layout(b.clone())).value.epoch,
                "dir-b1",
            ))
            .unwrap();
        let latest = store
            .submit(disclosure_patch(
                &a,
                store.read(&selector).value.epoch,
                "dir-a2",
            ))
            .unwrap();
        assert!(has_dir(&watch.recv_timeout(WAIT).unwrap().value, "dir-a2"));
        assert!(has_dir(&store.read(&Selector::layout(b)).value, "dir-b1"));
        assert!(has_dir(&store.read(&selector).value, "dir-a2"));
        assert_eq!(store.flush(Duration::ZERO), FlushOutcome::TimedOut);
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(WAIT).unwrap(),
            latest.accepted_revision()
        );
        assert_eq!(
            first.wait(WAIT),
            FlushOutcome::Durable {
                through: first.accepted_revision()
            }
        );
        assert!(store.save_status().is_dirty());
        assert_eq!(latest.wait(Duration::ZERO), FlushOutcome::TimedOut);
        // Tickets and watches do not keep the owner open, but accepted work still drains.
        drop(store);
        release_tx.send(()).unwrap();
        assert_eq!(
            latest.wait(WAIT),
            FlushOutcome::Durable {
                through: latest.accepted_revision()
            }
        );
        assert_eq!(
            watch.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn install_shutdown_freezes_admission_even_if_its_flush_times_out() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let store = ClientStore::start(Document::default(), move |doc| {
            entered_tx.send(doc.revision).unwrap();
            release_rx.recv_timeout(WAIT).unwrap();
            Ok(())
        })
        .unwrap();
        let other_writer = store.clone();
        let a = workspace("local", "a");
        let selector = Selector::layout(a.clone());
        store
            .submit(disclosure_patch(
                &a,
                store.read(&selector).value.epoch,
                "dir-1",
            ))
            .unwrap();
        entered_rx.recv_timeout(WAIT).unwrap();
        let last = other_writer
            .submit(disclosure_patch(
                &a,
                store.read(&selector).value.epoch,
                "dir-2",
            ))
            .unwrap();

        assert_eq!(
            store.freeze_and_flush(Duration::ZERO),
            FlushOutcome::TimedOut
        );
        let late = other_writer.submit(disclosure_patch(
            &a,
            store.read(&selector).value.epoch,
            "dir-3",
        ));
        assert!(matches!(late, Err(error) if error.code == ErrorCode::Closed));
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(WAIT).unwrap(),
            last.accepted_revision()
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            store.freeze_and_flush(WAIT),
            FlushOutcome::Durable {
                through: last.accepted_revision()
            }
        );
        assert!(has_dir(&store.read(&selector).value, "dir-2"));
        assert!(!has_dir(&store.read(&selector).value, "dir-3"));
    }

    #[test]
    fn failed_write_retries_latest_without_reapplying_a_patch() {
        let (tx, rx) = mpsc::channel();
        let mut attempt = 0;
        let store = ClientStore::start(Document::default(), move |doc| {
            attempt += 1;
            tx.send(doc.revision).unwrap();
            if attempt == 1 {
                Err(BackendError::new(
                    ErrorCode::WriteFailed,
                    "test write failure",
                ))
            } else {
                Ok(())
            }
        })
        .unwrap();
        let a = workspace("local", "a");
        let selector = Selector::layout(a.clone());
        let (_, mut watch) = store.watch(selector.clone());
        let first = store
            .submit(disclosure_patch(
                &a,
                store.read(&selector).value.epoch,
                "dir-1",
            ))
            .unwrap();
        assert!(matches!(first.wait(WAIT), FlushOutcome::Failed(_)));
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), first.accepted_revision());
        let next = store
            .submit(disclosure_patch(
                &a,
                store.read(&selector).value.epoch,
                "dir-2",
            ))
            .unwrap();
        assert!(matches!(next.wait(Duration::ZERO), FlushOutcome::Failed(_)));
        let accepted = watch.recv_timeout(WAIT).unwrap();
        assert!(has_dir(&accepted.value, "dir-2"));
        assert_eq!(accepted.revision, next.accepted_revision());
        let retry = store.retry();
        assert_eq!(retry.accepted_revision(), next.accepted_revision());
        assert_eq!(
            retry.wait(WAIT),
            FlushOutcome::Durable {
                through: next.accepted_revision()
            }
        );
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), next.accepted_revision());
        assert_eq!(watch.try_changed(), Ok(None));
        assert!(!store.save_status().is_dirty());
    }

    #[test]
    fn prepare_and_start_on_runs_writes_on_injected_runtime_and_flushes() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = ClientStore::prepare(dir.path()).unwrap();
        assert_eq!(
            ClientStore::prepare(dir.path()).err().unwrap().code,
            ErrorCode::Busy
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("test-client-store")
            .build()
            .unwrap();
        let store = prepared.start_on(runtime.handle()).unwrap();
        let a = workspace("local", "a");
        let selector = Selector::layout(a.clone());
        let ticket = store
            .submit(disclosure_patch(
                &a,
                store.read(&selector).value.epoch,
                "dir-reopen",
            ))
            .unwrap();
        assert_eq!(
            ticket.wait(WAIT),
            FlushOutcome::Durable {
                through: ticket.accepted_revision()
            }
        );
        drop(store);
        let reopened = loop {
            match ClientStore::open_on(dir.path(), runtime.handle()) {
                Ok(store) => break store,
                Err(error) if error.code == ErrorCode::Busy => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(error) => panic!("reopen after drop: {error}"),
            }
        };
        assert!(has_dir(&reopened.read(&selector).value, "dir-reopen"));
    }

    #[test]
    fn start_on_uses_injected_runtime_and_closes_on_save_panic() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("test-presentation-pool")
            .build()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let store = ClientStore::start_on(Document::default(), runtime.handle(), move |_| {
            tx.send((
                tokio::runtime::Handle::try_current().is_ok(),
                std::thread::current().name().map(str::to_owned),
            ))
            .unwrap();
            panic!("simulated save panic");
        })
        .unwrap();
        let a = workspace("local", "a");
        let selector = Selector::layout(a.clone());
        let (_, mut watch) = store.watch(selector.clone());
        let ticket = store
            .submit(disclosure_patch(
                &a,
                store.read(&selector).value.epoch,
                "dir-panic",
            ))
            .unwrap();
        let (in_runtime, thread_name) = rx.recv_timeout(WAIT).unwrap();
        assert!(in_runtime);
        assert_eq!(thread_name.as_deref(), Some("test-presentation-pool"));
        assert!(matches!(ticket.wait(WAIT), FlushOutcome::Failed(_)));
        assert_eq!(
            watch.recv_timeout(WAIT).unwrap().revision,
            ticket.accepted_revision()
        );
        assert_eq!(
            watch.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
