//! Session, settings and delivery command payloads.
use std::path::PathBuf;

use crate::identity::{RequestId, RuntimeLease};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelChoice {
    pub provider: String,
    pub id: String,
}

impl ModelChoice {
    pub fn new(provider: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            id: id.into(),
        }
    }
}

/// Future level names remain verbatim. Capability validation is backend-owned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThinkingChoice(pub String);

impl ThinkingChoice {
    pub fn known_label(&self) -> Option<&'static str> {
        match self.0.as_str() {
            "off" => Some("Off"),
            "minimal" => Some("Minimal"),
            "low" => Some("Low"),
            "medium" => Some("Medium"),
            "high" => Some("High"),
            "xhigh" => Some("Xhigh"),
            "max" => Some("Max"),
            _ => None,
        }
    }

    pub fn display_label(&self) -> &str {
        self.known_label().unwrap_or(&self.0)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromptMode {
    Prompt,
    Steer,
    FollowUp,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExtensionAnswer {
    Text(String),
    Confirm(bool),
    Cancel,
}

/// Authority captured with the displayed session-discovered option inventory.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct SessionSettingsFence {
    pub lease: RuntimeLease,
    pub revision: u64,
}

impl SessionSettingsFence {
    pub fn new(lease: RuntimeLease, revision: u64) -> Self {
        Self { lease, revision }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SettingsChange {
    Model(ModelChoice),
    Thinking(ThinkingChoice),
    Option(octarium_domain::session::settings::SessionOptionChange),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SettingsIntent {
    /// Change the agent of this exact retained, not-yet-started session.
    SwitchDraftAgent {
        incarnation: u64,
        membership_epoch: u64,
        agent: String,
    },
    Refresh,
    Retry,
    Model(ModelChoice),
    Thinking(ThinkingChoice),
    /// Only legal inside `Fenced`; there is no dormant/local form.
    Option(octarium_domain::session::settings::SessionOptionChange),
    /// Session-only choices must retain their original lease and inventory.
    Fenced {
        fence: SessionSettingsFence,
        change: SettingsChange,
    },
}

/// Client-owned history provenance for restoration. A saved file stays saved
/// when unavailable; it never falls back to a new pathless Session.
#[derive(Clone, Debug)]
pub enum SessionOpenSource {
    /// Exact candidate returned by this workspace's successful discovery.
    /// Missing or changed staged provenance is rejected, never opened fresh.
    Discovered(octarium_domain::session::catalog::SessionSummary),
    Pathless,
    SavedFile(PathBuf),
}

/// Cached dormant display identity. Capacity is always learned from Backend's
/// actual model sources, independently of client restoration.
#[derive(Clone, Debug)]
pub struct InitialModel {
    pub identity: ModelChoice,
    pub name: String,
    pub reasoning: bool,
}

/// Initialization supplied on a fresh opening, before offline reads begin.
/// An already retained Session keeps its current state.
#[derive(Clone, Debug, Default)]
pub struct SessionInitialState {
    /// Immutable adapter identity requested only for a new opening.
    pub agent: Option<String>,
    pub name: Option<String>,
    pub model: Option<InitialModel>,
    pub thinking: Option<ThinkingChoice>,
    /// Explicit first-turn options selected before the runtime starts
    /// (permission/mode/provider options), applied before the first prompt.
    pub options: Vec<octarium_domain::session::settings::SessionOptionChange>,
}

#[derive(Clone, Debug)]
pub struct DeliveryReceipt {
    pub lease: RuntimeLease,
    /// Backend correlation, never a Pi envelope. Acceptance is not agent completion.
    pub request: RequestId,
    pub prompt_version: Option<u64>,
}
