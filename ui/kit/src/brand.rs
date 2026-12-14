//! Official agent artwork shared across product surfaces.
//!
//! One bundled mark per agent, keyed by the ACP registry id that names it and by
//! the product keys the daemon registers. Adapted agents ([`TerminalAgentKind`])
//! also own launch paths; every other mark is display-only, so an agent the client
//! can name but not yet drive still shows its own artwork instead of a placeholder.
use crate::style::dimension;
use nsh_core::{element::ImageSrc, prelude::*};
use octarium_domain::workspace::TerminalAgentKind;

/// One bundled agent mark: artwork, the agent it identifies and its other keys.
#[derive(Debug, PartialEq, Eq)]
pub struct AgentMark {
    /// The stable key, which is also the bundled asset's file stem.
    pub key: &'static str,
    /// The adapted agent this mark identifies; `None` for a display-only mark.
    pub adapted: Option<TerminalAgentKind>,
    /// Other keys that name the same agent: registry ids, product keys and the
    /// spellings older clients persisted.
    pub aliases: &'static [&'static str],
    pub markup: &'static str,
}

impl AgentMark {
    fn answers_to(&self, key: &str) -> bool {
        self.key == key || self.aliases.contains(&key)
    }
}

macro_rules! marks {
    ($(($key:literal, $adapted:expr, [$($alias:literal),* $(,)?])),* $(,)?) => {
        &[$(AgentMark {
            key: $key,
            adapted: $adapted,
            aliases: &[$($alias),*],
            markup: include_str!(concat!("../../../assets/icons/brand/", $key, ".svg")),
        }),*]
    };
}

/// Sorted by key so the table reads like the directory it embeds.
pub const MARKS: &[AgentMark] = marks![
    ("agoragentic-acp", None, []),
    ("amp-acp", None, ["amp"]),
    (
        "antigravity-acp",
        Some(TerminalAgentKind::Antigravity),
        ["agy", "antigravity"]
    ),
    ("auggie", None, []),
    ("autohand", None, []),
    ("bob", None, []),
    (
        "claude-code",
        Some(TerminalAgentKind::ClaudeCode),
        ["claude", "claude_code", "claude-acp"]
    ),
    ("cline", None, []),
    ("codebuddy-code", None, ["codebuddy"]),
    ("codex", Some(TerminalAgentKind::Codex), ["codex-acp"]),
    ("cortex-code", None, []),
    ("corust-agent", None, []),
    ("crow-cli", None, []),
    (
        "cursor",
        Some(TerminalAgentKind::Cursor),
        ["cursor-agent", "cursor-cli"]
    ),
    ("deepagents", None, []),
    ("devin", None, []),
    ("dimcode", None, []),
    (
        "factory-droid",
        Some(TerminalAgentKind::Droid),
        ["droid", "factory"]
    ),
    ("fast-agent", None, []),
    ("gemini", None, ["gemini-cli"]),
    (
        "github-copilot",
        Some(TerminalAgentKind::Copilot),
        ["github-copilot-cli", "copilot"]
    ),
    ("glm-acp-agent", None, ["glm"]),
    ("goose", None, []),
    ("grok-build", None, ["grok"]),
    ("harn", None, []),
    ("junie", None, ["jetbrains-junie"]),
    (
        "kilo",
        Some(TerminalAgentKind::Kilo),
        ["kilo-code", "kilocode"]
    ),
    ("kimchi", None, []),
    ("kimi", None, ["kimi-code", "kimi-cli"]),
    ("kiro", None, []),
    ("minimax-code", None, []),
    ("minion-code", None, []),
    ("mistral-vibe", None, ["mistral", "vibe"]),
    ("muse-code", None, []),
    ("nova", None, []),
    (
        "opencode",
        Some(TerminalAgentKind::OpenCode),
        ["opencode-acp"]
    ),
    ("pi", Some(TerminalAgentKind::Pi), ["pi-acp"]),
    ("poolside", None, []),
    ("qoder", None, []),
    ("qwen-code", None, ["qwen"]),
    ("sigit", None, []),
    ("stakpak", None, []),
];

/// The mark a registered product or ACP registry key names. Unknown agents have
/// none, and a display label is never a key.
pub fn agent_mark(key: &str) -> Option<&'static AgentMark> {
    let key = key.trim().to_ascii_lowercase();
    let key = key.as_str();
    MARKS.iter().find(|mark| mark.answers_to(key))
}

/// The mark of an adapted agent. Every [`TerminalAgentKind`] has one.
pub fn adapted_mark(kind: TerminalAgentKind) -> &'static AgentMark {
    MARKS
        .iter()
        .find(|mark| mark.adapted == Some(kind))
        .expect("every adapted agent has a bundled mark")
}

/// A decorative agent mark. The containing control supplies its accessible name.
/// Authored brand colors are preserved; monochrome marks inherit the foreground.
pub fn mark_icon(mark: &AgentMark) -> Svg {
    sized(mark, dimension::ICON)
}

pub fn agent_icon(kind: TerminalAgentKind) -> Svg {
    mark_icon(adapted_mark(kind))
}

pub fn composer_mark(mark: &AgentMark) -> Svg {
    sized(mark, dimension::COMPOSER_AGENT_MARK)
}

fn sized(mark: &AgentMark, size: f32) -> Svg {
    svg(ImageSrc::svg_markup(mark.markup))
        .flex_none()
        .w(px(size))
        .h(px(size))
        // Intrinsic SVG dimensions must not inflate an ancestor's scroll range.
        .overflow_hidden()
}

#[cfg(test)]
mod tests;
