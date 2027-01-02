//! Read-only saved history access. Page reads are bounded; explicit full reads
//! are a separate opt-in and never activate a runtime.
//!
//! A source owns one consistent view. Entries are in source-defined stable order
//! (oldest first within each page), including hidden/unknown records and branches.
//! Parents may lie outside a page: pages are NOT `HistoryBatch` replacements and
//! do not establish the active leaf, settings, ancestry, or execution authority.
use std::{
    error::Error,
    fmt::{Debug, Display, Formatter},
    sync::Arc,
};

use morino_domain::session::{
    history::{HistoryBatch, HistoryPageContinuity, SessionEntry},
    subagents::observation::RetainedObservation,
};

use crate::{AgentCatalogError, RecordedSelection};

/// Entry count and optional source-byte budgets, not heap or wire limits.
/// An adapter must enforce requested budgets or refuse the read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryPageLimits {
    max_entries: usize,
    byte_budget: Option<(usize, usize)>,
    soft_byte_budget: Option<(usize, usize)>,
    whole_turns: bool,
}
impl HistoryPageLimits {
    pub const MAX_ENTRIES: usize = 512;

    pub fn new(entries: usize) -> Result<Self, HistoryPageError> {
        if entries == 0 || entries > Self::MAX_ENTRIES {
            return Err(HistoryPageError::InvalidLimits);
        }
        Ok(Self {
            max_entries: entries,
            byte_budget: None,
            soft_byte_budget: None,
            whole_turns: false,
        })
    }

    /// Bound returned native bytes and total input work, including read-ahead
    /// and anchor lookup. Either budget can end a page before its entry limit.
    pub fn with_byte_budget(
        mut self,
        returned: usize,
        scanned: usize,
    ) -> Result<Self, HistoryPageError> {
        if returned == 0 || scanned < returned || scanned > 64 * 1024 * 1024 {
            return Err(HistoryPageError::InvalidLimits);
        }
        self.byte_budget = Some((returned, scanned));
        Ok(self)
    }

    /// Soft returned-byte target for scrolling pages. Multi-entry pages stop
    /// before exceeding `target_page`, while a single record may be returned up
    /// to `single_entry_max` so large messages do not strand scrolling.
    pub fn with_soft_byte_budget(
        mut self,
        target_page: usize,
        single_entry_max: usize,
    ) -> Result<Self, HistoryPageError> {
        if target_page == 0 || single_entry_max < target_page || single_entry_max > 64 * 1024 * 1024
        {
            return Err(HistoryPageError::InvalidLimits);
        }
        self.soft_byte_budget = Some((target_page, single_entry_max));
        Ok(self)
    }

    /// Expand a backward page boundary slightly earlier to start on a user turn
    /// boundary when the source tracks turn starts.
    pub fn with_whole_turns(mut self, whole_turns: bool) -> Self {
        self.whole_turns = whole_turns;
        self
    }

    pub fn whole_turns(self) -> bool {
        self.whole_turns
    }

    /// `(maximum returned source bytes, maximum scanned source bytes)`.
    pub fn byte_budget(self) -> Option<(usize, usize)> {
        self.byte_budget
    }

    /// `(soft returned-page target bytes, single-entry maximum bytes)`.
    pub fn soft_byte_budget(self) -> Option<(usize, usize)> {
        self.soft_byte_budget
    }

    pub fn max_entries(self) -> usize {
        self.max_entries
    }
}
impl Default for HistoryPageLimits {
    fn default() -> Self {
        Self {
            max_entries: Self::MAX_ENTRIES,
            byte_budget: None,
            soft_byte_budget: None,
            whole_turns: false,
        }
    }
}

/// Opening may inspect bounded metadata, not scan/hydrate the whole history.
/// The cap includes read-ahead. Index construction is separate bounded work;
/// an adapter without a ready bounded path must refuse rather than build it here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryOpenLimits {
    max_read_bytes: usize,
}
impl HistoryOpenLimits {
    pub fn new(max_read_bytes: usize) -> Result<Self, HistoryPageError> {
        if max_read_bytes == 0 || max_read_bytes > 4 * 1024 * 1024 {
            return Err(HistoryPageError::InvalidLimits);
        }
        Ok(Self { max_read_bytes })
    }
    pub fn max_read_bytes(self) -> usize {
        self.max_read_bytes
    }
}
impl Default for HistoryOpenLimits {
    fn default() -> Self {
        Self {
            max_read_bytes: 64 * 1024 + 1,
        }
    }
}

/// Separate limits for a one-time read-only index build, not for opening a
/// cheap page reader. Input includes the header and read-ahead; an adapter
/// unable to enforce both limits must refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryIndexLimits {
    source_bytes: u64,
    records: usize,
}
impl HistoryIndexLimits {
    pub fn new(source_bytes: u64, records: usize) -> Result<Self, HistoryPageError> {
        if source_bytes == 0
            || source_bytes > 512 * 1024 * 1024
            || records == 0
            || records > 256 * 1024
        {
            return Err(HistoryPageError::InvalidLimits);
        }
        Ok(Self {
            source_bytes,
            records,
        })
    }

    pub fn source_bytes(self) -> u64 {
        self.source_bytes
    }

    pub fn records(self) -> usize {
        self.records
    }
}

/// Reader-bound in-process capability, NOT a wire token, file offset, native
/// session identity or service EventCursor. No serde/debug payload exposure.
#[derive(Clone)]
pub struct HistoryContinuation {
    owner: Arc<()>,
    payload: Vec<u8>,
}
impl Debug for HistoryContinuation {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str("HistoryContinuation(..)")
    }
}

/// Adapter-owned scope: create once per opened source view, never globally.
/// Payload encoding is private to the adapter; at most 4 KiB per continuation.
#[derive(Default)]
pub struct HistoryCursorScope {
    owner: Arc<()>,
}
impl HistoryCursorScope {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn continuation(&self, payload: &[u8]) -> Result<HistoryContinuation, HistoryPageError> {
        if payload.len() > 4096 {
            return Err(HistoryPageError::InvalidContinuation);
        }
        Ok(HistoryContinuation {
            owner: self.owner.clone(),
            payload: payload.to_vec(),
        })
    }
    pub fn resolve<'a>(
        &self,
        cursor: &'a HistoryContinuation,
    ) -> Result<&'a [u8], HistoryPageError> {
        if !Arc::ptr_eq(&self.owner, &cursor.owner) {
            return Err(HistoryPageError::ForeignContinuation);
        }
        Ok(&cursor.payload)
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub struct HistoryPage {
    pub entries: Vec<SessionEntry>,
    pub continuity: Option<HistoryPageContinuity>,
    /// Exclusive older continuation. None alone proves source-order exhaustion;
    /// a budget limit, unavailable source or corrupt record must NOT become None.
    pub next_older: Option<HistoryContinuation>,
    pub source_bytes: usize,
    pub scanned_bytes: usize,
}
impl HistoryPage {
    pub fn new(
        entries: Vec<SessionEntry>,
        next_older: Option<HistoryContinuation>,
        source_bytes: usize,
        scanned_bytes: usize,
    ) -> Self {
        Self {
            entries,
            continuity: None,
            next_older,
            source_bytes,
            scanned_bytes,
        }
    }

    pub fn with_continuity(mut self, continuity: HistoryPageContinuity) -> Self {
        self.continuity = Some(continuity);
        self
    }
}

/// Incomplete saved-history projection from one pinned indexed source.
/// Branch proof and opening facts cover the full source; bodies cover only
/// `entries`. This is not a full reducer input or execution authority.
pub struct SavedHistoryWindow {
    pub entries: Vec<SessionEntry>,
    pub leaf_id: String,
    pub canonical_messages: Vec<String>,
    pub omitted_entries: usize,
    pub omitted_timeline_items: usize,
    /// Occupancy entering the window, before context tokens on its records apply.
    pub context_tokens_before: Option<u64>,
    pub first_message: Option<String>,
    /// None means no marker; Some(None) is an explicit clear.
    pub name_update: Option<Option<String>>,
    pub selection: RecordedSelection,
    pub observation: Box<RetainedObservation>,
}

/// Optional catalog port, used on worker threads, never under a service writer
/// lock. Dropping releases only read resources, not a session/runtime or custody.
///
/// `None` reads the same pinned tail, not a refreshed live tail. Repeated reads
/// with the same continuation AND limits must be stable, not consume a hidden
/// iterator. Different limits may change boundaries, not entry identity/order.
/// Successful short pages must make progress and preserve an exact continuation.
/// Never skip malformed records. Format-defined separators (e.g. blank lines)
/// do not count as entries. Record validation is local to the page; this port
/// does not certify global ID uniqueness or ancestry.
/// An adapter may retain an immutable snapshot across append, or reject mutation
/// as ResetRequired; it must never silently combine different source views.
/// Callers still fence session/branch/service/incarnation and request generation;
/// an in-process continuation grants no filesystem or execution authority.
pub trait HistoryPageSource: Send {
    /// Check whether a cached view can serve a *new* anchor query. Indexed
    /// sources must check their pinned revision without scanning the body.
    fn validate_view(&self) -> Result<(), HistoryPageError> {
        Ok(())
    }

    /// None means this source cannot supply a valid bounded opening; keep the
    /// compatibility path. Errors (including source reset) are not empty history.
    fn saved_window(
        &mut self,
        _limits: HistoryPageLimits,
    ) -> Result<Option<SavedHistoryWindow>, HistoryPageError> {
        Ok(None)
    }

    /// Materialize a complete result (or the physical suffix strictly after
    /// `since`) from this view only. Caller admission and result lifetime must
    /// account for the full body independently of any page cache and budget.
    fn read_exact_history(
        &mut self,
        _since: Option<&str>,
    ) -> Result<HistoryBatch, HistoryPageError> {
        Err(AgentCatalogError::Unsupported.into())
    }

    fn read(
        &mut self,
        before: Option<&HistoryContinuation>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError>;

    /// Strict bookmark window. The service already proved branch membership;
    /// an indexed source may choose an earlier end to fit the required entry
    /// within the budget. The service still verifies the target in the result.
    fn read_bookmark(
        &mut self,
        _entry: &str,
        boundary: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        match boundary {
            Some(anchor) => self.read_tail_before(anchor, limits),
            None => self.read(None, limits),
        }
    }

    /// Tail page strictly older than the native entry `anchor`, for callers that
    /// already hold the entries from a snapshot window. Adapters without native
    /// anchors keep the default, and callers fall back to `read(None, ..)`.
    fn read_tail_before(
        &mut self,
        anchor: &str,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let _ = (anchor, limits);
        Err(HistoryPageError::Catalog(AgentCatalogError::Unsupported))
    }

    /// Forward catch-up page strictly newer than `after`. Sources that only
    /// support backward paging keep the default `Unsupported`.
    fn read_after(
        &mut self,
        after: &HistoryContinuation,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let _ = (after, limits);
        Err(HistoryPageError::Catalog(AgentCatalogError::Unsupported))
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub enum HistoryPageError {
    Catalog(AgentCatalogError),
    InvalidLimits,
    ForeignContinuation,
    InvalidContinuation,
    ResetRequired,
    InvalidRecord,
    ScanLimit,
    /// The next native record cannot fit in an otherwise empty page.
    OversizedEntry,
    /// The anchor is absent from the source it was checked against.
    AnchorNotFound,
}
impl From<AgentCatalogError> for HistoryPageError {
    fn from(error: AgentCatalogError) -> Self {
        Self::Catalog(error)
    }
}
impl Display for HistoryPageError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Catalog(_) => "history source is not readable",
            Self::InvalidLimits => "history page limits are invalid",
            Self::ForeignContinuation => "history continuation belongs to another source view",
            Self::InvalidContinuation => "history continuation is invalid",
            Self::ResetRequired => "history source view changed; open a new tail",
            Self::InvalidRecord => "history page contains an invalid record",
            Self::ScanLimit => "history source exceeds its scan budget",
            Self::OversizedEntry => "history entry exceeds its page byte budget",
            Self::AnchorNotFound => "history anchor is not present in the source",
        })
    }
}
impl Error for HistoryPageError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Catalog(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_nonzero_and_hard_bounded() {
        for entries in [0, 513] {
            assert!(matches!(
                HistoryPageLimits::new(entries),
                Err(HistoryPageError::InvalidLimits)
            ));
        }
        assert_eq!(HistoryPageLimits::default().max_entries(), 512);
        assert_eq!(HistoryPageLimits::new(17).unwrap().max_entries(), 17);
        assert!(HistoryOpenLimits::new(0).is_err());
        assert!(HistoryOpenLimits::new(4 * 1024 * 1024 + 1).is_err());
        assert_eq!(HistoryOpenLimits::default().max_read_bytes(), 65537);
        for (bytes, records) in [
            (0, 1),
            (1, 0),
            (512 * 1024 * 1024 + 1, 1),
            (1, 256 * 1024 + 1),
        ] {
            assert!(HistoryIndexLimits::new(bytes, records).is_err());
        }
        let index = HistoryIndexLimits::new(64 * 1024, 31).unwrap();
        assert_eq!((index.source_bytes(), index.records()), (64 * 1024, 31));
        let entries = HistoryPageLimits::new(17).unwrap();
        assert_eq!(entries.byte_budget(), None);
        assert_eq!(
            entries.with_byte_budget(1, 8192).unwrap().byte_budget(),
            Some((1, 8192))
        );
        for (returned, scanned) in [(0, 1), (2, 1), (1, 64 * 1024 * 1024 + 1)] {
            assert!(matches!(
                entries.with_byte_budget(returned, scanned),
                Err(HistoryPageError::InvalidLimits)
            ));
        }
        assert_eq!(entries.soft_byte_budget(), None);
        assert_eq!(
            entries
                .with_soft_byte_budget(2 * 1024 * 1024, 16 * 1024 * 1024)
                .unwrap()
                .soft_byte_budget(),
            Some((2 * 1024 * 1024, 16 * 1024 * 1024))
        );
        for (target, single_max) in [(0, 1), (2, 1), (1, 64 * 1024 * 1024 + 1)] {
            assert!(matches!(
                entries.with_soft_byte_budget(target, single_max),
                Err(HistoryPageError::InvalidLimits)
            ));
        }
    }

    #[test]
    fn continuations_are_bounded_opaque_and_reader_bound() {
        let first = HistoryCursorScope::new();
        let second = HistoryCursorScope::new();
        let cursor = first.continuation(b"private provider cursor").unwrap();
        assert_eq!(
            first.resolve(&cursor.clone()).unwrap(),
            b"private provider cursor"
        );
        assert!(matches!(
            second.resolve(&cursor),
            Err(HistoryPageError::ForeignContinuation)
        ));
        assert_eq!(format!("{cursor:?}"), "HistoryContinuation(..)");
        assert!(matches!(
            first.continuation(&[0; 4097]),
            Err(HistoryPageError::InvalidContinuation)
        ));
        assert_eq!(
            first
                .resolve(&first.continuation(&[0; 4096]).unwrap())
                .unwrap()
                .len(),
            4096
        );
    }

    #[test]
    fn reader_is_object_safe_and_send_without_a_runtime() {
        struct Empty;
        impl HistoryPageSource for Empty {
            fn read(
                &mut self,
                before: Option<&HistoryContinuation>,
                _: HistoryPageLimits,
            ) -> Result<HistoryPage, HistoryPageError> {
                assert!(before.is_none());
                Ok(HistoryPage::new(Vec::new(), None, 0, 0))
            }
        }
        fn send<T: Send>(_: &T) {}
        let mut reader: Box<dyn HistoryPageSource> = Box::new(Empty);
        send(&reader);
        assert!(
            reader
                .saved_window(HistoryPageLimits::default())
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            reader.read_exact_history(None),
            Err(HistoryPageError::Catalog(AgentCatalogError::Unsupported))
        ));
        assert!(
            reader
                .read(None, HistoryPageLimits::default())
                .unwrap()
                .next_older
                .is_none()
        );
    }

    #[test]
    fn catalogs_without_bounded_support_refuse_without_hydration() {
        use std::path::{Path, PathBuf};

        use morino_domain::SessionId;

        use crate::{
            AgentCatalog, CapturedHistory, ModelCatalog, NativeSessionIdentity, NativeSessionRef,
            SavedOpening, SavedSession,
        };
        struct Catalog;
        impl AgentCatalog for Catalog {
            fn storage_root(&self, _: &Path) -> Result<PathBuf, AgentCatalogError> {
                panic!("unexpected discovery")
            }
            fn saved_sessions(
                &self,
                _: &Path,
                _: &Path,
            ) -> Result<Vec<SavedSession>, AgentCatalogError> {
                panic!("unexpected discovery")
            }
            fn open_saved(
                &self,
                _: &Path,
                _: &SessionId,
                _: &NativeSessionRef,
            ) -> Result<SavedOpening, AgentCatalogError> {
                panic!("unbounded hydration is not a fallback")
            }
            fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
                panic!("unexpected model read")
            }
            fn read_captured(
                &self,
                _: &Path,
                _: &SessionId,
                _: &NativeSessionRef,
                _: &[u8],
            ) -> Result<CapturedHistory, AgentCatalogError> {
                panic!("unexpected full decode")
            }
        }
        let catalog: &dyn AgentCatalog = &Catalog;
        let identity =
            NativeSessionIdentity::new(SessionId::new("s"), NativeSessionRef::opaque("test", "s"));
        assert!(matches!(
            catalog.open_history_pages(
                Path::new("/workspace"),
                &identity,
                HistoryOpenLimits::default()
            ),
            Err(HistoryPageError::Catalog(AgentCatalogError::Unsupported))
        ));
    }
}
