//! Select a small, display-only excerpt from an already projected reading.
use std::{collections::HashMap, sync::Arc};

use octarium_api::snapshots::SessionSnapshot;
use octarium_domain::{
    TimelineItem,
    session::{
        history::{CanonicalEntryKind, SessionEntry},
        message::{ContentBlock, MessageRole},
    },
};
use serde::{Deserialize, Serialize};

use crate::{
    groups::ActivityGroups,
    input::TranscriptRead,
    navigation::{MAX_VIEWPORT_ROWS, ViewportSample},
    presentation::{DisplayBody, DisplayRow},
    rows::{RowId, TranscriptRow},
};

/// The cached window keeps one screen of context above and below the visible
/// rows, so a restored panel reads as a section of the conversation instead of
/// a single pinned element. The floor and the viewport cap keep a degenerate
/// sample from asking for an unbounded copy.
const MIN_CONTEXT_ROWS: usize = 8;
const MAX_BYTES: usize = 512 * 1024;
const MAX_ENTRY_ID_BYTES: usize = 1024;
const MAX_BLOCKS_PER_ROW: usize = 64;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProseLocation {
    pub entry_id: Arc<str>,
    pub block_index: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProseSpeaker {
    User,
    Assistant,
}

/// One original text block. No source envelope, native display object, or cursor.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedProse {
    pub location: ProseLocation,
    pub text: Arc<str>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedRow {
    pub speaker: ProseSpeaker,
    pub blocks: Vec<CapturedProse>,
}

/// A local excerpt candidate, not a daemon source proof. Contains no `RowId`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct CapturedViewport {
    /// Intent at capture.
    pub following: Option<bool>,
    /// Identity only; old publication stamps are never promoted to durable evidence.
    pub bookmark: Option<octarium_api::MessageKey>,
    pub rows: Vec<CapturedRow>,
    pub anchor: ProseLocation,
    pub intra: f32,
}

#[derive(Default)]
pub(super) struct ProseIndex {
    positions: HashMap<RowId, usize>,
    verified: HashMap<RowId, ProseRow>,
}

#[derive(Clone)]
struct ProseRow {
    entry: Arc<str>,
    timeline_index: usize,
    first_block: usize,
    block_count: usize,
    speaker: ProseSpeaker,
}

impl CapturedViewport {
    pub fn payload_bytes(&self) -> usize {
        self.rows
            .iter()
            .flat_map(|row| &row.blocks)
            .map(|block| block.location.entry_id.len() + block.text.len())
            .sum()
    }

    /// Reapply the extraction budget before accepting data from disk.
    pub fn valid_excerpt(&self) -> bool {
        if !self.intra.is_finite()
            || self.intra < 0.0
            || self.rows.is_empty()
            || self.rows.len() > MAX_VIEWPORT_ROWS + 2 * context_rows(MAX_VIEWPORT_ROWS)
        {
            return false;
        }
        let mut bytes = 0usize;
        let mut anchors = 0;
        for row in &self.rows {
            let Some(first) = row.blocks.first() else {
                return false;
            };
            if row.blocks.len() > MAX_BLOCKS_PER_ROW {
                return false;
            }
            anchors += usize::from(first.location == self.anchor);
            for (offset, block) in row.blocks.iter().enumerate() {
                let id = &block.location.entry_id;
                if id.trim().is_empty()
                    || id.len() > MAX_ENTRY_ID_BYTES
                    || *id != first.location.entry_id
                    || Some(block.location.block_index)
                        != first.location.block_index.checked_add(offset)
                {
                    return false;
                }
                bytes = bytes
                    .saturating_add(id.len())
                    .saturating_add(block.text.len());
            }
        }
        anchors == 1 && bytes <= MAX_BYTES
    }

    /// Walk only the admitted suffix from the service-proven latest message.
    /// Missing links, conflicting IDs or a sibling branch never resolve a bookmark.
    pub fn current_bookmark(&self, detail: &SessionSnapshot) -> Option<octarium_api::MessageKey> {
        let latest = detail.read_state.latest.as_ref()?;
        if latest.session != detail.key || latest.source_epoch == 0 {
            return None;
        }
        let mut parents = HashMap::new();
        for meta in &detail.conversation.history_entries {
            if let Some(id) = meta.id.as_deref()
                && parents.insert(id, meta).is_some()
            {
                return None;
            }
        }
        let mut id = latest.entry_id.as_str();
        for _ in 0..parents.len() {
            let meta = parents.get(id)?;
            if meta.canonical_kind == CanonicalEntryKind::Unknown {
                return None;
            }
            if id == self.anchor.entry_id.as_ref() {
                return (meta.canonical_kind == CanonicalEntryKind::Message).then(|| {
                    octarium_api::MessageKey {
                        entry_id: id.to_owned(),
                        ..latest.clone()
                    }
                });
            }
            id = meta.parent_id.as_deref()?;
        }
        None
    }

    /// Reconfirm an excerpt against one exact detail, without trusting rows
    /// contributed by a locally assembled page or stale display atom.
    pub fn matches_detail(&self, detail: &SessionSnapshot) -> bool {
        let read = TranscriptRead::from_snapshot(detail);
        let entries = committed(
            read,
            detail
                .conversation
                .pending_appended_entries
                .iter()
                .chain(&detail.conversation.pending_history_updates),
        );
        self.rows.iter().all(|row| {
            let role = match row.speaker {
                ProseSpeaker::User => MessageRole::User,
                ProseSpeaker::Assistant => MessageRole::Assistant,
            };
            row.blocks.iter().all(|block| {
                let Some(&index) = entries.get(block.location.entry_id.as_ref()) else { return false };
                matches!(read.timeline.get(index), Some(TimelineItem::HistoryMessage(message))
                    if message.role == role && matches!(message.blocks.get(block.location.block_index),
                        Some(ContentBlock::Text(text)) if text == block.text.as_ref()))
            })
        })
    }
}

pub(super) type CommittedEntries = HashMap<Arc<str>, usize>;

pub(super) fn committed<'a>(
    read: TranscriptRead<'_>,
    pending: impl Iterator<Item = &'a SessionEntry>,
) -> CommittedEntries {
    // Require a unique native metadata row AND a unique timeline occurrence.
    // Duplicate IDs are ambiguous even when the text and role match.
    let mut metadata = HashMap::new();
    for entry in read.history_entries {
        if let Some(id) = entry.id.as_deref() {
            metadata
                .entry(id)
                .and_modify(|canonical| *canonical = false)
                .or_insert(entry.canonical_kind == CanonicalEntryKind::Message);
        }
    }
    for entry in pending {
        if let Some(id) = entry.meta.id.as_deref()
            && let Some(confirmed) = metadata.get_mut(id)
        {
            *confirmed = false;
        }
    }
    let mut entries = HashMap::new();
    for (index, item) in read.timeline.iter().enumerate() {
        let entry = match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                message.source_entry_id.as_deref()
            }
            TimelineItem::Compaction(item) => item.producer_id(),
            _ => None,
        };
        if let Some(id) = entry.filter(|id| metadata.get(id) == Some(&true)) {
            entries
                .entry(id)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(index));
        }
    }
    entries
        .into_iter()
        .filter_map(|(id, index)| {
            let index = index?;
            (id.len() <= MAX_ENTRY_ID_BYTES && !id.trim().is_empty())
                .then(|| (Arc::from(id), index))
        })
        .collect()
}

impl ProseIndex {
    pub(super) fn resolve(
        &self,
        capture: &CapturedViewport,
    ) -> Option<crate::navigation::ViewportAnchor> {
        let mut hits = self.verified.iter().filter(|(_, source)| {
            source.entry == capture.anchor.entry_id
                && source.first_block == capture.anchor.block_index
        });
        let (&row, _) = hits.next()?;
        (hits.next().is_none() && capture.intra.is_finite() && capture.intra >= 0.0).then_some(
            crate::navigation::ViewportAnchor {
                row,
                intra: capture.intra,
            },
        )
    }

    pub(super) fn rebuild(
        &mut self,
        groups: &ActivityGroups,
        read: TranscriptRead<'_>,
        entries: &CommittedEntries,
        rows: &[TranscriptRow],
        previous: Option<&[TranscriptRow]>,
    ) {
        let positions: HashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id, i))
            .collect();
        let mut verified = HashMap::new();
        if let Some(first) = rows.first() {
            for row in &groups.rows {
                let id = RowId::new(first.id.namespace(), row.key);
                let Some(&position) = positions.get(&id) else {
                    continue;
                };
                if groups.headers.contains_key(&row.key) {
                    continue;
                }
                // An unchanged native record proves the sections are unchanged.
                // Native rows omit exact block locations; check those separately.
                let carried = previous.and_then(|old| {
                    let source = self.verified.get(&id)?;
                    let old_row = old.get(*self.positions.get(&id)?)?;
                    (old_row.same_record(&rows[position]) && matches_prose(row, source))
                        .then(|| source.clone())
                });
                if let Some(source) = carried.or_else(|| verify_row(row, read, entries)) {
                    verified.insert(id, source);
                }
            }
        }
        self.positions = positions;
        self.verified = verified;
    }
}

fn matches_prose(row: &DisplayRow, source: &ProseRow) -> bool {
    let DisplayBody::Prose { role, blocks } = &row.body else {
        return false;
    };
    let expected_role = match source.speaker {
        ProseSpeaker::User => MessageRole::User,
        ProseSpeaker::Assistant => MessageRole::Assistant,
    };
    *role == expected_role
        && row.sources.len() == source.block_count
        && blocks.len() == source.block_count
        && row
            .sources
            .iter()
            .zip(blocks)
            .enumerate()
            .all(|(i, (link, block))| {
                link.timeline_index == Some(source.timeline_index)
                    && link.epoch.is_none()
                    && link.block_index == source.first_block + i
                    && block.text.is_some()
                    && block.image.is_none()
                    && block.markdown_context.is_none()
                    && !block.literal_json
            })
}

fn verify_row(
    row: &DisplayRow,
    read: TranscriptRead<'_>,
    entries: &CommittedEntries,
) -> Option<ProseRow> {
    let DisplayBody::Prose { role, blocks } = &row.body else {
        return None;
    };
    if blocks.is_empty() || blocks.len() > MAX_BLOCKS_PER_ROW || blocks.len() != row.sources.len() {
        return None;
    }
    let speaker = match role {
        MessageRole::User => ProseSpeaker::User,
        MessageRole::Assistant => ProseSpeaker::Assistant,
        _ => return None,
    };
    let first = row.sources.first()?;
    let index = first.timeline_index?;
    let TimelineItem::HistoryMessage(message) = read.timeline.get(index)? else {
        return None;
    };
    let entry = message.source_entry_id.as_deref()?;
    let (entry, located) = entries.get_key_value(entry)?;
    let verified = ProseRow {
        entry: entry.clone(),
        timeline_index: index,
        first_block: first.block_index,
        block_count: blocks.len(),
        speaker,
    };
    if *located != index || &message.role != role || !matches_prose(row, &verified) {
        return None;
    }
    let mut bytes = 0usize;
    for (source, block) in row.sources.iter().zip(blocks) {
        let ContentBlock::Text(original) = message.blocks.get(source.block_index)? else {
            return None;
        };
        bytes = bytes.checked_add(original.len() + entry.len())?;
        // Equal bytes are a verification of an already linked block, not a
        // way to find one. Transformed/split text must never pull in hidden bytes.
        if bytes > MAX_BYTES || original.is_empty() || block.text.as_deref() != Some(original) {
            return None;
        }
    }
    Some(verified)
}

pub(super) fn measured_range(
    rows: &[TranscriptRow],
    prose: &ProseIndex,
    sample: &ViewportSample,
) -> Option<std::ops::Range<usize>> {
    if sample.visible.len() > MAX_VIEWPORT_ROWS || !sample.anchor.intra.is_finite() {
        return None;
    }
    let first = *sample.visible.first()?;
    let start = *prose.positions.get(&first)?;
    let end = start + sample.visible.len();
    let visible = rows.get(start..end)?;
    if !visible
        .iter()
        .map(|r| r.id)
        .eq(sample.visible.iter().copied())
        || !sample.visible.contains(&sample.anchor.row)
    {
        return None;
    }
    Some(start..end)
}

pub(super) fn capture(
    rows: &[TranscriptRow],
    prose: &ProseIndex,
    sample: &ViewportSample,
) -> Option<CapturedViewport> {
    let std::ops::Range { start, end } = measured_range(rows, prose, sample)?;
    let anchor = prose.verified.get(&sample.anchor.row)?;
    let mut excerpt = Vec::new();
    let mut remaining = MAX_BYTES;
    for row in &rows[start..end] {
        if let Some(source) = prose.verified.get(&row.id) {
            excerpt.push(copy_row(row, source, &mut remaining)?);
        }
    }
    // Admit visible prose first so context cannot evict a visible anchor.
    // Walking out from both edges naturally fills backwards at the tail and
    // forwards at the head, without reading another page.
    let margin = context_rows(end - start);
    let before = context(rows[..start].iter().rev(), prose, margin, &mut remaining);
    let after = context(rows[end..].iter(), prose, margin, &mut remaining);
    Some(CapturedViewport {
        following: Some(sample.following),
        bookmark: None,
        rows: before
            .into_iter()
            .rev()
            .chain(excerpt)
            .chain(after)
            .collect(),
        anchor: anchor.location(0),
        intra: sample.anchor.intra,
    })
}

fn context_rows(visible: usize) -> usize {
    visible.clamp(MIN_CONTEXT_ROWS, MAX_VIEWPORT_ROWS)
}

fn context<'a>(
    neighbors: impl Iterator<Item = &'a TranscriptRow>,
    prose: &ProseIndex,
    margin: usize,
    remaining: &mut usize,
) -> Vec<CapturedRow> {
    let mut context = Vec::new();
    for row in neighbors.take(margin) {
        if let Some(source) = prose.verified.get(&row.id) {
            let Some(row) = copy_row(row, source, remaining) else {
                break;
            };
            context.push(row);
        }
    }
    context
}

impl ProseRow {
    fn location(&self, index: usize) -> ProseLocation {
        ProseLocation {
            entry_id: self.entry.clone(),
            block_index: self.first_block + index,
        }
    }
}

fn copy_row(row: &TranscriptRow, source: &ProseRow, remaining: &mut usize) -> Option<CapturedRow> {
    // Charge the entry ID per output block so even a representation without
    // Arc sharing has a bounded raw payload. A disk codec must cap encoded bytes too.
    if row.sections.len() != source.block_count {
        return None;
    }
    let bytes = row
        .sections
        .iter()
        .map(|s| s.text.len() + source.entry.len())
        .sum::<usize>();
    *remaining = remaining.checked_sub(bytes)?;
    Some(CapturedRow {
        speaker: source.speaker,
        blocks: row
            .sections
            .iter()
            .enumerate()
            .map(|(i, section)| CapturedProse {
                location: source.location(i),
                text: section.text.clone(),
            })
            .collect(),
    })
}
