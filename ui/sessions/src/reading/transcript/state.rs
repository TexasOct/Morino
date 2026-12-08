//! Reading-local disclosure retirement and follow intents. Neither owns source
//! data, native composer custody or scroll geometry restoration.
use std::collections::HashMap;

use nsh_core::prelude::*;

use super::ReadingSource;
use octarium_ui_message::{
    rows::{RowId, TranscriptRow, find_row},
    view::Disclosures,
};

/// Admit only an actually selected reading. Once visited, keep its mounted
/// selection/scroll owner until the complete source changes. Composer custody
/// alone must not warm a cold transcript.
pub fn admitted_source(
    source: Memo<Option<ReadingSource>>,
    visible: Memo<bool>,
) -> Memo<Option<ReadingSource>> {
    let admitted = std::cell::RefCell::new(None);
    computed(move || {
        let current = source.get();
        let mut previous = admitted.borrow_mut();
        if *previous != current {
            *previous = None;
        }
        if visible.get() {
            *previous = current;
        }
        previous.clone()
    })
}

pub(super) fn retire_disclosures(
    disclosures: Disclosures,
    rows: &[TranscriptRow],
    namespace: u64,
    previous: Option<u64>,
) {
    let keep = |id: RowId| {
        if previous.is_some_and(|old| old != namespace && id.namespace() == old) {
            return false;
        }
        id.namespace() != namespace || find_row(rows, id).is_some()
    };
    // Signal::update notifies even when retain removes nothing. Check outside
    // the mutation so ordinary transcript publications do not invalidate every
    // disclosure consumer. Do not subscribe the retirement effect to its map.
    if disclosures.with_untracked(|states| states.keys().all(|id| keep(*id))) {
        return;
    }
    disclosures.update(|states| states.retain(|id, _| keep(*id)));
}

pub(super) fn set_follow(
    intents: Signal<HashMap<ReadingSource, bool>>,
    source: ReadingSource,
    following: bool,
) {
    // Missing and explicit true differ: preserve the first recorded intent.
    // Repeated offsets on the same side of the threshold do not publish.
    if intents.with_untracked(|states| states.get(&source) == Some(&following)) {
        return;
    }
    intents.update(|states| {
        states.insert(source, following);
    });
}

#[cfg(test)]
mod tests;
