//! Plain non-signal typed DTO cache and transcript delta computation for
//! synchronous `morino-ui-sessions/native` calls on the engine thread.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use morino_api::{SessionKey, WorkspaceKey};

use super::{BridgeRuntime, projection, types};
use crate::window::identity::SubagentPanelKey;

static NEXT_META_REV: AtomicU64 = AtomicU64::new(1);
static NEXT_TRANSCRIPT_REV: AtomicU64 = AtomicU64::new(1);
static NEXT_SUBAGENT_PUB: AtomicU64 = AtomicU64::new(1);

pub(super) fn next_subagent_pub() -> u64 {
    NEXT_SUBAGENT_PUB.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn next_meta_rev() -> u64 {
    NEXT_META_REV.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn next_transcript_rev() -> u64 {
    NEXT_TRANSCRIPT_REV.fetch_add(1, Ordering::Relaxed)
}

pub(super) struct CachedSessionEntry {
    pub(super) source_publication: u64,
    pub(super) source_row_count: usize,
    pub(super) source_incarnation: Option<u64>,
    pub(super) source_has_row: bool,
    pub(super) meta_rev: u64,
    pub(super) transcript_rev: u64,
    pub(super) rows: Arc<Vec<types::TranscriptRowDto>>,
    pub(super) meta: types::SessionMetaSnapshotDto,
    pub(super) transcript_images: HashMap<String, (String, Arc<[u8]>)>,
    pub(super) composer_attachment_images: HashMap<String, (String, Arc<str>)>,
}

pub(super) struct CachedSubagentEntry {
    pub(super) snapshot: types::SubagentPanelSnapshotDto,
    pub(super) transcript_images: HashMap<String, (String, Arc<[u8]>)>,
    pub(super) steer_supported_memory: bool,
}

/// Plain non-signal typed DTO cache read by synchronous `#[module]` / `#[class]`
/// calls that execute on the engine thread outside the reactive runtime.
#[derive(Default)]
pub(super) struct PlainBridgeCache {
    pub(super) connected: bool,
    pub(super) draft_busy: bool,
    pub(super) draft_reset_seq: u64,
    pub(super) draft_reset_workspace_key: Option<String>,
    pub(super) workspace: types::WorkspaceSessionsSnapshotDto,
    pub(super) vcs_by_workspace: HashMap<WorkspaceKey, types::VcsSummaryDto>,
    pub(super) subagents_by_session: HashMap<SessionKey, types::SubagentHeaderSummaryDto>,
    pub(super) subagent_panels: HashMap<SubagentPanelKey, CachedSubagentEntry>,
    pub(super) sessions: HashMap<SessionKey, CachedSessionEntry>,
    pub(super) default_draft: types::DraftEmptySnapshotDto,
}

pub(super) fn refresh_cache(
    rt: &BridgeRuntime,
    keys: HashSet<SessionKey>,
    subagent_keys: HashSet<SubagentPanelKey>,
    mut prev_sessions: HashMap<SessionKey, CachedSessionEntry>,
    mut prev_subagents: HashMap<SubagentPanelKey, CachedSubagentEntry>,
) -> PlainBridgeCache {
    let workspace = projection::project_workspace_snapshot(rt);
    let connected = workspace.connected;
    let draft_busy = rt.binding.drafts.busy.get_untracked();
    let (draft_reset_seq, draft_reset_workspace_key) = rt.binding.drafts.last_reset();

    let mut vcs_by_workspace = HashMap::new();
    let scope = rt.binding.scope.get_untracked();
    if let (Some(ws), Some(vcs)) = (scope.workspace.clone(), workspace.vcs.clone()) {
        vcs_by_workspace.insert(ws, vcs);
    }

    let mut sessions = HashMap::with_capacity(keys.len());

    for key in keys {
        let mut prev = prev_sessions.remove(&key);
        let source_stamp = rt.binding.window.store.with_untracked(|store| {
            store
                .row(&key)
                .map(|row| {
                    (
                        true,
                        row.publication(),
                        row.transcript.len(),
                        row.incarnation,
                    )
                })
                .unwrap_or((false, 0, 0, None))
        });

        let unchanged_rows = prev.as_ref().is_some_and(|entry| {
            entry.source_has_row == source_stamp.0
                && entry.source_publication == source_stamp.1
                && entry.source_row_count == source_stamp.2
                && entry.source_incarnation == source_stamp.3
        });

        let (rows, transcript_rev, transcript_images) = if unchanged_rows {
            let entry = prev.as_mut().expect("checked above");
            (
                Arc::clone(&entry.rows),
                entry.transcript_rev,
                std::mem::take(&mut entry.transcript_images),
            )
        } else {
            let (projected, images) = rt.binding.window.store.with_untracked(|store| {
                if let Some(row) = store.row(&key) {
                    let mut images = HashMap::new();
                    projection::collect_row_images(&row.transcript, &mut images);
                    (projection::project_transcript_rows(&row.transcript), images)
                } else {
                    (Vec::new(), HashMap::new())
                }
            });
            let next_rev = next_transcript_rev();
            (Arc::new(projected), next_rev, images)
        };

        let composer_attachment_images = if unchanged_rows {
            let entry = prev.as_mut().expect("checked above");
            std::mem::take(&mut entry.composer_attachment_images)
        } else {
            rt.binding.window.store.with_untracked(|store| {
                let mut images = HashMap::new();
                if let Some(row) = store.row(&key) {
                    projection::collect_session_composer_images(row, &mut images);
                }
                images
            })
        };

        let mut meta =
            projection::project_session_meta(rt, &key, transcript_rev, rows.len() as u32);
        let meta_rev = match prev.as_ref() {
            Some(entry) if entry.meta == meta => entry.meta_rev,
            _ => next_meta_rev(),
        };
        if let Some(vcs) = meta.vcs.clone() {
            vcs_by_workspace.insert(key.workspace.clone(), vcs);
        }
        // Keep `meta.transcript_rev` aligned with the cached rows revision.
        meta.transcript_rev = transcript_rev;
        sessions.insert(
            key,
            CachedSessionEntry {
                source_publication: source_stamp.1,
                source_row_count: source_stamp.2,
                source_incarnation: source_stamp.3,
                source_has_row: source_stamp.0,
                meta_rev,
                transcript_rev,
                rows,
                meta,
                transcript_images,
                composer_attachment_images,
            },
        );
    }

    let mut subagents_by_session = HashMap::new();
    let row_subagents: Vec<(SessionKey, crate::subagents::view_model::SubagentsView)> =
        rt.binding.window.store.with_untracked(|store| {
            store
                .rows
                .iter()
                .map(|row| (row.key.clone(), row.subagents.clone()))
                .collect()
        });
    for (row_key, view) in row_subagents {
        if let Some(summary) = projection::project_subagents_summary(rt, &row_key, &view) {
            subagents_by_session.insert(row_key, summary);
        }
    }

    let mut subagent_panels = HashMap::with_capacity(subagent_keys.len());
    for sub_key in subagent_keys {
        let prev = prev_subagents.remove(&sub_key);
        let prev_pub = prev.as_ref().map_or(0, |e| e.snapshot.publication);
        let prev_memory = prev.as_ref().is_some_and(|e| e.steer_supported_memory);
        let (mut snapshot, images, steer_supported_memory) =
            projection::project_subagent_snapshot(rt, &sub_key, prev_memory, prev_pub);
        let rows_changed = prev
            .as_ref()
            .is_none_or(|e| e.snapshot.rows != snapshot.rows);
        if rows_changed {
            snapshot.publication = next_subagent_pub();
        }
        subagent_panels.insert(
            sub_key,
            CachedSubagentEntry {
                snapshot,
                transcript_images: images,
                steer_supported_memory,
            },
        );
    }

    let default_draft = projection::project_draft_snapshot(rt, None);

    PlainBridgeCache {
        connected,
        draft_busy,
        draft_reset_seq,
        draft_reset_workspace_key,
        workspace,
        vcs_by_workspace,
        subagents_by_session,
        subagent_panels,
        sessions,
        default_draft,
    }
}

pub(super) fn compute_transcript_delta(
    prev: Option<&[types::TranscriptRowDto]>,
    next: &[types::TranscriptRowDto],
    rev: u64,
) -> types::SessionTranscriptDeltaDto {
    let total = next.len() as u32;
    let Some(prev) = prev else {
        return types::SessionTranscriptDeltaDto {
            unchanged: false,
            reset: true,
            rev,
            total,
            patch_start: 0,
            prepend_rows: Vec::new(),
            tail_rows: next.to_vec(),
            patches: Vec::new(),
        };
    };

    if prev.len() == next.len() {
        let ids_match = prev.iter().zip(next.iter()).all(|(a, b)| a.id == b.id);
        if ids_match {
            let mut patches = Vec::new();
            for (idx, (old_row, new_row)) in prev.iter().zip(next.iter()).enumerate() {
                if old_row != new_row {
                    patches.push(types::TranscriptRowPatchDto {
                        index: idx as u32,
                        row: new_row.clone(),
                    });
                }
            }
            if patches.is_empty() {
                return types::SessionTranscriptDeltaDto {
                    unchanged: true,
                    reset: false,
                    rev,
                    total,
                    patch_start: total,
                    prepend_rows: Vec::new(),
                    tail_rows: Vec::new(),
                    patches: Vec::new(),
                };
            }
            return types::SessionTranscriptDeltaDto {
                unchanged: false,
                reset: false,
                rev,
                total,
                patch_start: total,
                prepend_rows: Vec::new(),
                tail_rows: Vec::new(),
                patches,
            };
        }
    }

    if next.len() > prev.len() {
        let mut common = 0usize;
        while common < prev.len() && prev[common].id == next[common].id {
            common += 1;
        }
        if common == prev.len() {
            let mut patches = Vec::new();
            for (idx, (old_row, new_row)) in prev.iter().zip(next.iter()).enumerate() {
                if old_row != new_row {
                    patches.push(types::TranscriptRowPatchDto {
                        index: idx as u32,
                        row: new_row.clone(),
                    });
                }
            }
            return types::SessionTranscriptDeltaDto {
                unchanged: false,
                reset: false,
                rev,
                total,
                patch_start: prev.len() as u32,
                prepend_rows: Vec::new(),
                tail_rows: next[prev.len()..].to_vec(),
                patches,
            };
        }
        if !prev.is_empty() {
            let prefix = next.len() - prev.len();
            if prev
                .iter()
                .zip(&next[prefix..])
                .all(|(old_row, new_row)| old_row.id == new_row.id)
            {
                let mut patches = Vec::new();
                for (idx, (old_row, new_row)) in prev.iter().zip(&next[prefix..]).enumerate() {
                    if old_row != new_row {
                        patches.push(types::TranscriptRowPatchDto {
                            index: (prefix + idx) as u32,
                            row: new_row.clone(),
                        });
                    }
                }
                return types::SessionTranscriptDeltaDto {
                    unchanged: false,
                    reset: false,
                    rev,
                    total,
                    patch_start: prev.len() as u32,
                    prepend_rows: next[..prefix].to_vec(),
                    tail_rows: Vec::new(),
                    patches,
                };
            }
        }
    }

    types::SessionTranscriptDeltaDto {
        unchanged: false,
        reset: true,
        rev,
        total,
        patch_start: 0,
        prepend_rows: Vec::new(),
        tail_rows: next.to_vec(),
        patches: Vec::new(),
    }
}

pub(super) fn fallback_meta(
    cache: &PlainBridgeCache,
    key: Option<&SessionKey>,
    session_key_json: &str,
) -> types::SessionMetaSnapshotDto {
    types::SessionMetaSnapshotDto {
        status: "loading".to_owned(),
        status_message: None,
        session_key_json: session_key_json.to_owned(),
        title: String::new(),
        runtime_state: "dormant".to_owned(),
        agent_mark_key: None,
        reading_namespace: 0,
        incarnation: None,
        publication: 0,
        transcript_rev: 0,
        row_count: 0,
        vcs: key.and_then(|k| cache.vcs_by_workspace.get(&k.workspace).cloned()),
        history: types::HistoryPagingDto::default(),
        navigation: types::NavigationDto::default(),
        composer: None,
    }
}
