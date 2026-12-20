//! Layered session reading model separating confirmed durable history from
//! generation-fenced live projection slots.
//!
//! Durable history uses a monotonic `(epoch, seq)` cursor modeled after
//! Paseo/T3-style append-only logs: pure appends and same-epoch rewinds keep
//! `epoch` stable, while full replacements bump `epoch` so older cursors are
//! explicitly invalidated.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::{conversation::HistoryApplyMode, history::EntryMeta};

/// Opaque monotonic position inside a single confirmed history epoch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct HistoryCursor {
    pub epoch: u64,
    pub seq: u64,
}

impl HistoryCursor {
    pub const fn new(epoch: u64, seq: u64) -> Self {
        Self { epoch, seq }
    }
}

/// Traversal direction for durable history paging.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HistoryPageDirection {
    #[default]
    Tail,
    Before,
    After,
}

/// Byte-budget enforcement policy for a history page read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HistoryPageBudgetMode {
    /// Interactive scroll paging: may return an oversized single entry up to a
    /// hard safety cap rather than stranding the user.
    #[default]
    SoftScroll,
    /// Strict bounded read: rejects entries that exceed the requested byte budget.
    Strict,
}

/// Metadata summary of the currently confirmed durable history view.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryView {
    pub epoch: u64,
    pub source_epoch: u64,
    pub native_session: Option<String>,
    pub leaf_id: Option<String>,
    pub first_seq: u64,
    pub through_seq: u64,
    pub truncated: bool,
}

/// Stable identifier for a provisional/live slot awaiting durable settlement.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SlotId(pub String);

impl SlotId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identity of an attached runtime generation and attempt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LiveId {
    pub generation: u64,
    pub attempt_id: u64,
}

/// Revision stamp for generation-fenced live projection state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LiveRevision {
    pub generation: u64,
    pub revision: u64,
}

/// Outcome of mutating the confirmed durable history layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryMutation {
    /// Confirmed entries were appended without changing `epoch`.
    Committed {
        epoch: u64,
        through_seq: u64,
        settled_from: Option<u64>,
    },
    /// Same-epoch history was truncated/rewound from `retire_from_seq`.
    Rewound {
        epoch: u64,
        retire_from_seq: u64,
        through_seq: u64,
    },
    /// The durable view was replaced wholesale under a new `epoch`.
    Replaced {
        view: HistoryView,
        settled_from: Option<u64>,
    },
}

/// In-memory ledger mirroring the confirmed durable history sequence and index.
#[derive(Clone, Debug, Default)]
pub struct DurableHistoryLedger {
    epoch: u64,
    source_epoch: u64,
    native_session: Option<String>,
    leaf_id: Option<String>,
    first_seq: u64,
    through_seq: u64,
    truncated: bool,
    by_id: HashMap<String, u64>,
    seq_to_id: BTreeMap<u64, String>,
}

impl DurableHistoryLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn view(&self) -> HistoryView {
        HistoryView {
            epoch: self.epoch,
            source_epoch: self.source_epoch,
            native_session: self.native_session.clone(),
            leaf_id: self.leaf_id.clone(),
            first_seq: self.first_seq,
            through_seq: self.through_seq,
            truncated: self.truncated,
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn source_epoch(&self) -> u64 {
        self.source_epoch
    }

    pub fn set_native_session(&mut self, native_session: Option<String>) {
        self.native_session = native_session;
    }

    pub fn seq_of(&self, entry_id: &str) -> Option<u64> {
        self.by_id.get(entry_id).copied()
    }

    pub fn contains_id(&self, entry_id: &str) -> bool {
        self.by_id.contains_key(entry_id)
    }

    pub fn restore_from_snapshot(
        &mut self,
        view: HistoryView,
        entries: &[EntryMeta],
        pending_ids: &HashSet<&str>,
    ) {
        self.epoch = view.epoch;
        self.source_epoch = view.source_epoch;
        self.native_session = view.native_session;
        self.leaf_id = view.leaf_id;
        self.truncated = view.truncated;
        self.by_id.clear();
        self.seq_to_id.clear();
        self.first_seq = 0;
        self.through_seq = 0;
        let mut next_seq = view.first_seq.max(1);
        for meta in entries {
            let Some(id) = meta.id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            if pending_ids.contains(id) || self.by_id.contains_key(id) {
                continue;
            }
            if self.first_seq == 0 {
                self.first_seq = next_seq;
            }
            self.through_seq = next_seq;
            self.by_id.insert(id.to_owned(), next_seq);
            self.seq_to_id.insert(next_seq, id.to_owned());
            next_seq = next_seq.saturating_add(1);
        }
        if view.through_seq > self.through_seq {
            self.through_seq = view.through_seq;
        }
    }

    pub fn id_at(&self, seq: u64) -> Option<&str> {
        self.seq_to_id.get(&seq).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.seq_to_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seq_to_id.is_empty()
    }

    /// Clear indexed entries while keeping `epoch` monotonic so older cursors
    /// remain invalidated.
    pub fn clear_entries_preserving_epoch(&mut self) {
        self.leaf_id = None;
        self.first_seq = 0;
        self.through_seq = 0;
        self.truncated = false;
        self.by_id.clear();
        self.seq_to_id.clear();
    }

    /// Append confirmed entries in order under the current `epoch`, deduplicating
    /// any IDs already recorded in this ledger.
    pub fn commit_incremental(
        &mut self,
        source_epoch: u64,
        entries: &[EntryMeta],
        leaf_id: Option<String>,
        truncated: bool,
    ) -> HistoryMutation {
        if self.epoch == 0 {
            self.epoch = 1;
        }
        if source_epoch > self.source_epoch {
            self.source_epoch = source_epoch;
        }
        let mut settled_from: Option<u64> = None;
        for meta in entries {
            let Some(id) = meta.id.as_deref().filter(|id| !id.is_empty()) else {
                self.advance_seq_anonymous(&mut settled_from);
                continue;
            };
            if self.by_id.contains_key(id) {
                continue;
            }
            let seq = self.next_seq();
            if self.first_seq == 0 {
                self.first_seq = seq;
            }
            self.through_seq = seq;
            self.by_id.insert(id.to_owned(), seq);
            self.seq_to_id.insert(seq, id.to_owned());
            if settled_from.is_none() {
                settled_from = Some(seq);
            }
        }
        if leaf_id.is_some() {
            self.leaf_id = leaf_id;
        }
        if truncated {
            self.truncated = true;
        }
        HistoryMutation::Committed {
            epoch: self.epoch,
            through_seq: self.through_seq,
            settled_from,
        }
    }

    /// Replace the entire confirmed ledger under a newly incremented `epoch`.
    pub fn replace_full(
        &mut self,
        source_epoch: u64,
        entries: &[EntryMeta],
        leaf_id: Option<String>,
        truncated: bool,
    ) -> HistoryMutation {
        self.epoch = self.epoch.saturating_add(1);
        self.source_epoch = self.source_epoch.max(source_epoch);
        self.by_id.clear();
        self.seq_to_id.clear();
        self.first_seq = 0;
        self.through_seq = 0;
        self.leaf_id = leaf_id;
        self.truncated = truncated;

        let mut settled_from: Option<u64> = None;
        for meta in entries {
            let seq = self.next_seq();
            if self.first_seq == 0 {
                self.first_seq = seq;
            }
            self.through_seq = seq;
            if let Some(id) = meta.id.as_deref().filter(|id| !id.is_empty())
                && !self.by_id.contains_key(id)
            {
                self.by_id.insert(id.to_owned(), seq);
                self.seq_to_id.insert(seq, id.to_owned());
            }
            if settled_from.is_none() {
                settled_from = Some(seq);
            }
        }
        HistoryMutation::Replaced {
            view: self.view(),
            settled_from,
        }
    }

    /// Same-epoch rewind: retire all entries with `seq >= retire_from_seq` and
    /// preserve the current `epoch`.
    pub fn rewind(
        &mut self,
        retire_from_seq: u64,
        leaf_id: Option<String>,
    ) -> HistoryMutation {
        let removed: Vec<u64> = self
            .seq_to_id
            .range(retire_from_seq..)
            .map(|(seq, _)| *seq)
            .collect();
        for seq in removed {
            if let Some(id) = self.seq_to_id.remove(&seq) {
                self.by_id.remove(&id);
            }
        }
        if let Some((&first, _)) = self.seq_to_id.first_key_value() {
            self.first_seq = first;
            self.through_seq = self
                .seq_to_id
                .last_key_value()
                .map_or(first, |(&last, _)| last);
        } else {
            self.first_seq = 0;
            self.through_seq = 0;
        }
        self.leaf_id = leaf_id;
        HistoryMutation::Rewound {
            epoch: self.epoch,
            retire_from_seq,
            through_seq: self.through_seq,
        }
    }

    fn next_seq(&self) -> u64 {
        self.through_seq.saturating_add(1)
    }

    fn advance_seq_anonymous(&mut self, settled_from: &mut Option<u64>) {
        let seq = self.next_seq();
        if self.first_seq == 0 {
            self.first_seq = seq;
        }
        self.through_seq = seq;
        if settled_from.is_none() {
            *settled_from = Some(seq);
        }
    }
}

/// One active provisional slot awaiting confirmation in durable history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSlot {
    pub slot_id: SlotId,
    pub generation: u64,
    pub entry_id: Option<String>,
    pub order: u64,
    pub revision: u64,
}

/// Generation-fenced live projection slots that retire atomically when their
/// matching entry IDs appear in the confirmed durable layer.
#[derive(Clone, Debug, Default)]
pub struct LiveProjectionState {
    generation: Option<u64>,
    revision: u64,
    next_order: u64,
    slots: BTreeMap<SlotId, LiveSlot>,
}

impl LiveProjectionState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach to a specific runtime generation, clearing any slots from an
    /// earlier generation.
    pub fn attach_generation(&mut self, generation: u64) {
        if self.generation != Some(generation) {
            self.generation = Some(generation);
            self.slots.clear();
            self.next_order = 0;
            self.bump_revision();
        }
    }

    /// Advance to the next runtime generation and discard stale live slots.
    pub fn advance_generation(&mut self) -> u64 {
        let next = self.generation.unwrap_or(0).saturating_add(1);
        self.generation = Some(next);
        self.slots.clear();
        self.next_order = 0;
        self.bump_revision();
        next
    }

    /// Detach the active runtime generation and clear provisional slots.
    pub fn detach(&mut self) {
        if self.generation.take().is_some() || !self.slots.is_empty() {
            self.slots.clear();
            self.next_order = 0;
            self.bump_revision();
        }
    }

    pub fn generation(&self) -> Option<u64> {
        self.generation
    }

    pub fn live_revision(&self) -> LiveRevision {
        LiveRevision {
            generation: self.generation.unwrap_or(0),
            revision: self.revision,
        }
    }

    pub fn restore_live_revision(&mut self, revision: LiveRevision) {
        self.generation = (revision.generation != 0).then_some(revision.generation);
        self.revision = revision.revision;
    }

    pub fn contains_entry_id(&self, entry_id: &str) -> bool {
        self.slots
            .values()
            .any(|slot| slot.entry_id.as_deref() == Some(entry_id))
    }

    pub fn slots(&self) -> &BTreeMap<SlotId, LiveSlot> {
        &self.slots
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Insert or update a live slot under the current generation.
    pub fn upsert_slot(&mut self, slot_id: SlotId, entry_id: Option<String>) -> &LiveSlot {
        let generation = self.generation.unwrap_or(0);
        self.bump_revision();
        let revision = self.revision;
        let next_order = &mut self.next_order;
        self.slots
            .entry(slot_id.clone())
            .and_modify(|slot| {
                slot.generation = generation;
                slot.entry_id = entry_id.clone();
                slot.revision = revision;
            })
            .or_insert_with(|| {
                let order = *next_order;
                *next_order = next_order.saturating_add(1);
                LiveSlot {
                    slot_id,
                    generation,
                    entry_id,
                    order,
                    revision,
                }
            })
    }

    /// Atomically remove all live slots whose `entry_id` is in `settled_ids`.
    /// Idempotent when called multiple times with the same IDs.
    pub fn settle_entry_ids(&mut self, settled_ids: &HashSet<String>) -> usize {
        if settled_ids.is_empty() || self.slots.is_empty() {
            return 0;
        }
        let before = self.slots.len();
        self.slots.retain(|_, slot| {
            slot.entry_id
                .as_deref()
                .is_none_or(|id| !settled_ids.contains(id))
        });
        let removed = before.saturating_sub(self.slots.len());
        if removed > 0 {
            self.bump_revision();
        }
        removed
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }
}

/// Combined confirmed durable ledger and generation-fenced live layer owned by
/// a conversation projection.
#[derive(Clone, Debug, Default)]
pub struct SessionReadingLayers {
    pub durable: DurableHistoryLedger,
    pub live: LiveProjectionState,
}

impl SessionReadingLayers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains_entry_id(&self, entry_id: &str) -> bool {
        self.durable.contains_id(entry_id) || self.live.contains_entry_id(entry_id)
    }

    /// Commit a history batch to the durable ledger and atomically settle any
    /// live slots whose entry IDs are confirmed by the batch.
    pub fn settle_batch(
        &mut self,
        mode: HistoryApplyMode,
        source_epoch: u64,
        entries: &[EntryMeta],
        leaf_id: Option<String>,
        truncated: bool,
    ) -> HistoryMutation {
        let mutation = match mode {
            HistoryApplyMode::Full => {
                self.durable
                    .replace_full(source_epoch, entries, leaf_id, truncated)
            }
            HistoryApplyMode::Incremental => {
                self.durable
                    .commit_incremental(source_epoch, entries, leaf_id, truncated)
            }
        };
        let settled_ids: HashSet<String> = entries
            .iter()
            .filter_map(|meta| meta.id.as_deref().filter(|id| !id.is_empty()))
            .map(str::to_owned)
            .collect();
        self.live.settle_entry_ids(&settled_ids);
        mutation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: &str) -> EntryMeta {
        EntryMeta::new(Some(id.to_owned()), None, None, serde_json::Value::Null)
    }

    #[test]
    fn monotonic_seq_and_idempotent_incremental_commit() {
        let mut ledger = DurableHistoryLedger::new();
        let first = ledger.commit_incremental(
            1,
            &[meta("e1"), meta("e2")],
            Some("e2".into()),
            false,
        );
        assert_eq!(
            first,
            HistoryMutation::Committed {
                epoch: 1,
                through_seq: 2,
                settled_from: Some(1),
            }
        );
        assert_eq!(ledger.seq_of("e1"), Some(1));
        assert_eq!(ledger.seq_of("e2"), Some(2));

        let dup = ledger.commit_incremental(
            1,
            &[meta("e2"), meta("e3")],
            Some("e3".into()),
            false,
        );
        assert_eq!(
            dup,
            HistoryMutation::Committed {
                epoch: 1,
                through_seq: 3,
                settled_from: Some(3),
            }
        );
        assert_eq!(ledger.len(), 3);
        assert_eq!(ledger.id_at(3), Some("e3"));
        assert_eq!(ledger.view().epoch, 1);
    }

    #[test]
    fn rewind_keeps_epoch_and_replace_bumps_epoch() {
        let mut ledger = DurableHistoryLedger::new();
        ledger.commit_incremental(1, &[meta("e1"), meta("e2"), meta("e3")], Some("e3".into()), false);

        let rewound = ledger.rewind(2, Some("e1".into()));
        assert_eq!(
            rewound,
            HistoryMutation::Rewound {
                epoch: 1,
                retire_from_seq: 2,
                through_seq: 1,
            }
        );
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger.seq_of("e2"), None);
        assert_eq!(ledger.view().epoch, 1);
        assert_eq!(ledger.view().leaf_id.as_deref(), Some("e1"));

        let replaced = ledger.replace_full(2, &[meta("n1"), meta("n2")], Some("n2".into()), true);
        match replaced {
            HistoryMutation::Replaced { view, settled_from } => {
                assert_eq!(view.epoch, 2);
                assert_eq!(view.source_epoch, 2);
                assert_eq!(view.first_seq, 1);
                assert_eq!(view.through_seq, 2);
                assert!(view.truncated);
                assert_eq!(settled_from, Some(1));
            }
            other => panic!("expected Replaced, got {other:?}"),
        }
        assert_eq!(ledger.seq_of("e1"), None);
        assert_eq!(ledger.seq_of("n1"), Some(1));
    }

    #[test]
    fn live_slots_are_generation_fenced_and_settle_idempotently() {
        let mut layers = SessionReadingLayers::new();
        layers.live.attach_generation(1);
        layers
            .live
            .upsert_slot(SlotId::new("slot-a"), Some("e1".into()));
        layers
            .live
            .upsert_slot(SlotId::new("slot-b"), Some("e2".into()));
        assert_eq!(layers.live.len(), 2);
        let rev_before = layers.live.live_revision();

        let mutation = layers.settle_batch(
            HistoryApplyMode::Incremental,
            1,
            &[meta("e1")],
            Some("e1".into()),
            false,
        );
        assert!(matches!(
            mutation,
            HistoryMutation::Committed {
                epoch: 1,
                through_seq: 1,
                settled_from: Some(1),
            }
        ));
        assert_eq!(layers.live.len(), 1);
        assert!(layers.live.live_revision().revision > rev_before.revision);

        let rev_after = layers.live.live_revision();
        let settled_again = layers
            .live
            .settle_entry_ids(&HashSet::from(["e1".to_owned()]));
        assert_eq!(settled_again, 0);
        assert_eq!(layers.live.live_revision(), rev_after);

        layers.live.attach_generation(2);
        assert!(layers.live.is_empty());
        assert_eq!(layers.live.live_revision().generation, 2);
    }
}
