//! Retained per-session transcript projection for parent sessions.
//!
//! One projector per observed session keeps the presentation and grouping
//! owners across snapshots; a changed service or opening incarnation gets a
//! fresh namespace, so its rows never inherit the old source's disclosures.
mod history;
mod viewport;
use std::{collections::HashMap, sync::Arc};

pub use history::HistoryJoin;
use octarium_api::{ServiceId, SessionKey, WorkspaceKey, snapshots::SessionSnapshot};
pub use viewport::{CapturedProse, CapturedRow, CapturedViewport, ProseLocation, ProseSpeaker};

use crate::{
    domain::settings::locale::SupportedLocale,
    groups::ActivityGroups,
    input::{StoredRevision, TranscriptRead, TranscriptRevision},
    locale::SessionLocale,
    navigation::{PublishedProjection, ViewportSample},
    presentation::Presentation,
    rows::{self, TranscriptRow},
};

struct CommittedCache {
    entries: Vec<octarium_domain::session::history::SessionEntry>,
    conversation: octarium_domain::ConversationState,
    committed_ids: std::collections::HashSet<String>,
}

struct Projector {
    scope: (ServiceId, Option<u64>),
    namespace: u64,
    presentation: Presentation,
    groups: ActivityGroups,
    locale: SessionLocale,
    rows: Arc<Vec<TranscriptRow>>,
    /// The retained rows were projected in a locale that has since changed.
    dirty: bool,
    trail: history::Trail,
    entry_ids: HashMap<rows::RowId, Vec<String>>,
    prose: viewport::ProseIndex,
    committed_entries: viewport::CommittedEntries,
    prose_revision: Option<StoredRevision>,
    committed_cache: Option<Arc<CommittedCache>>,
}

impl Projector {
    fn new(scope: (ServiceId, Option<u64>), locale: &SessionLocale) -> Self {
        Self {
            scope,
            namespace: rows::next_namespace(),
            presentation: Presentation::default(),
            groups: ActivityGroups::default(),
            locale: locale.clone(),
            rows: Arc::new(Vec::new()),
            dirty: false,
            trail: history::Trail::default(),
            entry_ids: HashMap::new(),
            prose: viewport::ProseIndex::default(),
            committed_entries: viewport::CommittedEntries::default(),
            prose_revision: None,
            committed_cache: None,
        }
    }
}

pub struct Transcripts {
    projectors: HashMap<SessionKey, Projector>,
    locale: SessionLocale,
    capture_viewports: bool,
}

impl Default for Transcripts {
    fn default() -> Self {
        Self {
            projectors: HashMap::new(),
            locale: SessionLocale::new(SupportedLocale::default()),
            capture_viewports: false,
        }
    }
}

impl Transcripts {
    /// Opt in to keeping lightweight capture provenance. Readers that do
    /// not consume excerpts need not index or compare committed prose.
    pub fn with_viewport_capture() -> Self {
        Self {
            capture_viewports: true,
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        self.projectors.clear();
    }

    pub fn remove(&mut self, key: &SessionKey) {
        self.projectors.remove(key);
    }

    pub fn estimated_bytes(&self, key: &SessionKey) -> usize {
        let Some(projector) = self.projectors.get(key) else {
            return 0;
        };
        let row_bytes = |row: &TranscriptRow| -> usize {
            row.title.len()
                + row.summary.len()
                + row.status.len()
                + row
                    .sections
                    .iter()
                    .map(|s| {
                        s.label.len()
                            + s.text.len()
                            + s.formatted.as_ref().map_or(0, |f| f.len())
                            + s.markdown_context.as_ref().map_or(0, |c| c.len())
                            + s.image.as_ref().map_or(0, |img| img.bytes().len())
                            + 128
                    })
                    .sum::<usize>()
                + 256
        };
        let rows_total: usize = projector
            .rows
            .iter()
            .map(|r| row_bytes(r) + r.children.iter().map(row_bytes).sum::<usize>())
            .sum();
        let entry_id_bytes: usize = projector
            .entry_ids
            .values()
            .map(|ids| ids.iter().map(|id| id.len() + 24).sum::<usize>() + 48)
            .sum();
        let committed_cache_bytes = projector.committed_cache.as_ref().map_or(0, |cache| {
            cache.entries.len().saturating_mul(256)
                + cache.conversation.history_entries.len().saturating_mul(192)
                + cache.committed_ids.len().saturating_mul(48)
        });
        let prose_bytes = projector
            .committed_entries
            .len()
            .saturating_mul(96)
            .saturating_add(projector.presentation.rows.len().saturating_mul(128))
            .saturating_add(projector.groups.rows.len().saturating_mul(128));
        rows_total
            .saturating_add(entry_id_bytes)
            .saturating_add(committed_cache_bytes)
            .saturating_add(prose_bytes)
    }

    /// Release heavyweight derived projection caches for a cold parked session
    /// while keeping `scope`, `namespace`, and verified history `trail` intact
    /// so re-entering the session reuses the same `Disclosures` namespace.
    pub fn shed_heavy_caches(&mut self, key: &SessionKey) {
        if let Some(projector) = self.projectors.get_mut(key) {
            projector.committed_cache = None;
            projector.presentation = Presentation::default();
            projector.groups = ActivityGroups::default();
            projector.rows = Arc::default();
            projector.entry_ids.clear();
            projector.entry_ids.shrink_to_fit();
            projector.prose = viewport::ProseIndex::default();
            projector.committed_entries.clear();
            projector.committed_entries.shrink_to_fit();
            projector.prose_revision = None;
            projector.dirty = true;
        }
    }

    /// Retained rows are projected strings, so a locale switch reprojects every
    /// reading instead of waiting for the next observation to rebuild it.
    pub fn set_locale(&mut self, locale: SupportedLocale) -> bool {
        if self.locale.locale() == locale {
            return false;
        }
        self.locale.set_locale(locale);
        for projector in self.projectors.values_mut() {
            projector.dirty = true;
        }
        true
    }

    /// An observation only proves absence inside its own workspace. Keep
    /// inactive workspaces' reading identities across ordinary navigation.
    pub fn retain_workspace(
        &mut self,
        workspace: &WorkspaceKey,
        snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) {
        self.projectors
            .retain(|key, _| &key.workspace != workspace || snapshots.contains_key(key));
    }

    pub fn project(
        &mut self,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
    ) -> Arc<Vec<TranscriptRow>> {
        let identity = snapshot.opening.as_ref().map(|opening| opening.incarnation);
        let projector = self.projector(service, snapshot, identity);
        projector.trail = history::Trail::default();
        projector.committed_cache = None;
        self.project_read(
            service,
            snapshot,
            TranscriptRead::from_snapshot(snapshot),
            identity,
        )
    }

    /// Extend the main reading only with verified ancestors. Page order, branch
    /// siblings and settings never become canonical session state.
    ///
    /// Test-only: production callers project through `project_message_window`
    /// with an explicit display identity.
    #[cfg(test)]
    pub fn project_paged(
        &mut self,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        entries: &[octarium_domain::session::history::SessionEntry],
        pages: u64,
    ) -> (Arc<Vec<TranscriptRow>>, HistoryJoin) {
        self.project_paged_window(service, snapshot, entries, pages, 0)
    }

    /// `reader` is a process-local fixed-view identity, not a service revision.
    /// It permits bounded rolling windows to retain ancestry proof after eviction.
    ///
    /// Test-only: see `project_paged`.
    #[cfg(test)]
    pub fn project_paged_window(
        &mut self,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        entries: &[octarium_domain::session::history::SessionEntry],
        pages: u64,
        reader: u64,
    ) -> (Arc<Vec<TranscriptRow>>, HistoryJoin) {
        self.project_committed(
            service,
            snapshot,
            entries,
            (pages, reader),
            snapshot
                .opening
                .as_ref()
                .map_or(0, |opening| opening.incarnation),
        )
    }

    /// Display namespace of the message window's reading. It is allocated with
    /// the projector, so an empty transcript already has the identity its first
    /// projected row carries. Repeated calls with the same identity do not
    /// allocate; only explicit release or a new identity starts another one.
    pub fn reading_namespace(
        &mut self,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        identity: u64,
    ) -> u64 {
        self.projector(service, snapshot, Some(identity)).namespace
    }

    /// Display-only identity supplied by the session's message-window owner.
    /// Runtime/opening authority remains on the original snapshot; SEND does
    /// not replace the reading's namespace or verified ancestry.
    pub fn project_message_window(
        &mut self,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        entries: &[octarium_domain::session::history::SessionEntry],
        revisions: (u64, u64),
        identity: u64,
    ) -> (Arc<Vec<TranscriptRow>>, HistoryJoin) {
        self.project_committed(service, snapshot, entries, revisions, identity)
    }

    /// Project the client-owned committed window plus the live `stream` tail.
    /// No ancestry proof: the window is the list the client already owns, and
    /// the snapshot contributes only what is not committed yet.
    pub fn project_committed(
        &mut self,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        committed: &[octarium_domain::session::history::SessionEntry],
        revisions: (u64, u64),
        identity: u64,
    ) -> (Arc<Vec<TranscriptRow>>, HistoryJoin) {
        let (pages, _reader) = revisions;
        let join = if committed.is_empty() {
            HistoryJoin::NoBoundary
        } else {
            HistoryJoin::Joined { missing: false }
        };
        let capture_viewports = self.capture_viewports;
        let projector = self.projector(service, snapshot, Some(identity));
        let cache_hit = projector
            .committed_cache
            .as_ref()
            .is_some_and(|cache| cache.entries.as_slice() == committed);
        if !cache_hit {
            let mut conversation = octarium_domain::ConversationState::default();
            let _ = conversation.apply_history_batch(
                octarium_domain::session::history::HistoryBatch {
                    entries: committed.to_vec(),
                    leaf_id: committed.last().and_then(|entry| entry.meta.id.clone()),
                    usage: None,
                    hooks: Vec::new(),
                    hook_retention: None,
                },
                octarium_domain::session::conversation::HistoryApplyMode::Full,
            );
            let committed_ids: std::collections::HashSet<String> = committed
                .iter()
                .filter_map(|entry| entry.meta.id.clone())
                .collect();
            projector.committed_cache = Some(Arc::new(CommittedCache {
                entries: committed.to_vec(),
                conversation,
                committed_ids,
            }));
        }
        let cache = Arc::clone(
            projector
                .committed_cache
                .as_ref()
                .expect("committed cache initialized"),
        );
        // The published window is a moving suffix: append only what the client
        // has not committed yet, by native id. Messages already owned keep their
        // position, so a sliding window can never repeat, reorder or unload rows.
        let (timeline, sequences, completed) = merge_committed_timeline(
            &cache.conversation.timeline,
            &snapshot.conversation.timeline,
            &snapshot.conversation.timeline_sequences,
            &snapshot.transcript.completed,
        );
        let has_extra_history = snapshot.conversation.history_entries.iter().any(|meta| {
            meta.id
                .as_deref()
                .is_none_or(|id| !cache.committed_ids.contains(id))
        });
        let extra_history = has_extra_history.then(|| {
            let mut history_entries = cache.conversation.history_entries.clone();
            history_entries.extend(
                snapshot
                    .conversation
                    .history_entries
                    .iter()
                    .filter(|meta| {
                        meta.id
                            .as_deref()
                            .is_none_or(|id| !cache.committed_ids.contains(id))
                    })
                    .cloned(),
            );
            history_entries
        });
        let extra_activities = (!snapshot.conversation.activities.is_empty()).then(|| {
            let mut activities = cache.conversation.activities.clone();
            activities.extend(
                snapshot
                    .conversation
                    .activities
                    .iter()
                    .map(|(key, item)| (key.clone(), item.clone())),
            );
            activities
        });
        let mut read = TranscriptRead::from_snapshot(snapshot);
        read.timeline = &timeline;
        read.history_entries = extra_history
            .as_deref()
            .unwrap_or(&cache.conversation.history_entries);
        read.timeline_sequences = &sequences;
        read.activities = extra_activities
            .as_ref()
            .unwrap_or(&cache.conversation.activities);
        read.completed = &completed;
        read.sources = TranscriptRevision::Paged {
            revision: snapshot.transcript.sources,
            start: snapshot
                .reading_window
                .map_or(0, |window| window.timeline_start),
            pages,
        };
        (
            project_projector_read(capture_viewports, projector, snapshot, read),
            join,
        )
    }

    /// The dedicated around query proved this exact native ID on the current
    /// branch. Seed only that record: siblings in an append-order page are not
    /// ancestry. The ordinary projector walks its exact parents and marks gaps.
    pub fn seed_bookmark(
        &mut self,
        key: &SessionKey,
        detail: &SessionSnapshot,
        entry: &octarium_domain::session::history::EntryMeta,
        reader: u64,
    ) {
        let Some(projector) = self.projectors.get_mut(key) else {
            return;
        };
        projector.trail = history::Trail::default();
        projector.trail.retain_bookmark(detail, entry, reader);
    }

    pub fn newest_verified_in(
        &self,
        key: &SessionKey,
        entries: &[octarium_domain::session::history::SessionEntry],
    ) -> Option<(String, Option<String>)> {
        self.projectors.get(key)?.trail.newest_verified_in(entries)
    }

    pub fn advance_verified_leaf(
        &mut self,
        key: &SessionKey,
        leaf: (String, Option<String>),
        reader: u64,
    ) {
        if let Some(projector) = self.projectors.get_mut(key) {
            projector.trail.advance_verified_leaf(leaf, reader);
        }
    }

    /// Explicit navigation/eviction permission: release historical proof and
    /// derived payloads. Reproject the currently observed stream in a fresh
    /// display namespace so stale viewport/action keys cannot alias new rows.
    pub fn release_history(&mut self, key: &SessionKey) {
        if let Some(projector) = self.projectors.get_mut(key) {
            projector.trail = history::Trail::default();
            // Rebuilding atoms after a far jump can reuse local numeric IDs.
            // A fresh display namespace prevents old viewport/action keys from
            // referring to unrelated messages in the replacement window.
            projector.namespace = rows::next_namespace();
            projector.presentation = Presentation::default();
            projector.groups = ActivityGroups::default();
            projector.rows = Arc::default();
            projector.entry_ids.clear();
            projector.prose = viewport::ProseIndex::default();
            projector.committed_entries.clear();
            projector.prose_revision = None;
            projector.committed_cache = None;
            projector.dirty = true;
        }
    }

    /// Exact native records contributing to rendered rows (including collapsed
    /// groups). Live/source-less rows deliberately contribute no saved entry ID.
    pub fn entry_ids(&self, key: &SessionKey, visible: &[rows::RowId]) -> Vec<String> {
        let Some(projector) = self.projectors.get(key) else {
            return Vec::new();
        };
        let mut seen = std::collections::HashSet::new();
        visible
            .iter()
            .filter_map(|id| projector.entry_ids.get(id))
            .flatten()
            .filter(|id| seen.insert(id.as_str()))
            .cloned()
            .collect()
    }

    /// A fresh detail baseline can reuse counters from a former stream. Force
    /// source reconciliation and a new publication without rekeying the display.
    pub fn refresh_detail_source(&mut self, key: &SessionKey) {
        if let Some(projector) = self.projectors.get_mut(key) {
            projector.presentation.refresh_detail_source();
            projector.prose = viewport::ProseIndex::default();
            projector.committed_entries.clear();
            projector.prose_revision = None;
            projector.committed_cache = None;
            projector.dirty = true;
        }
    }

    /// Check the exact published projection and the sample's contiguous range.
    pub fn accepts_viewport(
        &self,
        key: &SessionKey,
        measured: &PublishedProjection,
        sample: &ViewportSample,
    ) -> bool {
        self.projectors.get(key).is_some_and(|projector| {
            measured.matches(&projector.rows)
                && viewport::measured_range(&projector.rows, &projector.prose, sample).is_some()
        })
    }

    pub fn resolve_viewport_anchor(
        &self,
        key: &SessionKey,
        capture: &CapturedViewport,
    ) -> Option<crate::navigation::ViewportAnchor> {
        self.projectors.get(key)?.prose.resolve(capture)
    }

    pub fn proves_paged_entry(&self, key: &SessionKey, id: &str) -> bool {
        self.projectors
            .get(key)
            .is_some_and(|p| p.trail.proves_entry(id))
    }

    /// Extract committed prose from the same projection the viewport sampled.
    /// The caller still owns measurement, visibility, and navigation sequence
    /// admission. Local correspondence grants no reading or command authority.
    pub fn capture_viewport(
        &self,
        key: &SessionKey,
        measured: &PublishedProjection,
        sample: &ViewportSample,
    ) -> Option<CapturedViewport> {
        let projector = self.projectors.get(key)?;
        if !measured.matches(&projector.rows) {
            return None;
        }
        viewport::capture(&projector.rows, &projector.prose, sample)
    }

    fn projector(
        &mut self,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        identity: Option<u64>,
    ) -> &mut Projector {
        let scope = (service.clone(), identity);
        let locale = self.locale.clone();
        let projector = self
            .projectors
            .entry(snapshot.key.clone())
            .or_insert_with(|| Projector::new(scope.clone(), &locale));
        if projector.scope != scope {
            *projector = Projector::new(scope, &locale);
        }
        projector
    }

    fn project_read(
        &mut self,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        read: TranscriptRead<'_>,
        identity: Option<u64>,
    ) -> Arc<Vec<TranscriptRow>> {
        let capture_viewports = self.capture_viewports;
        let projector = self.projector(service, snapshot, identity);
        project_projector_read(capture_viewports, projector, snapshot, read)
    }
}

fn project_projector_read(
    capture_viewports: bool,
    projector: &mut Projector,
    snapshot: &SessionSnapshot,
    read: TranscriptRead<'_>,
) -> Arc<Vec<TranscriptRow>> {
        let observed = projector.presentation.update_read(read, |_, _| true);
        let rebuild = observed || projector.dirty;
        let old_rows = (capture_viewports && rebuild).then(|| projector.rows.clone());
        if rebuild {
            // Use the original action-chain owner, not native-side adjacency
            // heuristics. The UI alone owns open state and measured geometry.
            projector.dirty = false;
            projector
                .groups
                .rebuild(&projector.presentation.rows, |_| false);
            let mut by_source = HashMap::new();
            for row in &projector.groups.rows {
                for source in &row.sources {
                    let id = source
                        .timeline_index
                        .and_then(|index| read.timeline.get(index))
                        .and_then(|item| match item {
                            octarium_domain::TimelineItem::Message(message)
                            | octarium_domain::TimelineItem::HistoryMessage(message) => {
                                message.source_entry_id.as_deref()
                            }
                            octarium_domain::TimelineItem::Compaction(item) => item.producer_id(),
                            _ => None,
                        });
                    if let Some(id) = id {
                        by_source.insert((projector.namespace, source.key.0), id.to_owned());
                    }
                }
            }
            projector.rows = Arc::new(rows::project_reusing(
                projector.namespace,
                &projector.groups,
                &projector.locale,
                snapshot.conversation.work_started_at,
                &projector.rows,
            ));

            fn collect(
                rows: &[TranscriptRow],
                sources: &HashMap<(u64, u64), String>,
                output: &mut HashMap<rows::RowId, Vec<String>>,
            ) {
                for row in rows {
                    let mut ids = row
                        .sources
                        .iter()
                        .filter_map(|source| sources.get(source).cloned())
                        .collect::<Vec<_>>();
                    ids.sort();
                    ids.dedup();
                    output.insert(row.id, ids);
                    collect(&row.children, sources, output);
                }
            }
            projector.entry_ids.clear();
            collect(&projector.rows, &by_source, &mut projector.entry_ids);
        }
        if capture_viewports {
            let changed_source = !projector
                .prose_revision
                .as_ref()
                .is_some_and(|revision| read.sources.matches(revision));
            if changed_source {
                projector.committed_entries = viewport::committed(
                    read,
                    snapshot
                        .conversation
                        .pending_appended_entries
                        .iter()
                        .chain(&snapshot.conversation.pending_history_updates),
                );
                projector.prose_revision = Some(read.sources.retain());
                if !rebuild {
                    // Even identical display records can have new provenance.
                    projector.rows = Arc::new(projector.rows.as_ref().clone());
                }
            }
            if changed_source || rebuild {
                projector.prose.rebuild(
                    &projector.groups,
                    read,
                    &projector.committed_entries,
                    &projector.rows,
                    if changed_source {
                        None
                    } else {
                        old_rows.as_deref().map(Vec::as_slice)
                    },
                );
            }
        }
        projector.rows.clone()
}

#[derive(Hash, PartialEq, Eq)]
enum CommittedItemKey<'a> {
    Message(&'a str),
    Compaction(&'a str),
    Marker(&'a str),
    Unknown(&'a str),
}

fn committed_item_key(item: &octarium_domain::TimelineItem) -> Option<CommittedItemKey<'_>> {
    use octarium_domain::{TimelineItem, session::conversation::TimelineSource};
    match item {
        TimelineItem::HistoryMessage(message) => message
            .source_entry_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(CommittedItemKey::Message),
        TimelineItem::Compaction(compaction) => compaction
            .producer_id()
            .filter(|id| !id.is_empty())
            .map(CommittedItemKey::Compaction),
        TimelineItem::Marker(marker) if marker.source == TimelineSource::History => {
            (!marker.id.is_empty()).then_some(CommittedItemKey::Marker(marker.id.as_str()))
        }
        TimelineItem::Unknown(unknown) => unknown
            .source_entry_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(CommittedItemKey::Unknown),
        _ => None,
    }
}

/// Merge the client-owned committed window with the daemon's live snapshot
/// timeline, keeping interleaved work boundaries, non-message records,
/// observation sequences, and stream-handoff indices at their true positions.
fn merge_committed_timeline(
    committed: &[octarium_domain::TimelineItem],
    snapshot: &[octarium_domain::TimelineItem],
    snapshot_sequences: &[Option<u64>],
    snapshot_completed: &[octarium_domain::session::provenance::CompletionHandoff],
) -> (
    Vec<octarium_domain::TimelineItem>,
    Vec<Option<u64>>,
    Vec<octarium_domain::session::provenance::CompletionHandoff>,
) {
    let mut committed_positions = HashMap::new();
    for (index, item) in committed.iter().enumerate() {
        if let Some(key) = committed_item_key(item) {
            committed_positions.entry(key).or_insert(index);
        }
    }

    let mut first_overlap = None;
    let mut last_overlap_snap = None;
    for (snap_idx, item) in snapshot.iter().enumerate() {
        if let Some(c_idx) =
            committed_item_key(item).and_then(|k| committed_positions.get(&k).copied())
        {
            if first_overlap.is_none() {
                first_overlap = Some((snap_idx, c_idx));
            }
            last_overlap_snap = Some(snap_idx);
        }
    }

    let mut timeline = Vec::with_capacity(committed.len().saturating_add(snapshot.len()));
    let mut sequences = Vec::with_capacity(committed.len().saturating_add(snapshot.len()));
    let mut emitted_committed = vec![None; committed.len()];
    let mut snapshot_to_merged = vec![None; snapshot.len()];

    let prefix_end = first_overlap.map_or(committed.len(), |(_, c_first)| c_first);
    for c_idx in 0..prefix_end {
        emitted_committed[c_idx] = Some(timeline.len());
        timeline.push(committed[c_idx].clone());
        sequences.push(None);
    }
    let mut committed_cursor = prefix_end;

    for (snap_idx, snap_item) in snapshot.iter().enumerate() {
        let snap_seq = snapshot_sequences.get(snap_idx).copied().flatten();
        if let Some(c_idx) =
            committed_item_key(snap_item).and_then(|k| committed_positions.get(&k).copied())
        {
            if c_idx >= committed_cursor {
                while committed_cursor < c_idx {
                    emitted_committed[committed_cursor] = Some(timeline.len());
                    timeline.push(committed[committed_cursor].clone());
                    sequences.push(None);
                    committed_cursor += 1;
                }
                let mut merged_item = committed[c_idx].clone();
                if let (
                    octarium_domain::TimelineItem::HistoryMessage(committed_msg),
                    octarium_domain::TimelineItem::HistoryMessage(snap_msg),
                ) = (&merged_item, snap_item)
                {
                    let need_obs = committed_msg.observation_sequence.is_none()
                        && snap_msg.observation_sequence.is_some();
                    let need_blocks = committed_msg.block_sequences.is_empty()
                        && !snap_msg.block_sequences.is_empty()
                        && committed_msg.blocks.len() == snap_msg.blocks.len();
                    if (need_obs || need_blocks)
                        && let octarium_domain::TimelineItem::HistoryMessage(committed_mut) =
                            &mut merged_item
                    {
                        if need_obs {
                            committed_mut.observation_sequence = snap_msg.observation_sequence;
                        }
                        if need_blocks {
                            committed_mut.block_sequences = snap_msg.block_sequences.clone();
                        }
                    }
                }
                let merged_idx = timeline.len();
                emitted_committed[c_idx] = Some(merged_idx);
                snapshot_to_merged[snap_idx] = Some(merged_idx);
                timeline.push(merged_item);
                sequences.push(snap_seq);
                committed_cursor = c_idx + 1;
            } else {
                snapshot_to_merged[snap_idx] = emitted_committed[c_idx];
            }
        } else {
            let merged_idx = timeline.len();
            snapshot_to_merged[snap_idx] = Some(merged_idx);
            timeline.push(snap_item.clone());
            sequences.push(snap_seq);
        }

        if last_overlap_snap == Some(snap_idx) {
            while committed_cursor < committed.len() {
                emitted_committed[committed_cursor] = Some(timeline.len());
                timeline.push(committed[committed_cursor].clone());
                sequences.push(None);
                committed_cursor += 1;
            }
        }
    }

    let completed = snapshot_completed
        .iter()
        .filter_map(|handoff| {
            let mut handoff = handoff.clone();
            handoff.timeline_index = snapshot_to_merged
                .get(handoff.timeline_index)
                .copied()
                .flatten()?;
            Some(handoff)
        })
        .collect();

    (timeline, sequences, completed)
}

#[cfg(test)]
mod tests;
