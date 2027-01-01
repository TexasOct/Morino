//! Rules for a pre-workspace session draft: submission settlement.
use crate::controller::creation::FirstPromptReceipt;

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
