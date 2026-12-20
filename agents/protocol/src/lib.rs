//! Agent-neutral port contract.
//!
//! This crate answers one question: **what does Octarium need from any agent, and
//! nothing about how a particular agent provides it.** A concrete implementation
//! (today Pi's JSONL/RPC subprocess, later others) lives below this contract and
//! owns its own wire types, process model, storage layout and version gates.
//!
//! # Boundary rules
//!
//! * Nothing here may name a wire command, event tag, JSONL shape, CLI flag, filesystem layout or
//!   product version of a specific agent.
//! * Values that describe the product are [`octarium_domain`] types: transcript entries, normalized
//!   messages, extension dialogs, subagent observations and session identity. This crate adds only
//!   the *transport* vocabulary around them: intents, envelopes, receipts, capabilities and status.
//! * Implementations may be richer than the contract. Under-declaring a capability is allowed;
//!   over-declaring it is a defect, which is why [`AgentCommandError::Unsupported`] exists.
//! * Live-session orchestration, catalog and optional active subagent control consume this
//!   vocabulary. Implementations own codecs; raw evidence is never a capability source.

pub mod approval;
pub mod capability;
pub mod catalog;
pub mod custody;
pub mod error;
pub mod event;
pub mod history;
pub mod identity;
pub mod intent;
pub mod launch;
pub mod model;
pub mod observation;
pub mod process_host;
pub mod profile;
pub mod registry;
pub mod response;
pub mod runtime;
pub mod subagents;

pub use approval::{AutoApproveMode, select_auto_approve_in, select_auto_approve_option};
pub use capability::{
    AgentAvailability, AgentCapabilities, AgentUnavailable, Capability, UnavailableReason,
};
pub use catalog::{
    AgentCatalog, CapturedHistory, CapturedHistorySource, SavedHistory, SavedOpening, SavedSession,
    SavedSessionBinding,
};
pub use custody::dispatch::QueueDispatchHold;
pub use custody::gate::QueueDispatchGate;
pub use custody::{QueueCustody, QueueDispatchPolicy};
pub use error::{AgentCatalogError, AgentCommandError, AgentStartError, AgentStopOutcome};
pub use event::{AgentDiagnostic, AgentEnvelope, AgentEvent, ExitReason};
pub use history::{
    HistoryContinuation, HistoryCursorScope, HistoryIndexLimits, HistoryOpenLimits, HistoryPage,
    HistoryPageError, HistoryPageLimits, HistoryPageSource, SavedHistoryWindow,
};
pub use identity::{
    AgentIdentity, AgentKey, AgentVersion, Generation, NativeSessionIdentity, NativeSessionRef,
};
pub use intent::{ExtensionReply, HistoryAnchor, PromptDelivery, Receipt, SessionIntent};
pub use launch::AgentLaunchRequest;
pub use model::{
    AvailableModel, ModelCapabilities, ModelCatalog, ModelCatalogReader, ModelDefaults,
    ModelIdentity, RecordedSelection, Selection, SessionSelection, SessionSettingsFacts,
};
pub use observation::{AgentObservation, ObservationOrigin};
pub use octarium_domain::session::model::ThinkingLevel;
pub use profile::{
    AgentProfile, AttachHistoryMode, SessionRecoverySupport, SettingsDiscovery, SettlementPolicy,
    ToolDisplayProfile, ToolMatcher, ToolRule, WorkspaceReservationInputPolicy,
};
pub use registry::{AgentFactory, AgentRegistration, AgentRegistry, RegistryError};
pub use response::{AgentResponse, ClearedQueue, ResponsePayload, SessionOperation};
pub use runtime::{
    AccountedPoll, AccountedPollBatch, AgentRuntimeHost, AgentStartResult, AgentStatus, AgentWake,
    BoundedPoll, BoundedPollBatch, PreparedStart, StartPreparation,
};
pub use subagents::{SubagentAction, SubagentCapabilities, SubagentObserver};
