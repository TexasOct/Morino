//! The Sessions feature: one [`controller::SessionController`] per workspace,
//! the retained transcript scroll/paging/follow view in [`transcript`], and the
//! composer's UI-thread protocol in [`composer`].
//!
//! The controller owns the workspace observation, permission responding
//! interest and the single draft/queue/action/inspection custody for its
//! retained sessions, and hands views a weak [`controller::SessionHandle`].
//! Backend owns execution; there is no renderer host generic and no second
//! session owner.
pub mod agent_selection;
pub mod composer;
pub mod context_usage;
pub mod controller;
pub mod draft;
pub mod first_prompt;
pub mod history;
pub mod history_feedback;
pub mod kind;
pub mod plugin;
pub mod publication;
pub mod row;
pub mod runtime;
pub mod subagents;
pub mod tab;
pub mod transcript;
pub mod transport;
pub mod viewport_cache;
pub mod window;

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
