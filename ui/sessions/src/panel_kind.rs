//! Panel kinds shared by window projections and desktop Surface providers.

/// The drawer id and panel kind.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub const SUBAGENTS_DRAWER_KIND: &str = "octarium.subagents";

/// The kind of the main Session panel.
pub const SESSION_KIND: &str = "session";

/// Window-owned first prompt, independent of the currently observed workspace.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub const LOCAL_DRAFT_KIND: &str = "octarium.workspace-draft";
