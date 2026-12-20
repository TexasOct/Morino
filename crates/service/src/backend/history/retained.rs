//! Daemon-retained bounded history page source for adapters without native on-disk paging.

use std::{collections::HashSet, sync::Arc};

use octarium_agent_protocol::{
    AgentCatalog, AgentCatalogError, HistoryContinuation, HistoryCursorScope, HistoryPage,
    HistoryPageError, HistoryPageLimits, HistoryPageSource,
};
use octarium_domain::{
    ConversationState,
    session::history::{CanonicalEntryKind, EntryMeta, HistoryPageContinuity, SessionEntryKind},
};

/// Soft page payload cap for unbudgeted scroll reads so pages stay well below
/// the UI window budget while still permitting a single large entry.
const DEFAULT_PAGE_SOURCE_BYTES: usize = 4 * 1024 * 1024;
/// Hard single-entry cap for unbudgeted scroll reads.
const DEFAULT_SINGLE_ENTRY_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Captures an immutable snapshot of confirmed message entries for bounded page
/// reads. Control records and entries without a pagination body stay out.
pub(in crate::backend) fn snapshot_confirmed_entries(
    conversation: &ConversationState,
    max_records: usize,
) -> Vec<EntryMeta> {
    let pending: HashSet<&str> = conversation.pending_history_ids().collect();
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
            octarium_domain::TimelineItem::Message(message)
            | octarium_domain::TimelineItem::HistoryMessage(message) => {
                message.source_entry_id.as_deref()
            }
            octarium_domain::TimelineItem::Compaction(compaction) => compaction.producer_id(),
            octarium_domain::TimelineItem::Marker(marker) => marker
                .id
                .strip_suffix(":model")
                .or_else(|| marker.id.strip_suffix(":thinking")),
            octarium_domain::TimelineItem::Unknown(item) => item.source_entry_id.as_deref(),
            _ => None,
        })
        .any(|id| id == anchor)
}

/// Bounded page reader backed by confirmed daemon-retained history entries.
pub(in crate::backend) struct RetainedHistoryPageSource {
    entries: Vec<EntryMeta>,
    catalog: Arc<dyn AgentCatalog>,
    scope: HistoryCursorScope,
    /// A tail open anchored only at a live provisional boundary serves the
    /// confirmed tail (or an empty page) instead of an anchor miss.
    provisional_tail_anchor: bool,
}

impl RetainedHistoryPageSource {
    pub(in crate::backend) fn new(entries: Vec<EntryMeta>, catalog: Arc<dyn AgentCatalog>) -> Self {
        Self {
            entries,
            catalog,
            scope: HistoryCursorScope::new(),
            provisional_tail_anchor: false,
        }
    }

    pub(in crate::backend) fn with_provisional_tail_anchor(mut self, provisional: bool) -> Self {
        self.provisional_tail_anchor = provisional;
        self
    }

    fn decode_continuation(&self, cursor: &HistoryContinuation) -> Result<usize, HistoryPageError> {
        let payload = self.scope.resolve(cursor)?;
        let bytes: [u8; 8] = payload
            .try_into()
            .map_err(|_| HistoryPageError::InvalidContinuation)?;
        let end_idx = usize::try_from(u64::from_be_bytes(bytes))
            .map_err(|_| HistoryPageError::InvalidContinuation)?;
        if end_idx == 0 || end_idx > self.entries.len() {
            return Err(HistoryPageError::InvalidContinuation);
        }
        Ok(end_idx)
    }

    fn encode_continuation(&self, end_idx: usize) -> Result<HistoryContinuation, HistoryPageError> {
        let value = u64::try_from(end_idx).map_err(|_| HistoryPageError::InvalidContinuation)?;
        self.scope.continuation(&value.to_be_bytes())
    }

    fn select_range_ending_at(
        &self,
        end_idx: usize,
        limits: HistoryPageLimits,
    ) -> Result<(usize, usize, usize), HistoryPageError> {
        if end_idx == 0 {
            return Ok((0, 0, 0));
        }
        let max_entries = limits.max_entries();
        let budget = limits.byte_budget();
        let mut start_idx = end_idx;
        let mut source_bytes = 0usize;
        let mut scanned_bytes = 0usize;

        while start_idx > 0 && (end_idx - start_idx) < max_entries {
            let next_idx = start_idx - 1;
            let entry_bytes = self.entries[next_idx].raw.json_len().max(1);
            let next_scanned = scanned_bytes.saturating_add(entry_bytes);
            let next_source = source_bytes.saturating_add(entry_bytes);
            if let Some((returned_limit, scanned_limit)) = budget {
                if next_scanned > scanned_limit || next_source > returned_limit {
                    if start_idx == end_idx {
                        return Err(HistoryPageError::OversizedEntry);
                    }
                    break;
                }
            } else if start_idx == end_idx {
                if entry_bytes > DEFAULT_SINGLE_ENTRY_MAX_BYTES {
                    return Err(HistoryPageError::OversizedEntry);
                }
            } else if next_source > DEFAULT_PAGE_SOURCE_BYTES {
                break;
            }
            scanned_bytes = next_scanned;
            source_bytes = next_source;
            start_idx = next_idx;
        }

        Ok((start_idx, source_bytes, scanned_bytes))
    }

    fn read_range(
        &self,
        start_idx: usize,
        end_idx: usize,
        source_bytes: usize,
        scanned_bytes: usize,
    ) -> Result<HistoryPage, HistoryPageError> {
        if start_idx >= end_idx {
            return Ok(
                HistoryPage::new(Vec::new(), None, source_bytes, scanned_bytes)
                    .with_continuity(HistoryPageContinuity::default()),
            );
        }
        let slice = &self.entries[start_idx..end_idx];
        let batch = self
            .catalog
            .retained_history(slice, None)
            .map_err(|error| match error {
                AgentCatalogError::Corrupt { .. } => HistoryPageError::InvalidRecord,
                other => HistoryPageError::Catalog(other),
            })?;
        if batch.entries.len() != slice.len() {
            return Err(HistoryPageError::InvalidRecord);
        }

        let certified: Vec<bool> = batch
            .entries
            .iter()
            .enumerate()
            .map(|(offset, entry)| {
                let global_idx = start_idx + offset;
                let expected = &slice[offset];
                if matches!(
                    entry.kind,
                    SessionEntryKind::Unknown { .. } | SessionEntryKind::SessionHeader
                ) {
                    return false;
                }
                let Some(id) = entry.meta.id.as_deref().filter(|id| !id.is_empty()) else {
                    return false;
                };
                if entry.meta.id != expected.id || entry.meta.parent_id != expected.parent_id {
                    return false;
                }
                let _ = id;
                if global_idx == 0 {
                    expected.parent_id.is_none()
                } else {
                    expected.parent_id.as_deref().is_some_and(|parent| {
                        !parent.is_empty()
                            && self.entries[global_idx - 1].id.as_deref() == Some(parent)
                    })
                }
            })
            .collect();

        let next_older = if start_idx > 0 {
            Some(self.encode_continuation(start_idx)?)
        } else {
            None
        };
        Ok(
            HistoryPage::new(batch.entries, next_older, source_bytes, scanned_bytes)
                .with_continuity(HistoryPageContinuity::from_mask(&certified)),
        )
    }

    fn read_ending_at(
        &self,
        end_idx: usize,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let (start_idx, source_bytes, scanned_bytes) =
            self.select_range_ending_at(end_idx, limits)?;
        self.read_range(start_idx, end_idx, source_bytes, scanned_bytes)
    }

    fn unique_index(&self, id: &str) -> Result<usize, HistoryPageError> {
        let mut matches = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, meta)| (meta.id.as_deref() == Some(id)).then_some(idx));
        let Some(first) = matches.next() else {
            return Err(HistoryPageError::AnchorNotFound);
        };
        if matches.next().is_some() {
            return Err(HistoryPageError::AnchorNotFound);
        }
        Ok(first)
    }
}

impl HistoryPageSource for RetainedHistoryPageSource {
    fn read(
        &mut self,
        before: Option<&HistoryContinuation>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let end_idx = match before {
            Some(cursor) => self.decode_continuation(cursor)?,
            None => self.entries.len(),
        };
        self.read_ending_at(end_idx, limits)
    }

    fn read_bookmark(
        &mut self,
        entry: &str,
        boundary: Option<&str>,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        let target_idx = self.unique_index(entry)?;
        let candidate_end = match boundary {
            Some(anchor) => {
                let boundary_idx = self.unique_index(anchor)?;
                if target_idx >= boundary_idx {
                    return Err(HistoryPageError::AnchorNotFound);
                }
                boundary_idx
            }
            None => self.entries.len(),
        };
        let (start_idx, source_bytes, scanned_bytes) =
            self.select_range_ending_at(candidate_end, limits)?;
        if start_idx <= target_idx {
            self.read_range(start_idx, candidate_end, source_bytes, scanned_bytes)
        } else {
            self.read_ending_at(target_idx + 1, limits)
        }
    }

    fn read_tail_before(
        &mut self,
        anchor: &str,
        limits: HistoryPageLimits,
    ) -> Result<HistoryPage, HistoryPageError> {
        match self.unique_index(anchor) {
            Ok(anchor_idx) => self.read_ending_at(anchor_idx, limits),
            Err(HistoryPageError::AnchorNotFound) if self.provisional_tail_anchor => {
                self.read(None, limits)
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use octarium_agent_protocol::{AgentCatalogError, ModelCatalog, SavedOpening, SavedSession};
    use octarium_domain::{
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
            _: &octarium_agent_protocol::NativeSessionRef,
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
            _: &octarium_agent_protocol::NativeSessionRef,
            _: &[u8],
        ) -> Result<octarium_agent_protocol::CapturedHistory, AgentCatalogError> {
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
        let mut source = RetainedHistoryPageSource::new(entries.clone(), Arc::new(TestCatalog))
            .with_provisional_tail_anchor(true);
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

        let mut strict = RetainedHistoryPageSource::new(entries, Arc::new(TestCatalog));
        assert!(matches!(
            strict.read_tail_before("live-1", limits),
            Err(HistoryPageError::AnchorNotFound)
        ));
    }

    #[test]
    fn retained_page_source_supports_tail_older_anchor_and_bookmark() {
        let metas: Vec<EntryMeta> = (0..5)
            .map(|i| {
                let id = format!("e{i}");
                let parent = (i > 0).then(|| format!("e{}", i - 1));
                EntryMeta::new(Some(id), parent, None, json!({"text": format!("msg-{i}")}))
            })
            .collect();

        let mut source = RetainedHistoryPageSource::new(metas, Arc::new(TestCatalog));
        let page1 = source
            .read(None, HistoryPageLimits::new(2).unwrap())
            .unwrap();
        let ids1: Vec<_> = page1
            .entries
            .iter()
            .filter_map(|e| e.meta.id.as_deref())
            .collect();
        assert_eq!(ids1, vec!["e3", "e4"]);
        assert_eq!(
            page1.continuity.as_ref().unwrap().certified_entries,
            vec![0, 1]
        );

        let page2 = source
            .read(
                page1.next_older.as_ref(),
                HistoryPageLimits::new(2).unwrap(),
            )
            .unwrap();
        let ids2: Vec<_> = page2
            .entries
            .iter()
            .filter_map(|e| e.meta.id.as_deref())
            .collect();
        assert_eq!(ids2, vec!["e1", "e2"]);
        assert!(page2.next_older.is_some());

        let page3 = source
            .read(
                page2.next_older.as_ref(),
                HistoryPageLimits::new(2).unwrap(),
            )
            .unwrap();
        let ids3: Vec<_> = page3
            .entries
            .iter()
            .filter_map(|e| e.meta.id.as_deref())
            .collect();
        assert_eq!(ids3, vec!["e0"]);
        assert!(page3.next_older.is_none());

        let tail_before_e2 = source
            .read_tail_before("e2", HistoryPageLimits::new(2).unwrap())
            .unwrap();
        assert_eq!(
            tail_before_e2
                .entries
                .iter()
                .filter_map(|e| e.meta.id.as_deref())
                .collect::<Vec<_>>(),
            vec!["e0", "e1"]
        );
        assert!(tail_before_e2.next_older.is_none());

        let before_first = source
            .read_tail_before("e0", HistoryPageLimits::new(2).unwrap())
            .unwrap();
        assert!(before_first.entries.is_empty());
        assert!(before_first.next_older.is_none());
        assert!(matches!(
            source.read_tail_before("missing", HistoryPageLimits::new(2).unwrap()),
            Err(HistoryPageError::AnchorNotFound)
        ));

        let bookmark = source
            .read_bookmark("e1", Some("e4"), HistoryPageLimits::new(2).unwrap())
            .unwrap();
        assert!(
            bookmark
                .entries
                .iter()
                .any(|e| e.meta.id.as_deref() == Some("e1"))
        );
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
        let mut source = RetainedHistoryPageSource::new(metas, Arc::new(TestCatalog));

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
}
