//! Rules for a pre-workspace session draft: initial session title and
//! submission settlement.
use crate::controller::creation::FirstPromptReceipt;

/// Both the workspace and its first session start with this title, leaving
/// room for a project-local suffix.
pub fn initial_title(text: &str) -> String {
    let mut title = morino_domain::session::catalog::display_title(text)
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    title.truncate(title.floor_char_boundary(232));
    let title = title.trim_end();
    if title.is_empty() {
        "Untitled session".into()
    } else {
        title.into()
    }
}

pub type PendingDraft = Option<(FirstPromptReceipt, u64)>;

#[derive(Debug, PartialEq, Eq)]
pub enum DraftSettlement {
    Keep,
    Reset,
}

pub fn settle_submission(
    pending: &mut PendingDraft,
    draft_revision: u64,
    owns_navigation: impl FnOnce(&FirstPromptReceipt) -> bool,
    composing: impl FnOnce() -> bool,
) -> Option<DraftSettlement> {
    use morino_sync::PoisonExt;

    let (receipt, submitted_revision) = pending.as_ref()?;
    let delivered = (*receipt.lock_or_recover())?;
    // The submitted contents remain on screen until the window hands off.
    if delivered && owns_navigation(receipt) {
        return None;
    }
    let reset = delivered && draft_revision == *submitted_revision;
    // A composition can commit a new edit. Don't retire this local wait or
    // clear anything until the editor has published that edit and unpinned.
    if reset && composing() {
        return None;
    }
    pending.take();
    Some(if reset {
        DraftSettlement::Reset
    } else {
        DraftSettlement::Keep
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_title_normalizes_whitespace_and_handles_empty() {
        assert_eq!(initial_title("  hello\n\tworld  "), "hello world");
        assert_eq!(initial_title("   "), "Untitled session");
        assert!(initial_title(&"界".repeat(100)).len() <= 232);
    }
}
