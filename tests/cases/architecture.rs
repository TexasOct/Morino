//! Source-level guardrails for the client and UI crate boundaries. These tests
//! mostly use std; the composition root owns them because it is the one package
//! that depends on every UI feature crate. Moved here when the shallow
//! `ui-app`/`ui-shell`/`ui-workspace`/`ui-framework` crates were retired.

const UI_CRATES: &[&str] = &[
    "octarium-ui-theme",
    "octarium-ui-browser",
    "octarium-ui-component",
    "octarium-ui-text",
    "octarium-ui-terminal",
    "octarium-ui-sessions",
    "octarium-ui-message",
    "octarium-ui-files",
    "octarium-ui-git",
    "octarium-ui-ipc",
    "octarium-ui-plugin",
    "octarium-ui-runtime",
    "octarium-ui-store",
    "octarium-ui-window",
    "octarium-ui-workspace",
    "octarium-ui-settings",
    "octarium-ui-syntax",
];

/// Retired shallow crates: their consumed values live with the client App.
/// `octarium-ui-workspace` was later reused for the non-UI client workspace
/// foundation crate under `ui/workspace`, guarded by `dependencies.rs`.
const RETIRED_UI_CRATES: &[&str] = &[
    "octarium-ui-app",
    "octarium-ui-shell",
    "octarium-ui-framework",
    "octarium-ui-subagents",
];

#[path = "architecture/controls.rs"]
mod controls;
#[path = "architecture/dependencies.rs"]
mod dependencies;
#[path = "architecture/features.rs"]
mod features;
#[path = "architecture/modules.rs"]
mod modules;
#[path = "architecture/palette.rs"]
mod palette;
#[path = "architecture/plugin_traits.rs"]
mod plugin_traits;
#[path = "architecture/resources.rs"]
mod resources;
#[path = "architecture/scanner.rs"]
mod scanner;
