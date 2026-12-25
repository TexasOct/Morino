//! The Sessions feature: one [`controller::SessionController`] per workspace,
//! the retained transcript scroll/paging/follow view in [`reading::transcript`],
//! and the composer's UI-thread protocol in [`composer`].
//!
//! The controller owns the workspace observation, permission responding
//! interest and the single draft/queue/action/inspection custody for its
//! retained sessions, and hands views a weak [`controller::SessionHandle`].
//! Backend owns execution; there is no renderer host generic and no second
//! session owner.
//!
//! The Apple-only NSH views provide the call sites for desktop presentation
//! helpers; non-Apple architecture builds compile the headless subset.
#![cfg_attr(
    not(any(target_os = "macos", target_os = "ios")),
    allow(dead_code, unused_imports)
)]
pub mod composer;
pub mod controller;
pub mod hybrid;
mod panel_kind;
pub mod plugin;
pub mod reading;
pub mod runtime;
pub mod store;
pub mod style;
pub mod subagents;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod surface;
pub mod window;

pub use hybrid::rust_plugin;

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

#[cfg(test)]
mod test_transcript;
