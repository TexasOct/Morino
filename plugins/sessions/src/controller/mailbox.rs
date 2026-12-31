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
    collections::{HashMap, HashSet, hash_map::Entry},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    time::Instant,
};

use crate::message::{
    navigation::{
        MAX_VIEWPORT_ROWS, Navigation, NavigationIntent, NavigationView, ViewportAnchor,
        ViewportSample,
    },
    rows::TranscriptRow,
    transcripts::{CapturedViewport, HistoryJoin, ProseLocation},
};
use morino_api::{
    BackendHandle, ErrorCode, ServiceId, SessionKey, Wake, WorkspaceKey,
    snapshots::{SessionSnapshot, ViewportSource},
};
use morino_domain::{session::DraftMode, settings::locale::SupportedLocale, workspace::ProjectId};
use morino_logging::Logger;
use morino_sync::PoisonExt;

use super::{
    AgentIntent, CreatedSession, DecisionIntent, DiscoveryIntent, ExtensionIntent,
    ImportAttachments, QueueIntent, RemoveAttachment, SendIntent, SessionController, SessionHandle,
    SettingsSubmission, StopIntent, creation::FirstSession, details::DemandSlot,
    history::HistoryPager,
};
use crate::{
    composer::{
        edits::EditAck,
        port::{CompositionPin, SessionPort},
    },
    controller::ClearIntent,
    reading::{context_usage::ContextUsage, row::SessionRow, viewport_cache},
    subagents::view_model::{InspectionIntent, SteerIntent},
};

/// Commands dispatched per frame, and the channel's capacity.
const COMMANDS: usize = 16;
/// Success acknowledgments the UI may leave undrained before edits wait.
const ACKS: usize = 64;
/// Passive samples are lossy and cannot consume business command capacity.
const VIEWPORTS: usize = 128;
type PendingViewports = Arc<Mutex<HashMap<SessionKey, (u64, NavigationIntent)>>>;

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
    NewAgentSession(u64, Box<AgentIntent>),
    SessionSettings(u64, Box<SettingsSubmission>),
    RemoveAttachment(RemoveAttachment),
    ImportAttachments(ImportAttachments),
    Send(u64, SendIntent),
    RetryLocalMessage(u64, SessionKey, String),
    EditLocalMessage(SessionKey, String),
    DismissLocalMessage(SessionKey, String),
    QueueMode(u64, SessionKey, DraftMode),
    Decide(u64, DecisionIntent),
    RespondExtension(u64, ExtensionIntent),
    StopWork(u64, StopIntent),
    ClearQueue(u64, ClearIntent),
    ChangeQueueItem(u64, QueueIntent),
    DiscoverCommands(u64, DiscoveryIntent),
    Bound(u64, SessionKey, u64, u64),
    InspectChild(u64, InspectionIntent),
    UninspectChild(u64, SessionKey, crate::window::identity::SubagentSelector),
    SteerChild(u64, SteerIntent),
    LoadOlder(u64, SessionKey, Option<NavigationIntent>, HistoryRequest),
    NavigateMessages(u64, SessionKey, NavigationIntent),
}

impl Command {
    /// The row whose controller views a command can change.
    fn key(&self) -> &SessionKey {
        match self {
            Command::Focus(_, key) | Command::Bound(_, key, _, _) => key,
            Command::NewAgentSession(_, intent) => &intent.target.session,
            Command::SessionSettings(_, intent) => &intent.target.session,
            Command::RemoveAttachment(intent) => &intent.key,
            Command::ImportAttachments(intent) => &intent.key,
            Command::Send(_, intent) => &intent.key,
            Command::RetryLocalMessage(_, key, _)
            | Command::EditLocalMessage(key, _)
            | Command::DismissLocalMessage(key, _) => key,
            Command::QueueMode(_, key, _) => key,
            Command::Decide(_, intent) => &intent.target.session,
            Command::RespondExtension(_, intent) => &intent.target.session,
            Command::StopWork(_, intent) => &intent.target.lease.session,
            Command::ClearQueue(_, intent) => &intent.target.lease.session,
            Command::ChangeQueueItem(_, intent) => &intent.target.lease.session,
            Command::DiscoverCommands(_, intent) => &intent.target.session,
            Command::InspectChild(_, intent) => &intent.scope.lease.session,
            Command::UninspectChild(_, key, _) => key,
            Command::SteerChild(_, intent) => &intent.scope.lease.session,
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
    logger: Option<Logger>,
    wake: Option<Wake>,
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
    pub fn with_wake(mut self, wake: Wake) -> Self {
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
        },
        SessionInboxInit {
            edits,
            applied,
            created,
            composing,
            commands: received,
            creations: creation_intents,
            viewports,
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
}

impl SessionMailbox {
    /// Submit to the dedicated creation slot and return its publication sequence.
    pub fn try_create(
        &self,
        workspace: WorkspaceKey,
        first: Option<FirstSession>,
    ) -> Result<u64, String> {
        self.try_create_with_initial(workspace, first, None)
    }

    /// Submit an initialized session without a first prompt.
    pub fn try_create_initialized(
        &self,
        workspace: WorkspaceKey,
        initial: morino_api::commands::SessionInitialState,
    ) -> Result<u64, String> {
        self.try_create_with_initial(workspace, None, Some(initial))
    }

    fn try_create_with_initial(
        &self,
        workspace: WorkspaceKey,
        first: Option<FirstSession>,
        initial: Option<morino_api::commands::SessionInitialState>,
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
                initial,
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
                HistoryRequest::Tail
            } else {
                HistoryRequest::Older
            },
        )
    }

    pub fn request_history_direction(
        &self,
        request: u64,
        key: SessionKey,
        intent: Option<NavigationIntent>,
        direction: HistoryRequest,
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

    /// Release live-push subscriptions for a closed subagent panel.
    pub fn uninspect_child(
        &self,
        request: u64,
        session: SessionKey,
        selector: crate::window::identity::SubagentSelector,
    ) -> Result<(), String> {
        self.commands
            .try_send(Command::UninspectChild(request, session, selector))
            .map_err(|_| "Inspection mailbox is full or closed; unsubscribe dropped.".into())
    }

    /// One exact child steer or receipt-only status probe; its original is
    /// retained by the controller's steering custody.
    pub fn steer_child(&self, request: u64, intent: SteerIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::SteerChild(request, intent))
            .map_err(|_| "Steering mailbox is full or closed; no request queued.".into())
    }

    /// Manually retry a failed or unknown-outcome local user message.
    pub fn retry_local_message(
        &self,
        request: u64,
        key: SessionKey,
        client_message_id: String,
    ) -> Result<(), String> {
        self.commands
            .try_send(Command::RetryLocalMessage(request, key, client_message_id))
            .map_err(|_| "Retry was not queued; try again".into())
    }

    /// Move a failed or unknown-outcome local user message back into the editor.
    pub fn edit_local_message(
        &self,
        _request: u64,
        key: SessionKey,
        client_message_id: String,
    ) -> Result<(), String> {
        self.commands
            .try_send(Command::EditLocalMessage(key, client_message_id))
            .map_err(|_| "Edit action was not queued; try again".into())
    }

    /// Dismiss a failed or unknown-outcome local user message from the transcript.
    pub fn dismiss_local_message(
        &self,
        _request: u64,
        key: SessionKey,
        client_message_id: String,
    ) -> Result<(), String> {
        self.commands
            .try_send(Command::DismissLocalMessage(key, client_message_id))
            .map_err(|_| "Dismiss action was not queued; try again".into())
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
            if let Entry::Occupied(mut entry) = pins.entry(key) {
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

    fn select_queue_mode(
        &self,
        request: u64,
        key: SessionKey,
        mode: DraftMode,
    ) -> Result<(), String> {
        self.commands
            .try_send(Command::QueueMode(request, key, mode))
            .map_err(|_| "Queue lane selection was not admitted; try again".into())
    }

    fn change_queue_item(&self, request: u64, intent: QueueIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::ChangeQueueItem(request, intent))
            .map_err(|_| "Queue action was not admitted; try again".into())
    }

    fn clear_queue(&self, request: u64, intent: ClearIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::ClearQueue(request, intent))
            .map_err(|_| "Clear queue was not admitted; try again".into())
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

    fn respond_extension(&self, request: u64, intent: ExtensionIntent) -> Result<(), String> {
        self.commands
            .try_send(Command::RespondExtension(request, intent))
            .map_err(|_| {
                "Extension response admission is busy or closed. No response was submitted.".into()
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
    history: HistoryPager,
    // Aggregate snapshots authorize commands, but never supply reading or inspection evidence.
    reading_details: HashMap<SessionKey, Arc<SessionSnapshot>>,
    detail_sources: HashMap<SessionKey, ViewportSource>,
}

pub struct CreateSession {
    pub workspace: WorkspaceKey,
    pub submission: u64,
    pub first: Option<FirstSession>,
    pub initial: Option<morino_api::commands::SessionInitialState>,
}

impl SessionInbox {
    pub fn take_creation(&self) -> Option<CreateSession> {
        self.creations.try_recv().ok()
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

    pub fn poll_steerings(
        &self,
        session: &mut SessionHandle,
        request: u64,
        service: Option<&ServiceId>,
        aggregate: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> bool {
        session.poll_steerings(request, service, aggregate, &self.reading_details)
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

    pub(crate) fn reading_detail(&self, key: &SessionKey) -> Option<&Arc<SessionSnapshot>> {
        self.reading_details.get(key)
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
            if let Command::EditLocalMessage(key, local_id) = command {
                self.apply_into(session, &mut outcome);
                if let Err(error) = session.edit_local_message(&key, &local_id) {
                    outcome.fail(error);
                }
                self.dirty.insert(key);
                continue;
            }
            if let Command::DismissLocalMessage(key, local_id) = command {
                self.apply_into(session, &mut outcome);
                if let Err(error) = session.dismiss_local_message(&key, &local_id) {
                    outcome.fail(error);
                }
                self.dirty.insert(key);
                continue;
            }
            if let Command::UninspectChild(request, key, selector) = command {
                let backend = admission
                    .backend
                    .filter(|_| request == admission.request && request == admission.published);
                if session.uninspect_child(backend, &key, &selector) {
                    self.dirty.insert(key);
                }
                continue;
            }
            let request = match &command {
                Command::SessionSettings(request, _)
                | Command::NewAgentSession(request, _)
                | Command::Focus(request, _)
                | Command::Send(request, _)
                | Command::RetryLocalMessage(request, _, _)
                | Command::QueueMode(request, _, _)
                | Command::Decide(request, _)
                | Command::RespondExtension(request, _)
                | Command::StopWork(request, _)
                | Command::ClearQueue(request, _)
                | Command::ChangeQueueItem(request, _)
                | Command::InspectChild(request, _)
                | Command::SteerChild(request, _)
                | Command::LoadOlder(request, _, _, _)
                | Command::NavigateMessages(request, _, _)
                | Command::DiscoverCommands(request, _)
                | Command::Bound(request, _, _, _) => *request,
                Command::RemoveAttachment(_)
                | Command::ImportAttachments(_)
                | Command::EditLocalMessage(..)
                | Command::DismissLocalMessage(..)
                | Command::UninspectChild(..) => {
                    unreachable!("handled local mutation")
                }
            };
            let Some(backend) = admission
                .backend
                .filter(|_| request == admission.request && request == admission.published)
            else {
                match command {
                    Command::Send(_, intent) => session.feedback(&intent.key, "Delivery was not submitted because the connection changed. Review the current draft before sending.".into()),
                    Command::ChangeQueueItem(_, _) | Command::ClearQueue(_, _) => {
                        outcome.fail(
                            "Queue action was not submitted because the connection changed.".into(),
                        )
                    }
                    Command::StopWork(_, _) => outcome.fail("Stop was not submitted because the connection changed.".into()),
                    Command::Decide(_, _) => outcome.fail("Permission response was not submitted because the connection changed. Review the latest request.".into()),
                    Command::RespondExtension(_, _) => outcome.fail("Extension response was not submitted because the connection changed. Review the latest question.".into()),
                    Command::SteerChild(_, intent) => session.steer_feedback(intent, "Steering was not submitted because the connection changed.".into()),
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
                    if let Err(error) = session.focus_observed(backend.identity(), &key) {
                        outcome.fail(error);
                    }
                }
                Command::Focus(..) => {}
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
                Command::QueueMode(_, key, mode) => {
                    if let Err(error) = session.select_queue_mode(&key, mode) {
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
                Command::RetryLocalMessage(_, key, local_id) => {
                    let result = snapshots
                        .get(&key)
                        .ok_or_else(|| "Session is no longer observed".into())
                        .and_then(|snapshot| {
                            session.retry_local_message(backend, snapshot, &key, &local_id)
                        });
                    if let Err(error) = result {
                        outcome.fail(error);
                    }
                    self.dirty.insert(key);
                }
                Command::EditLocalMessage(..)
                | Command::DismissLocalMessage(..)
                | Command::UninspectChild(..) => {
                    unreachable!("handled local mutation")
                }
                Command::ChangeQueueItem(_, intent) => {
                    if self.pinned(&intent.target.lease.session) {
                        outcome.fail(
                            "Queue action was not submitted during native composition.".into(),
                        );
                        continue;
                    }
                    let cursor_revision = admission
                        .owner
                        .as_ref()
                        .and_then(|owner| owner.workspace_observation().snapshot)
                        .map(|snapshot| snapshot.cursor.revision);
                    let result = snapshots
                        .get(&intent.target.lease.session)
                        .ok_or_else(|| "Queue session is no longer observed".into())
                        .and_then(|snapshot| {
                            session.change_queue_item_at(backend, snapshot, intent, cursor_revision)
                        });
                    if let Err(error) = result {
                        outcome.fail(error);
                    }
                }
                Command::ClearQueue(_, intent) => {
                    if self.pinned(&intent.target.lease.session) {
                        outcome.fail(
                            "Queue action was not submitted during native composition.".into(),
                        );
                        continue;
                    }
                    let result = snapshots
                        .get(&intent.target.lease.session)
                        .ok_or_else(|| "Queue session is no longer observed".into())
                        .and_then(|snapshot| session.clear_queue(backend, snapshot, intent));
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
                Command::SteerChild(_, intent) => {
                    let feedback = intent.clone();
                    let key = intent.scope.lease.session.clone();
                    let result = readings
                        .get(&key)
                        .ok_or_else(|| "Subagent detail is not currently observed".to_owned())
                        .and_then(|snapshot| {
                            session.steer_child(backend, request, snapshot, intent)
                        });
                    if let Err(error) = result {
                        session.steer_feedback(feedback, error);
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
                Command::RespondExtension(_, intent) => {
                    let result = snapshots
                        .get(&intent.target.session)
                        .ok_or_else(|| "Extension session is no longer observed".into())
                        .and_then(|_| {
                            admission
                                .owner
                                .as_deref_mut()
                                .ok_or_else(|| "Extension observation is unavailable".to_owned())?
                                .respond_extension(intent)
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
        if admission.request == admission.published
            && let Some(backend) = admission.backend
        {
            for snapshot in admission.snapshots.values() {
                if session.advance_queued_outbox(backend, snapshot) {
                    self.dirty.insert(snapshot.key.clone());
                    outcome.changed = true;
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
    pub fn set_history_locale(&mut self, locale: SupportedLocale) -> bool {
        self.history.set_locale(locale)
    }

    /// Verified ancestry join for the row's paged prefix.
    pub fn history_join(&self, key: &SessionKey) -> Option<HistoryJoin> {
        self.history.join(key)
    }

    /// Paging status for one row, used to publish the service cursor state.
    pub fn history_paging(&self, key: &SessionKey) -> Option<PagingView> {
        self.history.view(key)
    }

    /// Published navigation anchor/follow state for one reading.
    pub fn history_navigation(&self, key: &SessionKey) -> Option<NavigationView> {
        self.history.navigation(key)
    }

    /// Last accepted visible range for this reading, including while following.
    /// This sample contains projection identities; it is not a saved bookmark.
    pub fn history_viewport(&self, key: &SessionKey) -> Option<&ViewportSample> {
        self.history.viewport(key)
    }

    /// Last measured, locally verified prose candidate. It is not a source
    /// proof for another observation and must not be used as reading authority.
    pub fn captured_viewport(&self, key: &SessionKey) -> Option<&CapturedViewport> {
        self.history.excerpt(key)
    }

    /// A captured excerpt bound to an exact detail publication. Reuse still
    /// requires a fresh daemon verification; this is not reading authority.
    pub fn stamped_viewport(
        &self,
        key: &SessionKey,
    ) -> Option<(&CapturedViewport, &ViewportSource)> {
        let (excerpt, stamp) = self.history.stamped_excerpt(key)?;
        (self.detail_sources.get(key) == Some(stamp)).then_some((excerpt, stamp))
    }

    pub fn resolve_viewport_anchor(
        &self,
        key: &SessionKey,
        capture: &CapturedViewport,
        source: &ViewportSource,
    ) -> Option<ViewportAnchor> {
        if self.detail_sources.get(key) != Some(source) {
            return None;
        }
        self.history.resolve_viewport_anchor(key, capture)
    }

    pub fn current_reading(
        &self,
        key: &SessionKey,
        service: &ServiceId,
    ) -> Option<(Arc<Vec<TranscriptRow>>, u64)> {
        self.history.parked(key, service)
    }

    /// Resolve against freshly projected rows; this never displays cached text.
    pub fn resume_current_bookmark(
        &mut self,
        key: &SessionKey,
        capture: &CapturedViewport,
    ) -> bool {
        self.reading_details
            .get(key)
            .is_some_and(|detail| self.history.resume_if_pristine(key, capture, detail))
    }

    /// Detached bookmark metadata; it may describe paged prose but may never be
    /// used to authorize a preview or mark a message read.
    pub fn reading_marker(&self, key: &SessionKey) -> Option<(CapturedViewport, &ViewportSource)> {
        let source = self.detail_sources.get(key)?;
        let sample = self.history.viewport(key)?;
        let capture = self.history.excerpt(key);
        let (anchor, intra, bookmark) = if sample.following {
            (
                ProseLocation {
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
                ProseLocation {
                    entry_id,
                    block_index: 0,
                },
                intra,
                Some(bookmark),
            )
        };
        Some((
            CapturedViewport {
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
                    .any(|card| card.mutable || card.resume || card.priority || card.send_now)
                {
                    for card in &mut row.queue.cards {
                        card.mutable = false;
                        card.resume = false;
                        card.priority = false;
                        card.send_now = false;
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
                    view.inspections = session.inspection_views(request, service, detail);
                    view.steerings = session.steer_views(request, service, detail);
                    view
                })
                .unwrap_or_default();
            if row.subagents != subagents {
                row.subagents = subagents;
            }
            let mut composer = session.composer_view(snapshot, service);
            composer.context_usage = service
                .and_then(|_| ContextUsage::project(snapshot, self.reading_details.get(&row.key)?));
            if row.composer != composer {
                row.composer = composer;
            }
            let cursor_revision = owner
                .and_then(|owner| owner.workspace_observation().snapshot)
                .map(|snapshot| snapshot.cursor.revision);
            let queue = session.queue_view_at(snapshot, service, cursor_revision);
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
            let supports_follow_up = snapshot
                .input_capabilities
                .is_some_and(|caps| caps.queue_follow_up);
            let mut local_messages = session.local_messages(&row.key);
            let mut pending_local_queue = Vec::new();
            if supports_follow_up {
                if let Some(in_flight) = session.in_flight_follow_up(&row.key) {
                    pending_local_queue.push(in_flight);
                }
                local_messages.retain(|local| {
                    if matches!(
                        local.state,
                        crate::controller::LocalDeliveryState::QueuedBehindActive
                    ) {
                        pending_local_queue.push(crate::controller::PendingLocalQueueItem {
                            id: format!("local-queue-{}", local.id),
                            text: local.text.clone(),
                            image_count: local.images.len() + local.files.len(),
                        });
                        false
                    } else {
                        true
                    }
                });
            }
            if row.pending_local_queue != pending_local_queue {
                row.pending_local_queue = pending_local_queue;
            }
            let (transcript, namespace) = if let (Some(service), Some(snapshot)) =
                (service, reading)
            {
                if let Some((rows, namespace, confirmed_ids)) =
                    self.history
                        .project_with_local(&row.key, service, snapshot, &local_messages)
                {
                    if !confirmed_ids.is_empty() {
                        session.confirm_local_messages(&row.key, &confirmed_ids);
                    }
                    (rows, namespace)
                } else {
                    self.history.parked(&row.key, service).unwrap_or_default()
                }
            } else if !local_messages.is_empty() {
                self.history.project_local_only(&row.key, &local_messages)
            } else {
                service
                    .and_then(|service| self.history.parked(&row.key, service))
                    .unwrap_or_default()
            };
            // A missing reading is not an authoritative empty transcript. Keep
            // the last rendered rows until a real reading or a new row replaces
            // them; otherwise a link or detail-lane close blanks the transcript
            // before the workspace owner can mark the observation stale.
            if reading.is_some() || !transcript.is_empty() || row.transcript.is_empty() {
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
                let extension = owner.and_then(|owner| owner.extension_view(&row.key));
                if row.extension != extension {
                    row.extension = extension;
                }
            } else if row.extension.take().is_some() {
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
            Command::ClearQueue(_, intent) => {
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

#[cfg(test)]
mod tests {
    //! Ports of the pre-extraction worker regressions. Exercise the real channel,
    //! admission and row projection, rather than rebuilding the retired App worker.
    use std::{
        num::{NonZeroU64, NonZeroUsize},
        path::Path,
        sync::{Mutex, atomic::Ordering},
        time::{Duration, Instant},
    };

    use crate::message::navigation::{
        Navigation, NavigationIntent, PublishedProjection, ViewportAnchor, ViewportSample,
    };
    use morino_api::{
        self as api, Backend, BackendError, Cancellation, Capabilities, CommandResult, DraftScope,
        ErrorCode, LocalLifetimePolicy, Query, QueryResult, RequestHandle, RequestId, SessionDraft,
        SnapshotSubscription, Wake,
        identity::ResourceKey,
        requests::{RequestQueue, RequestReceiver},
        snapshots::{
            ReadingWindow, SessionCommandInventory, SettingAction, SettingChoice, SettingControl,
        },
    };
    use morino_domain::{
        ConversationDrafts, RuntimeState, SessionId,
        session::{
            PromptFile, PromptImage,
            conversation::TimelineItem,
            message::{ContentBlock, MessageRole, NormalizedMessage},
            queue::{QueuePauseReason, QueueState},
        },
    };
    use serde_json::json;

    use super::{super::details::DetailRestore, *};
    use crate::controller::{
        DraftFactory, SessionDraftStore, input::drafts::composer::test_snapshot,
        sync::workspace::client::tests::CommandBackend,
    };

    #[test]
    fn creation_sequence_advances_only_on_admission() {
        use morino_api::BackendId;
        use morino_domain::workspace::WorkspaceId;

        let (mailbox, inbox) = channel();
        let workspace = |key| WorkspaceKey {
            backend: BackendId::parse("create-mailbox").unwrap(),
            workspace: WorkspaceId::parse(key).unwrap(),
        };
        assert_eq!(mailbox.try_create(workspace("first"), None), Ok(1));
        assert!(mailbox.try_create(workspace("other"), None).is_err());
        let first = inbox.take_creation().unwrap();
        assert_eq!((first.workspace, first.submission), (workspace("first"), 1));
        assert_eq!(mailbox.try_create(workspace("other"), None), Ok(2));
        let second = inbox.take_creation().unwrap();
        assert_eq!(
            (second.workspace, second.submission),
            (workspace("other"), 2)
        );
        mailbox.close();
        assert!(mailbox.try_create(workspace("other"), None).is_err());
        assert!(inbox.take_creation().is_none());
    }

    struct Fixture {
        backend: Arc<CommandBackend>,
        owner: SessionController,
        handle: SessionHandle,
        mailbox: SessionMailbox,
        inbox: SessionInbox,
        snapshots: HashMap<SessionKey, Arc<SessionSnapshot>>,
        rows: Vec<SessionRow>,
        project: ProjectId,
    }

    impl Fixture {
        fn new() -> Self {
            let backend = CommandBackend::new(8);
            let observed: BackendHandle = backend.clone();
            let mut owner =
                SessionController::observe_workspace(observed, backend.workspace.clone(), None)
                    .unwrap();
            let mut factory = Some(DraftFactory::new(|_| {
                panic!("stale picker/discovery intents must not open or edit draft storage")
            }));
            let handle = owner.inherit_custody(&mut [], &mut factory).unwrap();
            let snapshot = Arc::new(test_snapshot(&backend.session("source")));
            let rows = vec![SessionRow::from_snapshot(
                &snapshot,
                Arc::new(Vec::new()),
                0,
            )];
            let snapshots = HashMap::from([(snapshot.key.clone(), snapshot)]);
            let (mailbox, inbox) = channel();
            Self {
                backend,
                owner,
                handle,
                mailbox,
                inbox,
                snapshots,
                rows,
                project: ProjectId::from_persisted_path(Path::new("/workspace")).unwrap(),
            }
        }

        fn project(&mut self, connected: bool) {
            let project = self.project.clone();
            let _ = self.inbox.project(
                &self.handle,
                &mut self.rows,
                Projection {
                    request: 1,
                    service: connected.then_some(&self.backend.service),
                    owner: Some(&self.owner),
                    snapshots: &self.snapshots,
                    project: &|_| Some(project.clone()),
                    dirty: &HashSet::new(),
                    all: true,
                },
            );
        }

        fn dispatch_stale(&mut self) {
            let backend: BackendHandle = self.backend.clone();
            let project = self.project.clone();
            let outcome = self.inbox.dispatch(
                &mut self.handle,
                Admission {
                    request: 1,
                    published: 1,
                    backend: Some(&backend),
                    owner: Some(&mut self.owner),
                    snapshots: &self.snapshots,
                    project: &|_| Some(project.clone()),
                },
            );
            assert!(outcome.changed, "the stale command was actually dequeued");
            assert!(outcome.error.is_none());
            assert_eq!(self.backend.admitted.load(Ordering::SeqCst), 0);
            assert!(self.backend.try_next().is_none());
            assert!(self.inbox.settled());
            assert!(self.mailbox.take_applied_edits().is_empty());
            assert!(self.mailbox.take_created().is_empty());
        }
    }

    #[test]
    fn focus_for_missing_snapshot_row_never_opens_session() {
        let mut f = Fixture::new();
        f.snapshots.clear();
        let key = f.backend.session("missing");
        f.mailbox.focus(1, key).unwrap();
        let backend: BackendHandle = f.backend.clone();
        let project = f.project.clone();
        let outcome = f.inbox.dispatch(
            &mut f.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&backend),
                owner: Some(&mut f.owner),
                snapshots: &f.snapshots,
                project: &|_| Some(project.clone()),
            },
        );
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(f.backend.try_next().is_none());
    }

    #[test]
    fn stale_discovery_releases_its_watermark_and_projects_the_live_catalog_without_edits() {
        let mut fixture = Fixture::new();
        fixture.project(true);
        let before = fixture.rows[0].composer.clone();
        let target = fixture.rows[0].completion.target.clone().unwrap();
        assert!(fixture.rows[0].completion.inventory.is_none());
        fixture
            .mailbox
            .discover_commands(
                2,
                DiscoveryIntent {
                    target,
                    submission: 7,
                },
            )
            .unwrap();
        fixture.dispatch_stale();
        fixture.project(true);
        assert_eq!(fixture.rows[0].completion.submission, 7);
        assert!(fixture.rows[0].composer == before);

        let key = fixture.rows[0].key.clone();
        let snapshot = Arc::make_mut(fixture.snapshots.get_mut(&key).unwrap());
        snapshot.commands = Some(SessionCommandInventory::new(4, Vec::new()));
        fixture.project(true);
        let catalog = fixture.rows[0].completion.inventory.as_ref().unwrap();
        assert_eq!(catalog.version, Some(4));
        assert!(
            catalog.commands.is_empty(),
            "known empty is not undiscovered"
        );
        assert!(fixture.rows[0].composer == before);
        fixture.project(false);
        assert!(fixture.rows[0].completion.target.is_none());
        assert!(fixture.rows[0].completion.inventory.is_none());
    }

    #[test]
    fn stale_agent_click_releases_its_watermark_without_rewriting_advertisement_or_drafts() {
        let mut fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        let choice = SettingChoice::new(
            "opaque-agent-choice",
            "Advertised agent",
            SettingAction::NewAgentSession {
                project: fixture.project.clone(),
                agent: "backend-agent-id".into(),
            },
        );
        let advertised = SettingControl::new("Current agent", true, vec![choice.clone()]);
        Arc::make_mut(fixture.snapshots.get_mut(&key).unwrap())
            .settings
            .controls
            .agent = Some(advertised.clone());
        fixture.project(true);
        assert_eq!(fixture.rows[0].agent.control, Some(advertised.clone()));
        let before = fixture.rows[0].composer.clone();
        fixture
            .mailbox
            .new_agent_session(
                2,
                AgentIntent {
                    target: fixture.rows[0].agent.target.clone().unwrap(),
                    choice,
                    submission: 7,
                },
            )
            .unwrap();
        fixture.dispatch_stale();
        fixture.project(true);
        assert_eq!(fixture.inbox.watermarks().agent, 7);
        assert_eq!(fixture.rows[0].agent.control, Some(advertised));
        assert!(fixture.rows[0].composer == before);
        fixture.project(false);
        assert!(!fixture.rows[0].agent.enabled);
        assert!(fixture.rows[0].agent.target.is_none());
    }

    #[test]
    fn attachment_mailbox_persists_then_delivers_real_contents() {
        use morino_api::{Command, CommandResult, SessionDraft};

        let mut f = Fixture::new();
        let key = f.rows[0].key.clone();
        let backend: BackendHandle = f.backend.clone();
        let directory = tempfile::tempdir().unwrap();
        let store = SessionDraftStore::new(
            directory.path().join("drafts"),
            DraftScope::new(
                key.workspace.backend.clone(),
                key.workspace.workspace.clone(),
            ),
        );
        let port = store.start().unwrap();
        f.handle
            .with(|owner| {
                owner
                    .composers
                    .insert_loaded_test_draft(key.clone(), port, SessionDraft::default())
            })
            .unwrap();
        f.handle.reconcile(
            f.snapshots.get(&key).unwrap(),
            Some(&f.backend.service),
            false,
        );
        f.handle.focus(&backend, &key).unwrap();
        let open = f.backend.try_next().unwrap();
        open.completion
            .complete(Ok(CommandResult::SessionOpened(key.clone())))
            .unwrap();
        f.owner.poll_draft_receipts();
        let path = directory.path().join("actual.txt");
        std::fs::write(&path, "original file bytes 中文\n").unwrap();
        let current = f
            .handle
            .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
        f.mailbox
            .import_attachments(ImportAttachments {
                key: key.clone(),
                slot: current.slot,
                binding: current.binding,
                restoration: current.restoration,
                sources: vec![crate::controller::input::AttachmentSource::Path(path.clone()); 2],
            })
            .unwrap();
        let outcome = f.inbox.dispatch(
            &mut f.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&backend),
                owner: Some(&mut f.owner),
                snapshots: &f.snapshots,
                project: &|_| None,
            },
        );
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let deadline = Instant::now() + Duration::from_secs(3);
        let view = loop {
            f.owner.poll_draft_receipts();
            let view = f
                .handle
                .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
            if view.sendable && view.durable_revision.is_some() {
                break view;
            }
            assert!(std::time::Instant::now() < deadline, "{:?}", view.status);
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(view.text.is_empty());
        assert_eq!(view.files.len(), 2);
        assert_eq!(view.attachments.len(), 2);
        assert_ne!(
            view.attachments[0].occurrence,
            view.attachments[1].occurrence
        );
        f.mailbox
            .send(
                1,
                SendIntent {
                    submission: 1,
                    key: key.clone(),
                    service: f.backend.service.clone(),
                    generation: Some(1),
                    incarnation: Some(1),
                    slot: view.slot,
                    mode: view.mode.unwrap(),
                    text: view.text,
                    images: view.images,
                    files: view.files,
                    occurrences: view
                        .attachments
                        .iter()
                        .map(|item| item.occurrence)
                        .collect(),
                    binding: view.binding,
                    restoration: view.restoration,
                    durable_revision: view.durable_revision.unwrap(),
                    client_message_id: None,
                },
            )
            .unwrap();
        f.inbox.dispatch(
            &mut f.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&backend),
                owner: Some(&mut f.owner),
                snapshots: &f.snapshots,
                project: &|_| None,
            },
        );
        let send = f
            .backend
            .try_next()
            .expect("actual Backend prompt, not mock attachment control");
        let Command::PromptWithImages {
            session,
            text,
            images,
            ..
        } = &send.payload
        else {
            panic!("actual content delivery")
        };
        assert_eq!(session, &key);
        assert!(images.is_empty());
        let (_, files) = morino_domain::session::prompt::split_prompt_files(text).unwrap();
        assert_eq!(files[0].text.as_ref(), "original file bytes 中文\n");
        assert_eq!(files[1], files[0]);
        assert!(
            !text.contains(directory.path().to_str().unwrap()),
            "local path must not be delivered"
        );
        let request = send.completion.id().clone();
        send.completion
            .complete(Ok(CommandResult::Delivered(
                api::commands::DeliveryReceipt {
                    request,
                    lease: api::identity::RuntimeLease {
                        service: f.backend.service.clone(),
                        session: key.clone(),
                        generation: 1,
                    },
                    prompt_version: None,
                },
            )))
            .unwrap();
        f.owner.poll_draft_receipts();
        let accepted = f
            .handle
            .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
        assert!(accepted.files.is_empty());
        assert!(accepted.attachments.is_empty());
        assert_eq!(accepted.text, ConversationDrafts::default().prompt);
        assert!(f.backend.try_next().is_none(), "original is never replayed");
    }

    #[test]
    fn queue_mailbox_projects_backend_cards_dispatches_all_actions_and_fences_stale_ime() {
        use morino_api::{
            Command, CommandResult,
            commands::{PromptMode, QueueItemAction, QueueItemDisposition, QueueItemReceipt},
            identity::{QueueItemId, RuntimeLease},
            snapshots::{InputCapabilities, QueueItemSnapshot},
        };
        for action in [
            QueueItemAction::Edit,
            QueueItemAction::Delete,
            QueueItemAction::Priority,
            QueueItemAction::Resume,
        ] {
            let mut f = Fixture::new();
            let key = f.rows[0].key.clone();
            let lease = RuntimeLease {
                service: f.backend.service.clone(),
                session: key.clone(),
                generation: 1,
            };
            let item = QueueItemId::new(lease.clone(), NonZeroU64::new(7).unwrap());
            let snapshot = Arc::make_mut(f.snapshots.get_mut(&key).unwrap());
            snapshot.input_capabilities =
                Some(InputCapabilities::new(false, true, false).with_queue_resume(true));
            snapshot.queue = vec![QueueItemSnapshot {
                item: item.clone(),
                mode: PromptMode::FollowUp,
                text: "same\n ".into(),
                image_count: 2,
                mutable: true,
            }];
            snapshot.queue_state = Some(QueueState::new(Some(QueuePauseReason::Stopped)));
            snapshot.settings.confirmed_lease = Some(lease.clone());
            f.project(true);
            assert_eq!(f.rows[0].queue.cards[0].text, "same\n ");
            let target = f.rows[0].queue.target.clone().unwrap();
            let intent = |submission| QueueIntent {
                submission,
                target: target.clone(),
                item: item.clone(),
                action: action.clone(),
            };
            let backend: BackendHandle = f.backend.clone();
            // A stale request is acknowledged only as a processed click, never admitted.
            f.mailbox.change_queue_item(2, intent(1)).unwrap();
            let outcome = f.inbox.dispatch(
                &mut f.handle,
                Admission {
                    request: 1,
                    published: 1,
                    backend: Some(&backend),
                    owner: Some(&mut f.owner),
                    snapshots: &f.snapshots,
                    project: &|_| None,
                },
            );
            assert!(outcome.error.is_some());
            assert_eq!(f.inbox.watermarks().queue, 1);
            assert!(f.backend.try_next().is_none());
            let pin = f.mailbox.pin_composition(&key).unwrap();
            f.mailbox.change_queue_item(1, intent(2)).unwrap();
            assert!(
                f.inbox
                    .dispatch(
                        &mut f.handle,
                        Admission {
                            request: 1,
                            published: 1,
                            backend: Some(&backend),
                            owner: Some(&mut f.owner),
                            snapshots: &f.snapshots,
                            project: &|_| None
                        }
                    )
                    .error
                    .is_some()
            );
            assert!(f.backend.try_next().is_none());
            let replacement = f.mailbox.pin_composition(&key).unwrap();
            let sibling = f.backend.session("other-composer");
            let _sibling_pin = f.mailbox.pin_composition(&sibling).unwrap();
            drop(pin);
            assert!(
                f.inbox.pinned(&key),
                "retiring one host must not release the replacement"
            );
            drop(replacement);
            assert!(!f.inbox.pinned(&key));
            assert!(f.inbox.pinned(&sibling));
            f.mailbox.change_queue_item(1, intent(3)).unwrap();
            assert!(
                f.inbox
                    .dispatch(
                        &mut f.handle,
                        Admission {
                            request: 1,
                            published: 1,
                            backend: Some(&backend),
                            owner: Some(&mut f.owner),
                            snapshots: &f.snapshots,
                            project: &|_| None
                        }
                    )
                    .error
                    .is_none()
            );
            assert_eq!(f.inbox.watermarks().queue, 3);
            let request = f.backend.try_next().unwrap();
            assert!(
                matches!(&request.payload, Command::ChangeQueueItem { lease: actual, item: selected, action: a } if actual == &lease && selected == &item && *a == action)
            );
            request
                .completion
                .complete(Ok(CommandResult::QueueItemChanged(QueueItemReceipt {
                    request: request.completion.id().clone(),
                    operation: request.completion.id().clone(),
                    lease,
                    item,
                    action: action.clone(),
                    disposition: QueueItemDisposition::Applied,
                    recovery: vec![],
                    error: None,
                })))
                .unwrap();
            f.handle.poll_queue(&f.snapshots, &|_| false, false);
            let snapshot = Arc::make_mut(f.snapshots.get_mut(&key).unwrap());
            snapshot.revision += 1;
            snapshot.queue.clear();
            f.project(true);
            assert!(
                f.rows[0].queue.cards.is_empty(),
                "cards must come from fresh authoritative snapshot, not local ledger"
            );
            assert!(f.backend.try_next().is_none());
        }
    }

    #[test]
    fn compact_uses_native_command_and_clears_draft_only_after_success() {
        use morino_api::{Command, CommandResult, snapshots::InputCapabilities};

        let mut f = Fixture::new();
        let key = f.rows[0].key.clone();
        let backend: BackendHandle = f.backend.clone();
        let directory = tempfile::tempdir().unwrap();
        let store = SessionDraftStore::new(
            directory.path(),
            DraftScope::new(
                key.workspace.backend.clone(),
                key.workspace.workspace.clone(),
            ),
        );
        let text = "/compact  保留测试细节 ";
        let saved = store
            .commit(
                &key,
                0,
                ConversationDrafts {
                    prompt: text.into(),
                    ..Default::default()
                },
                vec![],
            )
            .unwrap();
        f.handle
            .with(|owner| {
                owner
                    .composers
                    .insert_loaded_test_draft(key.clone(), store.start().unwrap(), saved)
            })
            .unwrap();
        f.handle.reconcile(
            f.snapshots.get(&key).unwrap(),
            Some(&f.backend.service),
            false,
        );
        f.handle.focus(&backend, &key).unwrap();
        f.backend
            .try_next()
            .unwrap()
            .completion
            .complete(Ok(CommandResult::SessionOpened(key.clone())))
            .unwrap();
        f.owner.poll_draft_receipts();

        for submission in 1..=3 {
            Arc::make_mut(f.snapshots.get_mut(&key).unwrap()).input_capabilities =
                Some(InputCapabilities::new(false, false, submission != 1));
            let view = f
                .handle
                .composer_view(&f.snapshots[&key], Some(&f.backend.service));
            assert!(view.sendable, "{:?}", view.status);
            assert_eq!(view.text, text);
            f.mailbox
                .send(
                    1,
                    SendIntent {
                        submission,
                        key: key.clone(),
                        service: f.backend.service.clone(),
                        generation: Some(1),
                        incarnation: Some(1),
                        slot: view.slot,
                        mode: view.mode.unwrap(),
                        text: view.text,
                        images: view.images,
                        files: view.files,
                        occurrences: vec![],
                        binding: view.binding,
                        restoration: view.restoration,
                        durable_revision: view.durable_revision.unwrap(),
                        client_message_id: None,
                    },
                )
                .unwrap();
            let outcome = f.inbox.dispatch(
                &mut f.handle,
                Admission {
                    request: 1,
                    published: 1,
                    backend: Some(&backend),
                    owner: Some(&mut f.owner),
                    snapshots: &f.snapshots,
                    project: &|_| None,
                },
            );
            assert!(outcome.error.is_none(), "{:?}", outcome.error);
            let view = f
                .handle
                .composer_view(&f.snapshots[&key], Some(&f.backend.service));
            assert_eq!(view.text, text);
            if submission == 1 {
                assert!(f.backend.try_next().is_none());
                assert!(view.notice.is_some());
                continue;
            }
            let send = f.backend.try_next().expect("native compact request");
            let Command::CompactSession {
                lease,
                custom_instructions,
            } = &send.payload
            else {
                panic!("/compact must not be submitted as a prompt");
            };
            assert_eq!(lease.session, key);
            assert_eq!(lease.service, f.backend.service);
            assert_eq!(lease.generation, 1);
            assert_eq!(custom_instructions.as_deref(), Some("保留测试细节"));
            assert!(f.backend.try_next().is_none());
            send.completion
                .complete(if submission == 2 {
                    Err(BackendError::new(ErrorCode::Busy, "Runtime is busy"))
                } else {
                    Ok(CommandResult::Applied { revision: 0 })
                })
                .unwrap();
            f.owner.poll_draft_receipts();
        }
        assert!(
            f.handle
                .composer_view(&f.snapshots[&key], Some(&f.backend.service))
                .text
                .is_empty()
        );
    }

    #[test]
    fn multiple_sends_enqueue_exact_files_images_caption_and_keep_new_unsent_occurrences() {
        use morino_api::{
            Command, CommandResult,
            commands::{DeliveryReceipt, PromptMode},
            identity::RuntimeLease,
            snapshots::InputCapabilities,
        };

        let mut f = Fixture::new();
        let key = f.rows[0].key.clone();
        let backend: BackendHandle = f.backend.clone();
        let directory = tempfile::tempdir().unwrap();
        let store = SessionDraftStore::new(
            directory.path(),
            DraftScope::new(
                key.workspace.backend.clone(),
                key.workspace.workspace.clone(),
            ),
        );
        let file = PromptFile {
            name: "same.txt".into(),
            text: " exact file 中文\n".into(),
        };
        let image = PromptImage {
            mime_type: "image/png".into(),
            data: "original encoded image".into(),
            display_name: Some("same.png".into()),
        };
        let drafts = ConversationDrafts {
            prompt: "hidden unsent".into(),
            prompt_files: vec![file.clone()],
            follow_up: "  caption\n".into(),
            follow_up_files: vec![file.clone(); 2],
            follow_up_images: vec![image.clone(); 2],
            ..Default::default()
        };
        let saved = store.commit(&key, 0, drafts, vec![]).unwrap();
        f.handle
            .with(|o| {
                o.composers.insert_loaded_test_draft(
                    key.clone(),
                    store.clone().start().unwrap(),
                    saved,
                )
            })
            .unwrap();
        let snapshot = Arc::make_mut(f.snapshots.get_mut(&key).unwrap());
        snapshot.runtime = RuntimeState::Running;
        snapshot.input_capabilities = Some(InputCapabilities::new(false, true, false));
        f.handle.reconcile(
            f.snapshots.get(&key).unwrap(),
            Some(&f.backend.service),
            false,
        );
        f.handle.focus(&backend, &key).unwrap();
        f.backend
            .try_next()
            .unwrap()
            .completion
            .complete(Ok(CommandResult::SessionOpened(key.clone())))
            .unwrap();
        f.owner.poll_draft_receipts();
        let wait = |f: &mut Fixture| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                f.owner.poll_draft_receipts();
                let v = f
                    .handle
                    .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
                if v.durable_revision.is_some() {
                    break v;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        for (submission, caption, count) in [(1, "  caption\n", 2), (2, "second exact\n", 1)] {
            let view = wait(&mut f);
            assert_eq!(view.mode, Some(PromptMode::FollowUp));
            assert!(view.sendable, "{:?}", view.status);
            assert_eq!(view.text, caption);
            let binding = view.binding;
            f.mailbox
                .send(
                    1,
                    SendIntent {
                        submission,
                        key: key.clone(),
                        service: f.backend.service.clone(),
                        generation: Some(1),
                        incarnation: Some(1),
                        slot: view.slot,
                        mode: view.mode.unwrap(),
                        text: view.text,
                        images: view.images,
                        files: view.files,
                        occurrences: view.attachments.iter().map(|a| a.occurrence).collect(),
                        binding,
                        restoration: view.restoration,
                        durable_revision: view.durable_revision.unwrap(),
                        client_message_id: None,
                    },
                )
                .unwrap();
            assert!(
                f.inbox
                    .dispatch(
                        &mut f.handle,
                        Admission {
                            request: 1,
                            published: 1,
                            backend: Some(&backend),
                            owner: Some(&mut f.owner),
                            snapshots: &f.snapshots,
                            project: &|_| None
                        }
                    )
                    .error
                    .is_none()
            );
            let send = f.backend.try_next().unwrap();
            let Command::PromptWithImages {
                text, images, mode, ..
            } = &send.payload
            else {
                panic!("actual prompt")
            };
            assert_eq!(*mode, PromptMode::FollowUp);
            assert!(text.starts_with(caption));
            assert_eq!(
                images,
                &vec![image.clone(); if submission == 1 { 2 } else { 0 }]
            );
            let (_, files) = morino_domain::session::prompt::split_prompt_files(text).unwrap();
            assert_eq!(files.len(), count);
            assert_eq!(files[0], file);
            // A new equal file and newer caption arrive after frozen Send.
            let view = f
                .handle
                .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
            if submission == 1 {
                // User caption edits remain independent while original delivery is pending.
                f.handle
                    .apply_edit(
                        EditAck {
                            key: key.clone(),
                            slot: view.slot,
                            binding,
                            restoration: view.restoration,
                            version: 1,
                        },
                        "second exact\n".into(),
                    )
                    .unwrap();
                let source = crate::controller::input::AttachmentSource::Path(
                    directory.path().join("same.txt"),
                );
                std::fs::write(directory.path().join("same.txt"), file.text.as_ref()).unwrap();
                f.handle
                    .import_attachments(
                        ImportAttachments {
                            key: key.clone(),
                            slot: view.slot,
                            binding,
                            restoration: view.restoration,
                            sources: vec![source],
                        },
                        f.snapshots.get(&key).map(AsRef::as_ref),
                        Some(&f.backend.service),
                    )
                    .unwrap();
            }
            send.completion
                .complete(Ok(CommandResult::Delivered(DeliveryReceipt {
                    request: send.completion.id().clone(),
                    lease: RuntimeLease {
                        service: f.backend.service.clone(),
                        session: key.clone(),
                        generation: 1,
                    },
                    prompt_version: None,
                })))
                .unwrap();
            f.owner.poll_draft_receipts();
            assert!(f.backend.try_next().is_none());
            if submission == 1 {
                // There is one new text-file occurrence, but no new image was fabricated.
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    f.owner.poll_draft_receipts();
                    let v = f
                        .handle
                        .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
                    if v.sendable {
                        assert_eq!(v.files.len(), 1);
                        assert!(v.images.is_empty());
                        break;
                    }
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
        let final_view = wait(&mut f);
        assert!(
            final_view.text.is_empty()
                && final_view.images.is_empty()
                && final_view.files.is_empty()
        );
        let saved = store.load(&key).unwrap();
        assert_eq!(saved.drafts().prompt, "hidden unsent");
        assert_eq!(saved.drafts().prompt_files, vec![file]);
    }

    #[test]
    fn permission_receipt_dirties_its_row_without_a_backend_revision() {
        use morino_domain::session::permission::{PermissionDecision, PermissionRequest};

        use crate::controller::DecisionIntent;

        let mut f = Fixture::new();
        let key = f.rows[0].key.clone();
        f.backend
            .publish_session(f.snapshots[&key].summary.clone(), false, None);
        f.backend.mutate_session(&key.session, |snapshot| {
            snapshot.permissions = vec![PermissionRequest::new(
                "permission".into(),
                "tool".into(),
                "Confirm action".into(),
                Vec::new(),
            )];
        });
        f.owner.poll();
        let snapshot = f
            .owner
            .workspace_observation()
            .snapshot
            .unwrap()
            .sessions
            .iter()
            .find(|snapshot| snapshot.key == key)
            .unwrap()
            .clone();
        let revision = snapshot.revision;
        f.snapshots.insert(key.clone(), snapshot);
        f.project(true);
        let view = f.rows[0].permissions[0].clone();
        assert!(view.enabled);
        f.owner
            .decide_permission(DecisionIntent {
                submission: 1,
                target: view.target,
                request: view.request,
                decision: PermissionDecision::Cancel,
            })
            .unwrap();
        f.inbox.mark_dirty(key.clone());
        f.project(true);
        assert!(!f.rows[0].permissions[0].enabled);
        let submitting = f.rows[0].permissions[0].status.clone();
        f.backend
            .try_next()
            .unwrap()
            .completion
            .complete(Ok(CommandResult::Applied { revision: 1 }))
            .unwrap();
        let result = f.owner.poll();
        assert_eq!(result.dirty_sessions, vec![key.clone()]);
        for changed in result.dirty_sessions {
            f.inbox.mark_dirty(changed);
        }
        let project = f.project.clone();
        assert_eq!(
            f.inbox.project(
                &f.handle,
                &mut f.rows,
                Projection {
                    request: 1,
                    service: Some(&f.backend.service),
                    owner: Some(&f.owner),
                    snapshots: &f.snapshots,
                    project: &|_| Some(project.clone()),
                    dirty: &HashSet::new(),
                    all: false,
                }
            ),
            vec![key.clone()]
        );
        assert_ne!(f.rows[0].permissions[0].status, submitting);
        assert!(
            f.rows[0].permissions[0]
                .status
                .contains("Response accepted")
        );
        assert_eq!(f.snapshots[&key].revision, revision);
    }

    #[test]
    fn asynchronous_draft_receipt_dirties_only_its_row_without_a_backend_revision() {
        let mut f = Fixture::new();
        let key = f.rows[0].key.clone();
        let other = f.backend.session("unchanged");
        let snapshot = Arc::new(test_snapshot(&other));
        f.rows.push(SessionRow::from_snapshot(
            &snapshot,
            Arc::new(Vec::new()),
            0,
        ));
        f.snapshots.insert(other, snapshot);
        let directory = tempfile::tempdir().unwrap();
        let store = SessionDraftStore::new(
            directory.path(),
            DraftScope::new(
                key.workspace.backend.clone(),
                key.workspace.workspace.clone(),
            ),
        );
        f.handle
            .with(|owner| {
                owner.composers.insert_loaded_test_draft(
                    key.clone(),
                    store.start().unwrap(),
                    SessionDraft::default(),
                );
            })
            .unwrap();
        let backend: BackendHandle = f.backend.clone();
        f.handle.reconcile(
            f.snapshots.get(&key).unwrap(),
            Some(&f.backend.service),
            false,
        );
        f.handle.focus(&backend, &key).unwrap();
        f.backend
            .try_next()
            .unwrap()
            .completion
            .complete(Ok(CommandResult::SessionOpened(key.clone())))
            .unwrap();
        f.owner.poll();
        f.project(true);
        let view = f.rows[0].composer.clone();
        let revision = f.snapshots[&key].revision;
        let untouched = f.rows[1].clone();
        f.handle
            .apply_edit(
                EditAck {
                    key: key.clone(),
                    slot: view.slot,
                    binding: view.binding,
                    restoration: view.restoration,
                    version: 1,
                },
                "asynchronous draft receipt".into(),
            )
            .unwrap();
        f.inbox.mark_dirty(key.clone());
        let project = f.project.clone();
        let project_dirty = |f: &mut Fixture| {
            f.inbox.project(
                &f.handle,
                &mut f.rows,
                Projection {
                    request: 1,
                    service: Some(&f.backend.service),
                    owner: Some(&f.owner),
                    snapshots: &f.snapshots,
                    project: &|_| Some(project.clone()),
                    dirty: &HashSet::new(),
                    all: false,
                },
            )
        };
        assert_eq!(project_dirty(&mut f), vec![key.clone()]);
        assert!(f.rows[0].composer.sendable);
        assert!(f.rows[0].composer.durable_revision.is_none());
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_receipt = false;
        while f.rows[0].composer.durable_revision.is_none() {
            let result = f.owner.poll();
            saw_receipt |= !result.dirty_sessions.is_empty();
            for changed in result.dirty_sessions {
                assert_eq!(changed, key);
                f.inbox.mark_dirty(changed);
            }
            assert!(project_dirty(&mut f).iter().all(|changed| changed == &key));
            assert!(f.rows[1].same_record(&untouched));
            assert_eq!(f.rows[1].publication(), untouched.publication());
            assert!(
                std::time::Instant::now() < deadline,
                "{:?}",
                f.rows[0].composer.status
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(saw_receipt);
        assert_eq!(f.snapshots[&key].revision, revision);
        assert_eq!(f.rows[0].composer.text, "asynchronous draft receipt");
        assert!(
            f.rows[0]
                .composer
                .durable_revision
                .is_some_and(|revision| revision > 0)
        );
    }

    #[test]
    fn dirty_projection_rebuilds_only_the_touched_rows_and_covers_local_ack() {
        let mut f = Fixture::new();
        let workspace = f.backend.session("source").workspace;
        let keys: Vec<SessionKey> = (0..50)
            .map(|n| SessionKey {
                workspace: workspace.clone(),
                session: SessionId::new(format!("row-{n}")),
            })
            .collect();
        let mut snapshots = HashMap::new();
        let mut rows = Vec::new();
        for key in &keys {
            let snapshot = Arc::new(test_snapshot(key));
            rows.push(SessionRow::from_snapshot(
                &snapshot,
                Arc::new(Vec::new()),
                0,
            ));
            snapshots.insert(key.clone(), snapshot);
        }
        f.rows = rows;
        f.snapshots = snapshots;
        let project = f.project.clone();
        let project = |f: &mut Fixture| {
            f.inbox.project(
                &f.handle,
                &mut f.rows,
                Projection {
                    request: 1,
                    service: Some(&f.backend.service),
                    owner: Some(&f.owner),
                    snapshots: &f.snapshots,
                    project: &|_| Some(project.clone()),
                    dirty: &HashSet::new(),
                    all: false,
                },
            )
        };
        assert_eq!(
            project(&mut f).len(),
            0,
            "an untouched mailbox projects nothing"
        );

        let target = keys[7].clone();
        f.inbox
            .observe(&mut f.handle, &Command::Bound(1, target.clone(), 1, 1));
        assert_eq!(
            project(&mut f),
            vec![target.clone()],
            "a local acknowledgment dirties its key"
        );
        let after_ack: Vec<_> = f.rows.iter().map(SessionRow::publication).collect();

        f.inbox.mark_dirty(target.clone());
        assert_eq!(project(&mut f).len(), 1);
        assert!(
            f.rows
                .iter()
                .enumerate()
                .all(|(n, row)| n == 7 || row.publication() == after_ack[n])
        );

        f.inbox.mark_all_dirty();
        assert_eq!(
            project(&mut f).len(),
            50,
            "locale re-projects every retained row"
        );
    }

    #[test]
    fn composer_settings_cache_reuses_equal_data_and_only_replaces_with_new_observations() {
        let mut f = Fixture::new();
        let key = f.rows[0].key.clone();
        let snapshot = Arc::make_mut(f.snapshots.get_mut(&key).unwrap());
        snapshot.settings.controls.model = Some(SettingControl::new("Model A", true, vec![]));
        snapshot.settings.controls.thinking = Some(SettingControl::new("High", true, vec![]));
        f.project(true);

        let cached = f.rows[0].session_settings.clone();
        assert_eq!(cached.model.as_ref().unwrap().value, "Model A");
        assert_eq!(cached.thinking.as_ref().unwrap().value, "High");
        assert!(cached.enabled);

        let mut refreshed = (*f.snapshots.remove(&key).unwrap()).clone();
        // No replacement snapshot is available (including after a failed pull).
        f.project(true);
        assert!(Arc::ptr_eq(&cached, &f.rows[0].session_settings));

        // An identical successful refresh can arrive in a new snapshot allocation.
        f.snapshots.insert(key.clone(), Arc::new(refreshed.clone()));
        f.project(true);
        assert!(Arc::ptr_eq(&cached, &f.rows[0].session_settings));

        // Content can advance at the same session revision. An authoritative empty
        // control is different from a failed read; don't recover an old label.
        refreshed.settings.controls.model = Some(SettingControl::new("Model B", true, vec![]));
        refreshed.settings.controls.thinking = None;
        f.snapshots.insert(key, Arc::new(refreshed));
        f.project(true);
        let current = &f.rows[0].session_settings;
        assert!(!Arc::ptr_eq(&cached, current));
        assert_eq!(current.model.as_ref().unwrap().value, "Model B");
        assert!(current.thinking.is_none());

        f.project(false);
        assert!(f.rows[0].session_settings.target.is_none());
        assert!(!f.rows[0].session_settings.enabled);
    }

    #[test]
    fn context_meter_updates_on_detail_only_and_clears_on_withdrawal() {
        use morino_domain::session::usage::UsageSnapshot;

        let mut fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        let control = fixture.snapshots[&key].clone();
        let mut detail = (*control).clone();
        let mut usage = UsageSnapshot::default();
        usage.context_tokens = Some(0);
        usage.context_window = Some(200_000);
        usage.counters_available = Some(false);
        detail.conversation.usage = Some(usage.clone());
        fixture
            .inbox
            .update_detail_reading(key.clone(), Some(Arc::new(detail.clone())));
        fixture.project(true);
        let meter = fixture.rows[0].composer.context_usage.unwrap();
        assert_eq!(
            (meter.used, meter.window, meter.total),
            (Some(0), Some(200_000), None)
        );

        usage.context_tokens = Some(42_000);
        usage.counters_available = None;
        usage.last.input = 35_000;
        usage.last.output = 7_000;
        usage.last.total = 42_000;
        usage.total = usage.last.clone();
        detail.conversation.context_tokens = usage.context_tokens;
        detail.conversation.usage = Some(usage);
        fixture
            .inbox
            .update_detail_reading(key.clone(), Some(Arc::new(detail.clone())));
        let rebuilt = fixture.inbox.project(
            &fixture.handle,
            &mut fixture.rows,
            Projection {
                request: 1,
                service: Some(&fixture.backend.service),
                owner: Some(&fixture.owner),
                snapshots: &fixture.snapshots,
                project: &|_| None,
                dirty: &HashSet::new(),
                all: false,
            },
        );
        assert_eq!(rebuilt, std::slice::from_ref(&key));
        let meter = fixture.rows[0].composer.context_usage.unwrap();
        assert_eq!(meter.used, Some(42_000));
        assert_eq!(meter.total.unwrap().input, 35_000);
        assert_eq!(meter.total.unwrap().output, 7_000);
        assert!(Arc::ptr_eq(&control, &fixture.snapshots[&key]));

        fixture.inbox.update_detail_reading(key.clone(), None);
        fixture.project(true);
        assert!(fixture.rows[0].composer.context_usage.is_none());

        detail.generation = Some(control.generation.unwrap_or_default() + 1);
        fixture
            .inbox
            .update_detail_reading(key, Some(Arc::new(detail)));
        fixture.project(true);
        assert!(fixture.rows[0].composer.context_usage.is_none());
    }

    #[test]
    fn only_detail_populates_a_reading_and_withdrawal_parks_it() {
        let mut fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        let mut snapshot = (*fixture.snapshots[&key]).clone();
        snapshot
            .conversation
            .timeline
            .push(TimelineItem::Message(NormalizedMessage::new(
                MessageRole::User,
                vec![ContentBlock::Text("hello".into())],
                json!({ "id": "live" }),
            )));
        snapshot.conversation.leaf_id = Some("live".into());
        let detail = Arc::new(snapshot);
        fixture.snapshots.insert(key.clone(), detail.clone());
        fixture.project(true);
        assert!(fixture.rows[0].transcript.is_empty());
        assert_eq!(fixture.rows[0].reading_namespace, 0);
        assert!(!fixture.inbox.reading_available(&key));

        assert!(
            fixture
                .inbox
                .update_detail_reading(key.clone(), Some(detail))
        );
        fixture.project(true);
        let transcript = fixture.rows[0].transcript.clone();
        let namespace = fixture.rows[0].reading_namespace;
        assert!(!transcript.is_empty());
        assert_ne!(namespace, 0);

        assert!(fixture.inbox.update_detail_reading(key.clone(), None));
        fixture.project(true);
        assert!(!fixture.inbox.reading_available(&key));
        assert_eq!(fixture.rows[0].transcript, transcript);
        assert_eq!(fixture.rows[0].reading_namespace, namespace);
    }

    #[test]
    fn navigation_is_fenced_by_the_published_reading_handle() {
        let mut fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        let mut snapshot = (*fixture.snapshots[&key]).clone();
        snapshot
            .conversation
            .timeline
            .push(TimelineItem::Message(NormalizedMessage::new(
                MessageRole::User,
                vec![ContentBlock::Text("hello".into())],
                json!({ "id": "live" }),
            )));
        snapshot.conversation.leaf_id = Some("live".into());
        fixture
            .inbox
            .update_detail_reading(key.clone(), Some(Arc::new(snapshot)));
        fixture.project(true);

        let namespace = fixture.rows[0].reading_namespace;
        let row = fixture.rows[0].transcript[0].id;
        let tail_sample = NavigationIntent {
            namespace,
            sequence: 1,
            action: Navigation::Viewport {
                sample: ViewportSample {
                    anchor: ViewportAnchor { row, intra: 0.0 },
                    visible: vec![row],
                    following: true,
                },
                projection: PublishedProjection::new(&fixture.rows[0].transcript),
                measured_at: Instant::now(),
            },
        };
        assert!(fixture.inbox.history.navigate(&key, tail_sample).unwrap());
        let navigation = fixture.inbox.history_navigation(&key).unwrap();
        assert!(navigation.following, "sampling the tail must not pause it");
        assert!(navigation.anchor.is_none(), "tail sampling must not pin it");
        assert_eq!(fixture.inbox.history_viewport(&key).unwrap().visible, [row]);

        let follow = NavigationIntent {
            namespace,
            sequence: 2,
            action: Navigation::Follow(false),
        };
        assert!(fixture.inbox.history.navigate(&key, follow).unwrap());
        let intent = NavigationIntent {
            namespace,
            sequence: 3,
            action: Navigation::Viewport {
                sample: ViewportSample {
                    anchor: ViewportAnchor { row, intra: 0.0 },
                    visible: vec![row],
                    following: false,
                },
                projection: PublishedProjection::new(&fixture.rows[0].transcript),
                measured_at: Instant::now(),
            },
        };
        assert!(
            fixture
                .inbox
                .history
                .navigate(&key, intent.clone())
                .unwrap()
        );
        let navigation = fixture.inbox.history_navigation(&key).unwrap();
        assert_eq!(navigation.anchor.map(|anchor| anchor.row), Some(row));
        assert_eq!(
            navigation.latest_revision, 0,
            "viewport navigation is not a JumpLatest epoch"
        );
        assert!(
            !fixture
                .inbox
                .history
                .navigate(&key, intent.clone())
                .unwrap(),
            "a stale sequence is ignored"
        );

        let jump = NavigationIntent {
            namespace,
            sequence: 4,
            action: Navigation::JumpLatest,
        };
        assert!(fixture.inbox.history.navigate(&key, jump).unwrap());
        assert!(fixture.inbox.history_viewport(&key).is_none());
        let navigation = fixture.inbox.history_navigation(&key).unwrap();
        assert!(navigation.following);
        assert!(navigation.anchor.is_none());
        assert_eq!(fixture.inbox.history_paging(&key).unwrap().pages, 0);

        // A reader can reverse direction before the jump's replacement namespace
        // is projected. Follow is a lane mode, so it must survive that splice.
        let follow_after_jump = NavigationIntent {
            namespace,
            sequence: 5,
            action: Navigation::Follow(false),
        };
        assert!(
            fixture
                .inbox
                .history
                .navigate(&key, follow_after_jump)
                .unwrap()
        );
        fixture.project(true);
        let navigation = fixture.inbox.history_navigation(&key).unwrap();
        assert!(!navigation.following);
        assert!(navigation.anchor.is_none());
        assert_eq!(navigation.latest_revision, 4);
    }

    #[test]
    fn captures_require_visible_current_detail_even_when_rows_and_counters_repeat() {
        use morino_domain::session::history::{CanonicalEntryKind, EntryMeta};

        use crate::controller::details::Demand;

        let mut fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        let mut snapshot = (*fixture.snapshots[&key]).clone();
        let mut message = NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("visible committed text".into())],
            json!({}),
        );
        message.source_entry_id = Some("saved-entry".into());
        snapshot.conversation.timeline = vec![TimelineItem::HistoryMessage(message)];
        let mut meta = EntryMeta::without_raw(Some("saved-entry".into()), None, None);
        meta.canonical_kind = CanonicalEntryKind::Message;
        snapshot.conversation.history_entries = vec![meta];
        let stamp = ViewportSource {
            service: fixture.backend.service.clone(),
            publication: NonZeroU64::new(7).unwrap(),
        };
        fixture.inbox.update_detail_with_viewport_source(
            key.clone(),
            Some(Arc::new(snapshot.clone())),
            Some(stamp.clone()),
        );
        fixture.project(true);
        let rows = fixture.rows[0].transcript.clone();
        let row = rows[0].id;
        let namespace = fixture.rows[0].reading_namespace;
        let visible_since = Instant::now();
        let measured_at = visible_since + Duration::from_nanos(1);
        let send = |fixture: &Fixture, request, sequence, rows: &Arc<_>| {
            fixture
                .mailbox
                .navigate_messages(
                    request,
                    key.clone(),
                    NavigationIntent {
                        namespace,
                        sequence,
                        action: Navigation::Viewport {
                            sample: ViewportSample {
                                anchor: ViewportAnchor { row, intra: 7.0 },
                                visible: vec![row],
                                following: true,
                            },
                            projection: PublishedProjection::new(rows),
                            measured_at,
                        },
                    },
                )
                .unwrap();
        };
        let backend: BackendHandle = fixture.backend.clone();
        let root = tempfile::tempdir().unwrap();
        let mut bookmarks = viewport_cache::Cache::open_bookmarks(root.path().to_path_buf());
        let mut excerpts = viewport_cache::Cache::memory();
        let mut dispatch = |fixture: &mut Fixture, visible, request| {
            let demand = Arc::new(Mutex::new(Some(Demand::replace(
                None,
                request,
                fixture.backend.service.clone(),
                if visible {
                    HashSet::from([key.clone()])
                } else {
                    HashSet::new()
                },
                Some(key.clone()),
                visible_since,
            ))));
            let outcome = fixture.inbox.dispatch_reading(
                &mut fixture.handle,
                Admission {
                    request,
                    published: request,
                    backend: Some(&backend),
                    owner: Some(&mut fixture.owner),
                    snapshots: &fixture.snapshots,
                    project: &|_| None,
                },
                Some(&fixture.backend.service),
                &demand,
                &mut bookmarks,
                &mut excerpts,
            );
            assert!(!outcome.changed, "measurement does not publish a new model");
            (bookmarks.get(&key), excerpts.get(&key))
        };
        send(&fixture, 1, 1, &rows);
        let (bookmark, excerpt) = dispatch(&mut fixture, false, 1);
        assert!(bookmark.is_none());
        assert!(excerpt.is_none());
        assert!(fixture.inbox.reading_available(&key)); // Inspector may still need detail.
        assert!(fixture.inbox.captured_viewport(&key).is_none());
        send(&fixture, 1, 2, &rows);
        let (bookmark, excerpt) = dispatch(&mut fixture, true, 1);
        let bookmark = bookmark.unwrap();
        assert_eq!(bookmark.source, stamp);
        assert_eq!(bookmark.capture.following, Some(true));
        assert!(bookmark.capture.rows.is_empty());
        let excerpt = excerpt.unwrap();
        assert_eq!(excerpt.source, stamp);
        assert_eq!(excerpt.capture.intra, 7.0);
        let captured = fixture.inbox.captured_viewport(&key).unwrap();
        assert_eq!(captured.anchor.entry_id.as_ref(), "saved-entry");
        assert_eq!(
            captured.rows[0].blocks[0].text.as_ref(),
            "visible committed text"
        );
        assert_eq!(captured.intra, 7.0);
        assert_eq!(fixture.inbox.stamped_viewport(&key).unwrap().1, &stamp);
        assert!(fixture.inbox.history_navigation(&key).unwrap().following);

        fixture.inbox.update_detail_reading(key.clone(), None);
        assert!(fixture.inbox.captured_viewport(&key).is_none());
        assert!(fixture.inbox.stamped_viewport(&key).is_none());
        // A fresh baseline may repeat all its counters and even the exact RowId
        // but no longer confirm the record. Old measurements never cross it.
        snapshot.conversation.history_entries[0].canonical_kind = CanonicalEntryKind::Unknown;
        fixture
            .inbox
            .update_detail_reading(key.clone(), Some(Arc::new(snapshot.clone())));
        send(&fixture, 2, 3, &rows);
        dispatch(&mut fixture, true, 2);
        assert!(fixture.inbox.history_viewport(&key).is_none());
        fixture.project(true);
        let next = fixture.rows[0].transcript.clone();
        assert_eq!(next[0].id, row);
        assert_eq!(fixture.rows[0].reading_namespace, namespace);
        send(&fixture, 2, 4, &rows);
        dispatch(&mut fixture, true, 2);
        assert!(fixture.inbox.history_viewport(&key).is_none());
        send(&fixture, 1, 5, &next);
        dispatch(&mut fixture, true, 2);
        assert!(fixture.inbox.history_viewport(&key).is_none());
        send(&fixture, 2, 6, &next);
        dispatch(&mut fixture, true, 2);
        assert!(fixture.inbox.history_viewport(&key).is_some());
        // The excerpt is process-local preview material, not authority: a sample
        // from a rewritten record may be measured but can never be stamped.
        assert!(fixture.inbox.stamped_viewport(&key).is_none());

        snapshot.conversation.history_entries[0].canonical_kind = CanonicalEntryKind::Message;
        snapshot.transcript.sources += 1;
        fixture
            .inbox
            .update_detail_reading(key.clone(), Some(Arc::new(snapshot)));
        send(&fixture, 2, 7, &next);
        dispatch(&mut fixture, true, 2);
        assert!(fixture.inbox.history_viewport(&key).is_none());
        fixture.project(true);
        let current = fixture.rows[0].transcript.clone();
        send(&fixture, 2, 8, &current);
        dispatch(&mut fixture, true, 2);
        assert!(fixture.inbox.captured_viewport(&key).is_some());
        fixture.inbox.forget_detail_reading(&key);
        assert!(fixture.inbox.captured_viewport(&key).is_none());
        assert_eq!(fixture.backend.admitted.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn passive_viewports_coalesce_outside_the_command_queue() {
        let mut fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        let mut snapshot = (*fixture.snapshots[&key]).clone();
        snapshot
            .conversation
            .timeline
            .push(TimelineItem::Message(NormalizedMessage::new(
                MessageRole::User,
                vec![ContentBlock::Text("visible".into())],
                json!({ "id": "visible" }),
            )));
        snapshot.conversation.leaf_id = Some("visible".into());
        fixture
            .inbox
            .update_detail_reading(key.clone(), Some(Arc::new(snapshot)));
        fixture.project(true);
        let namespace = fixture.rows[0].reading_namespace;
        let row = fixture.rows[0].transcript[0].id;
        let projection = PublishedProjection::new(&fixture.rows[0].transcript);
        let sample = |sequence, intra| NavigationIntent {
            namespace,
            sequence,
            action: Navigation::Viewport {
                sample: ViewportSample {
                    anchor: ViewportAnchor { row, intra },
                    visible: vec![row],
                    following: true,
                },
                projection: projection.clone(),
                measured_at: Instant::now(),
            },
        };
        // More measurements than the entire command budget leave room for the
        // user's navigation; only the most recent exact reading is sampled.
        for index in 1..=2 * COMMANDS as u64 {
            fixture
                .mailbox
                .navigate_messages(1, key.clone(), sample(index + 1, index as f32))
                .unwrap();
        }
        fixture
            .mailbox
            .navigate_messages(1, key.clone(), sample(1, 0.0))
            .unwrap();
        let backend: BackendHandle = fixture.backend.clone();
        let dispatch = |fixture: &mut Fixture, request| {
            fixture.inbox.dispatch_with_visible_viewports(
                &mut fixture.handle,
                Admission {
                    request,
                    published: request,
                    backend: Some(&backend),
                    owner: Some(&mut fixture.owner),
                    snapshots: &fixture.snapshots,
                    project: &|_| None,
                },
                |_, _| true,
            )
        };
        let outcome = dispatch(&mut fixture, 1);
        assert!(
            !outcome.changed,
            "passive tail sample needs no new publication"
        );
        assert_eq!(
            fixture.inbox.history_viewport(&key).unwrap().anchor.intra,
            (2 * COMMANDS) as f32
        );
        assert!(fixture.inbox.history_navigation(&key).unwrap().following);

        let sequence = 2 * COMMANDS as u64 + 2;
        fixture
            .mailbox
            .navigate_messages(1, key.clone(), sample(sequence, 1.0))
            .unwrap();
        fixture
            .mailbox
            .navigate_messages(
                1,
                key.clone(),
                NavigationIntent {
                    namespace,
                    sequence: sequence + 1,
                    action: Navigation::JumpLatest,
                },
            )
            .expect("samples cannot fill the command queue");
        let outcome = dispatch(&mut fixture, 1);
        assert!(outcome.error.is_none());
        assert!(fixture.inbox.history_viewport(&key).is_none());
        assert_eq!(fixture.backend.admitted.load(Ordering::SeqCst), 0);
    }

    /// History paging needs a real query admission seam. `CommandBackend` only
    /// serves command requests, so these mailbox tests use a minimal backend that
    /// retains history queries for explicit answers by the test.
    struct HistoryBackend {
        service: ServiceId,
        queue: RequestQueue<Query, QueryResult>,
        receiver: Mutex<RequestReceiver<Query, QueryResult>>,
        refusal: Mutex<Option<ErrorCode>>,
    }

    impl HistoryBackend {
        fn start(service: &ServiceId) -> Arc<Self> {
            let (queue, receiver) =
                RequestQueue::bounded(service.clone(), NonZeroUsize::new(8).unwrap());
            Arc::new(Self {
                service: service.clone(),
                queue,
                receiver: Mutex::new(receiver),
                refusal: Mutex::new(None),
            })
        }

        fn refuse(&self, code: ErrorCode) {
            *self.refusal.lock().unwrap() = Some(code);
        }

        fn answer(&self, result: Result<QueryResult, BackendError>) {
            let admitted = self
                .receiver
                .lock()
                .unwrap()
                .try_recv()
                .expect("a history query should be admitted");
            assert!(admitted.completion.begin_execution().unwrap());
            admitted.completion.complete(result).unwrap();
        }

        fn has_query(&self) -> bool {
            self.receiver.lock().unwrap().try_recv().is_ok()
        }
    }

    impl Backend for HistoryBackend {
        fn identity(&self) -> ServiceId {
            self.service.clone()
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                sessions: true,
                settings: false,
                extensions: false,
                files: false,
                file_save: false,
                workspace_registry: false,
                request_capacity: NonZeroUsize::new(8).unwrap(),
                subscription_capacity: NonZeroUsize::new(1).unwrap(),
                lifetime: LocalLifetimePolicy::desktop(),
            }
        }

        fn command(&self, _: api::Command) -> Result<RequestHandle<CommandResult>, BackendError> {
            Err(BackendError::new(
                ErrorCode::Unsupported,
                "history mailbox fixture has no commands",
            ))
        }

        fn query(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
            if let Some(code) = *self.refusal.lock().unwrap() {
                return Err(BackendError::new(code, "SECRET-history-request"));
            }
            self.queue.submit(query)
        }

        fn snapshot_subscribe(
            &self,
            _: Vec<ResourceKey>,
            _: Option<Wake>,
        ) -> Result<SnapshotSubscription, BackendError> {
            Err(BackendError::new(
                ErrorCode::Unsupported,
                "history mailbox fixture has no snapshots",
            ))
        }

        fn cancel(&self, _: &RequestId) -> Result<Cancellation, BackendError> {
            Err(BackendError::new(
                ErrorCode::Unsupported,
                "history mailbox fixture has no cancellation",
            ))
        }
    }

    #[test]
    fn new_unnamed_session_does_not_query_for_earlier_messages() {
        let mut fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        let snapshot = Arc::make_mut(fixture.snapshots.get_mut(&key).unwrap());
        assert!(snapshot.summary.name.is_none());
        // A provider can announce a session path before it writes any history.
        snapshot.summary.session_file = Some("announced.jsonl".into());
        snapshot.reading_window = Some(ReadingWindow {
            timeline_start: 0,
            omitted_entries: 0,
        });
        let backend = HistoryBackend::start(&fixture.backend.service);
        let handle: BackendHandle = backend.clone();

        assert!(
            fixture
                .inbox
                .history
                .project(&key, &fixture.backend.service, snapshot)
                .is_some()
        );
        fixture.mailbox.load_older(1, key.clone(), None).unwrap();
        let project = fixture.project.clone();
        let outcome = fixture.inbox.dispatch(
            &mut fixture.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&handle),
                owner: Some(&mut fixture.owner),
                snapshots: &fixture.snapshots,
                project: &|_| Some(project.clone()),
            },
        );

        assert!(outcome.error.is_none());
        let paging = fixture.inbox.history_paging(&key).unwrap();
        assert!(!paging.has_older);
        assert!(!paging.loading);
        assert_eq!(paging.error, None);
        assert!(!backend.has_query());
    }

    #[test]
    fn history_load_failure_is_published_by_the_pager_without_an_app_toast() {
        let mut fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        fixture.inbox.update_detail_reading(
            key.clone(),
            Some(Arc::new(super::super::history::paging_snapshot(&key))),
        );
        let backend = HistoryBackend::start(&fixture.backend.service);
        backend.refuse(ErrorCode::ReadFailed);
        let handle: BackendHandle = backend.clone();

        fixture.mailbox.load_older(1, key.clone(), None).unwrap();
        let project = fixture.project.clone();
        let outcome = fixture.inbox.dispatch(
            &mut fixture.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&handle),
                owner: Some(&mut fixture.owner),
                snapshots: &fixture.snapshots,
                project: &|_| Some(project.clone()),
            },
        );

        assert!(outcome.changed, "the load command dirtied its lane");
        assert!(
            outcome.error.is_none(),
            "the pager owns a history failure; it must not become an App toast"
        );
        assert!(fixture.inbox.dirty.contains(&key));
        let paging = fixture.inbox.history_paging(&key).unwrap();
        assert_eq!(paging.error, Some(ErrorCode::ReadFailed));
        assert!(!paging.loading);
        assert_eq!(paging.pages, 0);
        assert!(paging.has_older);
        assert!(!backend.has_query(), "only the refused admission was made");
    }

    #[test]
    fn history_retry_runs_after_dispatch_navigation_and_marks_its_lane_dirty() {
        let mut fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        let service = fixture.backend.service.clone();
        let backend = HistoryBackend::start(&service);
        let handle: BackendHandle = backend.clone();
        let base = Instant::now();
        let ticks = Arc::new(AtomicU64::new(0));
        fixture.inbox.history.set_clock({
            let ticks = ticks.clone();
            move || base + Duration::from_millis(ticks.load(Ordering::SeqCst))
        });

        let snapshot = Arc::new(super::super::history::paging_snapshot(&key));
        fixture
            .inbox
            .update_detail_reading(key.clone(), Some(snapshot.clone()));
        let wait = |inbox: &mut SessionInbox| {
            inbox
                .history
                .request(&handle, &service, &snapshot, 1, false)
                .unwrap();
            backend.answer(Err(BackendError::new(
                ErrorCode::QueueFull,
                "SECRET-queue-full",
            )));
            assert!(inbox.history.poll_current(&key, 1));
            assert_eq!(inbox.history_paging(&key).unwrap().error, None);
        };

        wait(&mut fixture.inbox);
        fixture
            .mailbox
            .navigate_messages(
                1,
                key.clone(),
                NavigationIntent {
                    namespace: 0,
                    sequence: 1,
                    action: Navigation::JumpLatest,
                },
            )
            .unwrap();
        let project = fixture.project.clone();
        let outcome = fixture.inbox.dispatch(
            &mut fixture.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&handle),
                owner: Some(&mut fixture.owner),
                snapshots: &fixture.snapshots,
                project: &|_| Some(project.clone()),
            },
        );
        assert!(outcome.changed);
        assert!(outcome.error.is_none());
        assert!(!backend.has_query(), "JumpLatest cancels the waiting retry");
        let paging = fixture.inbox.history_paging(&key).unwrap();
        assert!(!paging.loading);
        assert_eq!(paging.error, None);
        assert_eq!(paging.pages, 0);

        // A later due retry is admitted by the command pass itself; no timer wakes
        // the worker. Its lane is marked dirty so the row republishes.
        wait(&mut fixture.inbox);
        ticks.store(150, Ordering::SeqCst);
        let outcome = fixture.inbox.dispatch(
            &mut fixture.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&handle),
                owner: Some(&mut fixture.owner),
                snapshots: &fixture.snapshots,
                project: &|_| Some(project.clone()),
            },
        );
        assert!(outcome.changed, "an admitted retry dirties its lane");
        assert!(outcome.error.is_none());
        assert!(fixture.inbox.dirty.contains(&key));
        assert!(backend.has_query(), "the due retry reached the backend");
        assert!(fixture.inbox.history_paging(&key).unwrap().loading);
    }

    #[test]
    fn load_older_reports_the_real_mailbox_capacity_and_carries_only_the_follow_pause() {
        let fixture = Fixture::new();
        let key = fixture.rows[0].key.clone();
        for _ in 0..COMMANDS - 1 {
            fixture.mailbox.load_older(1, key.clone(), None).unwrap();
        }
        let intent = NavigationIntent {
            namespace: 0,
            sequence: 1,
            action: Navigation::Follow(false),
        };
        fixture
            .mailbox
            .load_older(1, key.clone(), Some(intent))
            .expect("the final slot accepts the combined load");
        assert_eq!(
            fixture.mailbox.load_older(1, key.clone(), None),
            Err(ErrorCode::QueueFull)
        );

        // Drain through the real worker receiver: the combined pause is the last
        // accepted command, so it cannot be split into a refused second send.
        let mut last = None;
        for _ in 0..COMMANDS {
            last = Some(fixture.inbox.commands.try_recv().expect("accepted command"));
        }
        assert!(matches!(
            last,
            Some(Command::LoadOlder(
                _,
                _,
                Some(NavigationIntent {
                    action: Navigation::Follow(false),
                    ..
                }),
                HistoryRequest::Older,
            ))
        ));

        // The freed slot admits the next demand...
        fixture
            .mailbox
            .load_older(2, key.clone(), None)
            .expect("a drained slot accepts a new load");
        // ...and closing the worker half makes every later send terminal.
        drop(fixture.inbox);
        assert_eq!(
            fixture.mailbox.load_older(3, key, None),
            Err(ErrorCode::Closed)
        );
    }

    #[test]
    fn focus_on_observed_session_marks_composer_open_without_sending_open_session() {
        let mut f = Fixture::new();
        let key = f.rows[0].key.clone();
        let backend: BackendHandle = f.backend.clone();
        let directory = tempfile::tempdir().unwrap();
        let store = SessionDraftStore::new(
            directory.path().join("drafts"),
            DraftScope::new(
                key.workspace.backend.clone(),
                key.workspace.workspace.clone(),
            ),
        );
        f.handle
            .with(|owner| {
                owner.composers.insert_loaded_test_draft(
                    key.clone(),
                    store.start().unwrap(),
                    SessionDraft::default(),
                )
            })
            .unwrap();
        f.handle.reconcile(
            f.snapshots.get(&key).unwrap(),
            Some(&f.backend.service),
            false,
        );
        f.mailbox.focus(1, key.clone()).unwrap();
        let outcome = f.inbox.dispatch(
            &mut f.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&backend),
                owner: Some(&mut f.owner),
                snapshots: &f.snapshots,
                project: &|_| None,
            },
        );
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(
            f.backend.try_next().is_none(),
            "focusing an already-observed session must never emit Command::OpenSession"
        );
        let view = f
            .handle
            .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
        assert!(view.send_context_ready, "{:?}", view.status);
    }

    #[test]
    fn restore_detail_hints_never_restores_missing_sessions_and_keeps_open_hints() {
        let mut f = Fixture::new();
        let open_key = f.rows[0].key.clone();
        let closed_key = f.backend.session("closed-elsewhere");
        let backend: BackendHandle = f.backend.clone();
        let request = std::sync::atomic::AtomicU64::new(1);
        let mut pending = HashSet::new();
        let project = f.project.clone();
        let error = f.inbox.restore_detail_hints(
            &mut f.handle,
            vec![open_key.clone(), closed_key.clone()],
            &mut pending,
            DetailRestore {
                request: 1,
                current_request: &request,
                published_request: 1,
                workspace: &f.backend.workspace,
                service: &f.backend.service,
                backend: &backend,
                snapshots: &f.snapshots,
                project: &|_| Some(project.clone()),
            },
        );
        assert!(error.is_none(), "{error:?}");
        assert!(pending.contains(&open_key));
        assert!(!pending.contains(&closed_key));
        assert!(
            f.backend.try_next().is_none(),
            "stale saved tab hints must never emit Command::OpenSession"
        );
    }
}
