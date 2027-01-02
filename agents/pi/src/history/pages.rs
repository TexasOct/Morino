//! Bounded, read-only append-order pages of an existing Pi v3+ JSONL file.
//!
//! This is not hydration: a page has no authoritative leaf, settings or ancestry.
//! The open reader owns its source and opaque cursors. Any source modification
//! (including append) requires a new reader/tail; no stale pages are combined.
use std::{
    collections::HashSet,
    fmt::{Display, Formatter},
    fs::{File, Metadata, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use morino_agent_protocol::HistoryPageLimits;
use morino_domain::{
    SessionId,
    session::history::{HistoryPageContinuity, SessionEntry, SessionEntryKind},
};
use serde_json::Value;

use super::{SessionHeaderWire, entry::decode_session_entry};

mod indexed;
pub use indexed::{IndexedColdWindow, IndexedOpeningMetadata, SavedHistoryIndex};

const HEADER_LIMIT: usize = 64 * 1024;
const BLOCK: usize = 4096;
// Default returned-record budget for ordinary catalog and indexed reads.
const PAGE_SOURCE_BYTES: usize = 16 * 1024 * 1024;
/// The low-level reverse reader counts records unless given a byte budget.
#[derive(Clone, Copy, Debug)]
pub struct PageLimits {
    pub max_entries: usize,
}
impl Default for PageLimits {
    fn default() -> Self {
        Self {
            max_entries: HistoryPageLimits::MAX_ENTRIES,
        }
    }
}
impl PageLimits {
    fn into_limits(self) -> Result<HistoryPageLimits, PageError> {
        HistoryPageLimits::new(self.max_entries).map_err(|_| PageError::InvalidLimits)
    }
}

#[derive(Debug)]
pub enum PageError {
    Io(std::io::Error),
    InvalidLimits,
    InvalidHeader,
    UnsupportedVersion,
    SourceChanged,
    ForeignCursor,
    InvalidRecord,
    ScanLimit,
    OversizedEntry,
    AnchorNotFound,
}
impl Display for PageError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Io(_) => "Pi history page I/O failed",
            Self::InvalidLimits => "Pi history page limits are invalid",
            Self::InvalidHeader => "Pi history page source identity does not match",
            Self::UnsupportedVersion => "Pi history pages require version 3 or later",
            Self::SourceChanged => "Pi history page source changed; request a new tail",
            Self::ForeignCursor => "Pi history page cursor belongs to another reader",
            Self::InvalidRecord => "Pi history page contains an invalid record",
            Self::ScanLimit => "Pi history source exceeds the scan budget",
            Self::OversizedEntry => "Pi history entry exceeds the page byte budget",
            Self::AnchorNotFound => "Pi history anchor is not present in the source",
        })
    }
}
impl std::error::Error for PageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}
impl From<std::io::Error> for PageError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// In-process capability, not a wire token or an EventCursor. Fields are private;
/// callers cannot choose arbitrary file offsets or reuse it with another reader.
#[derive(Clone, Debug)]
pub struct OlderCursor {
    owner: Arc<()>,
    before: u64,
}

#[derive(Debug)]
pub struct HistoryPage {
    /// Physical append order, including hidden/future native records. Parent IDs
    /// may point outside this page. Never apply as a full-history replacement.
    pub entries: Vec<SessionEntry>,
    pub continuity: Option<HistoryPageContinuity>,
    pub next_older: Option<OlderCursor>,
    /// Original record bytes, including delimiters; not an allocation estimate.
    pub source_bytes: usize,
    /// Physical bytes read for this page, including block read-ahead.
    pub scanned_bytes: usize,
}

#[derive(PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}
impl Stamp {
    fn new(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        }
    }
}

pub struct SavedHistoryPages {
    file: File,
    path: PathBuf,
    stamp: Stamp,
    start: u64,
    owner: Arc<()>,
}
impl SavedHistoryPages {
    /// Caller supplies its admitted native path and exact expected workspace;
    /// this method does not discover files, migrate history or start a runtime.
    pub fn open(path: &Path, expected: &SessionId, workspace: &Path) -> Result<Self, PageError> {
        Self::open_bounded(path, expected, workspace, HEADER_LIMIT + 1)
    }

    pub(crate) fn open_bounded(
        path: &Path,
        expected: &SessionId,
        workspace: &Path,
        max_read_bytes: usize,
    ) -> Result<Self, PageError> {
        Self::open_with_header(path, expected, workspace, max_read_bytes).map(|(reader, _)| reader)
    }

    fn open_with_header(
        path: &Path,
        expected: &SessionId,
        workspace: &Path,
        max_read_bytes: usize,
    ) -> Result<(Self, usize), PageError> {
        if max_read_bytes == 0 {
            return Err(PageError::InvalidLimits);
        }
        let path = path.canonicalize()?;
        let mut options = OpenOptions::new();
        options.read(true);
        // Reject special files without blocking if a path is replaced with a FIFO
        // between admission and open. This flag has no effect on regular files.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let mut file = options.open(&path)?;
        if !file.metadata()?.is_file() {
            return Err(PageError::InvalidHeader);
        }
        let stamp = Stamp::new(&file.metadata()?);
        let mut header = Vec::new();
        // Bound input before read_until: even a giant first line is bounded.
        let mut input =
            BufReader::new((&mut file).take(max_read_bytes.min(HEADER_LIMIT + 1) as u64));
        input.read_until(b'\n', &mut header)?;
        let read_ahead = input.buffer().len();
        if header.len() > HEADER_LIMIT {
            return Err(PageError::InvalidHeader);
        }
        if header.last() != Some(&b'\n') && header.len() >= max_read_bytes {
            return Err(PageError::ScanLimit);
        }
        if header.last() != Some(&b'\n') {
            return Err(PageError::InvalidHeader);
        }
        let raw: Value = serde_json::from_slice(&header).map_err(|_| PageError::InvalidHeader)?;
        if !raw.is_object() {
            return Err(PageError::InvalidHeader);
        }
        let fields: SessionHeaderWire =
            serde_json::from_value(raw).map_err(|_| PageError::InvalidHeader)?;
        if fields.record_type.as_deref() != Some("session")
            || fields.id.as_deref() != Some(expected.0.as_str())
            || fields.cwd.as_deref().map(Path::new) != Some(workspace)
        {
            return Err(PageError::InvalidHeader);
        }
        if fields.version.unwrap_or(1) < 3 {
            return Err(PageError::UnsupportedVersion);
        }
        let reader = Self {
            file,
            path,
            stamp,
            start: header.len() as u64,
            owner: Arc::new(()),
        };
        reader.check_source()?;
        Ok((reader, read_ahead))
    }

    /// `None` reads the tail. A continuation is exclusive and tied to this exact
    /// reader/source. Return errors rather than a successful truncated history.
    pub fn read(
        &mut self,
        before: Option<&OlderCursor>,
        limits: PageLimits,
    ) -> Result<HistoryPage, PageError> {
        self.read_window(before, None, limits.into_limits()?)
    }

    /// Tail page strictly older than the native record `anchor`. The boundary is
    /// located once and then read exactly like any other continuation.
    pub fn read_before_entry(
        &mut self,
        anchor: &str,
        limits: PageLimits,
    ) -> Result<HistoryPage, PageError> {
        self.read_window(None, Some(anchor), limits.into_limits()?)
    }

    fn read_window(
        &mut self,
        before: Option<&OlderCursor>,
        anchor: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, PageError> {
        if before.is_some_and(|cursor| !Arc::ptr_eq(&cursor.owner, &self.owner)) {
            return Err(PageError::ForeignCursor);
        }
        self.check_source()?;
        let end = before.map_or(self.stamp.len, |cursor| cursor.before);
        let (soft_target, single_max, scanned) =
            match (limits.byte_budget(), limits.soft_byte_budget()) {
                (Some((returned, scanned)), _) => (returned, returned, scanned),
                (None, Some((target, single_max))) => {
                    let scan_cap = if anchor.is_some() {
                        usize::MAX
                    } else {
                        64 * 1024 * 1024
                    };
                    (target, single_max, scan_cap)
                }
                (None, None) => (usize::MAX, usize::MAX, usize::MAX),
            };
        let mut scan = Reverse::new(&mut self.file, self.start, end, scanned);
        let result = anchor
            .map_or(Ok(()), |anchor| scan.seek_entry(anchor, false))
            .and_then(|()| {
                scan.page_soft(limits.max_entries(), soft_target, single_max, &self.owner)
            });
        self.check_source()?;
        result
    }

    /// Recover around an exact record, retaining the scan budget across both
    /// searches and the returned page. A newer exclusive boundary, when
    /// supplied by the service, must still precede the target in reverse order.
    fn read_bookmark(
        &mut self,
        target: &str,
        boundary: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, PageError> {
        self.check_source()?;
        let (soft_target, single_max, scanned) =
            match (limits.byte_budget(), limits.soft_byte_budget()) {
                (Some((returned, scanned)), _) => (returned, returned, scanned),
                (None, Some((target, single_max))) => (target, single_max, usize::MAX),
                (None, None) => (usize::MAX, usize::MAX, usize::MAX),
            };
        let mut scan = Reverse::new(&mut self.file, self.start, self.stamp.len, scanned);
        let result = boundary
            .map_or(Ok(()), |anchor| scan.seek_entry(anchor, false))
            .and_then(|()| scan.seek_entry(target, true))
            .and_then(|()| {
                scan.page_soft(limits.max_entries(), soft_target, single_max, &self.owner)
            });
        self.check_source()?;
        result
    }

    fn check_source(&self) -> Result<(), PageError> {
        let path = std::fs::metadata(&self.path).map_err(|_| PageError::SourceChanged)?;
        if Stamp::new(&self.file.metadata()?) != self.stamp || Stamp::new(&path) != self.stamp {
            return Err(PageError::SourceChanged);
        }
        Ok(())
    }
}

struct Reverse<'a, R> {
    source: &'a mut R,
    start: u64,
    position: u64,
    block: Vec<u8>,
    block_start: u64,
    scanned: usize,
    scan_limit: usize,
}
impl<'a, R: Read + Seek> Reverse<'a, R> {
    fn new(source: &'a mut R, start: u64, end: u64, scan_limit: usize) -> Self {
        Self {
            source,
            start,
            position: end,
            block: Vec::new(),
            block_start: end,
            scanned: 0,
            scan_limit,
        }
    }

    /// Locate a record without changing readers or resetting the scan budget.
    fn seek_entry(&mut self, anchor: &str, inclusive: bool) -> Result<(), PageError> {
        let needle = anchor.as_bytes();
        if needle.is_empty() {
            return Err(PageError::AnchorNotFound);
        }
        while self.position > self.start {
            let end = self.position;
            let (raw, _) = self.line(usize::MAX)?;
            if !raw.windows(needle.len()).any(|window| window == needle) {
                continue;
            }
            // Only candidates need JSON validation. Preserve the decoder's
            // interpretation of duplicate fields in candidate records.
            if serde_json::from_slice::<Value>(&raw).is_ok_and(|value| {
                value["type"] != "session" && value["id"].as_str() == Some(anchor)
            }) {
                if inclusive {
                    self.position = end;
                }
                return Ok(());
            }
        }
        Err(PageError::AnchorNotFound)
    }

    #[cfg(test)]
    fn page(
        &mut self,
        max_entries: usize,
        max_bytes: usize,
        owner: &Arc<()>,
    ) -> Result<HistoryPage, PageError> {
        self.page_soft(max_entries, max_bytes, max_bytes, owner)
    }

    fn page_soft(
        &mut self,
        max_entries: usize,
        soft_target: usize,
        single_max: usize,
        owner: &Arc<()>,
    ) -> Result<HistoryPage, PageError> {
        let mut entries = Vec::new();
        let mut certified = Vec::new();
        let mut ids = HashSet::new();
        let mut bytes = 0usize;
        while self.position > self.start && entries.len() < max_entries {
            let boundary = self.position;
            let line_budget = if entries.is_empty() {
                single_max
            } else {
                soft_target.saturating_sub(bytes)
            };
            let (raw, size) = match self.line(line_budget) {
                Err(PageError::OversizedEntry | PageError::ScanLimit) if !entries.is_empty() => {
                    // Neither a partial record nor a budget stop consumes an entry.
                    self.position = boundary;
                    break;
                }
                other => other?,
            };
            if raw.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            // Stable native IDs/parents are essential for deduplication; keep unknown
            // record bodies untouched. Do not infer ancestry from page membership.
            let (entry, proven) = decode_certified_entry(&raw)?;
            if entry
                .meta
                .id
                .as_ref()
                .is_none_or(|id| !ids.insert(id.clone()))
            {
                return Err(PageError::InvalidRecord);
            }
            entries.push(entry);
            certified.push(proven);
            bytes += size;
        }
        entries.reverse();
        certified.reverse();
        Ok(HistoryPage {
            entries,
            continuity: Some(HistoryPageContinuity::from_mask(&certified)),
            next_older: (self.position > self.start).then(|| OlderCursor {
                owner: owner.clone(),
                before: self.position,
            }),
            source_bytes: bytes,
            scanned_bytes: self.scanned,
        })
    }

    fn block_before_position(&mut self) -> Result<&[u8], PageError> {
        let target = self.position - 1;
        if target < self.block_start || target >= self.block_start + self.block.len() as u64 {
            let available = self.scan_limit - self.scanned;
            if available == 0 {
                return Err(PageError::ScanLimit);
            }
            let len = (self.position - self.start).min(BLOCK.min(available) as u64) as usize;
            self.block_start = self.position - len as u64;
            self.block.resize(len, 0);
            self.source.seek(SeekFrom::Start(self.block_start))?;
            self.source.read_exact(&mut self.block)?;
            self.scanned = self.scanned.saturating_add(len);
        }
        Ok(&self.block[..(self.position - self.block_start) as usize])
    }
    fn line(&mut self, max_bytes: usize) -> Result<(Vec<u8>, usize), PageError> {
        let end = self.position;
        if self.block_before_position()?.last() == Some(&b'\n') {
            self.position -= 1;
        }
        let mut raw = Vec::new();
        // Whitespace-only separators spend scan bytes, not returned bytes.
        // If we cross the limit before finding content, keep scanning without
        // retaining the whitespace; discovering content means refusal.
        let mut oversized = false;
        let mut has_content = false;
        while self.position > self.start {
            let consumed = usize::try_from(end - self.position).unwrap_or(usize::MAX);
            let block = self.block_before_position()?;
            let delimiter = block.iter().rposition(|&byte| byte == b'\n');
            let suffix = &block[delimiter.map_or(0, |index| index + 1)..];
            has_content |= !suffix.iter().all(u8::is_ascii_whitespace);
            oversized |= suffix.len() > max_bytes.saturating_sub(consumed) || consumed > max_bytes;
            if oversized && has_content {
                return Err(PageError::OversizedEntry);
            }
            if !oversized {
                raw.extend(suffix.iter().rev());
            }
            self.position -= suffix.len() as u64;
            if delimiter.is_some() {
                break;
            }
        }
        raw.reverse();
        Ok((
            raw,
            usize::try_from(end - self.position).unwrap_or(usize::MAX),
        ))
    }
}

fn decode_certified_entry(line: &[u8]) -> Result<(SessionEntry, bool), PageError> {
    if let Some(entry) = super::plain::decode(line) {
        return Ok((entry, true));
    }
    let raw = serde_json::from_slice(line).map_err(|_| PageError::InvalidRecord)?;
    let identity = super::entry::saved_record_identity(&raw)
        .map_err(|_| PageError::InvalidRecord)?
        .ok_or(PageError::InvalidRecord)?;
    let expected_id = identity.id.to_owned();
    let expected_parent = identity.parent.map(str::to_owned);
    let entry = decode_session_entry(raw);
    let certified = !matches!(
        entry.kind,
        SessionEntryKind::Unknown { .. } | SessionEntryKind::SessionHeader
    ) && entry.meta.id.as_deref() == Some(expected_id.as_str())
        && entry.meta.parent_id.as_deref() == expected_parent.as_deref();
    Ok((entry, certified))
}

mod port;
pub(crate) use port::{open_index_port, open_port};

#[cfg(test)]
mod tests;
