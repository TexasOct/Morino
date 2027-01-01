//! Retained state and lifecycle for one open Pi session.
//!
//! This resource stays free of GPUI. The session panel adapter
//! owns entities such as the message scroller, tasks, and `Subscription`s while
//! this resource owns the retained state those entities read and write.
//!
//! Exactly one [`SessionResource`] is retained per [`SessionId`] while that
//! session has an open tab. It owns everything that must survive focus changes,
//! pane moves, locale or theme changes, and suspended rendering:
//!
//! - the normalized [`ConversationState`]: timeline, drafts, steering and follow-up queues,
//!   activities, extension dialogs/widgets, model and thinking-level markers;
//! - the owned runtime generation and the catalog runtime state;
//! - [`PresentationState`]: active/inactive, composer delivery mode, expanded timeline rows;
//! - the close decision and the matching runtime generation; the controller owns bounded shutdown
//!   and its forced fallback.
//!
//! No type here is GPUI. It holds no entity, task, or `Subscription`. The
//! caller (a session panel or the shell) owns those and
//! drops them when the resource reports a close directive, which is why the
//! close API returns [`CloseRequest`] and [`StopDirective`]
//! instead of performing teardown itself.
//!
//! It also never parses Pi protocol payloads. Transport decoding stays in
//! `src/pi`; [`SessionResource::route_runtime_event`] consumes already
//! normalized [`AgentEnvelope`] values and applies only model-side effects.
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    error::Error,
    fmt,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use morino_agent_protocol::{
    AgentResponse, Receipt, SessionSelection, observation::ObservationProducer,
    response::CommandInventory,
};
use morino_domain::{
    ConversationDrafts, ConversationState, RuntimeState, SessionId, SessionSummary,
    session::{
        activity::ObservedToolTiming,
        event::SessionEvent,
        permission::PermissionRequest,
        presentation::{ClosePhase, CloseRequest, ComposerMode, StopDirective},
        queue::QueueState,
    },
};
use morino_logging::Logger;
mod admission;
mod commands;
mod history;
mod observation;
mod provenance;
mod routing;
pub mod settings;
mod state;
mod task;
mod workspace;

pub use admission::RuntimePreviewAdmissionError;
pub use commands::command_name;
pub use provenance::TranscriptRevision;

use crate::runtime::{AgentEnvelope, AgentEvent};

/// Permission token for the runtime generation currently owned by a resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeLease {
    generation: u64,
}

impl RuntimeLease {
    /// Process generation reported by the runtime supervisor.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Why a resource refused to attach another runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeAttachError {
    /// A live runtime is already attached. Focus the existing tab instead of
    /// starting a second runtime for the same session identity.
    AlreadyAttached { generation: u64 },
    /// A close decision or stop is in progress; it accepts no new runtime.
    Closing,
    /// The resource was released by a completed close.
    Disposed,
    /// The generation is not newer than one this resource already owned.
    ///
    /// Process generations only move forward, so reusing or stepping back to an
    /// older generation would let late events from the superseded runtime pass
    /// the generation check.
    StaleGeneration { generation: u64, latest: u64 },
}

impl fmt::Display for RuntimeAttachError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyAttached { generation } => {
                write!(
                    formatter,
                    "runtime generation {generation} is already attached"
                )
            }
            Self::Closing => formatter.write_str("session resource is closing"),
            Self::Disposed => formatter.write_str("session resource is disposed"),
            Self::StaleGeneration { generation, latest } => write!(
                formatter,
                "runtime generation {generation} is not newer than {latest}"
            ),
        }
    }
}

impl Error for RuntimeAttachError {}

/// Transient per-session presentation state.
///
/// `PresentationState` never mirrors conversation content; it only records how
/// this session is currently presented.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PresentationState {
    active: bool,
    composer_mode: ComposerMode,
    expanded_items: HashSet<String>,
}

impl PresentationState {
    /// True while this session is the mounted foreground tab.
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    pub(crate) fn composer_mode(&self) -> ComposerMode {
        self.composer_mode
    }

    pub(crate) fn set_composer_mode(&mut self, mode: ComposerMode) {
        self.composer_mode = mode;
    }

    /// Whether one timeline row is expanded in the conversation view.
    pub(crate) fn is_expanded(&self, item_id: &str) -> bool {
        self.expanded_items.contains(item_id)
    }

    /// Records the expansion state of one timeline row.
    pub(crate) fn set_expanded(&mut self, item_id: impl Into<String>, expanded: bool) {
        let item_id = item_id.into();
        if expanded {
            self.expanded_items.insert(item_id);
        } else {
            self.expanded_items.remove(&item_id);
        }
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
    }
}

/// Owned runtime generation. `attached` is false before the first start, after a
/// process exit, and after a completed close.
///
/// `latest` is the high-water mark of generations this resource has owned. It
/// survives detach and release, so a reused or backward generation can be
/// rejected instead of quietly re-authorizing stale events.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RuntimeSlot {
    generation: u64,
    attached: bool,
    latest: u64,
    parent_settled: bool,
    task: task::Task,
}

impl RuntimeSlot {
    fn lease(&self) -> Option<RuntimeLease> {
        self.attached.then_some(RuntimeLease {
            generation: self.generation,
        })
    }
}

/// Invalid close-state transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseStateError {
    /// Stop and Close was confirmed without a pending close request.
    NoDecisionPending,
    /// Stop and Close was confirmed after the resource was released.
    Released,
}

impl fmt::Display for CloseStateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NoDecisionPending => "no close decision is pending",
            Self::Released => "the session resource is already released",
        })
    }
}

impl Error for CloseStateError {}

/// Result of preparing one retained session for a workspace switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceSwitchPrepare {
    Ready { generation: Option<u64> },
    NeedsDecision { generation: Option<u64> },
}

/// Generation-bound result of committing a prepared workspace release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceSwitchCommit {
    Released,
    Stop { generation: u64 },
}

/// A workspace-switch token or captured generation no longer matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceSwitchError {
    NoPreparation,
    StalePreparation,
    DecisionRequired,
    Released,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WorkspacePreparation {
    token: u64,
    generation: Option<u64>,
    needs_decision: bool,
    approved: bool,
}

pub(crate) const DEFAULT_STOP_GRACE: Duration = Duration::from_millis(750);

/// Why a routed runtime event was rejected by its intended resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventRejection {
    /// The event names a different session; it belongs to another resource.
    ForeignSession,
    /// The event generation is not the attached generation: it is a late event
    /// from a superseded runtime, or no runtime is attached.
    StaleGeneration,
    /// The resource was released by a completed close.
    Disposed,
    /// The resource accepted Stop and Close; late events no longer mutate it.
    Closing,
}

/// Model-side result of routing one normalized runtime event.
#[derive(Clone, Debug, PartialEq)]
pub enum RoutedEvent {
    /// Applied to this resource's conversation and runtime state.
    Applied,
    /// An RPC response belongs to the session controller, not to the session
    /// model. Boxed to keep routed outcomes small.
    ///
    /// The controller correlates the response id with the command it issued and
    /// projects the payload: history batches from `get_entries`, `get_state`
    /// snapshots, session-name changes, model and thinking-level changes, and
    /// the `clear_queue`/`abort` acknowledgements. This resource only hands the
    /// raw response back, so there is a single response decoder in the process.
    RpcResponse(Box<AgentResponse>),
    /// Session-discovered facts without a command receipt.
    SelectionChanged(Box<SessionSelection>),
    /// Exact queued occurrence dispatched after this resource admitted its owner.
    PromptDispatched(Receipt),
    /// The Pi process exited; the caller must release the runtime handle.
    RuntimeExited { code: Option<i32> },
    /// Nothing changed.
    Rejected(EventRejection),
}

/// Private identity allocation; retains no resource or execution authority.
#[derive(Clone, Debug)]
pub struct RetainedOwner(Arc<()>);

impl RetainedOwner {
    pub fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Local identity of the source behind one resource's retained history.
///
/// A marker is allocated fresh whenever this resource adopts a different
/// session file or native session identity, so a source sequence A → B → A
/// yields a new marker even though the observed values repeat. Comparing
/// markers detects that a same-resource, same-runtime generation changed its
/// history source; a copied marker matches only its own clones.
///
/// This is an in-process identity token, not a native message key, a source
/// epoch, or a wire value: it carries no authority, has no equality or ordering
/// beyond [`Self::same_source`], and is never serialized or sent to a provider.
#[derive(Clone, Debug)]
pub struct HistorySource(Arc<()>);

impl HistorySource {
    /// Allocates a marker that matches only clones of itself.
    fn allocate() -> Self {
        Self(Arc::new(()))
    }

    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Revocable cache custody, separate from the native history read fence.
#[derive(Clone, Debug, Default)]
pub struct ViewportCustody(Arc<Mutex<bool>>);

impl ViewportCustody {
    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn with_current(&self, validated: &mut dyn FnMut()) -> bool {
        let Ok(revoked) = self.0.try_lock() else {
            return false;
        };
        if *revoked {
            return false;
        }
        validated();
        true
    }

    fn revoke(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }
}

/// All retained state for one open Pi session.
#[derive(Debug)]
pub struct SessionResource {
    logger: Option<Logger>,
    observation_producer: ObservationProducer,
    retained_owner: RetainedOwner,
    /// History-source identity; rotates on source changes, not on ownership.
    history_source: HistorySource,
    viewport_custody: Option<ViewportCustody>,
    pub settings: settings::SessionSettings,
    summary: SessionSummary,
    user_title: Option<String>,
    auto_name: Option<morino_domain::session::SessionAutoName>,
    observed_name: Option<String>,
    native_session_id: Option<SessionId>,
    runtime: RuntimeSlot,
    permissions: Vec<PermissionRequest>,
    /// Last expiry survives same-generation exit and snapshot coalescing.
    permission_timeout: Option<(u64, String)>,
    queue_state: Option<QueueState>,
    conversation: ConversationState,
    /// One complete current-generation inventory, shared by discovery and live
    /// observations. None is unknown; Some(empty) is an observed replacement.
    command_inventory: Option<CommandInventory>,
    command_inventory_version: u64,
    /// Slash commands this client submitted whose user message is still owed,
    /// keyed by the prompt version they belong to.
    pending_commands: VecDeque<(u64, String)>,
    /// Display command keyed by the exact user text Pi persisted for it.
    command_labels: HashMap<String, String>,
    /// Client correlation IDs awaiting their echoed visible user message.
    pending_client_message_ids: VecDeque<(u64, String)>,
    /// Client correlation IDs keyed by committed `source_entry_id`.
    client_message_ids_by_entry: HashMap<String, String>,
    // Current observations plus retained ID tombstones; None fences reuse.
    tool_clocks: BTreeMap<String, Option<ObservedToolTiming>>,
    transcript_revision: TranscriptRevision,
    /// Admission authority, separate from transcript row/cache invalidation.
    prompt_history_revision: u64,
    /// Queue admission tolerates same-owner live appends, not history replacement.
    queue_source_revision: u64,
    presentation: PresentationState,
    close: ClosePhase,
    workspace_preparation: Option<WorkspacePreparation>,
    stop_grace: Duration,
}

#[cfg(test)]
mod tests;
