//! The crossing between the UI thread and the worker that owns the session
//! controllers.
//!
//! [`SessionMailbox`] is the UI half: it implements [`SessionPort`] and only
//! queues. [`SessionInbox`] is the worker half: each frame it applies the
//! latest edit per draft slot, dispatches admitted intents against the current
//! observation and projects only source- or locally-dirty session views,
//! returning the exact rebuilt keys. Only nonblocking
//! channels, atomics and short locks cross; no lock spans I/O or draft
//! publication, and a stale intent is never retargeted into a new connection.
//!
//! The worker supplies what only it knows — the connection's request fence,
//! the published model's request, the observed Backend, the observing
//! controller, the snapshot cache and the registry project of a workspace —
//! and publishes the inbox's [`Watermarks`] with its model. App-level errors
//! come back as [`Outcome::error`]; session feedback stays on the session.
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    time::Instant,
};

use octarium_api::{
    BackendHandle, ErrorCode, ServiceId, SessionKey, WorkspaceKey,
    snapshots::{SessionSnapshot, ViewportSource},
};
use octarium_domain::{session::DraftMode, workspace::ProjectId};
use octarium_logging::Logger;
use octarium_sync::PoisonExt;
use octarium_ui_message::navigation::{
    MAX_VIEWPORT_ROWS, Navigation, NavigationIntent, ViewportSample,
};

use super::{
    AgentIntent, CreatedSession, DecisionIntent, DiscoveryIntent, ImportAttachments, QueueIntent,
    RemoveAttachment, SendIntent, SessionController, SessionHandle, SettingsSubmission, StopIntent,
    details::DemandSlot, history::HistoryPager,
};
use crate::subagents::view_model::InspectionIntent;
use crate::{
    composer::{
        edits::EditAck,
        port::{CompositionPin, SessionPort},
    },
    reading::row::SessionRow,
    reading::viewport_cache,
};

/// Commands dispatched per frame, and the channel's capacity.
const COMMANDS: usize = 16;
/// Success acknowledgments the UI may leave undrained before edits wait.
const ACKS: usize = 64;
/// Passive samples are lossy and cannot consume business command capacity.
const VIEWPORTS: usize = 128;
type PendingViewports = Arc<Mutex<HashMap<SessionKey, (u64, NavigationIntent)>>>;

#[cfg(test)]
mod tests;

type CompositionPins = Arc<Mutex<HashMap<SessionKey, usize>>>;

struct Edit {
    key: SessionKey,
    slot: DraftMode,
    binding: u64,
    restoration: u64,
    text: String,
    version: u64,
}

impl Edit {
    fn same_slot(&self, other: &Self) -> bool {
        self.key == other.key && self.slot == other.slot && self.binding == other.binding
    }
}

enum Command {
    Focus(u64, SessionKey),
    Restore(u64, ServiceId, SessionKey),
    NewAgentSession(u64, Box<AgentIntent>),
    SessionSettings(u64, Box<SettingsSubmission>),
    RemoveAttachment(RemoveAttachment),
    ImportAttachments(ImportAttachments),
    Send(u64, SendIntent),
    Decide(u64, DecisionIntent),
    StopWork(u64, StopIntent),
    ChangeQueueItem(u64, QueueIntent),
    DiscoverCommands(u64, DiscoveryIntent),
    Bound(u64, SessionKey, u64, u64),
    InspectChild(u64, InspectionIntent),
    LoadOlder(
        u64,
        SessionKey,
        Option<NavigationIntent>,
        super::history::HistoryRequest,
    ),
    NavigateMessages(u64, SessionKey, NavigationIntent),
}

impl Command {
    /// The row whose controller views a command can change.
    fn key(&self) -> &SessionKey {
        match self {
            Command::Focus(_, key) | Command::Restore(_, _, key) | Command::Bound(_, key, _, _) => {
                key
            }
            Command::NewAgentSession(_, intent) => &intent.target.session,
            Command::SessionSettings(_, intent) => &intent.target.session,
            Command::RemoveAttachment(intent) => &intent.key,
            Command::ImportAttachments(intent) => &intent.key,
            Command::Send(_, intent) => &intent.key,
            Command::Decide(_, intent) => &intent.target.session,
            Command::StopWork(_, intent) => &intent.target.lease.session,
            Command::ChangeQueueItem(_, intent) => &intent.target.lease.session,
            Command::DiscoverCommands(_, intent) => &intent.target.session,
            Command::InspectChild(_, intent) => &intent.scope.lease.session,
            Command::LoadOlder(_, key, _, _) | Command::NavigateMessages(_, key, _) => key,
        }
    }
}

/// Processing watermarks of the composer's admitted submissions, published
/// with the worker's model. A watermark says the worker processed a click,
/// including a refusal after navigation or EOF; it is never a delivery,
/// approval or creation receipt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Watermarks {
    pub send: u64,
    pub permission: u64,
    pub stop: u64,
    pub queue: u64,
    pub agent: u64,
    pub settings: u64,
}

/// One mailbox pair. The mailbox stays on the UI thread; the inbox moves to
/// the worker.
pub fn channel() -> (SessionMailbox, SessionInbox) {
    let (mailbox, init) = channel_init();
    (mailbox, init.into_inbox())
}

/// The worker half before materialization. Projection state is intentionally
/// absent: construct it on the worker thread so the init value stays `Send`.
pub struct SessionInboxInit {
    edits: Arc<Mutex<Vec<Edit>>>,
    applied: Arc<Mutex<Vec<EditAck>>>,
    created: Arc<Mutex<Vec<CreatedSession>>>,
    composing: CompositionPins,
    commands: Receiver<Command>,
    creations: Receiver<CreateSession>,
    viewports: PendingViewports,
    restore_queued: Arc<Mutex<HashMap<SessionKey, (u64, ServiceId)>>>,
    logger: Option<Logger>,
    wake: Option<octarium_api::Wake>,
}

const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<SessionInboxInit>();
};

impl SessionInboxInit {
    /// Attach the installed diagnostics logger before the inbox moves to the
    /// worker thread.
    pub fn with_logger(mut self, logger: Logger) -> Self {
        self.logger = Some(logger);
        self
    }

    /// Notify the worker loop when an asynchronous history query completes.
    pub fn with_wake(mut self, wake: octarium_api::Wake) -> Self {
        self.wake = Some(wake);
        self
    }

    pub fn into_inbox(self) -> SessionInbox {
        SessionInbox {
            edits: self.edits,
            applied: self.applied,
            retained: Vec::new(),
            created: self.created,
            composing: self.composing,
            commands: self.commands,
            creations: self.creations,
            viewports: self.viewports,
            watermarks: Watermarks::default(),
            dirty: HashSet::new(),
            all_dirty: false,
            restored: HashMap::new(),
            restore_queued: self.restore_queued,
            history: HistoryPager::default()
                .with_logger(self.logger)
                .with_wake(self.wake),
            reading_details: HashMap::new(),
            detail_sources: HashMap::new(),
        }
    }
}

/// Creates the UI half and an inert worker half. Use this when the inbox will
/// be materialized on another thread.
pub fn channel_init() -> (SessionMailbox, SessionInboxInit) {
    let edits = Arc::new(Mutex::new(Vec::new()));
    let applied = Arc::new(Mutex::new(Vec::new()));
    let created = Arc::new(Mutex::new(Vec::new()));
    let composing = CompositionPins::default();
    let (commands, received) = mpsc::sync_channel(COMMANDS);
    let (creations, creation_intents) = mpsc::sync_channel(1);
    let viewports = PendingViewports::default();
    let restore_queued = Arc::new(Mutex::new(HashMap::new()));
    (
        SessionMailbox {
            closed: AtomicBool::new(false),
            edits: edits.clone(),
            applied: applied.clone(),
            sequence: AtomicU64::new(0),
            created: created.clone(),
            composing: composing.clone(),
            commands,
            creations,
            creation_sequence: Mutex::new(0),
            viewports: viewports.clone(),
            restore_queued: restore_queued.clone(),
        },
        SessionInboxInit {
            edits,
            applied,
            created,
            composing,
            commands: received,
            creations: creation_intents,
            viewports,
            restore_queued,
            logger: None,
            wake: None,
        },
    )
}

/// The UI half. Every method only queues; outcomes return through the
/// published model, EditAcks and created-session receipts.
pub struct SessionMailbox {
    closed: AtomicBool,
    edits: Arc<Mutex<Vec<Edit>>>,
    applied: Arc<Mutex<Vec<EditAck>>>,
    sequence: AtomicU64,
    created: Arc<Mutex<Vec<CreatedSession>>>,
    composing: CompositionPins,
    commands: SyncSender<Command>,
    creations: SyncSender<CreateSession>,
    creation_sequence: Mutex<u64>,
    viewports: PendingViewports,
    restore_queued: Arc<Mutex<HashMap<SessionKey, (u64, ServiceId)>>>,
}

impl SessionMailbox {
    /// Submit to the dedicated creation slot and return its publication sequence.
    pub fn try_create(
        &self,
        workspace: WorkspaceKey,
        first: Option<super::creation::FirstSession>,
    ) -> Result<u64, String> {
        if self.closed.load(Ordering::Acquire) {
            return Err("The connection worker has stopped".into());
        }
        let busy = || "A session is already being created; try again shortly".to_owned();
        let mut sequence = self.creation_sequence.try_lock().map_err(|_| busy())?;
        let submission = sequence
            .checked_add(1)
            .ok_or("Session creation sequence exhausted")?;
        self.creations
            .try_send(CreateSession {
                workspace,
                submission,
                first,
            })
            .map_err(|_| busy())?;
        *sequence = submission;
        Ok(submission)
    }

    /// The worker is stopping: later edits are refused so the editor keeps
    /// its text. Already queued intents are still processed.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// Hydrate and focus a selected session.
    pub fn focus(&self, request: u64, key: SessionKey) -> Result<(), String> {
        self.commands
            .try_send(Command::Focus(request, key))
            .map_err(|_| "Session worker is busy; select again".into())
    }

    /// Re-admit a saved logical tab after workspace/service replacement.
    /// The original Open receipt stays with the composer, never with the UI.
    pub fn restore(&self, request: u64, service: ServiceId, key: SessionKey) -> Result<(), String> {
        let mut queued = self
            .restore_queued
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if queued.get(&key) == Some(&(request, service.clone())) {
            return Ok(());
        }
        self.commands
            .try_send(Command::Restore(request, service.clone(), key.clone()))
            .map_err(|_| "Session worker is busy; restoration deferred".to_owned())?;
        queued.insert(key, (request, service));
        Ok(())
    }

    /// Request the next older saved-history page for a retained session. The
    /// first request opens the frozen tail; later requests continue its
    /// service-issued cursor. Outcomes arrive through the published row.
    /// `intent` folds the follow pause into the same admission, so a load that
    /// takes the final slot is never followed by a refused second send.
    pub fn load_older(
        &self,
        request: u64,
        key: SessionKey,
        intent: Option<NavigationIntent>,
    ) -> Result<(), ErrorCode> {
        self.request_history(request, key, intent, false)
    }

    pub fn request_history(
        &self,
        request: u64,
        key: SessionKey,
        intent: Option<NavigationIntent>,
        reload_tail: bool,
    ) -> Result<(), ErrorCode> {
        self.request_history_direction(
            request,
            key,
            intent,
            if reload_tail {
                super::history::HistoryRequest::Tail
            } else {
                super::history::HistoryRequest::Older
            },
        )
    }

    pub fn request_history_direction(
        &self,
        request: u64,
        key: SessionKey,
        intent: Option<NavigationIntent>,
        direction: super::history::HistoryRequest,
    ) -> Result<(), ErrorCode> {
        self.commands
            .try_send(Command::LoadOlder(request, key, intent, direction))
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => ErrorCode::QueueFull,
                mpsc::TrySendError::Disconnected(_) => ErrorCode::Closed,
            })
    }

    /// Explicit follow/jump requests enter the command FIFO; viewport samples
    /// only replace a pending measurement for the same reading.
    pub fn navigate_messages(
        &self,
        request: u64,
        key: SessionKey,
        intent: NavigationIntent,
    ) -> Result<(), String> {
        if let Navigation::Viewport { sample, .. } = &intent.action {
            if !self.closed.load(Ordering::Acquire)
                && !sample.visible.is_empty()
                && sample.visible.len() <= MAX_VIEWPORT_ROWS
                && let Ok(mut pending) = self.viewports.try_lock()
            {
                if let Some((old_request, old)) = pending.get_mut(&key) {
                    if (request, intent.sequence) > (*old_request, old.sequence) {
                        *old_request = request;
                        *old = intent;
                    }
                } else if pending.len() < VIEWPORTS {
                    pending.insert(key, (request, intent));
                }
            }
            return Ok(());
        }
        self.commands
            .try_send(Command::NavigateMessages(request, key, intent))
            .map_err(|_| "Message navigation mailbox is full or closed".into())
    }

    /// One exact child Inspect/Refresh; its original is retained by the
    /// controller's inspection custody.
    pub fn inspect_child(&self, request: u64, intent: InspectionIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::InspectChild(request, intent))
            .map_err(|_| "Inspection mailbox is full or closed; no request queued.".into())
    }

    /// Created-session receipts, independent of model publication.
    pub fn take_created(&self) -> Vec<CreatedSession> {
        self.created
            .try_lock()
            .map(|mut results| std::mem::take(&mut *results))
            .unwrap_or_default()
    }
}

impl SessionPort for SessionMailbox {
    fn edit(
        &self,
        key: SessionKey,
        slot: DraftMode,
        binding: u64,
        restoration: u64,
        text: String,
    ) -> Result<u64, String> {
        if self.closed.load(Ordering::Acquire) {
            return Err("Draft worker has stopped; keep the editor text before closing".into());
        }
        let mut edits = self
            .edits
            .try_lock()
            .map_err(|_| "Draft mailbox is busy; the editor will retry this edit")?;
        let version = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let edit = Edit {
            key,
            slot,
            binding,
            restoration,
            text,
            version,
        };
        if let Some(previous) = edits.iter_mut().find(|previous| previous.same_slot(&edit)) {
            *previous = edit;
        } else {
            edits.push(edit);
        }
        Ok(version)
    }

    fn take_applied_edits(&self) -> Vec<EditAck> {
        self.applied
            .try_lock()
            .map(|mut acks| std::mem::take(&mut *acks))
            .unwrap_or_default()
    }

    fn acknowledge_binding(
        &self,
        request: u64,
        key: SessionKey,
        binding: u64,
        restoration: u64,
    ) -> Result<(), String> {
        self.commands
            .try_send(Command::Bound(request, key, binding, restoration))
            .map_err(|_| "Native binding acknowledgment is pending; the worker will retry".into())
    }

    fn pin_composition(&self, key: &SessionKey) -> Option<CompositionPin> {
        let pins = Arc::clone(&self.composing);
        let key = key.clone();
        *pins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key.clone())
            .or_default() += 1;
        Some(CompositionPin(Some(Box::new(move || {
            let mut pins = pins.lock().unwrap_or_else(|e| e.into_inner());
            if let std::collections::hash_map::Entry::Occupied(mut entry) = pins.entry(key) {
                *entry.get_mut() -= 1;
                if *entry.get() == 0 {
                    entry.remove();
                }
            }
        }))))
    }

    fn send(&self, request: u64, intent: SendIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::Send(request, intent))
            .map_err(|_| "Delivery was not queued; review the draft and try again".into())
    }

    fn change_queue_item(&self, request: u64, intent: QueueIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::ChangeQueueItem(request, intent))
            .map_err(|_| "Queue action was not admitted; try again".into())
    }

    fn stop_work(&self, request: u64, intent: StopIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::StopWork(request, intent))
            .map_err(|_| "Stop was not queued; no runtime command was submitted.".into())
    }

    fn import_attachments(&self, intent: ImportAttachments) -> Result<(), String> {
        if self.closed.load(Ordering::Acquire) {
            return Err("Attachment worker has stopped".into());
        }
        self.commands
            .try_send(Command::ImportAttachments(intent))
            .map_err(|_| "Attachment import was not queued; try again".into())
    }

    fn remove_attachment(&self, intent: RemoveAttachment) -> Result<(), String> {
        self.commands
            .try_send(Command::RemoveAttachment(intent))
            .map_err(|_| "Attachment removal was not queued; try again".into())
    }

    fn discover_commands(&self, request: u64, intent: DiscoveryIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::DiscoverCommands(request, intent))
            .map_err(|_| "Command discovery mailbox is full or closed".to_owned())
    }

    fn decide(&self, request: u64, intent: DecisionIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::Decide(request, intent))
            .map_err(|_| {
                "Permission response admission is busy or closed. No decision was submitted.".into()
            })
    }

    fn new_agent_session(&self, request: u64, intent: AgentIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::NewAgentSession(request, Box::new(intent)))
            .map_err(|_| "New agent session was not queued; try again".into())
    }

    fn session_settings(&self, intent: SettingsSubmission) -> Result<(), String> {
        self.commands
            .try_send(Command::SessionSettings(
                intent.target.connection,
                Box::new(intent),
            ))
            .map_err(|_| "Settings were not queued; try again".into())
    }
}

/// What the worker supplies for one dispatch pass.
pub struct Admission<'a> {
    /// The connection's current request fence.
    pub request: u64,
    /// The request of the model the worker last published.
    pub published: u64,
    /// The observed workspace's Backend; absent while no observation is held.
    pub backend: Option<&'a BackendHandle>,
    /// The observing controller, which answers permission decisions.
    pub owner: Option<&'a mut SessionController>,
    pub snapshots: &'a HashMap<SessionKey, Arc<SessionSnapshot>>,
    /// The registry project a workspace belongs to.
    pub project: &'a dyn Fn(&WorkspaceKey) -> Option<ProjectId>,
}

/// The scope rows are projected under.
pub struct Projection<'a> {
    /// The published model's request.
    pub request: u64,
    pub service: Option<&'a ServiceId>,
    /// The observing controller, which owns permission views.
    pub owner: Option<&'a SessionController>,
    pub snapshots: &'a HashMap<SessionKey, Arc<SessionSnapshot>>,
    pub project: &'a dyn Fn(&WorkspaceKey) -> Option<ProjectId>,
    /// Source-published dirty keys; controller-local keys are accumulated by
    /// the inbox and merged in `project`.
    pub dirty: &'a HashSet<SessionKey>,
    /// A connection/scope replacement invalidates every retained view.
    pub all: bool,
}

/// One pass's effect on the App model.
#[derive(Debug, Default)]
pub struct Outcome {
    pub changed: bool,
    /// The last App-level error of the pass, if any.
    pub error: Option<String>,
}

impl Outcome {
    fn fail(&mut self, error: String) {
        self.error = Some(error);
    }
}

/// The worker half.
pub use super::history::{HistoryRequest, PagingView};

pub struct SessionInbox {
    edits: Arc<Mutex<Vec<Edit>>>,
    applied: Arc<Mutex<Vec<EditAck>>>,
    retained: Vec<Edit>,
    created: Arc<Mutex<Vec<CreatedSession>>>,
    composing: CompositionPins,
    commands: Receiver<Command>,
    creations: Receiver<CreateSession>,
    viewports: PendingViewports,
    watermarks: Watermarks,
    /// Local edits, ACKs and receipts that changed a row's controller views
    /// since the last projection. Source keys arrive through `Projection`.
    dirty: HashSet<SessionKey>,
    all_dirty: bool,
    // One automatic attempt per session per full service identity, including
    // failures. Normal explicit Focus remains the user's retry path.
    restored: HashMap<SessionKey, ServiceId>,
    restore_queued: Arc<Mutex<HashMap<SessionKey, (u64, ServiceId)>>>,
    history: super::history::HistoryPager,
    // Aggregate snapshots authorize commands, but never supply reading or inspection evidence.
    reading_details: HashMap<SessionKey, Arc<SessionSnapshot>>,
    detail_sources: HashMap<SessionKey, ViewportSource>,
}

pub struct CreateSession {
    pub workspace: WorkspaceKey,
    pub submission: u64,
    pub first: Option<super::creation::FirstSession>,
}

impl SessionInbox {
    pub fn take_creation(&self) -> Option<CreateSession> {
        self.creations.try_recv().ok()
    }

    /// Re-admit a selected saved tab under the worker's current workspace
    /// observation. Acquisition and dock reconciliation share one attempt per
    /// service and the same composer-owned Open receipt.
    pub(super) fn restore_session(
        &mut self,
        session: &mut SessionHandle,
        admission: &Admission<'_>,
        request: u64,
        service: &ServiceId,
        key: SessionKey,
    ) -> Result<bool, String> {
        let Some(backend) = admission.backend.filter(|backend| {
            request == admission.request
                && request == admission.published
                && backend.identity() == *service
        }) else {
            return Ok(false);
        };
        if self.restored.get(&key) == Some(service)
            || admission.snapshots.contains_key(&key)
            || (admission.project)(&key.workspace).is_none()
        {
            return Ok(false);
        }
        self.restored.insert(key.clone(), service.clone());
        session.focus(backend, &key)?;
        Ok(true)
    }

    pub fn update_detail_reading(
        &mut self,
        key: SessionKey,
        detail: Option<Arc<SessionSnapshot>>,
    ) -> bool {
        self.update_detail_with_viewport_source(key, detail, None)
    }

    /// Install a stamp only with the admitted detail snapshot it names.
    pub fn update_detail_with_viewport_source(
        &mut self,
        key: SessionKey,
        detail: Option<Arc<SessionSnapshot>>,
        source: Option<ViewportSource>,
    ) -> bool {
        let readings = &mut self.reading_details;
        let changed = match detail {
            Some(detail) if detail.key == key => {
                if readings
                    .get(&key)
                    .is_some_and(|old| Arc::ptr_eq(old, &detail))
                    && self.detail_sources.get(&key) == source.as_ref()
                {
                    return false;
                }
                self.history.fence_source(&detail);
                self.history.fence_read(&detail);
                if let Some(previous) = readings.get(&key) {
                    if previous.generation != detail.generation
                        || previous.summary.session_file != detail.summary.session_file
                        || previous.opening.as_ref().map(|opening| opening.incarnation)
                            != detail.opening.as_ref().map(|opening| opening.incarnation)
                    {
                        self.history.refresh_detail_source(&key);
                    } else if previous.transcript.sources != detail.transcript.sources
                        || previous.reading_window != detail.reading_window
                    {
                        self.history.invalidate_viewport(&key);
                    }
                } else {
                    self.history.refresh_detail_source(&key);
                }
                if let Some(source) = source {
                    self.detail_sources.insert(key.clone(), source);
                } else {
                    self.detail_sources.remove(&key);
                }
                readings.insert(key.clone(), detail);
                true
            }
            Some(_) => false,
            None => {
                self.viewports.lock_or_recover().remove(&key);
                self.history.park(&key);
                self.detail_sources.remove(&key);
                readings.remove(&key).is_some()
            }
        };
        if changed {
            self.dirty.insert(key);
        }
        changed
    }

    /// Revoke both live input and the former display identity for a removed source.
    pub fn forget_detail_reading(&mut self, key: &SessionKey) {
        self.update_detail_reading(key.clone(), None);
        self.history.forget(key);
        self.dirty.insert(key.clone());
    }

    pub fn clear_detail_readings(&mut self) {
        self.viewports.lock_or_recover().clear();
        self.detail_sources.clear();
        self.dirty
            .extend(self.reading_details.drain().map(|(key, _)| key));
        self.history.retain(&HashSet::new());
    }

    pub fn poll_inspections(
        &self,
        session: &mut SessionHandle,
        request: u64,
        service: Option<&ServiceId>,
        aggregate: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> bool {
        session.poll_inspections(request, service, aggregate, &self.reading_details)
    }

    pub fn initial_history_loading(&self, key: &SessionKey) -> bool {
        self.reading_details
            .get(key)
            .and_then(|detail| detail.opening.as_ref())
            .is_some_and(|opening| opening.history_loading)
    }

    pub fn reading_available(&self, key: &SessionKey) -> bool {
        self.reading_details.contains_key(key)
    }

    /// A retained native editor holds this session’s draft.
    pub fn composing(&self, key: &SessionKey) -> bool {
        self.composing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(key)
    }

    /// Protect only the target session from rebinding and restoration.
    pub fn pinned(&self, key: &SessionKey) -> bool {
        self.composing(key) || self.retained.iter().any(|edit| &edit.key == key)
    }

    /// No edit is waiting to be applied.
    pub fn settled(&self) -> bool {
        self.retained.is_empty()
    }

    pub fn watermarks(&self) -> Watermarks {
        self.watermarks
    }

    /// Mark one row whose controller-owned view state changed locally.
    pub fn mark_dirty(&mut self, key: SessionKey) {
        self.dirty.insert(key);
    }

    /// Mark every row; used when a global tick cannot attribute a receipt.
    pub fn mark_all_dirty(&mut self) {
        self.all_dirty = true;
    }

    /// Apply the latest edit per draft slot. One latest value per slot, not
    /// one queued copy per keystroke while connection I/O is blocked; the
    /// mailbox lock never spans I/O or draft publication.
    pub fn apply_edits(&mut self, session: &mut SessionHandle) -> Outcome {
        let incoming = std::mem::take(&mut *self.edits.lock_or_recover());
        let mut outcome = Outcome {
            changed: !incoming.is_empty(),
            error: None,
        };
        for edit in incoming {
            if let Some(previous) = self
                .retained
                .iter_mut()
                .find(|previous| previous.same_slot(&edit))
            {
                *previous = edit;
            } else {
                self.retained.push(edit);
            }
        }
        for edit in std::mem::take(&mut self.retained) {
            // Reserve bounded success-ACK storage before applying. If the UI
            // has not drained it yet, keep the original edit rather than apply
            // without an observable retirement path. No I/O spans this lock.
            let mut acks = self.applied.lock_or_recover();
            if acks.len() >= ACKS {
                self.retained.push(edit);
                continue;
            }
            let ack = EditAck {
                key: edit.key.clone(),
                slot: edit.slot,
                binding: edit.binding,
                restoration: edit.restoration,
                version: edit.version,
            };
            match session.apply_edit(ack, edit.text.clone()) {
                Ok(ack) => {
                    acks.push(ack);
                    self.dirty.insert(edit.key.clone());
                    outcome.changed = true;
                }
                Err(error) => {
                    outcome.fail(error);
                    self.retained.push(edit);
                }
            }
        }
        outcome
    }

    /// Dispatch up to one frame's admitted intents against the current
    /// observation.
    pub fn dispatch(&mut self, session: &mut SessionHandle, admission: Admission<'_>) -> Outcome {
        self.dispatch_with_visible_viewports(session, admission, |_, _| false)
    }

    /// Process mounted session intents and retain reading positions for this pass's visible readers.
    pub fn dispatch_reading(
        &mut self,
        session: &mut SessionHandle,
        admission: Admission<'_>,
        published_service: Option<&ServiceId>,
        demand_slot: &DemandSlot,
        bookmarks: &mut viewport_cache::Cache,
        viewport_cache: &mut viewport_cache::Cache,
    ) -> Outcome {
        let request = admission.request;
        let outcome =
            self.dispatch_with_visible_viewports(session, admission, |key, measured_at| {
                demand_slot
                    .lock_or_recover()
                    .as_ref()
                    .is_some_and(|demand| {
                        demand.viewport_visible(request, published_service, key, measured_at)
                    })
            });
        let visible = demand_slot
            .lock_or_recover()
            .as_ref()
            .map(|demand| demand.visible_keys(request, published_service))
            .unwrap_or_default();
        for key in visible {
            if let Some((marker, source)) = self.reading_marker(&key) {
                bookmarks.capture(&key, &marker, source);
            }
            // A passive sample of the fallback tail must not erase the old bookmark.
            if let Some((capture, source)) = self.stamped_viewport(&key) {
                viewport_cache.capture(&key, capture, source);
            }
        }
        outcome
    }

    pub fn reconcile_command_discovery(
        &mut self,
        session: &mut SessionHandle,
        request: u64,
        service: Option<&ServiceId>,
        snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> bool {
        let dirty = session.reconcile_discovery(request, service, snapshots);
        let changed = !dirty.is_empty();
        for key in dirty {
            self.mark_dirty(key);
        }
        changed
    }

    pub fn poll_command_discovery(&mut self, session: &mut SessionHandle) -> bool {
        if session.poll_discovery() {
            self.mark_all_dirty();
            return true;
        }
        false
    }

    /// Inspector detail demand can outlive a visible transcript. It is not
    /// permission to accept a pending measurement after that surface hides.
    fn dispatch_with_visible_viewports(
        &mut self,
        session: &mut SessionHandle,
        mut admission: Admission<'_>,
        visible: impl Fn(&SessionKey, Instant) -> bool,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        // Cut the sample batch before draining the FIFO. Earlier pauses land
        // first; a newer jump in this pass fences the sample by sequence.
        let viewports = std::mem::take(&mut *self.viewports.lock_or_recover());
        for _ in 0..COMMANDS {
            let command = match self.commands.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            };
            outcome.changed = true;
            self.observe(session, &command);
            // Local draft custody survives observation replacement/disconnection.
            // Never retarget a captured removal through the current selection.
            if let Command::ImportAttachments(intent) = command {
                if self.composing(&intent.key) {
                    outcome.fail("Attachment import is unavailable during composition".into());
                } else {
                    self.apply_into(session, &mut outcome);
                    let key = intent.key.clone();
                    if let Err(error) = session.import_attachments(
                        intent,
                        admission.snapshots.get(&key).map(AsRef::as_ref),
                        admission.backend.map(|backend| backend.identity()).as_ref(),
                    ) {
                        session.feedback(&key, error.clone());
                        outcome.fail(error);
                    }
                }
                continue;
            }
            if let Command::RemoveAttachment(intent) = command {
                if self.composing(&intent.key) {
                    outcome.fail("Attachment removal is unavailable during composition".into());
                } else {
                    self.apply_into(session, &mut outcome);
                    if let Err(error) = session.remove_attachment(intent) {
                        outcome.fail(error);
                    }
                }
                continue;
            }
            // A queue marker is not an admission receipt. Release it even if
            // the observation is temporarily unavailable, so reconciliation
            // can retry the same request/service after publication catches up.
            if let Command::Restore(request, service, key) = &command {
                let mut queued = self.restore_queued.lock_or_recover();
                if queued.get(key) == Some(&(*request, service.clone())) {
                    queued.remove(key);
                }
            }
            let request = match &command {
                Command::SessionSettings(request, _)
                | Command::NewAgentSession(request, _)
                | Command::Focus(request, _)
                | Command::Restore(request, _, _)
                | Command::Send(request, _)
                | Command::Decide(request, _)
                | Command::StopWork(request, _)
                | Command::ChangeQueueItem(request, _)
                | Command::InspectChild(request, _)
                | Command::LoadOlder(request, _, _, _)
                | Command::NavigateMessages(request, _, _)
                | Command::DiscoverCommands(request, _)
                | Command::Bound(request, _, _, _) => *request,
                Command::RemoveAttachment(_) | Command::ImportAttachments(_) => {
                    unreachable!("handled local mutation")
                }
            };
            let Some(backend) = admission
                .backend
                .filter(|_| request == admission.request && request == admission.published)
            else {
                match command {
                    Command::Send(_, intent) => session.feedback(&intent.key, "Delivery was not submitted because the connection changed. Review the current draft before sending.".into()),
                    Command::ChangeQueueItem(_, _) => outcome.fail("Queue action was not submitted because the connection changed.".into()),
                    Command::StopWork(_, _) => outcome.fail("Stop was not submitted because the connection changed.".into()),
                    Command::Decide(_, _) => outcome.fail("Permission response was not submitted because the connection changed. Review the latest request.".into()),
                    _ => {}
                }
                continue; // A stale UI intent is never retargeted into a new connection.
            };
            self.apply_into(session, &mut outcome);
            let snapshots = admission.snapshots;
            let readings = &self.reading_details;
            match command {
                Command::LoadOlder(request, key, intent, direction) => {
                    let Some(snapshot) = readings.get(&key) else {
                        continue;
                    };
                    let service = backend.identity();
                    // The pager owns the lane's local failure status and its
                    // structured page log. Converting that into an App toast
                    // would duplicate an error the row already publishes.
                    let _ = self
                        .history
                        .request_direction(backend, &service, snapshot, request, direction);
                    // The follow pause rides this admission: the page request
                    // opened the lane, so the pause only lowers its mode. A
                    // Follow action cannot refuse, so it never becomes a
                    // second send that the final slot could reject. Only the
                    // pause form belongs on a load; any other action is a
                    // client sequencing error and must not move state.
                    if let Some(intent) = intent
                        && matches!(intent.action, Navigation::Follow(false))
                    {
                        let _ = self.history.navigate(&key, intent);
                    }
                    self.dirty.insert(key);
                }
                Command::NavigateMessages(_, key, intent) => {
                    let Some(snapshot) = readings.get(&key) else {
                        continue;
                    };
                    let service = backend.identity();
                    if self.history.view(&key).is_none() {
                        let _ = self.history.project(&key, &service, snapshot);
                    }
                    match self.history.navigate(&key, intent) {
                        Ok(true) => {
                            self.dirty.insert(key);
                        }
                        Ok(false) => {}
                        Err(error) => outcome.fail(error.to_string()),
                    }
                }
                Command::Bound(_, key, binding, restoration) => {
                    session.acknowledge_binding(&key, binding, restoration)
                }
                Command::Focus(_, key) if snapshots.contains_key(&key) => {
                    if let Err(error) = session.focus(backend, &key) {
                        outcome.fail(error);
                    }
                }
                Command::Focus(..) => {}
                Command::Restore(_, service, key) => {
                    if let Err(error) =
                        self.restore_session(session, &admission, request, &service, key)
                    {
                        outcome.fail(error);
                    }
                }
                Command::SessionSettings(_, intent) => {
                    if self.composing(&intent.target.session) {
                        outcome.fail("Settings are unavailable during composition".into());
                        continue;
                    }
                    let result = snapshots
                        .get(&intent.target.session)
                        .zip((admission.project)(&intent.target.session.workspace))
                        .ok_or_else(|| {
                            "Settings source session or project is no longer observed".to_owned()
                        })
                        .and_then(|(snapshot, project)| {
                            session.submit_settings(backend, snapshot, request, &project, *intent)
                        });
                    if let Err(error) = result {
                        outcome.fail(error);
                    }
                }
                Command::NewAgentSession(_, intent) => {
                    if self.composing(&intent.target.session) {
                        outcome.fail("New session is unavailable during composition".into());
                        continue;
                    }
                    let result = snapshots
                        .get(&intent.target.session)
                        .zip((admission.project)(&intent.target.session.workspace))
                        .ok_or_else(|| "Source session or project is no longer observed".to_owned())
                        .and_then(|(snapshot, project)| {
                            session.submit_agent(backend, snapshot, request, &project, *intent)
                        });
                    if let Err(error) = result {
                        outcome.fail(error);
                    }
                }
                Command::Send(_, intent) => {
                    if self.composing(&intent.key) {
                        session.feedback(
                            &intent.key,
                            "Delivery was not submitted during native composition".into(),
                        );
                        continue;
                    }
                    let key = intent.key.clone();
                    session.acknowledge_submission(&key, intent.submission);
                    let result = snapshots
                        .get(&key)
                        .ok_or_else(|| "Session is no longer observed".into())
                        .and_then(|snapshot| {
                            let service = backend.identity();
                            let project = (admission.project)(&key.workspace);
                            if session.settings_view(snapshot, Some(&service), request, project.as_ref()).agent_switch_pending {
                                return Err("Wait for the Agent switch before sending. Your draft was kept.".into());
                            }
                            session.send(backend, snapshot, intent)
                        });
                    if let Err(error) = result {
                        session.feedback(&key, error);
                    }
                }
                Command::ChangeQueueItem(_, intent) => {
                    if self.pinned(&intent.target.lease.session) {
                        outcome.fail(
                            "Queue action was not submitted during native composition.".into(),
                        );
                        continue;
                    }
                    let result = snapshots
                        .get(&intent.target.lease.session)
                        .ok_or_else(|| "Queue session is no longer observed".into())
                        .and_then(|snapshot| session.change_queue_item(backend, snapshot, intent));
                    if let Err(error) = result {
                        outcome.fail(error);
                    }
                }
                Command::StopWork(_, intent) => {
                    if self.composing(&intent.target.lease.session) {
                        outcome.fail("Stop was not submitted during native composition.".into());
                        continue;
                    }
                    let result = snapshots
                        .get(&intent.target.lease.session)
                        .ok_or_else(|| "Stop session is no longer observed".into())
                        .and_then(|snapshot| session.stop(backend, snapshot, intent));
                    if let Err(error) = result {
                        outcome.fail(error);
                    }
                }
                Command::InspectChild(_, intent) => {
                    let feedback = intent.clone();
                    let key = intent.scope.lease.session.clone();
                    let result = readings
                        .get(&key)
                        .ok_or_else(|| "Inspection detail is not currently observed".to_owned())
                        .and_then(|snapshot| {
                            session.inspect_child(backend, request, snapshot, intent)
                        });
                    if let Err(error) = result {
                        session.inspection_feedback(feedback, error);
                    }
                }
                Command::DiscoverCommands(_, intent) => {
                    let result = snapshots
                        .get(&intent.target.session)
                        .ok_or_else(|| "Discovery session is no longer observed".into())
                        .and_then(|snapshot| {
                            session.submit_discovery(backend, snapshot, request, intent)
                        });
                    if let Err(error) = result {
                        outcome.fail(error);
                    }
                }
                Command::Decide(_, intent) => {
                    let result = snapshots
                        .get(&intent.target.session)
                        .ok_or_else(|| "Permission session is no longer observed".into())
                        .and_then(|_| {
                            admission
                                .owner
                                .as_deref_mut()
                                .ok_or_else(|| "Permission observation is unavailable".to_owned())?
                                .decide_permission(intent)
                        });
                    if let Err(error) = result {
                        outcome.fail(error);
                    }
                }
                Command::RemoveAttachment(_) | Command::ImportAttachments(_) => {
                    unreachable!("handled local mutation")
                }
            }
        }
        if admission.request == admission.published && admission.backend.is_some() {
            for (key, (request, intent)) in viewports {
                if request == admission.request
                    && self.reading_details.contains_key(&key)
                    && matches!(&intent.action, Navigation::Viewport { measured_at, .. } if visible(&key, *measured_at))
                {
                    // A passive sample never opens a reader, authorizes I/O,
                    // changes the published follow mode or generates feedback.
                    if matches!(self.history.navigate(&key, intent), Ok(true))
                        && let Some(detail) = self.reading_details.get(&key)
                        && let Some(source) = self.detail_sources.get(&key)
                    {
                        self.history.bind_excerpt_source(&key, detail, source);
                    }
                }
            }
        }
        // Navigation above may have canceled a waiting retry, and a command
        // pass is the only clock tick history paging has. Admit due retries
        // last so a JumpLatest in this pass always wins.
        let retried = self.history.advance_retries(
            admission.request,
            admission.published,
            admission.backend,
            &self.reading_details,
        );
        if !retried.is_empty() {
            self.dirty.extend(retried);
            outcome.changed = true;
        }
        outcome
    }

    /// Hand created-session receipts to the UI mailbox.
    pub fn deliver_created(&mut self, session: &mut SessionHandle) -> bool {
        let changed = session.poll_agent_results();
        self.created
            .lock_or_recover()
            .extend(session.take_created());
        if changed {
            self.all_dirty = true;
        }
        changed
    }

    /// Poll completed history queries so an asynchronous page can wake the frame
    /// loop even when no snapshot changed.
    pub fn poll_history(&mut self, generation: u64) -> bool {
        let keys = self.history.pending();
        let mut changed = false;
        for key in keys {
            if self.history.poll_current(&key, generation) {
                self.dirty.insert(key);
                changed = true;
            }
        }
        changed
    }

    /// Apply the presentation locale to saved-history projections.
    pub fn set_history_locale(
        &mut self,
        locale: octarium_domain::settings::locale::SupportedLocale,
    ) -> bool {
        self.history.set_locale(locale)
    }

    /// Verified ancestry join for the row's paged prefix.
    pub fn history_join(
        &self,
        key: &SessionKey,
    ) -> Option<octarium_ui_message::transcripts::HistoryJoin> {
        self.history.join(key)
    }

    /// Paging status for one row, used to publish the service cursor state.
    pub fn history_paging(&self, key: &SessionKey) -> Option<super::history::PagingView> {
        self.history.view(key)
    }

    /// Published navigation anchor/follow state for one reading.
    pub fn history_navigation(
        &self,
        key: &SessionKey,
    ) -> Option<octarium_ui_message::navigation::NavigationView> {
        self.history.navigation(key)
    }

    /// Last accepted visible range for this reading, including while following.
    /// This sample contains projection identities; it is not a saved bookmark.
    pub fn history_viewport(&self, key: &SessionKey) -> Option<&ViewportSample> {
        self.history.viewport(key)
    }

    /// Last measured, locally verified prose candidate. It is not a source
    /// proof for another observation and must not be used as reading authority.
    pub fn captured_viewport(
        &self,
        key: &SessionKey,
    ) -> Option<&octarium_ui_message::transcripts::CapturedViewport> {
        self.history.excerpt(key)
    }

    /// A captured excerpt bound to an exact detail publication. Reuse still
    /// requires a fresh daemon verification; this is not reading authority.
    pub fn stamped_viewport(
        &self,
        key: &SessionKey,
    ) -> Option<(
        &octarium_ui_message::transcripts::CapturedViewport,
        &ViewportSource,
    )> {
        let (excerpt, stamp) = self.history.stamped_excerpt(key)?;
        (self.detail_sources.get(key) == Some(stamp)).then_some((excerpt, stamp))
    }

    pub fn resolve_viewport_anchor(
        &self,
        key: &SessionKey,
        capture: &octarium_ui_message::transcripts::CapturedViewport,
        source: &ViewportSource,
    ) -> Option<octarium_ui_message::navigation::ViewportAnchor> {
        if self.detail_sources.get(key) != Some(source) {
            return None;
        }
        self.history.resolve_viewport_anchor(key, capture)
    }

    pub fn current_reading(
        &self,
        key: &SessionKey,
        service: &ServiceId,
    ) -> Option<(Arc<Vec<octarium_ui_message::rows::TranscriptRow>>, u64)> {
        self.history.parked(key, service)
    }

    /// Resolve against freshly projected rows; this never displays cached text.
    pub fn resume_current_bookmark(
        &mut self,
        key: &SessionKey,
        capture: &octarium_ui_message::transcripts::CapturedViewport,
    ) -> bool {
        self.reading_details
            .get(key)
            .is_some_and(|detail| self.history.resume_if_pristine(key, capture, detail))
    }

    /// Detached bookmark metadata; it may describe paged prose but may never be
    /// used to authorize a preview or mark a message read.
    pub fn reading_marker(
        &self,
        key: &SessionKey,
    ) -> Option<(
        octarium_ui_message::transcripts::CapturedViewport,
        &ViewportSource,
    )> {
        let source = self.detail_sources.get(key)?;
        let sample = self.history.viewport(key)?;
        let capture = self.history.excerpt(key);
        let (anchor, intra, bookmark) = if sample.following {
            (
                octarium_ui_message::transcripts::ProseLocation {
                    entry_id: "".into(),
                    block_index: 0,
                },
                0.,
                None,
            )
        } else {
            // A paused reading must still produce a position marker after the
            // measured excerpt is gone (park, source refresh, or a restart).
            // Fall back to the published navigation anchor and resolve its row
            // to the native entry id, reusing the read-state template for the
            // source fields.
            let latest = self.reading_details.get(key)?.read_state.latest.clone()?;
            let (entry_id, intra) = match capture {
                Some(c) => (c.anchor.entry_id.clone(), c.intra),
                None => {
                    let anchor = self.history.navigation(key)?.anchor?;
                    (
                        self.history.entry_for_row(key, anchor.row)?.into(),
                        anchor.intra,
                    )
                }
            };
            let mut bookmark = latest;
            bookmark.entry_id = entry_id.to_string();
            (
                octarium_ui_message::transcripts::ProseLocation {
                    entry_id,
                    block_index: 0,
                },
                intra,
                Some(bookmark),
            )
        };
        Some((
            octarium_ui_message::transcripts::CapturedViewport {
                rows: Vec::new(),
                anchor,
                intra,
                following: Some(sample.following),
                bookmark,
            },
            source,
        ))
    }

    /// Project source- or locally-dirty rows' session views and return the
    /// exact rebuilt keys. Unchanged rows are neither rebuilt nor cloned.
    pub fn project(
        &mut self,
        session: &SessionHandle,
        rows: &mut [SessionRow],
        projection: Projection<'_>,
    ) -> Vec<SessionKey> {
        let Projection {
            request,
            service,
            owner,
            snapshots,
            project,
            dirty,
            all,
        } = projection;
        let all = all || self.all_dirty;
        for key in self.history.pending() {
            if self.history.poll_current(&key, request) {
                self.dirty.insert(key);
            }
        }
        let mut rebuilt = Vec::new();
        for row in rows.iter_mut() {
            if !all && !dirty.contains(&row.key) && !self.dirty.contains(&row.key) {
                continue;
            }
            rebuilt.push(row.key.clone());
            let Some(snapshot) = snapshots.get(&row.key) else {
                if row.composer.context_usage.is_some() {
                    row.composer.context_usage = None;
                }
                if row.composer.sendable {
                    row.composer.send_context_ready = false;
                    row.composer.sendable = false;
                }
                if row.queue.target.is_some() {
                    row.queue.target = None;
                }
                if row
                    .queue
                    .cards
                    .iter()
                    .any(|card| card.mutable || card.resume || card.priority)
                {
                    for card in &mut row.queue.cards {
                        card.mutable = false;
                        card.resume = false;
                        card.priority = false;
                    }
                }
                continue;
            };
            let project_id = project(&snapshot.key.workspace);
            let subagents = self
                .reading_details
                .get(&row.key)
                .map(|detail| {
                    let mut view = crate::subagents::view_model::project(detail);
                    view.inspection = session.inspection_view(request, service, detail);
                    view
                })
                .unwrap_or_default();
            if row.subagents != subagents {
                row.subagents = subagents;
            }
            let mut composer = session.composer_view(snapshot, service);
            composer.context_usage = service.and_then(|_| {
                crate::reading::context_usage::ContextUsage::project(
                    snapshot,
                    self.reading_details.get(&row.key)?,
                )
            });
            if row.composer != composer {
                row.composer = composer;
            }
            let queue = session.queue_view(snapshot, service);
            if row.queue != queue {
                row.queue = queue;
            }
            if let Some(settings) = session.settings_replacement(
                snapshot,
                service,
                request,
                project_id.as_ref(),
                &row.session_settings,
            ) {
                row.session_settings = Arc::new(settings);
            }
            let agent = session.agent_view(snapshot, service, request, project_id.as_ref());
            if row.agent != agent {
                row.agent = agent;
            }
            let completion = session.completion_view(snapshot, service, request);
            if row.completion != completion {
                row.completion = completion;
            }
            if service.is_some() {
                let stop = session.stop_view(snapshot, service);
                if row.stop != stop {
                    row.stop = stop;
                }
            } else if row.stop.enabled {
                row.stop.enabled = false;
            }
            let recovery_status = session.recovery_status(&row.key);
            if row.recovery_status != recovery_status {
                row.recovery_status = recovery_status;
            }
            self.history.fence_source(snapshot);
            let reading = self.reading_details.get(&row.key);
            let (transcript, namespace) = if let (Some(service), Some(snapshot)) =
                (service, reading)
            {
                self.history
                    .project(&row.key, service, snapshot)
                    .unwrap_or_else(|| self.history.parked(&row.key, service).unwrap_or_default())
            } else {
                service
                    .and_then(|service| self.history.parked(&row.key, service))
                    .unwrap_or_default()
            };
            // A missing reading is not an authoritative empty transcript. Keep
            // the last rendered rows until a real reading or a new row replaces
            // them; otherwise a link or detail-lane close blanks the transcript
            // before the workspace owner can mark the observation stale.
            if !transcript.is_empty() || row.transcript.is_empty() {
                row.transcript = transcript;
                row.reading_namespace = namespace;
            }
            if service.is_some() {
                let permissions = owner
                    .map(|owner| owner.permission_view(&row.key))
                    .unwrap_or_default();
                if row.permissions != permissions {
                    row.permissions = permissions;
                }
            }
        }
        let live = rows
            .iter()
            .map(|row| row.key.clone())
            .collect::<HashSet<_>>();
        self.history.retain(&live);
        self.dirty.clear();
        self.all_dirty = false;
        rebuilt
    }

    /// Record a received click's processing watermark before dispatch, so a
    /// refusal after navigation or EOF still releases its admission latch.
    fn observe(&mut self, session: &mut SessionHandle, command: &Command) {
        self.dirty.insert(command.key().clone());
        match command {
            Command::SessionSettings(_, intent) => {
                self.watermarks.settings = self.watermarks.settings.max(intent.submission);
            }
            Command::NewAgentSession(_, intent) => {
                self.watermarks.agent = self.watermarks.agent.max(intent.submission);
            }
            Command::Send(_, intent) => {
                self.watermarks.send = self.watermarks.send.max(intent.submission);
                session.acknowledge_submission(&intent.key, intent.submission);
            }
            Command::ChangeQueueItem(_, intent) => {
                self.watermarks.queue = self.watermarks.queue.max(intent.submission);
            }
            Command::StopWork(_, intent) => {
                self.watermarks.stop = self.watermarks.stop.max(intent.submission);
            }
            Command::DiscoverCommands(_, intent) => {
                session.acknowledge_discovery(&intent.target.session, intent.submission);
            }
            Command::Decide(_, intent) => {
                // Click processing only, never approval success.
                self.watermarks.permission = self.watermarks.permission.max(intent.submission);
            }
            _ => {}
        }
    }

    fn apply_into(&mut self, session: &mut SessionHandle, outcome: &mut Outcome) {
        let applied = self.apply_edits(session);
        outcome.changed |= applied.changed;
        if let Some(error) = applied.error {
            outcome.fail(error);
        }
    }
}
