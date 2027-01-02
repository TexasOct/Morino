//! Daemon-side `redb`-backed bounded history page source for adapters without native on-disk paging.

use std::{collections::HashSet, sync::Arc};

use morino_agent_protocol::{
    AgentCatalog, AgentCatalogError, HistoryContinuation, HistoryCursorScope, HistoryPage,
    HistoryPageError, HistoryPageLimits, HistoryPageSource, NativeSessionRef,
};
use morino_domain::{
    ConversationState, HistoryCursor, SessionId, TimelineItem,
    session::{
        history::{CanonicalEntryKind, EntryMeta, HistoryPageContinuity, SessionEntryKind},
        reading::{HistoryPageBudgetMode, HistoryPageDirection},
    },
};
use morino_store::persistence::{
    DEFAULT_SINGLE_ENTRY_MAX_BYTES, DEFAULT_SOFT_PAGE_BYTES, DurableHistoryStore,
    DurablePageOutcome, DurablePageQuery, DurablePageResult,
};

fn page_budget(limits: HistoryPageLimits) -> (HistoryPageBudgetMode, usize, usize) {
    match limits.byte_budget() {
        Some((returned, scanned)) => (HistoryPageBudgetMode::Strict, returned, scanned),
        None => {
            let (target, single_max) = limits
                .soft_byte_budget()
                .unwrap_or((DEFAULT_SOFT_PAGE_BYTES, DEFAULT_SINGLE_ENTRY_MAX_BYTES));
            (HistoryPageBudgetMode::SoftScroll, target, single_max)
        }
    }
}

fn map_durable_error(outcome: DurablePageOutcome) -> HistoryPageError {
    match outcome {
        DurablePageOutcome::Page(_) => unreachable!("handled before error mapping"),
        DurablePageOutcome::Missing => HistoryPageError::Catalog(AgentCatalogError::Unsupported),
        DurablePageOutcome::ResetRequired => HistoryPageError::ResetRequired,
        DurablePageOutcome::AnchorNotFound => HistoryPageError::AnchorNotFound,
        DurablePageOutcome::OversizedEntry => HistoryPageError::OversizedEntry,
        DurablePageOutcome::ScanLimit => HistoryPageError::ScanLimit,
    }
}

/// Captures an immutable snapshot of message entries for durable persistence
/// and bounded page reads. Control records stay out; pending entries are only
/// included during teardown/force-stop flushes when `get_entries` cannot run.
pub(in crate::backend) fn snapshot_entries_for_durable_save(
    conversation: &ConversationState,
    max_records: usize,
    include_pending: bool,
) -> Vec<EntryMeta> {
    let pending: HashSet<&str> = if include_pending {
        HashSet::new()
    } else {
        conversation.pending_history_ids().collect()
    };
    let mut entries: Vec<EntryMeta> = conversation
        .history_entries
        .iter()
        .filter(|entry| {
            entry.canonical_kind == CanonicalEntryKind::Message
                && !entry.id.as_deref().is_some_and(|id| pending.contains(id))
        })
        .cloned()
        .collect();
    if entries.len() > max_records {
        let excess = entries.len() - max_records;
        entries.drain(..excess);
    }
    entries
}

/// Captures an immutable snapshot of confirmed message entries for durable
/// persistence and bounded page reads. Control records and pending entries stay out.
pub(in crate::backend) fn snapshot_confirmed_entries(
    conversation: &ConversationState,
    max_records: usize,
) -> Vec<EntryMeta> {
    snapshot_entries_for_durable_save(conversation, max_records, false)
}

/// Whether `anchor` names a live/provisional boundary rather than a confirmed
/// retained history entry: pending appended/update observations, non-message
/// control metadata, or an unconfirmed timeline boundary.
pub(in crate::backend) fn provisional_tail_anchor(
    conversation: &ConversationState,
    anchor: &str,
) -> bool {
    if conversation.pending_history_ids().any(|id| id == anchor) {
        return true;
    }
    let mut metadata = conversation
        .history_entries
        .iter()
        .filter(|entry| entry.id.as_deref() == Some(anchor));
    if let Some(meta) = metadata.next() {
        if metadata.next().is_some() {
            return false;
        }
        return meta.canonical_kind != CanonicalEntryKind::Message;
    }
    conversation
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                message.source_entry_id.as_deref()
            }
            TimelineItem::Compaction(compaction) => compaction.producer_id(),
            TimelineItem::Marker(marker) => marker
                .id
                .strip_suffix(":model")
                .or_else(|| marker.id.strip_suffix(":thinking")),
            TimelineItem::Unknown(item) => item.source_entry_id.as_deref(),
            _ => None,
        })
        .any(|id| id == anchor)
}

/// Bounded page reader backed directly by the `redb`-indexed
/// [`DurableHistoryStore`].
pub(in crate::backend) struct DiskBackedHistoryPageSource {
    store: DurableHistoryStore,
    session_id: SessionId,
    locator: NativeSessionRef,
    catalog: Arc<dyn AgentCatalog>,
    scope: HistoryCursorScope,
    pinned_epoch: u64,
    provisional_tail_anchor: bool,
}

impl DiskBackedHistoryPageSource {
    pub(in crate::backend) fn new(
        store: DurableHistoryStore,
        session_id: SessionId,
        locator: NativeSessionRef,
        catalog: Arc<dyn AgentCatalog>,
        pinned_epoch: u64,
    ) -> Self {
        Self {
            store,
            session_id,
            locator,
            catalog,
            scope: HistoryCursorScope::new(),
            pinned_epoch,
            provisional_tail_anchor: false,
        }
    }

    pub(in crate::backend) fn with_provisional_tail_anchor(mut self, provisional: bool) -> Self {
        self.provisional_tail_anchor = provisional;
        self
    }

    fn encode_continuation(&self, seq: u64) -> Result<HistoryContinuation, HistoryPageError> {
        let cursor = HistoryCursor::new(self.pinned_epoch, seq);
        let mut payload = [0u8; 16];
        payload[..8].copy_from_slice(&cursor.epoch.to_be_bytes());
        payload[8..].copy_from_slice(&cursor.seq.to_be_bytes());
        self.scope.continuation(&payload)
    }

    fn decode_continuation(
        &self,
        cursor: &HistoryContinuation,
    ) -> Result<HistoryCursor, HistoryPageError> {
        let payload = self.scope.resolve(cursor)?;
        if payload.len() != 16 {
            return Err(HistoryPageError::InvalidContinuation);
        }
        let mut epoch_bytes = [0u8; 8];
        let mut seq_bytes = [0u8; 8];
        epoch_bytes.copy_from_slice(&payload[..8]);
        seq_bytes.copy_from_slice(&payload[8..]);
        let decoded = HistoryCursor::new(
            u64::from_be_bytes(epoch_bytes),
            u64::from_be_bytes(seq_bytes),
        );
        if decoded.epoch != self.pinned_epoch {
            return Err(HistoryPageError::ResetRequired);
        }
        if decoded.seq == 0 {
            return Err(HistoryPageError::InvalidContinuation);
        }
        Ok(decoded)
    }

    fn materialize_page(&self, page: DurablePageResult) -> Result<HistoryPage, HistoryPageError> {
        if page.epoch != self.pinned_epoch {
            return Err(HistoryPageError::ResetRequired);
        }
        if page.entries.is_empty() {
            return Ok(
                HistoryPage::new(Vec::new(), None, page.source_bytes, page.scanned_bytes)
                    .with_continuity(HistoryPageContinuity::default()),
            );
        }
        let batch =
            self.catalog
                .retained_history(&page.entries, None)
                .map_err(|error| match error {
                    AgentCatalogError::Corrupt { .. } => HistoryPageError::InvalidRecord,
                    other => HistoryPageError::Catalog(other),
                })?;
        if batch.entries.len() != page.entries.len() {
            return Err(HistoryPageError::InvalidRecord);
        }

        let prev_id = if page.has_older || page.truncated {
            page.first_seq.and_then(|first| {
                self.store
                    .prev_entry_id(&self.session_id, &self.locator, first)
                    .ok()
                    .flatten()
            })
        } else {
            None
        };

        let certified: Vec<bool> = batch
            .entries
            .iter()
            .enumerate()
            .map(|(offset, entry)| {
                let expected = &page.entries[offset];
                if matches!(
                    entry.kind,
                    SessionEntryKind::Unknown { .. } | SessionEntryKind::SessionHeader
                ) {
                    return false;
                }
                if entry.meta.id.as_deref().is_none_or(str::is_empty)
                    || entry.meta.id != expected.id
                    || entry.meta.parent_id != expected.parent_id
                {
                    return false;
                }
                if offset == 0 {
                    if !page.has_older && !page.truncated {
                        expected.parent_id.is_none()
                    } else {
                        expected.parent_id.as_deref().is_some_and(|parent| {
                            !parent.is_empty() && prev_id.as_deref() == Some(parent)
                        })
                    }
                } else {
                    expected.parent_id.as_deref().is_some_and(|parent| {
                        !parent.is_empty() && page.entries[offset - 1].id.as_deref() == Some(parent)
                    })
                }
            })
            .collect();

        let next_older = if page.has_older {
            page.first_seq
                .map(|seq| self.encode_continuation(seq))
                .transpose()?
        } else {
            None
        };

        Ok(HistoryPage::new(
            batch.entries,
            next_older,
            page.source_bytes,
            page.scanned_bytes,
        )
        .with_continuity(HistoryPageContinuity::from_mask(&certified)))
    }

    fn run_query(&self, query: &DurablePageQuery) -> Result<HistoryPage, HistoryPageError> {
        let outcome = self
            .store
            .read_page(&self.session_id, &self.locator, query)
            .map_err(|_| HistoryPageError::InvalidRecord)?;
        match outcome {
            DurablePageOutcome::Page(page) => self.materialize_page(page),
            other => Err(map_durable_error(other)),
        }
    }
}

impl HistoryPageSource for DiskBackedHistoryPageSource {
    fn validate_view(&self) -> Result<(), HistoryPageError> {
        match self.store.read_meta(&self.session_id, &self.locator) {
            Ok(Some(meta)) if meta.epoch == self.pinned_epoch => Ok(()),
            _ => Err(HistoryPageError::ResetRequired),
        }
    }

    fn read(
        &mut self,
        before: Option<&HistoryContinuation>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let (budget_mode, max_source_bytes, max_scanned_bytes) = page_budget(limits);
        let (direction, cursor_seq) = match before {
            Some(cursor) => (
                HistoryPageDirection::Before,
                Some(self.decode_continuation(cursor)?.seq),
            ),
            None => (HistoryPageDirection::Tail, None),
        };
        let query = DurablePageQuery {
            expected_epoch: Some(self.pinned_epoch),
            direction,
            cursor_seq,
            max_entries: limits.max_entries(),
            budget_mode,
            max_source_bytes,
            max_scanned_bytes,
            whole_turns: limits.whole_turns(),
        };
        self.run_query(&query)
    }

    fn read_bookmark(
        &mut self,
        entry: &str,
        boundary: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let (budget_mode, max_source_bytes, max_scanned_bytes) = page_budget(limits);
        let outcome = self
            .store
            .read_bookmark(
                &self.session_id,
                &self.locator,
                Some(self.pinned_epoch),
                entry,
                boundary,
                limits.max_entries(),
                budget_mode,
                max_source_bytes,
                max_scanned_bytes,
                limits.whole_turns(),
            )
            .map_err(|_| HistoryPageError::InvalidRecord)?;
        match outcome {
            DurablePageOutcome::Page(page) => self.materialize_page(page),
            other => Err(map_durable_error(other)),
        }
    }

    fn read_tail_before(
        &mut self,
        anchor: &str,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let located = self
            .store
            .locate_entry(&self.session_id, &self.locator, anchor)
            .map_err(|_| HistoryPageError::InvalidRecord)?;
        match located {
            Some(cursor) => {
                if cursor.epoch != self.pinned_epoch {
                    return Err(HistoryPageError::ResetRequired);
                }
                let (budget_mode, max_source_bytes, max_scanned_bytes) = page_budget(limits);
                let query = DurablePageQuery {
                    expected_epoch: Some(self.pinned_epoch),
                    direction: HistoryPageDirection::Before,
                    cursor_seq: Some(cursor.seq),
                    max_entries: limits.max_entries(),
                    budget_mode,
                    max_source_bytes,
                    max_scanned_bytes,
                    whole_turns: limits.whole_turns(),
                };
                self.run_query(&query)
            }
            None if self.provisional_tail_anchor => self.read(None, limits),
            None => Err(HistoryPageError::AnchorNotFound),
        }
    }

    fn read_after(
        &mut self,
        after: &HistoryContinuation,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let started = std::time::Instant::now();
        let cursor = self.decode_continuation(after)?;
        let (budget_mode, max_source_bytes, max_scanned_bytes) = page_budget(limits);
        let query = DurablePageQuery {
            expected_epoch: Some(self.pinned_epoch),
            direction: HistoryPageDirection::After,
            cursor_seq: Some(cursor.seq),
            max_entries: limits.max_entries(),
            budget_mode,
            max_source_bytes,
            max_scanned_bytes,
            whole_turns: false,
        };
        let result = self.run_query(&query);
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match &result {
            Ok(page) => morino_telemetry::sync::record_catchup_result(
                morino_telemetry::sync::process_sync_counters(),
                None,
                "history_after",
                "hit",
                "none",
                page.entries.len() as u64,
                elapsed_ms,
            ),
            Err(HistoryPageError::ResetRequired) => morino_telemetry::sync::record_catchup_result(
                morino_telemetry::sync::process_sync_counters(),
                None,
                "history_after",
                "fallback",
                "reset_required",
                0,
                elapsed_ms,
            ),
            Err(HistoryPageError::AnchorNotFound) => morino_telemetry::sync::record_catchup_result(
                morino_telemetry::sync::process_sync_counters(),
                None,
                "history_after",
                "fallback",
                "anchor_missing",
                0,
                elapsed_ms,
            ),
            Err(HistoryPageError::Catalog(AgentCatalogError::Unsupported)) => {
                morino_telemetry::sync::record_catchup_result(
                    morino_telemetry::sync::process_sync_counters(),
                    None,
                    "history_after",
                    "fallback",
                    "unsupported",
                    0,
                    elapsed_ms,
                )
            }
            Err(_) => morino_telemetry::sync::record_catchup_result(
                morino_telemetry::sync::process_sync_counters(),
                None,
                "history_after",
                "error",
                "none",
                0,
                elapsed_ms,
            ),
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use morino_agent_protocol::{
        AgentCatalogError, CapturedHistory, ModelCatalog, SavedOpening, SavedSession,
    };
    use morino_domain::{
        SessionId,
        session::{
            conversation::HistoryApplyMode,
            event::SessionEvent,
            history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
            message::{ContentBlock, MessageRole, NormalizedMessage},
        },
    };
    use serde_json::{Value, json};

    use super::*;

    struct TestCatalog;
    impl AgentCatalog for TestCatalog {
        fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
            Ok(workspace.to_path_buf())
        }
        fn saved_sessions(
            &self,
            _: &Path,
            _: &Path,
        ) -> Result<Vec<SavedSession>, AgentCatalogError> {
            Ok(Vec::new())
        }
        fn open_saved(
            &self,
            _: &Path,
            _: &SessionId,
            _: &morino_agent_protocol::NativeSessionRef,
        ) -> Result<SavedOpening, AgentCatalogError> {
            Err(AgentCatalogError::Unsupported)
        }
        fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
            Ok(ModelCatalog::default())
        }
        fn read_captured(
            &self,
            _: &Path,
            _: &SessionId,
            _: &morino_agent_protocol::NativeSessionRef,
            _: &[u8],
        ) -> Result<CapturedHistory, AgentCatalogError> {
            Err(AgentCatalogError::Unsupported)
        }
        fn retained_history(
            &self,
            entries: &[EntryMeta],
            leaf: Option<String>,
        ) -> Result<HistoryBatch, AgentCatalogError> {
            let entries = entries
                .iter()
                .map(|meta| {
                    let value = meta.raw.value();
                    let text = value["text"].as_str().unwrap_or_default().to_owned();
                    let mut message = NormalizedMessage::new(
                        MessageRole::Assistant,
                        vec![ContentBlock::Text(text)],
                        Value::Null,
                    );
                    message.source_entry_id = meta.id.clone();
                    SessionEntry {
                        meta: meta.clone(),
                        kind: SessionEntryKind::Message(message),
                    }
                })
                .collect();
            Ok(HistoryBatch {
                entries,
                leaf_id: leaf,
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            })
        }
    }

    fn confirmed_entry(id: &str, parent: Option<&str>, text: &str) -> SessionEntry {
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(text.to_owned())],
            Value::Null,
        );
        message.source_entry_id = Some(id.to_owned());
        SessionEntry {
            meta: EntryMeta::new(
                Some(id.to_owned()),
                parent.map(str::to_owned),
                None,
                json!({"text": text}),
            ),
            kind: SessionEntryKind::Message(message),
        }
    }

    fn seed_source(
        metas: &[EntryMeta],
        provisional_tail_anchor: bool,
    ) -> (
        tempfile::TempDir,
        DurableHistoryStore,
        DiskBackedHistoryPageSource,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = DurableHistoryStore::new(dir.path().join("durable"));
        let session = SessionId::new("disk-s");
        let locator = NativeSessionRef::opaque("test-acp", "disk-n");
        let leaf = metas.last().and_then(|meta| meta.id.clone());
        let meta = store
            .replace_full(&session, &locator, 1, leaf, metas, false)
            .unwrap();
        let source = DiskBackedHistoryPageSource::new(
            store.clone(),
            session,
            locator,
            Arc::new(TestCatalog),
            meta.epoch,
        )
        .with_provisional_tail_anchor(provisional_tail_anchor);
        (dir, store, source)
    }

    #[test]
    fn snapshot_filters_unknown_and_pending_entries() {
        let mut conversation = ConversationState::default();
        let entries = vec![
            confirmed_entry("e1", None, "one"),
            confirmed_entry("e2", Some("e1"), "two"),
            SessionEntry {
                meta: EntryMeta::new(
                    Some("e3".into()),
                    Some("e2".into()),
                    None,
                    json!({"text": "unknown"}),
                ),
                kind: SessionEntryKind::Unknown {
                    entry_type: Some("custom".into()),
                },
            },
            confirmed_entry("e4", Some("e3"), "confirmed-then-pending"),
        ];
        conversation.apply_history_batch(
            HistoryBatch {
                entries,
                leaf_id: Some("e4".into()),
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            },
            HistoryApplyMode::Full,
        );
        conversation.apply(SessionEvent::EntryAppended {
            entry: confirmed_entry("e5", Some("e4"), "appended-pending"),
        });

        let confirmed = snapshot_confirmed_entries(&conversation, 100);
        let ids: Vec<_> = confirmed
            .iter()
            .filter_map(|meta| meta.id.as_deref())
            .collect();
        assert_eq!(ids, vec!["e1", "e2", "e4"]);
    }

    #[test]
    fn provisional_tail_anchor_serves_confirmed_tail_but_bookmark_stays_strict() {
        let mut conversation = ConversationState::default();
        conversation.apply_history_batch(
            HistoryBatch {
                entries: vec![
                    confirmed_entry("e1", None, "one"),
                    confirmed_entry("e2", Some("e1"), "two"),
                ],
                leaf_id: Some("e2".into()),
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            },
            HistoryApplyMode::Full,
        );
        conversation.apply(SessionEvent::EntryAppended {
            entry: confirmed_entry("live-1", Some("e2"), "live"),
        });
        assert!(provisional_tail_anchor(&conversation, "live-1"));
        assert!(!provisional_tail_anchor(&conversation, "e1"));
        assert!(!provisional_tail_anchor(&conversation, "missing"));

        let entries = snapshot_confirmed_entries(&conversation, 100);
        let limits = HistoryPageLimits::new(10).unwrap();
        let (_dir1, _store1, mut source) = seed_source(&entries, true);
        let page = source.read_tail_before("live-1", limits).unwrap();
        assert_eq!(
            page.entries
                .iter()
                .filter_map(|entry| entry.meta.id.as_deref())
                .collect::<Vec<_>>(),
            vec!["e1", "e2"]
        );
        assert!(page.next_older.is_none());
        assert!(matches!(
            source.read_bookmark("live-1", None, limits),
            Err(HistoryPageError::AnchorNotFound)
        ));

        let (_dir2, _store2, mut strict) = seed_source(&entries, false);
        assert!(matches!(
            strict.read_tail_before("live-1", limits),
            Err(HistoryPageError::AnchorNotFound)
        ));
    }

    #[test]
    fn unbudgeted_reads_apply_default_soft_byte_cap_without_rejecting_single_large_entry() {
        let large_5m = "x".repeat(5 * 1024 * 1024);
        let medium_2m = "m".repeat(2 * 1024 * 1024);
        let metas = vec![
            EntryMeta::new(Some("e0".into()), None, None, json!({"text": medium_2m})),
            EntryMeta::new(
                Some("e1".into()),
                Some("e0".into()),
                None,
                json!({"text": medium_2m}),
            ),
            EntryMeta::new(
                Some("e2".into()),
                Some("e1".into()),
                None,
                json!({"text": medium_2m}),
            ),
            EntryMeta::new(
                Some("e3".into()),
                Some("e2".into()),
                None,
                json!({"text": large_5m}),
            ),
        ];
        let (_dir, _store, mut source) = seed_source(&metas, false);

        // Tail entry > 4 MiB soft cap is still served as a 1-entry page.
        let page1 = source.read(None, HistoryPageLimits::default()).unwrap();
        assert_eq!(
            page1
                .entries
                .iter()
                .filter_map(|e| e.meta.id.as_deref())
                .collect::<Vec<_>>(),
            vec!["e3"]
        );
        assert!(page1.next_older.is_some());

        // Subsequent unbudgeted page stops at record boundary under 4 MiB soft cap.
        let page2 = source
            .read(page1.next_older.as_ref(), HistoryPageLimits::default())
            .unwrap();
        assert_eq!(
            page2
                .entries
                .iter()
                .filter_map(|e| e.meta.id.as_deref())
                .collect::<Vec<_>>(),
            vec!["e2"]
        );
        assert!(page2.next_older.is_some());

        // Explicit caller byte budget remains strict.
        let strict = HistoryPageLimits::default()
            .with_byte_budget(4 * 1024 * 1024, 4 * 1024 * 1024)
            .unwrap();
        assert!(matches!(
            source.read(None, strict),
            Err(HistoryPageError::OversizedEntry)
        ));
    }

    #[test]
    fn disk_backed_page_source_supports_tail_older_anchor_bookmark_after_and_epoch_fence() {
        let dir = tempfile::tempdir().unwrap();
        let store = DurableHistoryStore::new(dir.path().join("durable"));
        let session = SessionId::new("disk-s");
        let locator = NativeSessionRef::opaque("test-acp", "disk-n");
        let metas: Vec<EntryMeta> = (0..6)
            .map(|i| {
                let id = format!("e{i}");
                let parent = (i > 0).then(|| format!("e{}", i - 1));
                EntryMeta::new(
                    Some(id),
                    parent,
                    None,
                    json!({"text": format!("msg-{i}"), "role": if i % 2 == 0 { "user" } else { "assistant" }}),
                )
            })
            .collect();
        let meta = store
            .replace_full(&session, &locator, 1, Some("e5".into()), &metas, false)
            .unwrap();

        let mut source = DiskBackedHistoryPageSource::new(
            store.clone(),
            session.clone(),
            locator.clone(),
            Arc::new(TestCatalog),
            meta.epoch,
        )
        .with_provisional_tail_anchor(true);
        assert!(source.validate_view().is_ok());

        let page1 = source
            .read(None, HistoryPageLimits::new(2).unwrap())
            .unwrap();
        assert_eq!(
            page1
                .entries
                .iter()
                .filter_map(|e| e.meta.id.as_deref())
                .collect::<Vec<_>>(),
            vec!["e4", "e5"]
        );
        assert_eq!(
            page1.continuity.as_ref().unwrap().certified_entries,
            vec![0, 1]
        );
        let older_cursor = page1.next_older.clone().unwrap();

        let page2 = source
            .read(Some(&older_cursor), HistoryPageLimits::new(2).unwrap())
            .unwrap();
        assert_eq!(
            page2
                .entries
                .iter()
                .filter_map(|e| e.meta.id.as_deref())
                .collect::<Vec<_>>(),
            vec!["e2", "e3"]
        );
        assert_eq!(
            page2.continuity.as_ref().unwrap().certified_entries,
            vec![0, 1]
        );

        let after = source
            .read_after(
                &page2.next_older.clone().unwrap(),
                HistoryPageLimits::new(2).unwrap(),
            )
            .unwrap();
        assert_eq!(
            after
                .entries
                .iter()
                .filter_map(|e| e.meta.id.as_deref())
                .collect::<Vec<_>>(),
            vec!["e3", "e4"]
        );

        let before_e3 = source
            .read_tail_before("e3", HistoryPageLimits::new(2).unwrap())
            .unwrap();
        assert_eq!(
            before_e3
                .entries
                .iter()
                .filter_map(|e| e.meta.id.as_deref())
                .collect::<Vec<_>>(),
            vec!["e1", "e2"]
        );

        let bookmark = source
            .read_bookmark("e1", Some("e5"), HistoryPageLimits::new(2).unwrap())
            .unwrap();
        assert!(
            bookmark
                .entries
                .iter()
                .any(|e| e.meta.id.as_deref() == Some("e1"))
        );

        // Full replacement bumps epoch -> stale reader returns ResetRequired.
        store
            .replace_full(&session, &locator, 2, Some("e0".into()), &metas[..1], false)
            .unwrap();
        assert!(matches!(
            source.validate_view(),
            Err(HistoryPageError::ResetRequired)
        ));
        assert!(matches!(
            source.read(Some(&older_cursor), HistoryPageLimits::new(2).unwrap()),
            Err(HistoryPageError::ResetRequired)
        ));
    }
}
