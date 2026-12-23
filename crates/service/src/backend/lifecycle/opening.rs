//! Saved opening workers and retained request completions owned by the backend.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex, TryLockError,
        mpsc::{self, Receiver, Sender},
    },
    time::Instant,
};

use octarium_agent_protocol::{
    AgentCatalog, ModelCatalog, NativeSessionRef, RecordedSelection, SavedHistoryWindow,
    SavedOpening, SavedSession,
};
use octarium_api::{
    BackendError, ErrorCode, QueryResult,
    identity::{ResourceKey, SessionKey, WorkspaceKey},
    snapshots::{OpeningSnapshot, ReadingWindow},
};
use octarium_domain::{SessionId, session::history::HistoryBatch};

use crate::backend::{
    QueryCompletion,
    history::pages::{Fence, PinnedIndex},
    queue::completion::CommandCompletion,
};
pub(in crate::backend) struct OpeningState {
    next: u64,
    tx: Sender<OpeningResult>,
    rx: Receiver<OpeningResult>,
    producers: Arc<Mutex<OpeningProducers>>,
    pending: HashMap<u64, Pending>,
    previews: HashMap<u64, PreviewPending>,
    preview_finished: VecDeque<PreviewPending>,
    preview_retired: bool,
    preview_fatal: Option<BackendError>,
    discovery: u64,
    pub(in crate::backend) native: HashMap<SessionId, NativeSessionRef>,
    pub(in crate::backend) discovered: HashMap<SessionId, SavedSession>,
    pub(in crate::backend) sessions: HashMap<SessionId, RetainedOpening>,
    pub(in crate::backend) open_epochs: HashMap<SessionId, u64>,
    history_queries: Vec<(SessionKey, u64, Option<String>, QueryCompletion)>,
    /// Source-stamp probe interval for dormant tail windows.
    cold_refresh: Option<Instant>,
    #[cfg(test)]
    hold_next_saved_registration: bool,
}

pub(in crate::backend) struct RetainedOpening {
    pub(in crate::backend) incarnation: u64,
    /// Set only on explicit creation and consumed by the first runtime intent.
    pub(in crate::backend) draft_agent_editable: bool,
    catalog: u64,
    catalog_context: u64,
    pub(in crate::backend) source_revision: u64,
    history_loading: bool,
    pub(in crate::backend) reading: Option<ColdReadingState>,
    pub(in crate::backend) needs_full_reconciliation: bool,
    transitioned: bool,
    pub(in crate::backend) history_error: Option<BackendError>,
    deferred_catalog_diagnostics: Vec<String>,
}

pub(in crate::backend) enum ColdReadingState {
    NativeIndex(ColdHistory),
    DurableWindow(ReadingWindow),
}

impl ColdReadingState {
    pub(in crate::backend) fn window(&self) -> ReadingWindow {
        match self {
            Self::NativeIndex(cold) => cold.window,
            Self::DurableWindow(window) => *window,
        }
    }
}

pub(in crate::backend) struct ColdHistory {
    pub pin: PinnedIndex,
    pub messages: Vec<String>,
    pub window: ReadingWindow,
    /// Selection recorded by the same revision, reused when Pi promotes the
    /// window to a full reducer state.
    pub selection: RecordedSelection,
}

enum LoadedHistory {
    Full(Box<SavedOpening>),
    Cold(PinnedIndex, RecordedSelection, SavedHistoryWindow),
    Hydrated(HistoryBatch),
}

enum Pending {
    Open(SessionKey, u64, CommandCompletion),
    Discover(WorkspaceKey, QueryCompletion),
    Project(QueryCompletion),
    WorkspaceSearch(QueryCompletion),
    Catalog(SessionKey, Option<CommandCompletion>),
}

enum Outcome {
    PageCleanup,
    DurableRuntimeHistory {
        key: SessionKey,
        native: NativeSessionRef,
        batch: Box<HistoryBatch>,
        reading_window: Option<ReadingWindow>,
        meta_epoch: u64,
    },
    Preview(u64, Result<QueryResult, BackendError>),
    Project(u64, Result<QueryResult, BackendError>),
    WorkspaceSearch(u64, Result<QueryResult, BackendError>),
    Discovery(u64, Result<Vec<SavedSession>, String>),
    History(
        SessionKey,
        u64,
        u64,
        Box<Result<LoadedHistory, BackendError>>,
        Arc<dyn AgentCatalog>,
    ),
    Catalog(SessionKey, u64, u64, Result<ModelCatalog, String>),
}

impl PreviewPending {
    fn refused(key: SessionKey, completion: QueryCompletion, error: BackendError) -> Self {
        Self {
            key,
            page_fence: None,
            exact_history: false,
            pin: None,
            completion,
            result: Some(Err(error)),
        }
    }
}

struct PreviewPending {
    key: SessionKey,
    page_fence: Option<Fence>,
    exact_history: bool,
    /// Exact saved reads publish only when the pinned revision still matches.
    pin: Option<PinnedIndex>,
    completion: QueryCompletion,
    // An original terminal request can be observed without proposing any new
    // result. Active readers instead fill this when their accounted job returns.
    result: Option<Result<QueryResult, BackendError>>,
}

#[derive(Default)]
struct OpeningProducers {
    next: u64,
    running: HashSet<u64>,
    unclaimed: HashSet<u64>,
    broken: bool,
}
struct OpeningResult {
    id: u64,
    outcome: Outcome,
}
struct OpeningProducer {
    id: u64,
    state: Arc<Mutex<OpeningProducers>>,
    submitted: bool,
    preview_failure: Option<Sender<OpeningResult>>,
}
fn opening_producer_lock_error<T>(error: TryLockError<T>) -> BackendError {
    match error {
        TryLockError::WouldBlock => {
            BackendError::new(ErrorCode::Busy, "opening producer accounting is busy")
        }
        TryLockError::Poisoned(_) => BackendError::new(
            ErrorCode::WorkerFailed,
            "opening producer accounting is poisoned",
        ),
    }
}
impl Drop for OpeningProducer {
    fn drop(&mut self) {
        if (!self.submitted || std::thread::panicking())
            && let Some(tx) = &self.preview_failure
        {
            let error = BackendError::new(
                ErrorCode::WorkerFailed,
                "history preview producer did not deliver a result",
            );
            let _ = tx.send(OpeningResult {
                id: self.id,
                outcome: Outcome::Preview(self.id, Err(error)),
            });
        }
        if let Ok(mut state) = self.state.lock()
            && (!state.running.remove(&self.id) || !self.submitted || std::thread::panicking())
        {
            state.broken = true;
        }
    }
}

impl OpeningState {
    #[cfg(test)]
    pub(in crate::backend) fn test_producer_sequence(&mut self, next: u64) {
        let mut state = self
            .producers
            .try_lock()
            .expect("isolated opening accounting");
        assert!(!state.broken && state.running.is_empty() && state.unclaimed.is_empty());
        assert!(next >= state.next);
        state.next = next;
    }
    #[cfg(test)]
    pub(in crate::backend) fn test_unowned_result(
        &self,
        workspace: WorkspaceKey,
    ) -> Result<(), BackendError> {
        let _ = workspace;
        self.tx
            .send(OpeningResult {
                id: 0,
                outcome: Outcome::Discovery(0, Ok(Vec::new())),
            })
            .map_err(|_| BackendError::new(ErrorCode::Closed, "opening result receiver closed"))
    }
    pub(in crate::backend) fn retirement_ready(&self) -> Result<bool, BackendError> {
        if let Some(error) = &self.preview_fatal {
            return Err(error.clone());
        }
        let state = self
            .producers
            .try_lock()
            .map_err(opening_producer_lock_error)?;
        if !state.running.is_empty() {
            return Ok(false);
        }
        if state.broken {
            return Err(BackendError::new(
                ErrorCode::WorkerFailed,
                "opening producer accounting failed",
            ));
        }
        Ok(state.unclaimed.is_empty()
            && self.previews.is_empty()
            && self.preview_finished.is_empty()
            && self.pending.is_empty()
            && self.history_queries.is_empty()
            && self
                .sessions
                .values()
                .all(|opening| !opening.history_loading))
    }
    pub(in crate::backend) fn retirement_producers_running(&self) -> Result<bool, BackendError> {
        Ok(!self
            .producers
            .try_lock()
            .map_err(opening_producer_lock_error)?
            .running
            .is_empty())
    }
    fn producer(&self) -> Result<OpeningProducer, BackendError> {
        let mut state = self.producers.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                BackendError::new(ErrorCode::Busy, "opening producer accounting is busy")
            }
            TryLockError::Poisoned(_) => BackendError::new(
                ErrorCode::WorkerFailed,
                "opening producer accounting is poisoned",
            ),
        })?;
        let Some(id) = state.next.checked_add(1) else {
            state.broken = true;
            return Err(BackendError::new(
                ErrorCode::Closed,
                "opening producer sequence exhausted",
            ));
        };
        state.next = id;
        state.running.insert(id);
        state.unclaimed.insert(id);
        Ok(OpeningProducer {
            id,
            state: Arc::clone(&self.producers),
            submitted: false,
            preview_failure: None,
        })
    }
    fn claim_producer(&self, id: u64) -> bool {
        self.producers
            .lock()
            .is_ok_and(|mut state| state.unclaimed.remove(&id))
    }
    pub(in crate::backend) fn snapshot(&self, id: &SessionId) -> Option<OpeningSnapshot> {
        self.sessions.get(id).map(|opening| OpeningSnapshot {
            incarnation: opening.incarnation,
            history_loading: opening.history_loading,
            history_error: opening.history_error.clone(),
            source_revision: opening.source_revision,
        })
    }

    pub(in crate::backend) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            producers: Arc::new(Mutex::new(OpeningProducers::default())),
            next: 0,
            tx,
            rx,
            pending: HashMap::new(),
            previews: HashMap::new(),
            preview_finished: VecDeque::new(),
            preview_retired: false,
            preview_fatal: None,
            discovery: 0,
            native: HashMap::new(),
            discovered: HashMap::new(),
            sessions: HashMap::new(),
            open_epochs: HashMap::new(),
            history_queries: Vec::new(),
            cold_refresh: None,
            #[cfg(test)]
            hold_next_saved_registration: false,
        }
    }
    fn token(&mut self) -> u64 {
        self.next = self.next.checked_add(1).expect("opening token exhausted");
        self.next
    }
}

pub(in crate::backend) fn session_error(
    key: &SessionKey,
    code: ErrorCode,
    detail: impl Into<String>,
) -> BackendError {
    let mut error = BackendError::new(code, detail);
    error.resource = Some(Box::new(ResourceKey::Session(key.clone())));
    error
}

mod cold;
mod complete;
mod history;
mod pages;
mod preview;
pub(in crate::backend) use preview::retain_query_outcome;
mod start;
mod wait;
