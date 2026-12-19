//! Client-global keymap defaults.
//!
//! Shortcuts are a **client appearance-class setting**: they are product policy,
//! not widget input semantics and not protocol. This module owns the command
//! identities, the per-platform default strokes, the contexts a stroke is active
//! in, and the hint formatting. A renderer adapter installs these as its own key
//! bindings; widgets keep their own text/PTY input semantics.
//!
//! Persist only overrides; missing commands resolve through the default table.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Which platform's stroke column applies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Platform {
    MacOs,
    Other,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Other
        }
    }
}

/// Stable command identity used by keymap installation, hints and policy tests.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Shortcut {
    ComposerSend,
    ToggleSidebar,
    ToggleInspector,
    OpenSettings,
    OpenWorkspaceSearch,
    NewAgent,
    NewTerminal,
    OpenSubagents,
    SaveActiveFile,
    SelectAllRetainedText,
    TerminalCopy,
    TerminalPaste,
    TreeConfirm,
}

/// Fixed, locale-independent names of the workspace creation commands.
pub const AGENT_LABEL: &str = "Agent";
pub const TERMINAL_LABEL: &str = "Terminal";

/// Context shared by retained text participants and their scoped select-all.
pub const RETAINED_TEXT_CONTEXT: &str = "SessionDetailText";
/// Context of the terminal's application commands, never ordinary PTY bytes.
pub const TERMINAL_CONTEXT: &str = "Terminal";
/// Context of the file/resource tree's confirm command; navigation stays in the tree.
pub const TREE_CONTEXT: &str = "Tree";

struct KeySet {
    mac: &'static [&'static str],
    other: &'static [&'static str],
    context: Option<&'static str>,
}

const KEYS: [(Shortcut, KeySet); 13] = [
    (
        Shortcut::ComposerSend,
        KeySet {
            mac: &["cmd-enter"],
            other: &["ctrl-enter"],
            context: Some("Composer"),
        },
    ),
    (
        Shortcut::ToggleSidebar,
        KeySet {
            mac: &["cmd-shift-b"],
            other: &["ctrl-shift-b"],
            context: None,
        },
    ),
    (
        Shortcut::ToggleInspector,
        KeySet {
            mac: &["cmd-shift-i"],
            other: &["ctrl-shift-i"],
            context: None,
        },
    ),
    (
        Shortcut::OpenSettings,
        KeySet {
            mac: &["cmd-,"],
            other: &["ctrl-,"],
            context: None,
        },
    ),
    (
        Shortcut::OpenWorkspaceSearch,
        KeySet {
            mac: &["cmd-k"],
            other: &["ctrl-k"],
            context: None,
        },
    ),
    (
        Shortcut::NewAgent,
        KeySet {
            mac: &["cmd-n"],
            other: &["ctrl-n"],
            context: None,
        },
    ),
    (
        Shortcut::NewTerminal,
        KeySet {
            mac: &["cmd-shift-t"],
            other: &["ctrl-shift-t"],
            context: None,
        },
    ),
    (
        Shortcut::OpenSubagents,
        KeySet {
            mac: &["cmd-shift-a"],
            other: &["ctrl-shift-a"],
            context: None,
        },
    ),
    (
        Shortcut::SaveActiveFile,
        KeySet {
            mac: &["cmd-s"],
            other: &["ctrl-s"],
            context: None,
        },
    ),
    (
        Shortcut::SelectAllRetainedText,
        KeySet {
            mac: &["cmd-a"],
            other: &["ctrl-a"],
            context: Some(RETAINED_TEXT_CONTEXT),
        },
    ),
    // The tree owns arrow navigation and disclosure; only confirm is an
    // application command.
    (
        Shortcut::TreeConfirm,
        KeySet {
            mac: &["enter"],
            other: &["enter"],
            context: Some(TREE_CONTEXT),
        },
    ),
    // Both terminal clipboard spellings stay available. On non-macOS the
    // conventional Ctrl+Shift form is primary; bare Ctrl+C/V still reach the PTY.
    (
        Shortcut::TerminalCopy,
        KeySet {
            mac: &["cmd-c", "ctrl-shift-c"],
            other: &["ctrl-shift-c", "cmd-c"],
            context: Some(TERMINAL_CONTEXT),
        },
    ),
    (
        Shortcut::TerminalPaste,
        KeySet {
            mac: &["cmd-v", "ctrl-shift-v"],
            other: &["ctrl-shift-v", "cmd-v"],
            context: Some(TERMINAL_CONTEXT),
        },
    ),
];

impl Shortcut {
    /// Only commands currently exposed by the desktop client.
    pub const EDITABLE: &'static [Self] = &[
        Self::ComposerSend,
        Self::ToggleSidebar,
        Self::ToggleInspector,
        Self::OpenSettings,
        Self::SaveActiveFile,
    ];

    pub const ALL: &'static [Self] = &[
        Self::ComposerSend,
        Self::ToggleSidebar,
        Self::ToggleInspector,
        Self::OpenSettings,
        Self::OpenWorkspaceSearch,
        Self::NewAgent,
        Self::NewTerminal,
        Self::OpenSubagents,
        Self::SaveActiveFile,
        Self::SelectAllRetainedText,
        Self::TerminalCopy,
        Self::TerminalPaste,
        Self::TreeConfirm,
    ];

    fn keys(self) -> &'static KeySet {
        &KEYS
            .iter()
            .find(|(id, _)| *id == self)
            .expect("declared shortcut")
            .1
    }

    /// The default strokes this command owns on `platform`, primary first.
    pub fn keystrokes(self, platform: Platform) -> &'static [&'static str] {
        match platform {
            Platform::MacOs => self.keys().mac,
            Platform::Other => self.keys().other,
        }
    }

    /// The input context this command is scoped to, or `None` for global.
    pub fn context(self) -> Option<&'static str> {
        self.keys().context
    }

    /// Primary keyboard hint, derived from the same stroke the adapter binds.
    pub fn hint(self) -> String {
        self.hint_for(Platform::current())
    }

    pub fn hint_for(self, platform: Platform) -> String {
        format_hint(self.keystrokes(platform)[0], platform)
    }
}

fn format_hint(stroke: &str, platform: Platform) -> String {
    stroke
        .split('-')
        .map(|part| match part {
            "cmd" if platform == Platform::MacOs => "⌘".to_owned(),
            "cmd" => "Super".to_owned(),
            "shift" if platform == Platform::MacOs => "⇧".to_owned(),
            "alt" if platform == Platform::MacOs => "⌥".to_owned(),
            "ctrl" if platform == Platform::MacOs => "⌃".to_owned(),
            "ctrl" => "Ctrl".to_owned(),
            "shift" => "Shift".to_owned(),
            "alt" => "Alt".to_owned(),
            "enter" => "Enter".to_owned(),
            key => key.to_uppercase(),
        })
        .collect::<Vec<String>>()
        .join(" ")
}

/// Missing override follows the default; an explicit `Unbound` disables it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ShortcutOverride {
    Bound(String),
    Unbound,
}

/// `None` restores the default for one action, never clears another action.
pub type ShortcutPatch = BTreeMap<Shortcut, Option<ShortcutOverride>>;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ShortcutPreferences(BTreeMap<Shortcut, ShortcutOverride>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShortcutError {
    Unsupported,
    Reserved,
    Conflict(Shortcut),
}

impl ShortcutPreferences {
    pub fn apply(&mut self, patch: &ShortcutPatch) {
        for (&action, value) in patch {
            if let Some(value) = value {
                self.0.insert(action, value.clone());
            } else {
                self.0.remove(&action);
            }
        }
    }

    pub fn override_for(&self, action: Shortcut) -> Option<&ShortcutOverride> {
        self.0.get(&action)
    }

    pub fn stroke(&self, action: Shortcut, platform: Platform) -> Option<&str> {
        match self.override_for(action) {
            Some(ShortcutOverride::Bound(stroke)) => Some(stroke),
            Some(ShortcutOverride::Unbound) => None,
            None => action.keystrokes(platform).first().copied(),
        }
    }

    pub fn hint(&self, action: Shortcut, platform: Platform) -> Option<String> {
        self.stroke(action, platform)
            .map(|stroke| format_hint(stroke, platform))
    }

    pub fn validate(&self, platform: Platform) -> Result<(), ShortcutError> {
        for (&action, value) in &self.0 {
            if !Shortcut::EDITABLE.contains(&action) {
                return Err(ShortcutError::Unsupported);
            }
            let ShortcutOverride::Bound(stroke) = value else {
                continue;
            };
            validate_stroke(stroke, platform)?;
            if let Some(other) = Shortcut::EDITABLE
                .iter()
                .copied()
                .find(|&other| action != other && self.stroke(other, platform) == Some(stroke))
            {
                return Err(ShortcutError::Conflict(other));
            }
        }
        Ok(())
    }
}

fn validate_stroke(stroke: &str, platform: Platform) -> Result<(), ShortcutError> {
    let Some((modifiers, key)) = stroke.rsplit_once('-') else {
        return Err(ShortcutError::Unsupported);
    };
    // Keep unmodified/ordinary Ctrl input with the text view or terminal.
    let primary = match platform {
        Platform::MacOs => "cmd",
        Platform::Other => "ctrl",
    };
    if !matches!(
        modifiers.strip_prefix(primary),
        Some("" | "-shift" | "-alt" | "-alt-shift")
    ) || !(matches!(key, "enter" | ",") || matches!(key.as_bytes(), [b'a'..=b'z' | b'0'..=b'9']))
    {
        return Err(ShortcutError::Unsupported);
    }
    if (modifiers == primary
        && matches!(
            key,
            "a" | "c" | "f" | "h" | "m" | "q" | "v" | "w" | "x" | "z" | "`" | "0"
        ))
        || (modifiers.ends_with("-shift") && matches!(key, "z" | "3" | "4" | "5"))
        || (modifiers.ends_with("-alt") && matches!(key, "esc" | "h" | "m" | "w"))
    {
        return Err(ShortcutError::Reserved);
    }
    Ok(())
}

/// The declared global or context-scoped command that owns `keystroke` while
/// `context` is active.
///
/// `keystroke` must use the same canonical spelling as [`Shortcut::keystrokes`]
/// (`cmd-shift-t`, `enter`, …). A widget that receives raw keystrokes before the
/// adapter resolves bindings — the terminal's PTY path — must leave those strokes
/// to the application instead of consuming them as widget input. The adapter that
/// parses platform keystrokes owns matching; this table is its single source.
pub fn command_for(context: &str, keystroke: &str) -> Option<Shortcut> {
    let platform = Platform::current();
    Shortcut::ALL.iter().copied().find(|shortcut| {
        (shortcut.context().is_none() || shortcut.context() == Some(context))
            && shortcut.keystrokes(platform).contains(&keystroke)
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn catalog_is_complete_unique_and_free_of_duplicate_bindings() {
        assert_eq!(KEYS.len(), Shortcut::ALL.len());
        let ids = Shortcut::ALL.iter().copied().collect::<HashSet<_>>();
        assert_eq!(ids.len(), Shortcut::ALL.len(), "ids must be unique");
        for (id, _) in KEYS {
            assert!(ids.contains(&id), "{id:?} is not in ALL");
        }
        for platform in [Platform::MacOs, Platform::Other] {
            let mut combinations = HashSet::new();
            for shortcut in Shortcut::ALL.iter().copied() {
                let keystrokes = shortcut.keystrokes(platform);
                assert!(!keystrokes.is_empty(), "{shortcut:?} has no stroke");
                for key in keystrokes {
                    assert!(
                        combinations.insert((shortcut.context(), *key)),
                        "duplicate {platform:?} binding {key}"
                    );
                }
            }
        }
    }

    #[test]
    fn hints_follow_the_primary_stroke_of_each_platform() {
        assert_eq!(
            Shortcut::OpenWorkspaceSearch.hint_for(Platform::MacOs),
            "⌘ K"
        );
        assert_eq!(
            Shortcut::OpenWorkspaceSearch.hint_for(Platform::Other),
            "Ctrl K"
        );
        assert_eq!(Shortcut::NewTerminal.hint_for(Platform::MacOs), "⌘ ⇧ T");
        assert_eq!(Shortcut::TerminalCopy.hint_for(Platform::MacOs), "⌘ C");
        assert_eq!(
            Shortcut::TerminalCopy.hint_for(Platform::Other),
            "Ctrl Shift C"
        );
    }

    #[test]
    fn scoped_commands_own_their_strokes_and_globals_stay_global() {
        let platform = Platform::current();
        for shortcut in Shortcut::ALL.iter().copied() {
            let key = shortcut.keystrokes(platform)[0];
            match shortcut.context() {
                Some(context) => {
                    assert_eq!(command_for(context, key), Some(shortcut));
                    // A scoped command never answers in another context.
                    assert_ne!(command_for("SomeOtherContext", key), Some(shortcut));
                }
                None => {
                    assert_eq!(command_for("SomeOtherContext", key), Some(shortcut));
                }
            }
        }
        assert_eq!(
            command_for(TREE_CONTEXT, "enter"),
            Some(Shortcut::TreeConfirm)
        );
        assert_eq!(command_for(TERMINAL_CONTEXT, "enter"), None);
    }

    #[test]
    fn terminal_clipboard_keeps_both_prior_spellings() {
        assert_eq!(
            Shortcut::TerminalCopy.keystrokes(Platform::MacOs),
            &["cmd-c", "ctrl-shift-c"]
        );
        assert_eq!(
            Shortcut::TerminalCopy.keystrokes(Platform::Other),
            &["ctrl-shift-c", "cmd-c"]
        );
        for shortcut in [Shortcut::TerminalCopy, Shortcut::TerminalPaste] {
            assert_eq!(shortcut.context(), Some(TERMINAL_CONTEXT));
        }
    }
}
