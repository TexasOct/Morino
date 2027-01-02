//! Bounded, non-authoritative VT byte replay journal for the in-tree terminal grid.
use std::{collections::VecDeque, sync::Mutex};

use morino_sync::PoisonExt;

const LIMIT: usize = 8 * 1024 * 1024;
const TURN: usize = 32 * 1024;

#[derive(Default)]
pub struct Stream(Mutex<Journal>);

#[derive(Default)]
struct Journal {
    epoch: u64,
    origin: usize,
    bytes: VecDeque<u8>,
    // One bit per possible byte boundary keeps local markers bounded, even
    // when a key is pressed once per byte. The front word covers origin / 64.
    clears: VecDeque<u64>,
    has_clear: bool,
    /// This epoch starts from a compact current-screen snapshot, not raw history.
    snapshot: bool,
    /// Grid `(rows, columns)` the current snapshot epoch was encoded at.
    snapshot_size: Option<(u16, u16)>,
    /// Whether the underlying emulator resized during this raw epoch.
    resized: bool,
    snapshot_requested: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Marker {
    pub epoch: u64,
    pub snapshot: bool,
    pub snapshot_size: Option<(u16, u16)>,
    pub resized: bool,
    pub len: usize,
}

pub struct Read {
    pub epoch: u64,
    pub offset: usize,
    pub missed: bool,
    pub bytes: Vec<u8>,
    pub clear_after: bool,
    pub has_clear: bool,
    pub snapshot: bool,
}

impl Stream {
    pub(crate) fn reset(&self, prelude: &[u8]) {
        let mut journal = self.0.lock_or_recover();
        journal.epoch += 1;
        journal.origin = 0;
        journal.bytes.clear();
        journal.clears.clear();
        journal.has_clear = false;
        journal.snapshot = false;
        journal.snapshot_size = None;
        journal.resized = false;
        journal.append(prelude);
    }

    pub(crate) fn mark_resized(&self) {
        self.0.lock_or_recover().resized = true;
    }

    /// Ask the owner of the emulator to replace history with a compact
    /// current-screen snapshot. The request survives until that snapshot
    /// replaces the journal in one new epoch.
    pub(crate) fn request_snapshot(&self) {
        self.0.lock_or_recover().snapshot_requested = true;
    }

    pub(crate) fn snapshot_requested(&self) -> bool {
        self.0.lock_or_recover().snapshot_requested
    }

    /// Publish a compact snapshot as the whole replay journal. Bytes the
    /// owner parsed after capturing the snapshot append to this epoch as live
    /// suffixes, so no race can drop them.
    pub(crate) fn replace_snapshot(&self, bytes: &[u8], size: (u16, u16)) {
        let mut journal = self.0.lock_or_recover();
        journal.epoch += 1;
        journal.origin = 0;
        journal.bytes.clear();
        journal.clears.clear();
        journal.has_clear = false;
        journal.snapshot = true;
        journal.snapshot_size = Some(size);
        journal.resized = false;
        journal.snapshot_requested = false;
        journal.append(bytes);
    }

    /// Current journal epoch, snapshot provenance, resize flag, and retained byte length.
    pub(crate) fn marker(&self) -> Marker {
        let journal = self.0.lock_or_recover();
        Marker {
            epoch: journal.epoch,
            snapshot: journal.snapshot,
            snapshot_size: journal.snapshot_size,
            resized: journal.resized,
            len: journal.bytes.len(),
        }
    }

    pub(crate) fn append(&self, bytes: &[u8]) {
        self.0.lock_or_recover().append(bytes);
    }

    pub(crate) fn mark_clear(&self) {
        let mut journal = self.0.lock_or_recover();
        let offset = journal.origin + journal.bytes.len();
        let word = offset / 64 - journal.origin / 64;
        if journal.clears.len() <= word {
            journal.clears.resize(word + 1, 0);
        }
        journal.clears[word] |= 1 << (offset % 64);
        journal.has_clear = true;
    }

    pub fn read(&self, epoch: u64, offset: usize, consumed_clear: bool) -> Read {
        let journal = self.0.lock_or_recover();
        let same_epoch = epoch == journal.epoch;
        let offset = if same_epoch { offset } else { 0 };
        let missed = offset < journal.origin;
        let end = journal.origin + journal.bytes.len();
        let start = offset.clamp(journal.origin, end);
        let limit = (start + TURN).min(end);
        let first = start + usize::from(same_epoch && !missed && consumed_clear);
        let marker = if first > limit || journal.clears.is_empty() {
            None
        } else {
            (first / 64..=limit / 64).find_map(|index| {
                let word = *journal.clears.get(index - journal.origin / 64)?;
                let word = if index == first / 64 {
                    word & (u64::MAX << (first % 64))
                } else {
                    word
                };
                let offset = index * 64 + word.trailing_zeros() as usize;
                (word != 0 && offset <= limit).then_some(offset)
            })
        };
        let offset = marker.unwrap_or(limit);
        Read {
            epoch: journal.epoch,
            offset,
            missed,
            bytes: journal
                .bytes
                .range(start - journal.origin..offset - journal.origin)
                .copied()
                .collect(),
            clear_after: marker.is_some(),
            has_clear: journal.has_clear,
            snapshot: journal.snapshot,
        }
    }
}

impl Journal {
    fn append(&mut self, bytes: &[u8]) {
        // Evict the oldest bytes without breaking continuity for readers
        // that already processed them. Only a lagging reader must reset.
        let dropped = (self.bytes.len() + bytes.len()).saturating_sub(LIMIT);
        if dropped != 0 {
            let old_origin = self.origin;
            self.origin += dropped;
            self.bytes.drain(..dropped.min(self.bytes.len()));
            let expired_words = self.origin / 64 - old_origin / 64;
            self.clears.drain(..expired_words.min(self.clears.len()));
        }
        self.bytes
            .extend(&bytes[bytes.len().saturating_sub(LIMIT)..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_live_suffix_and_replays_from_start_after_a_gap() {
        let stream = Stream::default();
        stream.reset(b"modes");
        stream.append(b"one");
        let read = stream.read(0, 0, false);
        assert_eq!(read.bytes, b"modesone");
        let epoch = read.epoch;
        stream.append(b"two");
        let read = stream.read(epoch, read.offset, false);
        assert_eq!(read.bytes, b"two");
        stream.reset(b"reset");
        let read = stream.read(epoch, 99, false);
        assert_ne!(epoch, read.epoch);
        assert_eq!(read.bytes, b"reset");
    }

    #[test]
    fn snapshot_replaces_history_and_keeps_following_suffix_live() {
        let stream = Stream::default();
        stream.reset(b"prelude");
        stream.append(b"old history bytes");
        stream.request_snapshot();
        assert!(stream.snapshot_requested());
        stream.replace_snapshot(b"compact", (24, 80));
        assert!(!stream.snapshot_requested());
        let marker = stream.marker();
        assert!(marker.snapshot);
        assert_eq!(marker.snapshot_size, Some((24, 80)));
        assert!(!marker.resized);
        assert_eq!(marker.len, 7);
        let read = stream.read(0, 0, false);
        assert_eq!(read.epoch, marker.epoch);
        assert!(read.snapshot);
        assert_eq!(read.bytes, b"compact");
        stream.append(b" live");
        let next = stream.read(read.epoch, read.offset, false);
        assert_eq!(next.bytes, b" live");
        // A fresh parser reset is raw history again, not a snapshot epoch.
        stream.mark_resized();
        assert!(stream.marker().resized);
        stream.reset(b"raw");
        let reset = stream.marker();
        assert!(!reset.snapshot);
        assert_eq!(reset.snapshot_size, None);
        assert!(!reset.resized);
    }

    #[test]
    fn clear_is_ordered_with_bytes_for_live_and_fresh_readers() {
        let stream = Stream::default();
        stream.reset(b"before");
        let first = stream.read(0, 0, false);
        stream.mark_clear();
        stream.mark_clear();
        stream.append(b"after");

        let live = stream.read(first.epoch, first.offset, false);
        assert!(live.bytes.is_empty() && live.clear_after);
        let replay = stream.read(0, 0, false);
        assert_eq!(replay.bytes, b"before");
        assert!(replay.clear_after && replay.has_clear);
        let tail = stream.read(replay.epoch, replay.offset, true);
        assert_eq!(tail.bytes, b"after");
        assert!(!tail.clear_after);

        stream.reset(b"next epoch");
        let reset = stream.read(replay.epoch, replay.offset, true);
        assert_eq!(reset.bytes, b"next epoch");
        assert!(!reset.has_clear);
    }

    #[test]
    fn rollover_resets_only_readers_behind_the_retained_window() {
        let stream = Stream::default();
        stream.append(&vec![0; LIMIT - 2]);
        stream.mark_clear();
        stream.append(b"ab");
        stream.append(&[b'c'; 67]);

        let live = stream.read(0, LIMIT - 2, false);
        assert!(!live.missed && live.clear_after);
        assert_eq!(live.offset, LIMIT - 2);
        let live = stream.read(live.epoch, live.offset, true);
        assert!(!live.missed && !live.clear_after);
        assert_eq!(live.offset, LIMIT + 67);
        assert_eq!(&live.bytes[..2], b"ab");
        assert_eq!(&live.bytes[2..], &[b'c'; 67]);

        let lagging = stream.read(0, 66, false);
        assert!(lagging.missed);
        assert_eq!(lagging.offset, 67 + TURN);
        assert_eq!(lagging.bytes, vec![0; TURN]);
    }
}
