//! The Sessions feature crate, organized by domain and layer:
//!
//! - [`message`]: pure transcript normalization, grouping, presentation, and row DTOs
//! - [`subagents`]: observed child inventory, stream replay, reading, and evidence
//! - [`reading`]: session read model (`SessionRow`), history paging view, viewport cache
//! - [`composer`]: UI-thread composer protocol, completion, edits, and shared metrics
//! - [`controller`]: worker-side `SessionController` split into `lifecycle`, `sync`,
//!   `history`, `input`, and `interactions`
//! - [`plugin`]: runtime plugin installation, handle, publication slot, and merge projection
//! - [`window`]: window-scoped session store, tabs, composer host custody, and first-prompt flow
//! - [`surface`]: host Surface plugin provider, panel kinds, and workspace binding
//! - [`bridge`]: typed `morino-ui-sessions/native` module consumed by TSX views under `views/`
//! - [`i18n`]: Fluent `.ftl` localization catalog
//! - [`hybrid`]: `MorinoRustPlugin` backend descriptor

pub(crate) mod bridge;
pub mod composer;
pub mod controller;
pub mod hybrid;
pub mod i18n;
pub mod message;
pub mod notifications;
pub mod plugin;
pub mod reading;
pub mod subagents;
pub mod surface;
pub mod window;

pub use hybrid::rust_plugin;

/// Typed Sessions native bridge exported as `morino-ui-sessions/native`.
#[nsh_core::prelude::native_module("morino-ui-sessions/native")]
pub fn native(registry: &mut nsh_core::element::Registry) {
    bridge::register(registry);
}

pub(crate) const COMPACT_COMMAND: &str = "compact";

/// Distinguish a bare /compact from /compact with custom instructions.
pub fn compact_instructions(text: &str) -> Option<Option<&str>> {
    let input = text.trim_start().strip_prefix('/')?;
    let end = input.find(char::is_whitespace).unwrap_or(input.len());
    if &input[..end] != COMPACT_COMMAND {
        return None;
    }
    let instructions = input[end..].trim();
    Some((!instructions.is_empty()).then_some(instructions))
}
