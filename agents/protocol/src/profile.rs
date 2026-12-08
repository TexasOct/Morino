//! Static facts about an agent, and how its tools are presented.
//!
//! Tool *names* are agent vocabulary. The product only needs a rendering
//! category vocabulary. This descriptor does not replace existing UI layouts
//! that also depend on tool arguments or specific affordances.

use crate::{
    approval::AutoApproveMode,
    capability::{AgentAvailability, AgentCapabilities},
    identity::AgentIdentity,
};

/// Whether settings can be discovered without starting a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsDiscovery {
    #[default]
    Offline,
    Session,
}

/// Conservative pre-runtime text policy, owned by the registered product.
/// Images need separate model-specific evidence and are not authorized here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceReservationInputPolicy {
    /// Exact UTF-8 bytes AFTER shared text-file framing; None means no explicit
    /// adapter text ceiling, not an unbounded transport request.
    pub max_text_bytes: Option<usize>,
}

/// Read-only descriptor of one agent implementation.
pub trait AgentProfile: Send + Sync {
    fn identity(&self) -> AgentIdentity;

    fn capabilities(&self) -> AgentCapabilities;

    /// Discovery policy is static and side-effect-free; an empty catalog is not
    /// evidence that a session must be started.
    fn settings_discovery(&self) -> SettingsDiscovery {
        SettingsDiscovery::Offline
    }

    /// Cached availability only: this call must never spawn a process or initialize
    /// discovery on a foreground identity read. Unprobed remains Unknown.
    fn availability(&self) -> AgentAvailability {
        AgentAvailability::Unknown
    }

    /// Pure product-owned first-Send reservation policy. No probe, catalog read
    /// or process launch is permitted. Missing evidence refuses reservation.
    fn workspace_reservation_input_policy(&self) -> Option<WorkspaceReservationInputPolicy> {
        None
    }

    /// Allocate and validate an active child request without performing I/O.
    /// Native argument/encoding constraints remain implementation-owned.
    fn new_subagent_inspection(
        &self,
        target: octarium_domain::session::subagents::SubagentInspectionTarget,
        limit: usize,
    ) -> Result<octarium_domain::session::subagents::SubagentInspectionRequest, String> {
        let _ = (target, limit);
        Err("subagent inspection is unsupported".into())
    }

    fn new_subagent_steering(
        &self,
        target: octarium_domain::session::subagents::observation::ObservationTarget,
        text: String,
    ) -> Result<octarium_domain::session::subagents::observation::ObservationSteerRequest, String>
    {
        let _ = (target, text);
        Err("subagent steering is unsupported".into())
    }

    /// How this agent's tool names map to presentation categories.
    fn tool_profile(&self) -> ToolDisplayProfile {
        ToolDisplayProfile::default()
    }

    /// Host-enforced unrestricted approval mode exposed inside the normal
    /// mode selector, when the product declares [`crate::Capability::AutoApproveMode`].
    fn auto_approve_mode(&self) -> Option<AutoApproveMode> {
        None
    }
}

pub(crate) use octarium_domain::session::tool::ToolCategory;

/// One matching rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolMatcher {
    Exact(String),
    Prefix(String),
}

impl ToolMatcher {
    fn matches(&self, name: &str) -> bool {
        match self {
            Self::Exact(expected) => name == expected,
            Self::Prefix(prefix) => name.starts_with(prefix.as_str()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRule {
    pub matcher: ToolMatcher,
    pub category: ToolCategory,
}

/// Ordered rules; first match wins, unmatched names fall back to
/// [`ToolCategory::Generic`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolDisplayProfile {
    rules: Vec<ToolRule>,
}

impl ToolDisplayProfile {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn exact(mut self, name: impl Into<String>, category: ToolCategory) -> Self {
        self.rules.push(ToolRule {
            matcher: ToolMatcher::Exact(name.into()),
            category,
        });
        self
    }

    pub fn prefix(mut self, prefix: impl Into<String>, category: ToolCategory) -> Self {
        self.rules.push(ToolRule {
            matcher: ToolMatcher::Prefix(prefix.into()),
            category,
        });
        self
    }

    pub fn resolve(&self, tool_name: &str) -> ToolCategory {
        self.rules
            .iter()
            .find(|rule| rule.matcher.matches(tool_name))
            .map_or(ToolCategory::Generic, |rule| rule.category)
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}
