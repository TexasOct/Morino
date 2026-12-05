use nsh_core::element::reactive::{Runtime, create_root};

use super::*;
use octarium_sync::PoisonExt;

#[test]
fn settlement_defers_the_reset_until_composition_ends() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(ViewState::fixture_unavailable);
    let receipt = FirstPromptReceipt::default();
    let mut pending = Some((receipt.clone(), 7));
    *receipt.lock_or_recover() = Some(true);

    state.draft_composing.set(true);
    assert_eq!(settle_draft(&mut pending, &state, 7), None);
    assert!(pending.is_some());

    state.draft_composing.set(false);
    assert_eq!(
        settle_draft(&mut pending, &state, 7),
        Some(DraftSettlement::Reset)
    );
    assert!(pending.is_none());
    assert_eq!(*receipt.lock_or_recover(), Some(true));
    owner.dispose();
}

#[test]
fn settlement_keeps_the_draft_if_composition_commits_a_later_edit() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(ViewState::fixture_unavailable);
    let receipt = FirstPromptReceipt::default();
    let mut pending = Some((receipt.clone(), 7));
    *receipt.lock_or_recover() = Some(true);

    state.draft_composing.set(true);
    assert_eq!(settle_draft(&mut pending, &state, 7), None);
    state.draft_composing.set(false);
    assert_eq!(
        settle_draft(&mut pending, &state, 8),
        Some(DraftSettlement::Keep)
    );
    assert!(pending.is_none());
    assert_eq!(*receipt.lock_or_recover(), Some(true));
    owner.dispose();
}
