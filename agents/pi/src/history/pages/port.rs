//! Adapter bridge: generic callers never see native offsets or file stamps.
use std::{path::Path, sync::Arc};

use morino_agent_protocol::{
    AgentCatalogError, HistoryContinuation, HistoryCursorScope, HistoryIndexLimits,
    HistoryOpenLimits, HistoryPage, HistoryPageError, HistoryPageLimits, HistoryPageSource,
    SavedHistoryWindow,
};
use morino_domain::{SessionId, session::history::HistoryBatch};
use morino_logging::{EventSpec, FieldKind, FieldSpec, Level, LogContext, Logger};

use super::{OlderCursor, PAGE_SOURCE_BYTES, PageError, SavedHistoryIndex, SavedHistoryPages};

// The generic IPC Page query has no byte-budget fields. Bound ordinary tail
// and continuation reads here, without changing other adapters or the wire.
const PAGE_SCAN_BYTES: usize = 64 * 1024 * 1024;

static NATIVE_FAILURE: EventSpec = EventSpec::new(
    "morino::pi::history",
    Level::Info,
    "pi.history.native_failure",
    "Pi native history operation could not complete",
    &[
        FieldSpec::new(
            "stage",
            FieldKind::Label(&["open", "tail", "anchor", "older", "saved_window", "exact"]),
        ),
        FieldSpec::new(
            "cause",
            FieldKind::Label(&[
                "io",
                "invalid_limits",
                "invalid_header",
                "unsupported_version",
                "source_changed",
                "foreign_cursor",
                "invalid_record",
                "scan_limit",
                "oversized_entry",
                "anchor_not_found",
            ]),
        ),
    ],
);

pub(crate) fn open_port(
    path: &Path,
    expected: &SessionId,
    workspace: &Path,
    limits: HistoryOpenLimits,
    logger: Option<Logger>,
) -> Result<Box<dyn HistoryPageSource>, HistoryPageError> {
    let reader =
        SavedHistoryPages::open_bounded(path, expected, workspace, limits.max_read_bytes())
            .map_err(|error| native_error(logger.as_ref(), "open", error))?;
    Ok(Box::new(Source {
        reader,
        cursors: HistoryCursorScope::new(),
        logger,
    }))
}

pub(crate) fn open_index_port(
    path: &Path,
    expected: &SessionId,
    workspace: &Path,
    limits: HistoryIndexLimits,
    logger: Option<Logger>,
) -> Result<Box<dyn HistoryPageSource>, HistoryPageError> {
    let reader = SavedHistoryIndex::open_with_limits(path, expected, workspace, limits)
        .map_err(|error| native_error(logger.as_ref(), "open", error))?;
    // Keep the existing bookmark path for files whose native branch cannot
    // be proved from an index. A specific off-branch entry in a proven branch
    // is different: it must not fall back to a physical match.
    if !reader
        .has_canonical_branch()
        .map_err(|error| native_error(logger.as_ref(), "open", error))?
    {
        return Err(HistoryPageError::InvalidRecord);
    }
    Ok(Box::new(IndexedSource {
        reader,
        owner: expected.clone(),
        cursors: HistoryCursorScope::new(),
        logger,
    }))
}

struct IndexedSource {
    reader: SavedHistoryIndex,
    owner: SessionId,
    cursors: HistoryCursorScope,
    logger: Option<Logger>,
}

impl IndexedSource {
    fn load_saved_window(
        &mut self,
        limits: HistoryPageLimits,
    ) -> Result<Option<SavedHistoryWindow>, PageError> {
        let Some(window) = self.reader.read_cold_window(limits)? else {
            return Ok(None);
        };
        let facts = self.reader.opening_metadata()?;
        let Some(selection) = facts.selection.clone() else {
            return Ok(None);
        };
        let Some(messages) = self.reader.canonical_message_ids()? else {
            return Ok(None);
        };
        let observation = super::super::saved::observation::read(self.reader.path(), &self.owner);
        self.reader.validate_source()?;
        Ok(Some(SavedHistoryWindow {
            entries: window.page.entries,
            leaf_id: window.leaf_id,
            canonical_messages: messages.into_iter().map(str::to_owned).collect(),
            omitted_entries: window.omitted_entries,
            omitted_timeline_items: window.omitted_timeline_items,
            context_tokens_before: window.context_tokens_before,
            first_message: facts.first_message.clone(),
            name_update: facts.name_update.clone(),
            selection: selection.into(),
            observation: Box::new(observation),
        }))
    }
}
impl HistoryPageSource for IndexedSource {
    fn saved_window(
        &mut self,
        limits: HistoryPageLimits,
    ) -> Result<Option<SavedHistoryWindow>, HistoryPageError> {
        self.load_saved_window(limits)
            .map_err(|error| native_error(self.logger.as_ref(), "saved_window", error))
    }

    fn read_exact_history(
        &mut self,
        since: Option<&str>,
    ) -> Result<HistoryBatch, HistoryPageError> {
        self.reader
            .read_exact_history(since)
            .map_err(|error| native_error(self.logger.as_ref(), "exact", error))
    }

    fn validate_view(&self) -> Result<(), HistoryPageError> {
        self.reader
            .validate_source()
            .map_err(|error| native_error(self.logger.as_ref(), "open", error))
    }

    fn read(
        &mut self,
        before: Option<&HistoryContinuation>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let cursor = decode_cursor(&self.cursors, self.reader.cursor_owner(), before)?;
        let page = self
            .reader
            .read(cursor.as_ref(), limits)
            .map_err(|error| native_error(self.logger.as_ref(), "older", error))?;
        publish(&self.cursors, page)
    }

    fn read_tail_before(
        &mut self,
        anchor: &str,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let page = self
            .reader
            .read_before_entry(anchor, limits)
            .map_err(|error| native_error(self.logger.as_ref(), "anchor", error))?;
        publish(&self.cursors, page)
    }

    fn read_bookmark(
        &mut self,
        entry: &str,
        boundary: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let page = self
            .reader
            .read_bookmark(entry, boundary, limits)
            .map_err(|error| native_error(self.logger.as_ref(), "anchor", error))?;
        publish(&self.cursors, page)
    }
}

struct Source {
    reader: SavedHistoryPages,
    cursors: HistoryCursorScope,
    logger: Option<Logger>,
}
impl HistoryPageSource for Source {
    fn read(
        &mut self,
        before: Option<&HistoryContinuation>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let cursor = decode_cursor(&self.cursors, &self.reader.owner, before)?;
        let limits = if limits.byte_budget().is_none() && limits.soft_byte_budget().is_none() {
            limits.with_byte_budget(PAGE_SOURCE_BYTES, PAGE_SCAN_BYTES)?
        } else {
            limits
        };
        let page = self
            .reader
            .read_window(cursor.as_ref(), None, limits)
            .map_err(|error| {
                native_error(
                    self.logger.as_ref(),
                    if before.is_some() { "older" } else { "tail" },
                    error,
                )
            })?;
        publish(&self.cursors, page)
    }

    fn read_tail_before(
        &mut self,
        anchor: &str,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        // Keep the deployed count-only anchor path until it has a compact
        // index: imposing a distance limit here would strand deep bookmarks.
        // Explicit byte-budget callers already bound the search and page jointly.
        let page = self
            .reader
            .read_window(None, Some(anchor), limits)
            .map_err(|error| native_error(self.logger.as_ref(), "anchor", error))?;
        publish(&self.cursors, page)
    }

    fn read_bookmark(
        &mut self,
        entry: &str,
        boundary: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let limits = if limits.byte_budget().is_none() && limits.soft_byte_budget().is_none() {
            limits.with_byte_budget(PAGE_SOURCE_BYTES, PAGE_SCAN_BYTES)?
        } else {
            limits
        };
        let page = self
            .reader
            .read_bookmark(entry, boundary, limits)
            .map_err(|error| native_error(self.logger.as_ref(), "anchor", error))?;
        publish(&self.cursors, page)
    }
}

fn decode_cursor(
    cursors: &HistoryCursorScope,
    owner: &Arc<()>,
    before: Option<&HistoryContinuation>,
) -> Result<Option<OlderCursor>, HistoryPageError> {
    before
        .map(|cursor| {
            let bytes: [u8; 8] = cursors
                .resolve(cursor)?
                .try_into()
                .map_err(|_| HistoryPageError::InvalidContinuation)?;
            Ok(OlderCursor {
                owner: owner.clone(),
                before: u64::from_be_bytes(bytes),
            })
        })
        .transpose()
}

/// Native offsets are hidden behind a scope-bound continuation.
fn publish(
    cursors: &HistoryCursorScope,
    page: super::HistoryPage,
) -> Result<HistoryPage, HistoryPageError> {
    let next = page
        .next_older
        .map(|cursor| cursors.continuation(&cursor.before.to_be_bytes()))
        .transpose()?;
    let mut published = HistoryPage::new(page.entries, next, page.source_bytes, page.scanned_bytes);
    if let Some(continuity) = page.continuity {
        published = published.with_continuity(continuity);
    }
    Ok(published)
}
fn native_error(
    logger: Option<&Logger>,
    stage: &'static str,
    error: PageError,
) -> HistoryPageError {
    if let Some(logger) = logger {
        let cause = match &error {
            PageError::Io(_) => "io",
            PageError::InvalidLimits => "invalid_limits",
            PageError::InvalidHeader => "invalid_header",
            PageError::UnsupportedVersion => "unsupported_version",
            PageError::SourceChanged => "source_changed",
            PageError::ForeignCursor => "foreign_cursor",
            PageError::InvalidRecord => "invalid_record",
            PageError::ScanLimit => "scan_limit",
            PageError::OversizedEntry => "oversized_entry",
            PageError::AnchorNotFound => "anchor_not_found",
        };
        logger.emit(&NATIVE_FAILURE, &LogContext::new(), |fields| {
            fields.label("stage", stage).label("cause", cause);
        });
    }
    match error {
        PageError::Io(error) => AgentCatalogError::Io {
            detail: error.to_string(),
        }
        .into(),
        PageError::InvalidLimits => HistoryPageError::InvalidLimits,
        PageError::InvalidHeader => AgentCatalogError::Corrupt {
            detail: "history source identity does not match".into(),
        }
        .into(),
        PageError::UnsupportedVersion => AgentCatalogError::UnsupportedFormat {
            detail: "bounded Pi history requires version 3 or later".into(),
        }
        .into(),
        PageError::SourceChanged => HistoryPageError::ResetRequired,
        PageError::ForeignCursor => HistoryPageError::ForeignContinuation,
        PageError::InvalidRecord => HistoryPageError::InvalidRecord,
        PageError::ScanLimit => HistoryPageError::ScanLimit,
        PageError::OversizedEntry => HistoryPageError::OversizedEntry,
        PageError::AnchorNotFound => HistoryPageError::AnchorNotFound,
    }
}
