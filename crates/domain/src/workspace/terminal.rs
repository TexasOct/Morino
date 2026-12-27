//! Durable managed-terminal intent. Native locator contents belong to the adapter.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Maximum UTF-8 byte length kept for a sanitized OSC 0/2 terminal title.
pub const MAX_OSC_TITLE_BYTES: usize = 256;

/// Strip control characters, trim outer whitespace, and truncate safely on a
/// UTF-8 character boundary within [`MAX_OSC_TITLE_BYTES`].
pub fn sanitize_osc_title(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.len() <= MAX_OSC_TITLE_BYTES {
        return trimmed.to_owned();
    }
    let mut end = MAX_OSC_TITLE_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].trim_end().to_owned()
}

fn is_osc_activity_glyph(ch: char) -> bool {
    matches!(
        ch,
        '\u{2800}'..='\u{28FF}'
            | '\u{25D0}'..='\u{25D3}'
            | '\u{25F4}'..='\u{25F7}'
            | '·'
            | '✢'
            | '✳'
            | '✶'
            | '✻'
            | '✽'
    )
}

/// Remove one or more leading recognized activity/spinner glyphs and their
/// trailing whitespace (following Herdr's `terminal_title_stripped` rules).
///
/// A glyph is only stripped when followed by whitespace or end-of-string so
/// ordinary text starting with punctuation is left intact.
pub fn strip_osc_title_activity_prefix(title: &str) -> &str {
    let mut rest = title.trim_start();
    loop {
        let mut chars = rest.chars();
        let Some(first) = chars.next() else {
            return "";
        };
        if !is_osc_activity_glyph(first) {
            return rest;
        }
        let after = chars.as_str();
        if after.is_empty() {
            return "";
        }
        if !after.starts_with(char::is_whitespace) {
            return rest;
        }
        rest = after.trim_start();
    }
}

/// Sanitize a raw OSC 0/2 window title and strip leading activity/spinner glyphs.
pub fn normalize_osc_title(raw: &str) -> String {
    let sanitized = sanitize_osc_title(raw);
    strip_osc_title_activity_prefix(&sanitized).to_owned()
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_osc_title_strips_controls_and_truncates_utf8_safely() {
        assert_eq!(sanitize_osc_title("  vim\tnotes\x07.md \n"), "vimnotes.md");
        let long = "界".repeat(100);
        let sanitized = sanitize_osc_title(&long);
        assert!(sanitized.len() <= MAX_OSC_TITLE_BYTES);
        assert_eq!(sanitized.chars().count(), 256 / 3);
    }

    #[test]
    fn strip_osc_title_activity_prefix_removes_spinners_and_preserves_plain_titles() {
        assert_eq!(strip_osc_title_activity_prefix("⠋ Working"), "Working");
        assert_eq!(
            strip_osc_title_activity_prefix("⠙⠹ Building"),
            "⠙⠹ Building"
        );
        assert_eq!(strip_osc_title_activity_prefix("⠋ ⠙ Building"), "Building");
        assert_eq!(strip_osc_title_activity_prefix("◐ Compiling"), "Compiling");
        assert_eq!(strip_osc_title_activity_prefix("◴ Testing"), "Testing");
        assert_eq!(strip_osc_title_activity_prefix("✳ Fix login"), "Fix login");
        assert_eq!(strip_osc_title_activity_prefix("✢ Review PR"), "Review PR");
        assert_eq!(strip_osc_title_activity_prefix("✻ Done"), "Done");
        assert_eq!(strip_osc_title_activity_prefix("· Idle"), "Idle");
        assert_eq!(strip_osc_title_activity_prefix("⠋"), "");
        assert_eq!(strip_osc_title_activity_prefix("✳   "), "");
        assert_eq!(strip_osc_title_activity_prefix("·dot"), "·dot");
        assert_eq!(
            strip_osc_title_activity_prefix("pi - Octarium"),
            "pi - Octarium"
        );
        assert_eq!(
            normalize_osc_title("  \x1b✳  Fix relay auth \n"),
            "Fix relay auth"
        );
    }
}
