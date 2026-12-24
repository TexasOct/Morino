//! The client-owned message list for one reading.
//!
//! One ordered, id-keyed chain: the displayed window `entries` and the `parked`
//! entries an older page pushed past its newer edge. Older pages enter at the
//! front of the window, live publications continue at the followed tail, and
//! the window budget slides: a page never waits for room, and the newest end is
//! what an older read sacrifices once the whole chain is full.

use std::collections::{HashSet, VecDeque};

use octarium_domain::session::history::SessionEntry;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Absorption {
    Joined,
    NoEvidence,
    Detached,
}

/// What one older-page prepend did to the retained chain. `detached` is
/// nonzero only when the followed tail itself had to go, so the caller knows
/// the chain no longer reaches the live leaf.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Slide {
    /// Older entries this page added in front of the window.
    pub prefixed: usize,
    /// Retained entries this page pushed out of the window into `parked`.
    pub parked: usize,
    /// Retained entries dropped from the newest end: the tail is no longer
    /// followed when this is nonzero.
    pub detached: usize,
}

/// The retained chain's newest entry: the parked segment's back when the
/// window has slid away from the tail, otherwise the window's own back.
pub fn absorbed_tail<'a>(
    entries: &'a [SessionEntry],
    parked: &'a VecDeque<SessionEntry>,
) -> Option<&'a SessionEntry> {
    parked.back().or_else(|| entries.last())
}

fn identical(entry: &SessionEntry, retained: &SessionEntry) -> bool {
    retained.meta.id.is_some()
        && entry.meta.id == retained.meta.id
        && entry.meta.parent_id == retained.meta.parent_id
}

/// Merge one publication into the retained chain. Only the part after the
/// followed tail is appended; a publication that does not identify that tail is
/// reported without changing the retained history.
pub fn absorb(
    entries: &mut Vec<SessionEntry>,
    parked: &mut VecDeque<SessionEntry>,
    published: Vec<SessionEntry>,
    budget: usize,
) -> Absorption {
    if published.is_empty() {
        return Absorption::NoEvidence;
    }
    let skip = if let Some(tail) = absorbed_tail(entries, parked) {
        let Some(position) = published.iter().position(|entry| identical(entry, tail)) else {
            return Absorption::Detached;
        };
        position + 1
    } else {
        0 // A fresh reading can seed an independent tail.
    };
    if skip == published.len() {
        return Absorption::Joined;
    }
    let appended = {
        let mut known: HashSet<String> = entries
            .iter()
            .chain(parked.iter())
            .filter_map(|entry| entry.meta.id.clone())
            .collect();
        let mut appended = Vec::with_capacity(published.len() - skip);
        for entry in published.into_iter().skip(skip) {
            if entry
                .meta
                .id
                .as_deref()
                .is_none_or(|id| !known.insert(id.to_owned()))
            {
                // Reusing a retained ID after the boundary does not prove
                // forward progress. Reject the entire publication rather than
                // dropping a row.
                return Absorption::Detached;
            }
            appended.push(entry);
        }
        appended
    };
    let followed_tail_is_parked = !parked.is_empty();
    if followed_tail_is_parked {
        parked.extend(appended);
    } else {
        entries.extend(appended);
    }
    let excess = entries
        .len()
        .saturating_add(parked.len())
        .saturating_sub(budget.max(1));
    if excess > 0 && followed_tail_is_parked {
        // The window is what the reader is looking at and the followed tail is
        // what must stay joinable: a live append gives way from the parked
        // front, which is the newest entry the reader has already left behind.
        let parked_excess = excess.min(parked.len());
        parked.drain(..parked_excess);
        entries.drain(..excess - parked_excess);
    } else {
        entries.drain(..excess);
    }
    Absorption::Joined
}

/// Prepend one older page: duplicates are dropped, order is preserved, and the
/// window slides instead of waiting for room.
///
/// The page always enters the window. Whatever no longer fits slides off the
/// window's newer edge into `parked`, so it stays readable below. Only when the
/// chain as a whole is full does the newest entry give way, which retires the
/// followed tail rather than the page just read.
/// Move the window forward (toward the followed tail) by consuming parked
/// entries. This is reading, not a page read: nothing is requested, so the
/// reader can return over history they already hold. Returns how many entries
/// moved.
pub fn slide_newer(
    entries: &mut Vec<SessionEntry>,
    parked: &mut VecDeque<SessionEntry>,
    step: usize,
    budget: usize,
) -> usize {
    if parked.is_empty() || step == 0 {
        return 0;
    }
    let take = step.min(parked.len());
    let budget = budget.max(1);
    let evicted = entries
        .len()
        .saturating_add(take)
        .saturating_sub(budget)
        .min(entries.len());
    entries.drain(..evicted);
    entries.extend(parked.drain(..take));
    take
}

pub fn prepend(
    entries: &mut Vec<SessionEntry>,
    parked: &mut VecDeque<SessionEntry>,
    older: Vec<SessionEntry>,
    budget: usize,
) -> Slide {
    let budget = budget.max(1);
    let fresh: Vec<SessionEntry> = {
        let known: HashSet<&str> = entries
            .iter()
            .chain(parked.iter())
            .filter_map(|entry| entry.meta.id.as_deref())
            .collect();
        older
            .into_iter()
            .filter(|entry| {
                entry
                    .meta
                    .id
                    .as_deref()
                    .is_none_or(|id| !known.contains(id))
            })
            .collect()
    };
    if fresh.is_empty() {
        return Slide::default();
    }
    let prefixed = fresh.len();
    let mut merged = fresh;
    merged.append(entries);
    let mut parked_added = 0;
    while merged.len() > budget {
        let Some(newest) = merged.pop() else { break };
        parked.push_front(newest);
        parked_added += 1;
    }
    let mut detached = 0;
    while merged.len().saturating_add(parked.len()) > budget.saturating_mul(2) {
        let Some(dropped) = parked.pop_back().or_else(|| merged.pop()) else {
            break;
        };
        drop(dropped);
        detached += 1;
    }
    *entries = merged;
    Slide {
        prefixed,
        parked: parked_added,
        detached,
    }
}

/// Trim oldest consumed entries from an `absorb` chain when its estimated byte
/// footprint exceeds `max_bytes`, always keeping at least `min_keep` entries.
pub fn trim_absorb_bytes(
    entries: &mut Vec<SessionEntry>,
    parked: &mut VecDeque<SessionEntry>,
    min_keep: usize,
    max_bytes: usize,
    entry_bytes: impl Fn(&SessionEntry) -> usize,
) {
    let mut total: usize = entries.iter().chain(parked.iter()).map(&entry_bytes).sum();
    let min_keep = min_keep.max(1);
    while total > max_bytes && entries.len().saturating_add(parked.len()) > min_keep {
        if let Some(removed) = parked.pop_front() {
            total = total.saturating_sub(entry_bytes(&removed));
        } else if !entries.is_empty() {
            let removed = entries.remove(0);
            total = total.saturating_sub(entry_bytes(&removed));
        } else {
            break;
        }
    }
}

/// Trim newest detached tail entries after `prepend` when the chain's
/// estimated byte footprint exceeds `max_bytes`, preserving `min_keep` entries.
/// Returns the number of dropped entries so callers can record `tail_detached`.
pub fn trim_prepend_bytes(
    entries: &mut Vec<SessionEntry>,
    parked: &mut VecDeque<SessionEntry>,
    min_keep: usize,
    max_bytes: usize,
    entry_bytes: impl Fn(&SessionEntry) -> usize,
) -> usize {
    let mut total: usize = entries.iter().chain(parked.iter()).map(&entry_bytes).sum();
    let min_keep = min_keep.max(1);
    let mut detached = 0usize;
    while total > max_bytes && entries.len().saturating_add(parked.len()) > min_keep {
        if let Some(removed) = parked.pop_back().or_else(|| entries.pop()) {
            total = total.saturating_sub(entry_bytes(&removed));
            detached += 1;
        } else {
            break;
        }
    }
    detached
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use octarium_domain::session::{
        history::{EntryMeta, SessionEntryKind},
        message::{ContentBlock, MessageRole, NormalizedMessage},
    };
    use serde_json::json;

    use super::*;

    fn entry(id: &str) -> SessionEntry {
        let mut message = NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text(id.into())],
            json!({"id": id}),
        );
        message.source_entry_id = Some(id.into());
        SessionEntry {
            meta: EntryMeta::new(Some(id.into()), None, None, json!({"id": id})),
            kind: SessionEntryKind::Message(message),
        }
    }

    fn chain(prefix: &str, ids: Range<usize>) -> Vec<SessionEntry> {
        ids.map(|id| entry(&format!("{prefix}{id}"))).collect()
    }

    fn ids(entries: &[SessionEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| entry.meta.id.clone().unwrap())
            .collect()
    }

    fn parked_ids(parked: &VecDeque<SessionEntry>) -> Vec<String> {
        parked
            .iter()
            .map(|entry| entry.meta.id.clone().unwrap())
            .collect()
    }

    #[test]
    fn a_publication_appends_only_past_the_retained_tail() {
        let mut entries = vec![entry("a"), entry("b")];
        let mut parked = VecDeque::new();
        absorb(
            &mut entries,
            &mut parked,
            vec![entry("b"), entry("c"), entry("d")],
            16,
        );
        assert_eq!(ids(&entries), ["a", "b", "c", "d"]);
        assert!(parked.is_empty());
    }

    #[test]
    fn an_empty_list_is_seeded_from_the_publication() {
        let mut entries = Vec::new();
        let mut parked = VecDeque::new();
        absorb(&mut entries, &mut parked, vec![entry("a"), entry("b")], 16);
        assert_eq!(ids(&entries), ["a", "b"]);
    }

    #[test]
    fn a_publication_without_the_retained_tail_reports_detachment() {
        let mut entries = vec![entry("a"), entry("b")];
        let mut parked = VecDeque::new();
        assert_eq!(
            absorb(&mut entries, &mut parked, vec![entry("x")], 16),
            Absorption::Detached
        );
        assert_eq!(ids(&entries), ["a", "b"]);
    }

    #[test]
    fn a_reused_tail_id_with_a_different_predecessor_is_not_overlap() {
        let mut entries = vec![entry("a"), entry("b")];
        let mut parked = VecDeque::new();
        let mut reused = entry("b");
        reused.meta = EntryMeta::new(Some("b".into()), Some("other".into()), None, json!({}));
        assert_eq!(
            absorb(&mut entries, &mut parked, vec![reused, entry("c")], 16),
            Absorption::Detached
        );
        assert_eq!(ids(&entries), ["a", "b"]);
    }

    #[test]
    fn a_repeated_older_id_after_overlap_does_not_advance_the_boundary() {
        // Projected histories need not provide a provider-native parent chain.
        let mut entries = vec![entry("a"), entry("b")];
        let mut parked = VecDeque::new();
        assert_eq!(
            absorb(
                &mut entries,
                &mut parked,
                vec![entry("b"), entry("c"), entry("a")],
                16
            ),
            Absorption::Detached
        );
        assert_eq!(ids(&entries), ["a", "b"]);
    }

    #[test]
    fn absorbed_entries_evict_from_the_front_only() {
        let mut entries = vec![entry("a"), entry("b")];
        let mut parked = VecDeque::new();
        absorb(
            &mut entries,
            &mut parked,
            vec![entry("b"), entry("c"), entry("d")],
            3,
        );
        assert_eq!(ids(&entries), ["b", "c", "d"]);
    }

    #[test]
    fn an_older_page_prepends_without_duplicates() {
        let mut entries = vec![entry("c"), entry("d")];
        let mut parked = VecDeque::new();
        prepend(
            &mut entries,
            &mut parked,
            vec![entry("a"), entry("b"), entry("c")],
            16,
        );
        assert_eq!(ids(&entries), ["a", "b", "c", "d"]);
        assert_eq!(entries.last().unwrap().meta.id.as_deref(), Some("d"));
    }

    #[test]
    fn a_full_window_slides_instead_of_dropping_the_page() {
        let mut entries = chain("m", 0..4);
        let mut parked = VecDeque::new();
        let slide = prepend(&mut entries, &mut parked, vec![entry("a"), entry("b")], 4);
        assert_eq!(slide.prefixed, 2);
        assert_eq!(slide.parked, 2);
        assert_eq!(slide.detached, 0);
        // The page is displayed and the newer half of the window is retained
        // below it, in order.
        assert_eq!(ids(&entries), ["a", "b", "m0", "m1"]);
        assert_eq!(parked_ids(&parked), ["m2", "m3"]);
    }

    #[test]
    fn a_full_chain_detaches_the_tail_rather_than_the_page() {
        let mut entries = chain("m", 0..4);
        let mut parked = VecDeque::new();
        prepend(&mut entries, &mut parked, chain("p", 0..4), 4);
        assert_eq!(ids(&entries), ["p0", "p1", "p2", "p3"]);
        assert_eq!(parked_ids(&parked), ["m0", "m1", "m2", "m3"]);
        let slide = prepend(&mut entries, &mut parked, chain("q", 0..4), 4);
        assert_eq!(slide.prefixed, 4);
        assert_eq!(slide.detached, 4);
        assert_eq!(ids(&entries), ["q0", "q1", "q2", "q3"]);
        assert_eq!(parked_ids(&parked), ["p0", "p1", "p2", "p3"]);
    }

    #[test]
    fn repeated_older_pages_keep_making_progress_past_the_budget() {
        let mut entries: Vec<SessionEntry> = Vec::new();
        let mut parked = VecDeque::new();
        let mut seen_front = Vec::new();
        for page in (0..16).rev() {
            let older = chain("", page * 4..page * 4 + 4);
            let slide = prepend(&mut entries, &mut parked, older, 4);
            assert_eq!(slide.prefixed, 4, "page {page} is never dropped");
            seen_front.push(ids(&entries)[0].clone());
        }
        // Every page reached the window: the chain slides toward older history.
        assert_eq!(
            seen_front,
            (0..16)
                .rev()
                .map(|page| format!("{}", page * 4))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_publication_joins_the_parked_tail_and_keeps_the_window_intact() {
        let mut entries = vec![entry("a"), entry("b")];
        let mut parked = VecDeque::from([entry("c")]);
        assert_eq!(
            absorb(&mut entries, &mut parked, vec![entry("c"), entry("d")], 16),
            Absorption::Joined
        );
        assert_eq!(ids(&entries), ["a", "b"]);
        assert_eq!(parked_ids(&parked), ["c", "d"]);
    }

    #[test]
    fn sliding_newer_returns_over_parked_entries() {
        let mut entries = chain("a", 0..3);
        let mut parked = VecDeque::from(chain("b", 3..6));
        assert_eq!(slide_newer(&mut entries, &mut parked, 2, 3), 2);
        assert_eq!(ids(&entries), ["a2", "b3", "b4"]);
        assert_eq!(parked_ids(&parked), ["b5"]);
        assert_eq!(slide_newer(&mut entries, &mut parked, 2, 3), 1);
        assert_eq!(ids(&entries), ["b3", "b4", "b5"]);
        assert!(parked.is_empty());
        assert_eq!(slide_newer(&mut entries, &mut parked, 2, 3), 0);
        assert_eq!(ids(&entries), ["b3", "b4", "b5"]);
    }

    #[test]
    fn a_live_append_gives_way_from_the_parked_front_not_the_window() {
        let mut entries = vec![entry("a"), entry("b")];
        let mut parked = VecDeque::from([entry("c")]);
        absorb(
            &mut entries,
            &mut parked,
            vec![entry("c"), entry("d"), entry("e")],
            3,
        );
        assert_eq!(ids(&entries), ["a", "b"]);
        assert_eq!(parked_ids(&parked), ["e"]);
    }
}
