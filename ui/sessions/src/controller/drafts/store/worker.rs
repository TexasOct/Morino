//! FIFO per destination document, with a process-wide bound on disk jobs.
//! The destination lock and atomic replacement remain the cross-process protocol.
use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};

use octarium_api::{
    BackendError, ErrorCode, QueueRecoveryKey, RequestHandle, SessionDraft,
    SessionDraftPersistence, SessionKey,
    identity::allocate_service_id,
    requests::{AdmittedRequest, RequestQueue, RequestReceiver},
};
use octarium_domain::ConversationDrafts;
use tokio::{runtime::Handle, sync::Semaphore};

use super::{Operation, SessionDraftStore, storage};

const PORT_LIMIT: usize = 64;
const PENDING_LIMIT: usize = 256;
const CONCURRENT_DOCUMENTS: usize = 4;

pub(super) fn standalone_runtime() -> Result<&'static Handle, BackendError> {
    static RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .thread_name("octarium-session-draft-tasks")
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map(tokio::runtime::Runtime::handle)
        .map_err(|error| BackendError::new(ErrorCode::WorkerFailed, error.as_str()))
}

type Request = AdmittedRequest<Operation, SessionDraft>;

pub(super) fn start(
    store: SessionDraftStore,
    runtime: &Handle,
) -> Result<Arc<dyn SessionDraftPersistence>, BackendError> {
    let service = allocate_service_id(store.scope.backend().clone())?;
    let (requests, receiver) = RequestQueue::bounded(service, NonZeroUsize::MIN);
    Ok(Arc::new(Port {
        store,
        runtime: runtime.clone(),
        requests,
        receiver: Mutex::new(receiver),
        capacity: Arc::new(Semaphore::new(PORT_LIMIT)),
    }))
}

struct Port {
    store: SessionDraftStore,
    runtime: Handle,
    requests: RequestQueue<Operation, SessionDraft>,
    receiver: Mutex<RequestReceiver<Operation, SessionDraft>>,
    capacity: Arc<Semaphore>,
}

impl Port {
    fn submit(&self, operation: Operation) -> Result<RequestHandle<SessionDraft>, BackendError> {
        let (Operation::Load(key) | Operation::Commit(key, _)) = &operation;
        self.store.validate_key(key)?;
        let path = self.store.document_path(key);
        let slot = self
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| queue_full())?;
        let mut state = scheduler().lock().map_err(|_| worker_failed())?;
        if state.pending >= PENDING_LIMIT
            || state
                .lanes
                .get(&path)
                .is_some_and(|lane| lane.pending.len() >= PORT_LIMIT)
        {
            return Err(queue_full());
        }
        // Admission and transfer of this exact request into the lane are one
        // critical section, including submissions from overlapping ports.
        let handle = self.requests.submit(operation)?;
        let request = self
            .receiver
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_recv()
            .expect("draft admission transferred under the scheduler lock");
        let lane = state.lanes.entry(path.clone()).or_default();
        let was_idle = !lane.active && lane.pending.is_empty();
        lane.pending.push_back(Job {
            store: self.store.clone(),
            runtime: self.runtime.clone(),
            request,
            slot,
        });
        state.pending += 1;
        if was_idle {
            state.ready.push_back(path);
        }
        let turns = state.take_ready();
        drop(state);
        dispatch(turns);
        Ok(handle)
    }
}

impl SessionDraftPersistence for Port {
    fn commit_document(
        &self,
        key: SessionKey,
        document: SessionDraft,
    ) -> Result<RequestHandle<SessionDraft>, BackendError> {
        self.submit(Operation::Commit(key, Box::new(document)))
    }

    fn load(&self, key: SessionKey) -> Result<RequestHandle<SessionDraft>, BackendError> {
        self.submit(Operation::Load(key))
    }

    fn commit(
        &self,
        key: SessionKey,
        revision: u64,
        drafts: ConversationDrafts,
        imported: Vec<QueueRecoveryKey>,
    ) -> Result<RequestHandle<SessionDraft>, BackendError> {
        self.commit_document(key, SessionDraft::new(revision, drafts, imported))
    }
}

struct Job {
    store: SessionDraftStore,
    runtime: Handle,
    request: Request,
    slot: tokio::sync::OwnedSemaphorePermit,
}

#[derive(Default)]
struct Lane {
    pending: VecDeque<Job>,
    active: bool,
}

#[derive(Default)]
struct Scheduler {
    lanes: HashMap<PathBuf, Lane>,
    ready: VecDeque<PathBuf>,
    pending: usize,
    running: usize,
}

fn scheduler() -> &'static Mutex<Scheduler> {
    static SCHEDULER: OnceLock<Mutex<Scheduler>> = OnceLock::new();
    SCHEDULER.get_or_init(Mutex::default)
}

impl Scheduler {
    fn take_ready(&mut self) -> Vec<Turn> {
        let mut turns = Vec::new();
        while self.running < CONCURRENT_DOCUMENTS {
            let Some(path) = self.ready.pop_front() else {
                break;
            };
            let lane = self.lanes.get_mut(&path).expect("ready draft lane");
            let job = lane.pending.pop_front().expect("ready draft job");
            lane.active = true;
            self.pending -= 1;
            self.running += 1;
            turns.push(Turn {
                path,
                completion: job.request.completion.clone(),
                job: Some(job),
                finished: false,
            });
        }
        turns
    }
}

fn dispatch(turns: Vec<Turn>) {
    // Spawning on a stopping runtime can drop the closure synchronously. Never
    // dispatch (or publish a receipt) with the scheduler lock held.
    for turn in turns {
        let runtime = turn
            .job
            .as_ref()
            .expect("undispatched draft turn")
            .runtime
            .clone();
        runtime.spawn_blocking(move || turn.run());
    }
}

struct Turn {
    path: PathBuf,
    completion: octarium_api::requests::Completion<SessionDraft>,
    job: Option<Job>,
    finished: bool,
}

impl Turn {
    fn run(mut self) {
        let Job {
            store,
            request,
            slot,
            ..
        } = self.job.take().expect("draft turn owns one job");
        drop(slot);
        if self.completion.begin_execution().unwrap_or(false) {
            let result = match request.payload {
                Operation::Load(key) => store.load(&key),
                Operation::Commit(key, document) => store.commit_document(&key, *document),
            };
            let _ = self.completion.complete(result);
        }
        self.finished = true;
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if !self.finished {
            // If execution began, effects may be uncertain. Report failure for
            // the original operation and never replay it here.
            let _ = self.completion.refuse_before_execution(worker_failed());
            let _ = self.completion.complete(Err(worker_failed()));
        }
        let mut state = scheduler().lock().unwrap_or_else(|e| e.into_inner());
        state.running -= 1;
        let lane = state.lanes.get_mut(&self.path).expect("active draft lane");
        if lane.pending.is_empty() {
            state.lanes.remove(&self.path);
        } else {
            lane.active = false;
            state.ready.push_back(self.path.clone());
        }
        let turns = state.take_ready();
        drop(state);
        dispatch(turns);
    }
}

fn queue_full() -> BackendError {
    storage(
        ErrorCode::QueueFull,
        "session draft admission queue is full",
    )
}

fn worker_failed() -> BackendError {
    storage(
        ErrorCode::WorkerFailed,
        "session draft task stopped without a receipt",
    )
}
