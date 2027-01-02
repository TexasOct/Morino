//! Bounded, read-only pages over one pinned Claude Code transcript.
//!
//! A page is a contiguous append-order window of source records. Continuations
//! and anchors stay scoped to this opened view; any file modification returns
//! [`HistoryPageError::ResetRequired`].
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{ErrorKind, Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

use morino_agent_protocol::{
    AgentCatalogError, HistoryContinuation, HistoryCursorScope, HistoryOpenLimits, HistoryPage,
    HistoryPageError, HistoryPageLimits, HistoryPageSource,
};
use morino_domain::session::{
    history::{HistoryBatch, HistoryPageContinuity, SessionEntry, SessionEntryKind},
    tool::ToolPresentation,
};
use serde_json::Value;

use crate::history;

/// Largest transcript one page source will consider at all.
const MAX_SOURCE: u64 = 512 * 1024 * 1024;
const BLOCK: usize = 4096;

pub(crate) fn open(
    path: &Path,
    limits: HistoryOpenLimits,
) -> Result<Box<dyn HistoryPageSource>, HistoryPageError> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            HistoryPageError::Catalog(AgentCatalogError::SourceMissing {
                detail: path.display().to_string(),
            })
        } else {
            HistoryPageError::Catalog(AgentCatalogError::Io {
                detail: error.to_string(),
            })
        }
    })?;
    if !metadata.is_file() {
        return Err(HistoryPageError::Catalog(AgentCatalogError::Corrupt {
            detail: "Claude Code transcript is not a regular file".into(),
        }));
    }
    if metadata.len() > MAX_SOURCE {
        return Err(HistoryPageError::ScanLimit);
    }
    // Opening inspects metadata only; the first page still respects its own
    // byte budget instead of assuming the whole source fits `limits`.
    let _ = limits;
    let file = File::open(path).map_err(|error| {
        HistoryPageError::Catalog(AgentCatalogError::Io {
            detail: error.to_string(),
        })
    })?;
    Ok(Box::new(PageSource {
        file,
        path: path.to_path_buf(),
        scope: HistoryCursorScope::new(),
        pinned: (metadata.len(), metadata.modified().ok()),
        len: metadata.len(),
        tools: HashMap::new(),
    }))
}

struct PageSource {
    file: File,
    path: PathBuf,
    scope: HistoryCursorScope,
    pinned: (u64, Option<SystemTime>),
    len: u64,
    tools: HashMap<String, (String, ToolPresentation)>,
}

fn decode_cursor(payload: &[u8]) -> Result<(u64, usize), HistoryPageError> {
    let bytes: [u8; 16] = payload
        .try_into()
        .map_err(|_| HistoryPageError::InvalidContinuation)?;
    let offset = u64::from_le_bytes(bytes[..8].try_into().expect("8-byte offset"));
    let skip = u64::from_le_bytes(bytes[8..].try_into().expect("8-byte skip")) as usize;
    Ok((offset, skip))
}

fn encode_cursor(
    scope: &HistoryCursorScope,
    offset: u64,
    skip: usize,
) -> Result<HistoryContinuation, HistoryPageError> {
    let mut payload = [0u8; 16];
    payload[..8].copy_from_slice(&offset.to_le_bytes());
    payload[8..].copy_from_slice(&(skip as u64).to_le_bytes());
    scope
        .continuation(&payload)
        .map_err(|_| HistoryPageError::InvalidContinuation)
}

impl PageSource {
    fn read_window(
        &mut self,
        before: Option<&HistoryContinuation>,
        boundary: Option<&str>,
        target: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        self.validate_view()?;
        let (mut end, mut skip_from_end) = match before {
            Some(cursor) => decode_cursor(self.scope.resolve(cursor)?)?,
            None => (self.len, 0),
        };
        if end > self.len {
            return Err(HistoryPageError::InvalidContinuation);
        }
        let (soft_target, single_max, scan_limit) =
            match (limits.byte_budget(), limits.soft_byte_budget()) {
                (Some((returned, scanned)), _) => (returned, returned, scanned),
                (None, Some((target, single_max))) => (target, single_max, usize::MAX),
                (None, None) => (usize::MAX, usize::MAX, usize::MAX),
            };
        let mut scan = Reverse::new(&mut self.file, end, scan_limit);

        if let Some(anchor) = boundary {
            let Some((found_end, found_skip)) =
                seek_entry(anchor, false, &mut scan, &mut self.tools)?
            else {
                return Err(HistoryPageError::AnchorNotFound);
            };
            end = found_end;
            skip_from_end = found_skip;
            scan.position = end;
        }
        if let Some(entry) = target {
            let Some((found_end, found_skip)) =
                seek_entry(entry, true, &mut scan, &mut self.tools)?
            else {
                return Err(HistoryPageError::AnchorNotFound);
            };
            end = found_end;
            skip_from_end = found_skip;
            scan.position = end;
        }

        let mut entries = Vec::new();
        let mut certified = Vec::new();
        let mut source_bytes = 0usize;
        let mut next_cursor: Option<(u64, usize)> = None;

        while scan.position > 0 && entries.len() < limits.max_entries() {
            let line_end = scan.position;
            let line_budget = if entries.is_empty() {
                single_max
            } else {
                soft_target.saturating_sub(source_bytes)
            };
            let (raw, line_len) = match scan.line(line_budget) {
                Err(HistoryPageError::OversizedEntry | HistoryPageError::ScanLimit)
                    if !entries.is_empty() =>
                {
                    scan.position = line_end;
                    next_cursor = Some((line_end, 0));
                    break;
                }
                other => other?,
            };
            if raw.iter().all(u8::is_ascii_whitespace) {
                skip_from_end = 0;
                continue;
            }
            let Ok(parsed) = serde_json::from_slice::<Value>(&raw) else {
                return Err(HistoryPageError::InvalidRecord);
            };
            let produced = history::record_entries(&parsed, &mut self.tools);
            // A record split into multiple entries (e.g. parallel tool_result
            // blocks) has following records link to part 0 rather than the last
            // sibling. Never certify split fragments across page boundaries.
            let line_certifiable =
                produced.len() == 1 && claude_entry_certified(&parsed, &produced[0]);
            let mut line_counted = false;
            let mut stopped_early = false;
            for (rev_idx, entry) in produced.into_iter().rev().enumerate() {
                if rev_idx < skip_from_end {
                    continue;
                }
                if entries.len() >= limits.max_entries() {
                    next_cursor = Some((line_end, rev_idx));
                    stopped_early = true;
                    break;
                }
                if !line_counted {
                    if entries.is_empty() {
                        if line_len > single_max {
                            return Err(HistoryPageError::OversizedEntry);
                        }
                    } else if source_bytes.saturating_add(line_len) > soft_target {
                        next_cursor = Some((line_end, rev_idx));
                        stopped_early = true;
                        break;
                    }
                    source_bytes += line_len;
                    line_counted = true;
                }
                entries.push(entry);
                certified.push(line_certifiable);
            }
            skip_from_end = 0;
            if stopped_early {
                break;
            }
        }

        if next_cursor.is_none() && scan.position > 0 {
            next_cursor = Some((scan.position, 0));
        }

        let earliest_offset = next_cursor.map_or(scan.position, |(offset, _)| offset);
        let scanned_bytes = scan.scanned;
        let scanned_bytes = scanned_bytes.saturating_add(self.resolve_unresolved_tools(
            &mut entries,
            earliest_offset,
            scan_limit.saturating_sub(scanned_bytes),
        )?);
        entries.reverse();
        certified.reverse();
        self.validate_view()?;

        let next_older = match next_cursor {
            Some((offset, skip)) if offset > 0 || skip > 0 => {
                Some(encode_cursor(&self.scope, offset, skip)?)
            }
            _ => None,
        };
        Ok(
            HistoryPage::new(entries, next_older, source_bytes, scanned_bytes)
                .with_continuity(HistoryPageContinuity::from_mask(&certified)),
        )
    }

    fn resolve_unresolved_tools(
        &mut self,
        entries: &mut [SessionEntry],
        from_offset: u64,
        scan_limit: usize,
    ) -> Result<usize, HistoryPageError> {
        let mut missing: HashSet<String> = entries
            .iter()
            .filter_map(|entry| match &entry.kind {
                SessionEntryKind::Message(message) if message.tool_name.is_none() => {
                    message.tool_call_id.clone()
                }
                _ => None,
            })
            .collect();
        if missing.is_empty() {
            return Ok(0);
        }
        // Apply any tool uses learned later in the reverse page pass first.
        for entry in entries.iter_mut() {
            if let SessionEntryKind::Message(message) = &mut entry.kind {
                history::resolve_tool_result(message, &self.tools);
                if message.tool_name.is_some()
                    && let Some(id) = &message.tool_call_id
                {
                    missing.remove(id);
                }
            }
        }
        if missing.is_empty() || from_offset == 0 {
            return Ok(0);
        }
        let mut scan = Reverse::new(&mut self.file, from_offset, scan_limit);
        while scan.position > 0 && !missing.is_empty() {
            let (raw, _) = scan.line(usize::MAX)?;
            if raw.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(parsed) = serde_json::from_slice::<Value>(&raw) else {
                return Err(HistoryPageError::InvalidRecord);
            };
            history::collect_tool_uses(&parsed, &mut self.tools);
            missing.retain(|id| !self.tools.contains_key(id));
        }
        let scanned = scan.scanned;
        for entry in entries.iter_mut() {
            if let SessionEntryKind::Message(message) = &mut entry.kind {
                history::resolve_tool_result(message, &self.tools);
            }
        }
        Ok(scanned)
    }
}

fn claude_entry_certified(raw: &Value, entry: &SessionEntry) -> bool {
    if matches!(
        entry.kind,
        SessionEntryKind::Unknown { .. } | SessionEntryKind::SessionHeader
    ) {
        return false;
    }
    let Some(id) = entry.meta.id.as_deref().filter(|id| !id.is_empty()) else {
        return false;
    };
    if raw.get("uuid").and_then(Value::as_str) != Some(id) {
        return false;
    }
    let parent = match raw.get("parentUuid") {
        Some(value) if !value.is_null() => {
            let Some(parent) = value.as_str() else {
                return false;
            };
            Some(parent)
        }
        _ => None,
    };
    parent == entry.meta.parent_id.as_deref()
}

fn seek_entry(
    anchor: &str,
    inclusive: bool,
    scan: &mut Reverse<'_>,
    tools: &mut HashMap<String, (String, ToolPresentation)>,
) -> Result<Option<(u64, usize)>, HistoryPageError> {
    let needle = anchor
        .split_once('#')
        .map_or(anchor, |(base, _)| base)
        .as_bytes();
    if needle.is_empty() {
        return Ok(None);
    }
    while scan.position > 0 {
        let line_end = scan.position;
        let (raw, _) = scan.line(usize::MAX)?;
        if !raw.windows(needle.len()).any(|window| window == needle) {
            continue;
        }
        let Ok(parsed) = serde_json::from_slice::<Value>(&raw) else {
            return Err(HistoryPageError::InvalidRecord);
        };
        let produced = history::record_entries(&parsed, tools);
        let total = produced.len();
        if let Some((rev_idx, _)) = produced
            .into_iter()
            .rev()
            .enumerate()
            .find(|(_, entry)| entry.meta.id.as_deref() == Some(anchor))
        {
            if inclusive {
                return Ok(Some((line_end, rev_idx)));
            }
            let skip = rev_idx + 1;
            return Ok(Some(if skip < total {
                (line_end, skip)
            } else {
                (scan.position, 0)
            }));
        }
    }
    Ok(None)
}

struct Reverse<'a> {
    source: &'a mut File,
    position: u64,
    block: Vec<u8>,
    block_start: u64,
    scanned: usize,
    scan_limit: usize,
}

impl<'a> Reverse<'a> {
    fn new(source: &'a mut File, end: u64, scan_limit: usize) -> Self {
        Self {
            source,
            position: end,
            block: Vec::new(),
            block_start: end,
            scanned: 0,
            scan_limit,
        }
    }

    fn block_before_position(&mut self) -> Result<&[u8], HistoryPageError> {
        let target = self.position - 1;
        if target < self.block_start || target >= self.block_start + self.block.len() as u64 {
            let available = self.scan_limit.saturating_sub(self.scanned);
            if available == 0 {
                return Err(HistoryPageError::ScanLimit);
            }
            let len = self.position.min(BLOCK.min(available) as u64) as usize;
            self.block_start = self.position - len as u64;
            self.block.resize(len, 0);
            self.source
                .seek(SeekFrom::Start(self.block_start))
                .and_then(|_| self.source.read_exact(&mut self.block))
                .map_err(|error| {
                    HistoryPageError::Catalog(AgentCatalogError::Io {
                        detail: error.to_string(),
                    })
                })?;
            self.scanned = self.scanned.saturating_add(len);
        }
        Ok(&self.block[..(self.position - self.block_start) as usize])
    }

    fn line(&mut self, max_bytes: usize) -> Result<(Vec<u8>, usize), HistoryPageError> {
        let end = self.position;
        if self.position > 0 && self.block_before_position()?.last() == Some(&b'\n') {
            self.position -= 1;
        }
        let mut raw = Vec::new();
        let mut oversized = false;
        let mut has_content = false;
        while self.position > 0 {
            let consumed = usize::try_from(end - self.position).unwrap_or(usize::MAX);
            let block = self.block_before_position()?;
            let delimiter = block.iter().rposition(|&byte| byte == b'\n');
            let chunk = match delimiter {
                Some(index) => &block[index + 1..],
                None => block,
            };
            if chunk.iter().any(|byte| !byte.is_ascii_whitespace()) {
                has_content = true;
            }
            let size = consumed.saturating_add(chunk.len());
            if size > max_bytes {
                oversized = true;
            }
            if !oversized {
                raw.splice(0..0, chunk.iter().copied());
            }
            self.position -= chunk.len() as u64;
            if delimiter.is_some() {
                if oversized && has_content {
                    return Err(HistoryPageError::OversizedEntry);
                }
                if !oversized {
                    return Ok((raw, size));
                }
                return Ok((Vec::new(), 0));
            }
        }
        let size = usize::try_from(end - self.position).unwrap_or(usize::MAX);
        if oversized && has_content {
            return Err(HistoryPageError::OversizedEntry);
        }
        Ok((raw, size))
    }
}

impl HistoryPageSource for PageSource {
    fn validate_view(&self) -> Result<(), HistoryPageError> {
        let metadata = std::fs::metadata(&self.path).map_err(|error| {
            HistoryPageError::Catalog(AgentCatalogError::Io {
                detail: error.to_string(),
            })
        })?;
        if metadata.len() != self.pinned.0 || metadata.modified().ok() != self.pinned.1 {
            return Err(HistoryPageError::ResetRequired);
        }
        Ok(())
    }

    fn read(
        &mut self,
        before: Option<&HistoryContinuation>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        self.read_window(before, None, None, limits)
    }

    fn read_bookmark(
        &mut self,
        entry: &str,
        boundary: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        self.read_window(None, boundary, Some(entry), limits)
    }

    fn read_tail_before(
        &mut self,
        anchor: &str,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        self.read_window(None, Some(anchor), None, limits)
    }

    fn read_exact_history(
        &mut self,
        since: Option<&str>,
    ) -> Result<HistoryBatch, HistoryPageError> {
        self.validate_view()?;
        let bytes = history::read_file(&self.path).map_err(HistoryPageError::Catalog)?;
        let batch = history::decode(&bytes, None).map_err(HistoryPageError::Catalog)?;
        self.validate_view()?;
        let Some(since) = since else {
            return Ok(batch);
        };
        let index = batch
            .entries
            .iter()
            .position(|entry| entry.meta.id.as_deref() == Some(since))
            .ok_or(HistoryPageError::AnchorNotFound)?;
        Ok(HistoryBatch {
            entries: batch.entries[index + 1..].to_vec(),
            ..batch
        })
    }
}
