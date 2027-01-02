//! In-memory offsets and ancestry of one pinned Pi saved source. Building the
//! index scans the file once; only subsequent window reads normalize entries.
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Error, ErrorKind, Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use morino_agent_protocol::{HistoryIndexLimits, HistoryPageLimits};
use morino_domain::{
    SessionId,
    session::history::{CanonicalEntryKind, HistoryBatch, HistoryPageContinuity, SessionEntry},
};
use serde_json::Value;

use super::{
    HEADER_LIMIT, HistoryPage, OlderCursor, PAGE_SOURCE_BYTES, PageError, SavedHistoryPages, Stamp,
    decode_certified_entry,
};
use crate::history::saved::RecordedSelection;

mod metadata;
use metadata::{OpeningFacts, SelectionFact};

// These bound index construction, not the size of a supported saved session.
// A caller may keep the old reader when an index cannot be built.
const INDEX_BYTES: u64 = 512 * 1024 * 1024;
const INDEX_RECORDS: usize = 256 * 1024;
const INDEX_LINE_BYTES: u64 = PAGE_SOURCE_BYTES as u64;

type Positions = HashMap<Arc<str>, usize>;

struct Record {
    id: Arc<str>,
    start: u64,
    end: u64,
    kind: CanonicalEntryKind,
    projection: PrefixRecord,
}

/// Facts needed to discard old bodies without pretending the suffix is a full
/// reducer input. Only records whose omitted prefix effects cannot be folded
/// statically (`Unknown` or detached task/subagent state) trigger replay.
#[derive(Clone, Copy)]
enum PrefixRecord {
    Hidden { tokens: Option<u64> },
    Row { tokens: Option<u64> },
    NeedsReplay,
}

/// A certified cold-reading suffix, not a complete history batch.
#[derive(Debug)]
pub struct IndexedColdWindow {
    pub page: HistoryPage,
    pub leaf_id: String,
    pub omitted_entries: usize,
    pub omitted_timeline_items: usize,
    pub context_tokens_before: Option<u64>,
}

/// Metadata derived from the same validated source as the indexed windows.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct IndexedOpeningMetadata {
    /// Every opening fact fit its budget and can be reproduced exactly.
    pub facts_complete: bool,
    pub first_message: Option<String>,
    /// `None` means no name marker, while `Some(None)` explicitly clears it.
    pub name_update: Option<Option<String>>,
    /// Absent when the saved leaf has a missing ancestor or a cycle.
    pub selection: Option<RecordedSelection>,
}

/// Opt-in index for a confirmed v3+ file. It does not hold JSON, normalized
/// messages or a partial HistoryBatch. Windows remain in physical append order;
/// canonical branch evidence is separate and may be unavailable.
pub struct SavedHistoryIndex {
    reader: SavedHistoryPages,
    locator: PathBuf,
    records: Vec<Record>,
    positions: Positions,
    messages: Option<Vec<usize>>,
    opening: IndexedOpeningMetadata,
}

impl SavedHistoryIndex {
    pub fn open(path: &Path, expected: &SessionId, workspace: &Path) -> Result<Self, PageError> {
        Self::open_with_limits(
            path,
            expected,
            workspace,
            HistoryIndexLimits::new(INDEX_BYTES, INDEX_RECORDS).expect("valid Pi index limits"),
        )
    }

    pub(super) fn open_with_limits(
        path: &Path,
        expected: &SessionId,
        workspace: &Path,
        limits: HistoryIndexLimits,
    ) -> Result<Self, PageError> {
        let header_budget = limits.source_bytes().min((HEADER_LIMIT + 1) as u64) as usize;
        let (mut reader, read_ahead) =
            SavedHistoryPages::open_with_header(path, expected, workspace, header_budget)?;
        let result = read_index(&mut reader, limits, read_ahead).map(|index| {
            let branch = index.active_branch();
            let messages = branch
                .as_deref()
                .and_then(|branch| index.canonical_messages(branch));
            let selection = branch
                .as_deref()
                .map(|branch| metadata::selection(branch.iter().map(|&i| &index.selection[i])));
            (index, messages, selection)
        });
        check_source(&reader, path)?;
        let (index, messages, selection) = result?;
        Ok(Self {
            reader,
            locator: path.to_owned(),
            records: index.records,
            positions: index.positions,
            messages,
            opening: IndexedOpeningMetadata {
                facts_complete: index.opening.complete,
                first_message: index.opening.first_message,
                name_update: index.opening.name_update,
                selection,
            },
        })
    }

    /// Source-order tail or continuation. Without an explicit byte budget,
    /// returns at most 16 MiB of native records. Continuations belong to this
    /// index, not to another open even for the same file.
    pub fn read(
        &mut self,
        before: Option<&OlderCursor>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, PageError> {
        check_source(&self.reader, &self.locator)?;
        let end = match before {
            Some(cursor) if !Arc::ptr_eq(&cursor.owner, &self.reader.owner) => {
                return Err(PageError::ForeignCursor);
            }
            Some(cursor) => self
                .records
                .partition_point(|record| record.end <= cursor.before),
            None => self.records.len(),
        };
        let result = self.read_records(end, limits);
        check_source(&self.reader, &self.locator)?;
        result
    }

    /// Source-order window ending at the selected record (inclusive). Use the
    /// stored byte boundary directly; bytes after the anchor are not scanned.
    /// This is not a claim that the record is on the active branch.
    pub fn read_through_entry(
        &mut self,
        id: &str,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, PageError> {
        self.read_at_entry(id, limits, true)
    }

    /// Source-order window strictly before the selected entry. The same
    /// native boundary is used regardless of the page's byte or count budget.
    pub fn read_before_entry(
        &mut self,
        id: &str,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, PageError> {
        self.read_at_entry(id, limits, false)
    }

    fn read_at_entry(
        &mut self,
        id: &str,
        limits: HistoryPageLimits,
        inclusive: bool,
    ) -> Result<HistoryPage, PageError> {
        check_source(&self.reader, &self.locator)?;
        let record = self.positions.get(id).ok_or(PageError::AnchorNotFound)?;
        let result = self.read_records(*record + usize::from(inclusive), limits);
        check_source(&self.reader, &self.locator)?;
        result
    }

    pub(super) fn read_bookmark(
        &mut self,
        id: &str,
        boundary: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, PageError> {
        self.validate_source()?;
        let target = *self.positions.get(id).ok_or(PageError::AnchorNotFound)?;
        // The service proved the retained branch. Require the pinned native
        // branch to agree so an edited file cannot give that proof a new branch.
        if !self
            .messages
            .as_ref()
            .is_some_and(|ids| ids.contains(&target))
        {
            return Err(PageError::AnchorNotFound);
        }
        let end = match boundary {
            Some(id) => *self.positions.get(id).ok_or(PageError::AnchorNotFound)?,
            None => self.records.len(),
        };
        if target >= end {
            // An earlier end may fit the bookmark, but it must not cross the
            // service's exclusive boundary if the saved order has changed.
            return Err(PageError::AnchorNotFound);
        }
        let end = match self.window_start(end, limits) {
            Ok((start, _)) if start <= target => end,
            _ => target + 1,
        };
        let result = self.read_records(end, limits);
        self.validate_source()?;
        result
    }

    fn window_start(
        &self,
        end: usize,
        limits: HistoryPageLimits,
    ) -> Result<(usize, usize), PageError> {
        // Exact ranges have no read-ahead and no anchor I/O. The validated
        // byte cap (<= scan cap) bounds all body reads here.
        let (soft_target, single_max) = match (limits.byte_budget(), limits.soft_byte_budget()) {
            (Some((returned, _)), _) => (returned, returned),
            (None, Some((target, single_max))) => (target, single_max),
            (None, None) => (PAGE_SOURCE_BYTES, PAGE_SOURCE_BYTES),
        };
        let mut bytes = 0;
        let mut start = end;
        while start > 0 && end - start < limits.max_entries() {
            let record = &self.records[start - 1];
            let size = (record.end - record.start) as usize;
            if start == end {
                if size > single_max {
                    return Err(PageError::OversizedEntry);
                }
            } else if size > soft_target.saturating_sub(bytes) {
                break;
            }
            start -= 1;
            bytes += size;
        }
        Ok((start, bytes))
    }

    /// Read a suffix only when the omitted prefix can be represented by
    /// compact facts. The caller obtains branch and opening evidence separately
    /// from this same pinned index. If the prefix needs stateful reduction, or
    /// there is nothing to omit, use the compatibility opening path instead.
    pub fn read_cold_window(
        &mut self,
        limits: HistoryPageLimits,
    ) -> Result<Option<IndexedColdWindow>, PageError> {
        self.validate_source()?;
        let end = self.records.len();
        let (start, _) = self.window_start(end, limits)?;
        // A truncated title or selection cannot be published as an exact
        // opening fact, so this revision only serves bookmark pages.
        if !self.opening.facts_complete {
            return Ok(None);
        }
        let Some(messages) = &self.messages else {
            return Ok(None);
        };
        if start == 0 || !messages.last().is_some_and(|&latest| latest >= start) {
            return Ok(None);
        }
        let mut omitted_timeline_items = 0;
        let mut context_tokens_before = None;
        for record in &self.records[..start] {
            match record.projection {
                PrefixRecord::Hidden { tokens } => {
                    context_tokens_before = tokens.or(context_tokens_before);
                }
                PrefixRecord::Row { tokens } => {
                    omitted_timeline_items += 1;
                    context_tokens_before = tokens.or(context_tokens_before);
                }
                PrefixRecord::NeedsReplay => return Ok(None),
            }
        }
        let leaf_id = self.records[end - 1].id.to_string();
        let result = self.read_records(end, limits);
        self.validate_source()?;
        Ok(Some(IndexedColdWindow {
            page: result?,
            leaf_id,
            omitted_entries: start,
            omitted_timeline_items,
            context_tokens_before,
        }))
    }

    /// Materialize an explicit history read from this version only. `since` is
    /// an exclusive native ID in physical append order, not a page cursor.
    /// This is not a page: callers must account for the full result separately.
    pub fn read_exact_history(&mut self, since: Option<&str>) -> Result<HistoryBatch, PageError> {
        self.validate_source()?;
        let start = match since {
            Some(id) => self.positions.get(id).ok_or(PageError::AnchorNotFound)? + 1,
            None => 0,
        };
        let result = self.decode_range(start..self.records.len());
        self.validate_source()?;
        let (entries, _) = result?;
        Ok(HistoryBatch {
            entries,
            leaf_id: self.records.last().map(|record| record.id.to_string()),
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        })
    }

    fn decode_range(
        &mut self,
        range: Range<usize>,
    ) -> Result<(Vec<SessionEntry>, HistoryPageContinuity), PageError> {
        let mut entries = Vec::with_capacity(range.len());
        let mut certified = Vec::with_capacity(range.len());
        let mut line = Vec::new();
        let mut position = None;
        for record in &self.records[range] {
            line.resize((record.end - record.start) as usize, 0);
            if position != Some(record.start) {
                self.reader.file.seek(SeekFrom::Start(record.start))?;
            }
            self.reader.file.read_exact(&mut line)?;
            position = Some(record.end);
            let (entry, is_certified) = decode_certified_entry(&line)?;
            certified.push(is_certified);
            entries.push(entry);
        }
        Ok((entries, HistoryPageContinuity::from_mask(&certified)))
    }

    fn read_records(
        &mut self,
        end: usize,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, PageError> {
        let (start, bytes) = self.window_start(end, limits)?;
        let (entries, continuity) = self.decode_range(start..end)?;
        Ok(HistoryPage {
            entries,
            continuity: Some(continuity),
            next_older: (start > 0).then(|| OlderCursor {
                owner: self.reader.owner.clone(),
                before: self.records[start].start,
            }),
            source_bytes: bytes,
            scanned_bytes: bytes,
        })
    }

    pub(super) fn validate_source(&self) -> Result<(), PageError> {
        check_source(&self.reader, &self.locator)
    }

    pub(super) fn has_canonical_branch(&self) -> Result<bool, PageError> {
        self.validate_source()?;
        Ok(self.messages.is_some())
    }

    pub(super) fn path(&self) -> &Path {
        &self.locator
    }

    pub(super) fn cursor_owner(&self) -> &Arc<()> {
        &self.reader.owner
    }

    pub fn opening_metadata(&self) -> Result<&IndexedOpeningMetadata, PageError> {
        check_source(&self.reader, &self.locator)?;
        Ok(&self.opening)
    }

    /// Active branch message IDs from root to leaf. Unknown kinds, missing
    /// parents, cycles and absence of a leaf make completeness unprovable.
    pub fn canonical_message_ids(&self) -> Result<Option<Vec<&str>>, PageError> {
        check_source(&self.reader, &self.locator)?;
        Ok(self.messages.as_ref().map(|indices| {
            indices
                .iter()
                .map(|&i| self.records[i].id.as_ref())
                .collect()
        }))
    }
}

fn check_source(reader: &SavedHistoryPages, locator: &Path) -> Result<(), PageError> {
    reader.check_source()?;
    let meta = std::fs::metadata(locator).map_err(|_| PageError::SourceChanged)?;
    if Stamp::new(&meta) != reader.stamp {
        return Err(PageError::SourceChanged);
    }
    Ok(())
}

struct Index {
    records: Vec<Record>,
    positions: Positions,
    parents: Vec<Option<Box<str>>>,
    selection: Vec<SelectionFact>,
    opening: OpeningFacts,
}

fn read_index(
    reader: &mut SavedHistoryPages,
    limits: HistoryIndexLimits,
    read_ahead: usize,
) -> Result<Index, PageError> {
    let len = reader.stamp.len - reader.start;
    if reader.stamp.len.saturating_add(read_ahead as u64) > limits.source_bytes() {
        return Err(PageError::ScanLimit);
    }
    reader.file.seek(SeekFrom::Start(reader.start))?;
    let mut body = BufReader::new((&mut reader.file).take(len));
    let mut line = Vec::new();
    let mut start = reader.start;
    let mut index = Index {
        records: Vec::new(),
        positions: HashMap::new(),
        parents: Vec::new(),
        selection: Vec::new(),
        opening: OpeningFacts::default(),
    };
    while start < reader.stamp.len {
        line.clear();
        let bytes = (&mut body)
            .take(INDEX_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)? as u64;
        if bytes > INDEX_LINE_BYTES {
            return Err(PageError::ScanLimit);
        }
        if bytes == 0 {
            return Err(Error::from(ErrorKind::UnexpectedEof).into());
        }
        let end = start + bytes;
        let text = std::str::from_utf8(&line).map_err(|_| PageError::InvalidRecord)?;
        if !text.trim().is_empty() {
            if index.records.len() == limits.records() {
                return Err(PageError::ScanLimit);
            }
            index.push(text, start, end)?;
        }
        start = end;
    }
    Ok(index)
}

impl Index {
    fn push(&mut self, line: &str, start: u64, end: u64) -> Result<(), PageError> {
        let raw: Value = serde_json::from_str(line).map_err(|_| PageError::InvalidRecord)?;
        // This optional index accepts the paging port's stricter identities,
        // not every record supported by the compatibility full-history decoder.
        let identity = super::super::entry::saved_record_identity(&raw)
            .map_err(|_| PageError::InvalidRecord)?
            .ok_or(PageError::InvalidRecord)?;
        let id: Arc<str> = identity.id.into();
        if self
            .positions
            .insert(id.clone(), self.records.len())
            .is_some()
        {
            return Err(PageError::InvalidRecord);
        }
        self.parents.push(identity.parent.map(Into::into));
        self.records.push(Record {
            id,
            start,
            end,
            kind: canonical_kind(&raw),
            projection: metadata::prefix_record(&raw),
        });
        self.selection.push(self.opening.observe(raw)?);
        Ok(())
    }

    fn active_branch(&self) -> Option<Vec<usize>> {
        let Some(mut cursor) = self.records.len().checked_sub(1) else {
            return Some(Vec::new());
        };
        let mut visited = vec![false; self.records.len()];
        let mut branch = Vec::new();
        loop {
            if std::mem::replace(&mut visited[cursor], true) {
                return None;
            }
            branch.push(cursor);
            let Some(parent) = self.parents[cursor].as_deref() else {
                break;
            };
            cursor = *self.positions.get(parent)?;
        }
        branch.reverse();
        Some(branch)
    }

    fn canonical_messages(&self, branch: &[usize]) -> Option<Vec<usize>> {
        if branch.is_empty() {
            return None;
        }
        let mut messages = Vec::new();
        for &i in branch {
            match self.records[i].kind {
                CanonicalEntryKind::Unknown => return None,
                CanonicalEntryKind::Message => messages.push(i),
                CanonicalEntryKind::Other => (),
            }
        }
        Some(messages)
    }
}

/// Mirror the canonical class of the Pi decoder without allocating a
/// NormalizedMessage or compacting payload data that the index will discard.
fn canonical_kind(raw: &Value) -> CanonicalEntryKind {
    match raw["type"].as_str() {
        Some("message" | "custom_message" | "branch_summary") => CanonicalEntryKind::Message,
        Some(
            "compaction"
            | "model_change"
            | "thinking_level_change"
            | "usage"
            | "custom"
            | "label"
            | "session_info",
        ) => CanonicalEntryKind::Other,
        Some("context_edit")
            if raw["targetId"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
                && raw.get("replacement").is_some_and(Value::is_null) =>
        {
            CanonicalEntryKind::Other
        }
        _ => CanonicalEntryKind::Unknown,
    }
}

#[cfg(test)]
mod tests;
