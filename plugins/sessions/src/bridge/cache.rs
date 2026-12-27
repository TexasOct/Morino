//! Plain non-signal typed DTO cache and transcript delta computation for
//! synchronous `morino-ui-sessions/native` calls on the engine thread.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use morino_api::{SessionKey, WorkspaceKey};

use super::{BridgeRuntime, projection, types};

pub(super) struct CachedSessionEntry {
    pub(super) source_publication: u64,
    pub(super) source_row_count: usize,
    pub(super) source_incarnation: Option<u64>,
    pub(super) source_has_row: bool,
    pub(super) transcript_rev: u64,
    pub(super) rows: Arc<Vec<types::TranscriptRowDto>>,
    pub(super) meta: types::SessionMetaSnapshotDto,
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
    pub(super) sessions: HashMap<SessionKey, CachedSessionEntry>,
    pub(super) default_draft: types::DraftEmptySnapshotDto,
    pub(super) transcript_images: HashMap<(SessionKey, String), (String, Arc<[u8]>)>,
    pub(super) composer_attachment_images: HashMap<(SessionKey, String), (String, Arc<str>)>,
}

pub(super) fn refresh_cache(
    rt: &BridgeRuntime,
    keys: HashSet<SessionKey>,
    mut prev_sessions: HashMap<SessionKey, CachedSessionEntry>,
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
        let prev = prev_sessions.remove(&key);
        let source_stamp = rt.binding.window.store.with_untracked(|store| {
            store
                .row(&key)
                .map(|row| (true, row.publication(), row.transcript.len(), row.incarnation))
                .unwrap_or((false, 0, 0, None))
        });

        let unchanged_rows = prev.as_ref().is_some_and(|entry| {
            entry.source_has_row == source_stamp.0
                && entry.source_publication == source_stamp.1
                && entry.source_row_count == source_stamp.2
                && entry.source_incarnation == source_stamp.3
        });

        let (rows, transcript_rev) = if unchanged_rows {
            let entry = prev.as_ref().expect("checked above");
            (Arc::clone(&entry.rows), entry.transcript_rev)
        } else {
            let projected = rt.binding.window.store.with_untracked(|store| {
                store
                    .row(&key)
                    .map(|row| projection::project_transcript_rows(&row.transcript))
                    .unwrap_or_default()
            });
            let next_rev = prev
                .as_ref()
                .map(|entry| entry.transcript_rev.wrapping_add(1).max(1))
                .unwrap_or(1);
            (Arc::new(projected), next_rev)
        };

        let meta = projection::project_session_meta(rt, &key, transcript_rev, rows.len() as u32);
        if let Some(vcs) = meta.vcs.clone() {
            vcs_by_workspace.insert(key.workspace.clone(), vcs);
        }
        sessions.insert(
            key,
            CachedSessionEntry {
                source_publication: source_stamp.1,
                source_row_count: source_stamp.2,
                source_incarnation: source_stamp.3,
                source_has_row: source_stamp.0,
                transcript_rev,
                rows,
                meta,
            },
        );
    }

    let mut transcript_images = HashMap::new();
    let mut composer_attachment_images = HashMap::new();
    projection::collect_cache_images(rt, &mut transcript_images, &mut composer_attachment_images);

    let default_draft = projection::project_draft_snapshot(rt, None);

    PlainBridgeCache {
        connected,
        draft_busy,
        draft_reset_seq,
        draft_reset_workspace_key,
        workspace,
        vcs_by_workspace,
        sessions,
        default_draft,
        transcript_images,
        composer_attachment_images,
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
                tail_rows: next[prev.len()..].to_vec(),
                patches,
            };
        }
    }

    types::SessionTranscriptDeltaDto {
        unchanged: false,
        reset: true,
        rev,
        total,
        patch_start: 0,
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
        status: if cache.connected {
            "loading"
        } else {
            "disconnected"
        }
        .to_owned(),
        status_message: if cache.connected {
            None
        } else {
            Some("Sessions worker unavailable".to_owned())
        },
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
