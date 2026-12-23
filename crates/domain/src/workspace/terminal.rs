//! Durable managed-terminal intent. Native locator contents belong to the adapter.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalAgentKind {
    ClaudeCode,
    OpenCode,
    Codex,
    Pi,
    Antigravity,
    Kilo,
    Cursor,
    Copilot,
    Droid,
}
impl TerminalAgentKind {
    /// Built-in profiles in terminal menu order.
    pub const ALL: &'static [Self] = &[
        Self::ClaudeCode,
        Self::Codex,
        Self::OpenCode,
        Self::Pi,
        Self::Antigravity,
        Self::Kilo,
        Self::Cursor,
        Self::Copilot,
        Self::Droid,
    ];

    /// Known product names sent in the OSC 7501 `app` field.
    pub fn from_program_status_app(app: &str) -> Option<Self> {
        Some(match app {
            "pi" => Self::Pi,
            "claude-code" => Self::ClaudeCode,
            "codex" => Self::Codex,
            "opencode" => Self::OpenCode,
            "antigravity" => Self::Antigravity,
            "copilot" => Self::Copilot,
            "kilo" => Self::Kilo,
            "cursor" => Self::Cursor,
            "droid" => Self::Droid,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::OpenCode => "OpenCode",
            Self::Codex => "Codex",
            Self::Pi => "Pi",
            Self::Antigravity => "Antigravity",
            Self::Kilo => "Kilo Code",
            Self::Cursor => "Cursor",
            Self::Copilot => "GitHub Copilot",
            Self::Droid => "Factory Droid",
        }
    }
}

/// Persist intent even before an observer has supplied an exact resume target.
/// Unknown agents/versions remain saved but must not launch a shell or a new run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalAgentRestore {
    version: u32,
    agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    locator: Option<String>,
}
impl TerminalAgentRestore {
    pub fn new(kind: TerminalAgentKind) -> Self {
        Self {
            version: 1,
            agent: serde_json::to_value(kind)
                .expect("agent kind serializes")
                .as_str()
                .unwrap()
                .into(),
            locator: None,
        }
    }
    pub fn kind(&self) -> Option<TerminalAgentKind> {
        (self.version == 1)
            .then(|| serde_json::from_value(Value::String(self.agent.clone())).ok())
            .flatten()
    }
    pub fn locator(&self) -> Option<&str> {
        self.locator.as_deref()
    }
    pub fn with_locator(mut self, locator: Option<String>) -> Self {
        self.locator = locator;
        self
    }
    pub(crate) fn valid(&self) -> bool {
        !self.agent.is_empty()
            && self.agent.len() <= 64
            && !self.agent.chars().any(char::is_control)
            && self.locator.as_ref().is_none_or(|value| {
                !value.is_empty() && value.len() <= 8192 && !value.chars().any(char::is_control)
            })
    }
}
