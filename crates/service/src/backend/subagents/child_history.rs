//! Complete read-only child evidence on the existing backend worker pool.
use std::{
    collections::VecDeque,
    fmt::Write,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use morino_agent_protocol::{AgentCatalog, AgentRuntimeHost};
use morino_api::{BackendError, ErrorCode, identity::RuntimeLease};
use morino_domain::{
    SessionId,
    session::{
        event::SessionEvent,
        history::HistoryBatch,
        subagents::{
            ChildSessionHistory, SubagentInspectionRequest, SubagentInspectionTarget,
            observation::ObservationInspectRequest,
        },
    },
    workspace::WorkspaceId,
};

use crate::{
    backend::LocalBackendWorker,
    files::WorkspaceService,
    runtime::{AgentEnvelope, AgentEvent},
};
mod watch;
use watch::HistoryWatch;

/// Upper bound on retained child-history payload, independent of the entry-count
/// limits below. A count limit alone lets one very large child history displace
/// dozens of small ones; eviction here is oldest-first, matching the existing
/// count policy, and never drops the capture that was just retained.
const MAX_RETAINED_BYTES: usize = 64 * 1024 * 1024;

/// Allocation-free byte sink for the retained-size estimate.
struct ByteCount(usize);
impl Write for ByteCount {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0 = self.0.saturating_add(text.len());
        Ok(())
    }
}

/// Conservative heap estimate for one retained batch.
///
/// `Debug` covers every retained field, and writing it into a counting sink keeps
/// the estimate allocation-free. Escaping makes it over-count slightly, so the
/// budget errs towards evicting earlier rather than retaining more.
fn retained_bytes(batch: &HistoryBatch) -> usize {
    use std::fmt::Write as _;
    let mut count = ByteCount(0);
    let _ = write!(&mut count, "{batch:?}");
    count.0
}

/// Insert a withdrawn capture under the same identity and count limits as before,
/// plus a byte budget. The newest capture is always kept.
fn retain_child_batch(
    retained: &mut VecDeque<RetainedBatch>,
    batch: RetainedBatch,
    max_bytes: usize,
) {
    retained.retain(|r| {
        r.lease != batch.lease
            || r.target != batch.target
            || r.path != batch.path
            || r.session != batch.session
            || r.execution_leaf != batch.execution_leaf
    });
    while retained
        .iter()
        .filter(|r| r.lease.session.session == batch.lease.session.session)
        .count()
        >= 8
    {
        let index = retained
            .iter()
            .position(|r| r.lease.session.session == batch.lease.session.session)
            .expect("counted retained batch");
        retained.remove(index);
    }
    while retained.len() >= 256 {
        retained.pop_front();
    }
    retained.push_back(batch);
    let mut total: usize = retained.iter().map(|r| r.bytes).sum();
    while total > max_bytes && retained.len() > 1 {
        let Some(dropped) = retained.pop_front() else {
            break;
        };
        total = total.saturating_sub(dropped.bytes);
    }
}

pub(in crate::backend) struct ChildHistoryState {
    tx: mpsc::Sender<Loaded>,
    rx: mpsc::Receiver<Loaded>,
    active: Vec<Pending>,
    serial: u64,
    readers: Vec<Reader>,
    retained: VecDeque<RetainedBatch>,
}
struct RetainedBatch {
    lease: RuntimeLease,
    target: SubagentInspectionTarget,
    path: PathBuf,
    session: SessionId,
    execution_leaf: Option<String>,
    batch: HistoryBatch,
    /// Estimated heap bytes, computed once when the capture is retained.
    bytes: usize,
}
struct Reader {
    lease: RuntimeLease,
    request: SubagentInspectionRequest,
    deadline: Instant,
    received: bool,
}
struct Pending {
    owner: SessionId,
    serial: u64,
    source: String,
    lease: RuntimeLease,
    request: SubagentInspectionRequest,
    path: PathBuf,
    session: SessionId,
    execution_leaf: Option<String>,
    batch: Option<HistoryBatch>,
    watch: HistoryWatch,
    read_error: Option<String>,
    producer_error: Option<String>,
}
struct Loaded {
    serial: u64,
    result: Result<HistoryBatch, String>,
}
impl Pending {
    fn complete(&mut self, result: Result<HistoryBatch, String>) {
        self.watch.finish_read();
        match result {
            Ok(batch) => {
                self.batch = Some(batch);
                self.read_error = None;
            }
            Err(error) => {
                self.read_error = Some(format!(
                    "Child history read failed: {}",
                    error.chars().take(2048).collect::<String>()
                ));
            }
        }
    }

    fn project(
        &self,
        history: &mut Option<HistoryBatch>,
        evidence: &mut Option<ChildSessionHistory>,
    ) -> bool {
        let mut changed = false;
        if let Some(batch) = &self.batch
            && history.as_ref() != Some(batch)
        {
            *history = Some(batch.clone());
            changed = true;
        }
        if let Some(evidence) = evidence {
            // Exact producer JSON remains in source; only the retained error field
            // combines producer evidence and backend monitoring/read diagnostics.
            let errors: Vec<_> = [
                self.producer_error.clone(),
                self.watch.failure(),
                self.read_error.clone(),
            ]
            .into_iter()
            .flatten()
            .collect();
            let error = (!errors.is_empty()).then(|| errors.join("\n"));
            if evidence.error != error {
                evidence.error = error;
                changed = true;
            }
        }
        changed
    }
}
impl Default for ChildHistoryState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            active: Vec::new(),
            serial: 0,
            readers: Vec::new(),
            retained: VecDeque::new(),
        }
    }
}
struct Candidate {
    owner: SessionId,
    lease: RuntimeLease,
    request: SubagentInspectionRequest,
    source: String,
    path: PathBuf,
    session: SessionId,
    producer_error: Option<String>,
    execution_leaf: Option<String>,
}
impl Candidate {
    fn matches(&self, pending: &Pending) -> bool {
        self.owner == pending.owner
            && self.lease == pending.lease
            && self.request == pending.request
            && self.path == pending.path
            && self.session == pending.session
            && self.execution_leaf == pending.execution_leaf
    }
}
fn read_child(
    catalog: &dyn AgentCatalog,
    root: &Path,
    workspace: &WorkspaceId,
    path: &Path,
    session: &SessionId,
    execution_leaf: Option<&str>,
) -> Result<HistoryBatch, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| "child history is outside session root")?;
    let directory =
        WorkspaceService::for_workspace(root, workspace.clone()).map_err(|e| e.to_string())?;
    // Verified regular handle, containment and race checks; complete file, no tail.
    let (path, bytes, _) = directory
        .capture_history_preview(relative, u64::MAX - 1)
        .map_err(|e| format!("{e:?}"))?;
    if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
        return Err("child history write is incomplete".into());
    }
    let native = catalog
        .native_ref(root, &path)
        .ok_or("child history locator unsupported")?;
    catalog
        .read_child_history(session, &native, &bytes, execution_leaf)
        .map_err(|error| error.to_string())
}
impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn has_child_reader(
        &self,
        lease: &RuntimeLease,
        request_id: &str,
    ) -> bool {
        self.state
            .sessions
            .child_history
            .readers
            .iter()
            .any(|r| &r.lease == lease && r.request.request_id() == request_id)
    }
    pub(in crate::backend) fn register_child_reader(
        &mut self,
        lease: &RuntimeLease,
        request: &SubagentInspectionRequest,
    ) -> Result<(), BackendError> {
        if self
            .state
            .sessions
            .child_history
            .readers
            .iter()
            .any(|r| &r.lease == lease && &r.request == request)
        {
            return Ok(());
        }
        if self.state.sessions.child_history.readers.len() >= 256 {
            return Err(BackendError::new(
                ErrorCode::Backpressure,
                "child readers are full",
            ));
        }
        self.state.sessions.child_history.readers.push(Reader {
            lease: lease.clone(),
            request: request.clone(),
            deadline: Instant::now() + Duration::from_secs(12),
            received: false,
        });
        Ok(())
    }
    pub(in crate::backend) fn withdraw_child_reader(
        &mut self,
        lease: &RuntimeLease,
        request_id: &str,
    ) {
        self.state
            .sessions
            .child_history
            .readers
            .retain(|r| &r.lease != lease || r.request.request_id() != request_id);
        let active = std::mem::take(&mut self.state.sessions.child_history.active);
        for pending in active {
            if &pending.lease != lease || pending.request.request_id() != request_id {
                self.state.sessions.child_history.active.push(pending);
                continue;
            }
            if let Some(batch) = pending.batch {
                let retained = &mut self.state.sessions.child_history.retained;
                let target = pending.request.target();
                let bytes = retained_bytes(&batch);
                retain_child_batch(
                    retained,
                    RetainedBatch {
                        lease: pending.lease,
                        target,
                        path: pending.path,
                        session: pending.session,
                        execution_leaf: pending.execution_leaf,
                        batch,
                        bytes,
                    },
                    MAX_RETAINED_BYTES,
                );
            }
            // Dropping Pending always closes the old watcher and revokes its serial.
        }
    }
    pub(in crate::backend) fn admit_child_reply(&mut self, event: &AgentEnvelope) -> bool {
        use morino_domain::session::subagents::{SubagentEvent, observation::ObservationEvent};
        let AgentEvent::Session(pi) = &event.kind else {
            return true;
        };
        let SessionEvent::Subagents(subagent) = pi else {
            return true;
        };
        let matches = |request: &SubagentInspectionRequest| match (request, subagent) {
            (
                SubagentInspectionRequest::Observation(r),
                SubagentEvent::Observation(ObservationEvent::Inspection(Some(i))),
            ) => r.matches(&i.reply),
            _ => false,
        };
        if !matches!(
            subagent,
            SubagentEvent::Observation(ObservationEvent::Inspection(Some(_)))
        ) {
            return true;
        }
        let current = self.state.services.runtime.lease(&event.session_id);
        if let Some(reader) = self
            .state
            .sessions
            .child_history
            .readers
            .iter_mut()
            .find(|r| {
                Some(&r.lease) == current.as_ref()
                    && r.lease.generation == event.generation
                    && matches(&r.request)
            })
        {
            reader.received = true;
            true
        } else {
            false
        }
    }
    pub(in crate::backend) fn tick_child_history(&mut self, changed: &mut Vec<SessionId>) {
        self.state.sessions.child_history.retained.retain(|r| {
            self.state
                .services
                .runtime
                .lease(&r.lease.session.session)
                .as_ref()
                == Some(&r.lease)
        });
        self.state.sessions.child_history.readers.retain(|r| {
            if self
                .state
                .services
                .runtime
                .lease(&r.lease.session.session)
                .as_ref()
                != Some(&r.lease)
            {
                return false;
            }
            if !r.received {
                return Instant::now() < r.deadline;
            }
            self.state
                .sessions
                .sessions
                .get(&r.lease.session.session)
                .is_some_and(|s| {
                    let c = s.conversation();
                    match &r.request {
                        SubagentInspectionRequest::Observation(q) => c
                            .subagent_observation
                            .inspections
                            .iter()
                            .any(|i| q.matches(&i.reply)),
                    }
                })
        });
        // Capture every retained inspection; exact requests keep overlapping windows independent.
        let mut candidates = Vec::new();
        for (owner, resource) in &self.state.sessions.sessions {
            let Some(lease) = self.state.services.runtime.lease(owner) else {
                continue;
            };
            let conversation = resource.conversation();
            for inspection in &conversation.subagent_observation.inspections {
                let Some(source) = inspection
                    .reply
                    .history
                    .as_ref()
                    .and_then(|history| history.locator.as_ref())
                else {
                    continue;
                };
                let request = ObservationInspectRequest {
                    request_id: inspection.reply.request_id.clone(),
                    target: inspection.reply.target.clone(),
                    limit: 100,
                };
                candidates.push(Candidate {
                    owner: owner.clone(),
                    lease: lease.clone(),
                    request: SubagentInspectionRequest::Observation(request),
                    source: inspection.source.clone(),
                    execution_leaf: inspection
                        .reply
                        .history
                        .as_ref()
                        .and_then(|h| h.execution_leaf_id.clone()),
                    path: source.path.clone(),
                    session: source.session.clone(),
                    producer_error: inspection
                        .reply
                        .history
                        .as_ref()
                        .and_then(|history| history.error.clone()),
                });
            }
        }
        candidates.retain(|c| {
            self.validate_child_inspection(&c.lease, &c.request).is_ok()
                && self.state.sessions.child_history.readers.iter().any(|r| {
                    r.lease == c.lease
                        && r.request.request_id() == c.request.request_id()
                        && r.request.target() == c.request.target()
                })
        });
        // A refresh of the same target can use its last successful full batch while loading.
        for c in &candidates {
            if let Some(pending) = self
                .state
                .sessions
                .child_history
                .active
                .iter_mut()
                .find(|p| c.matches(p))
            {
                pending.source = c.source.clone();
                pending.producer_error = c.producer_error.clone();
                continue;
            }
            let batch = self
                .state
                .sessions
                .child_history
                .active
                .iter()
                .find(|p| {
                    p.owner == c.owner
                        && p.lease == c.lease
                        && p.path == c.path
                        && p.session == c.session
                        && p.execution_leaf == c.execution_leaf
                        && p.request.target() == c.request.target()
                })
                .and_then(|p| p.batch.clone())
                .or_else(|| {
                    self.state
                        .sessions
                        .child_history
                        .retained
                        .iter()
                        .rev()
                        .find(|r| {
                            r.lease == c.lease
                                && r.target == c.request.target()
                                && r.path == c.path
                                && r.session == c.session
                                && r.execution_leaf == c.execution_leaf
                        })
                        .map(|r| r.batch.clone())
                });
            self.state.sessions.child_history.serial += 1;
            self.state.sessions.child_history.active.push(Pending {
                owner: c.owner.clone(),
                serial: self.state.sessions.child_history.serial,
                source: c.source.clone(),
                lease: c.lease.clone(),
                request: c.request.clone(),
                path: c.path.clone(),
                session: c.session.clone(),
                execution_leaf: c.execution_leaf.clone(),
                batch,
                watch: HistoryWatch::new(&c.path),
                read_error: None,
                producer_error: c.producer_error.clone(),
            });
        }
        self.state
            .sessions
            .child_history
            .active
            .retain(|p| candidates.iter().any(|c| c.matches(p)));
        while let Ok(loaded) = self.state.sessions.child_history.rx.try_recv() {
            let Some(p) = self
                .state
                .sessions
                .child_history
                .active
                .iter_mut()
                .find(|p| p.serial == loaded.serial)
            else {
                continue;
            };
            p.complete(loaded.result);
        }
        for p in &mut self.state.sessions.child_history.active {
            let conversation = self
                .state
                .sessions
                .sessions
                .get_mut(&p.owner)
                .unwrap()
                .conversation_mut();
            let inspection = match &p.request {
                SubagentInspectionRequest::Observation(request) => conversation
                    .subagent_observation
                    .inspections
                    .iter_mut()
                    .find(|i| request.matches(&i.reply) && i.source == p.source)
                    .map(|i| (&mut i.history, &mut i.reply.history)),
            };
            if let Some((history, evidence)) = inspection
                && p.project(history, evidence)
            {
                changed.push(p.owner.clone());
            }
            if !p.watch.begin_read() {
                continue;
            }
            let Some(root) = p.path.parent().map(Path::to_path_buf) else {
                continue;
            };
            let (path, session, serial) = (p.path.clone(), p.session.clone(), p.serial);
            let workspace = p.lease.session.workspace.workspace.clone();
            let execution_leaf = p.execution_leaf.clone();
            let tx = self.state.sessions.child_history.tx.clone();
            let catalog = match self.state.services.runtime.session_catalog(&p.owner) {
                Ok(catalog) => catalog,
                Err(error) => {
                    let _ = tx.send(Loaded {
                        serial,
                        result: Err(error.to_string()),
                    });
                    continue;
                }
            };
            self.state
                .services
                .runtime
                .opening_workers()
                .spawn(Box::new(move || {
                    let result = read_child(
                        catalog.as_ref(),
                        &root,
                        &workspace,
                        &path,
                        &session,
                        execution_leaf.as_deref(),
                    );
                    let _ = tx.send(Loaded { serial, result });
                }));
        }
    }
}
#[cfg(test)]
mod tests;
