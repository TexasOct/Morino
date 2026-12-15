//! Reading-local disclosure retirement and follow intents. Neither owns source
//! data, native composer custody or scroll geometry restoration.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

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
    let admitted = RefCell::new(None);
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

/// How long a hidden reading stays mounted before offloading its transcript
/// view tree to dormant state.
pub const DORMANT_GRACE: Duration = Duration::from_secs(5);

/// Admit a selected reading while visible, keep it warm across brief tab
/// switches (`grace`), and offload to dormant (`None`) once continuously hidden
/// past `grace` while a source change while hidden clears immediately.
pub fn admitted_source_with_dormancy(
    source: Memo<Option<ReadingSource>>,
    visible: Memo<bool>,
    grace: Duration,
) -> Memo<Option<ReadingSource>> {
    let admitted: Rc<RefCell<Option<ReadingSource>>> = Rc::new(RefCell::new(None));
    let last_source: Rc<RefCell<Option<ReadingSource>>> = Rc::new(RefCell::new(None));
    let dormant = signal(false);
    let ever_admitted = Rc::new(Cell::new(false));
    let timer: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> = Rc::new(RefCell::new(None));

    let cleanup_timer = timer.clone();
    cleanup(move || {
        if let Some(handle) = cleanup_timer.borrow_mut().take() {
            handle.cancel();
        }
    });

    let effect_ever = ever_admitted;
    let effect_timer = timer;
    let effect_last = last_source;
    effect(move || {
        let current = source.get();
        let is_visible = visible.get();

        if let Some(handle) = effect_timer.borrow_mut().take() {
            handle.cancel();
        }
        {
            let mut prev_src = effect_last.borrow_mut();
            if *prev_src != current {
                *prev_src = current.clone();
                effect_ever.set(false);
            }
        }

        if current.is_none() || is_visible {
            if is_visible && current.is_some() {
                effect_ever.set(true);
            } else if current.is_none() {
                effect_ever.set(false);
            }
            dormant.set(false);
        } else if effect_ever.get() {
            if grace.is_zero() {
                dormant.set(true);
            } else {
                dormant.set(false);
                let timer_slot = effect_timer.clone();
                let handle = set_timeout(grace, move || {
                    *timer_slot.borrow_mut() = None;
                    if !visible.get_untracked() {
                        dormant.set(true);
                    }
                });
                *effect_timer.borrow_mut() = Some(handle);
            }
        }
    });

    computed(move || {
        let current = source.get();
        let is_visible = visible.get();
        let is_dormant = dormant.get();
        let mut previous = admitted.borrow_mut();
        if *previous != current {
            *previous = None;
        }
        if is_visible {
            *previous = current;
        } else if is_dormant || grace.is_zero() {
            *previous = None;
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
