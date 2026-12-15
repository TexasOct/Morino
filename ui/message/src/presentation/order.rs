//! Merge live observations at their reducer-owned positions, not at the tail.
use std::{collections::HashMap, sync::Arc};

use crate::{
    domain::{
        ActivityKind, ActivityState, TimelineItem,
        session::message::{ContentBlock, MessageRole, MessageVisibility},
    },
    input::{LiveMessage, TranscriptRead},
};

use super::{DisplayBody, DisplayRow, Presentation, SectionKind, SourceKey, message};

// Aggregated results share one source key across several sparse blocks. Keep
// the earliest known observation; a later/unknown block is not a new row start.
fn earliest_sources(
    sources: impl IntoIterator<Item = (SourceKey, Option<u64>)>,
) -> HashMap<SourceKey, Option<u64>> {
    let mut order = HashMap::new();
    for (key, sequence) in sources {
        let earliest = order.entry(key).or_insert(sequence);
        if let Some(sequence) = sequence {
            *earliest = Some(earliest.map_or(sequence, |old: u64| old.min(sequence)));
        }
    }
    order
}

/// Projected native previews and whether the current single-slot draft is
/// owned by native metadata. An empty `messages` list alone cannot be read as
/// "everything consumed": it also covers drafts with no eligible metadata.
pub(super) struct NativePreviews {
    pub(super) messages: Vec<LiveMessage>,
    pub(super) current_handled: bool,
}

impl Presentation {
    pub(super) fn native_previews(read: TranscriptRead<'_>) -> NativePreviews {
        if !read.live_messages.is_empty() {
            return NativePreviews {
                messages: vec![],
                current_handled: false,
            };
        }
        let drafts = read
            .suspended_streams
            .iter()
            .map(|draft| (draft, false))
            .chain(
                read.streaming
                    .filter(|_| !read.streaming_hidden)
                    .map(|draft| (draft, true)),
            );
        let mut messages = Vec::new();
        let mut current_handled = false;
        for (draft, current) in drafts {
            let Some(metadata) = draft
                .message
                .as_ref()
                .filter(|message| message.visibility == MessageVisibility::Visible)
            else {
                continue;
            };
            let producer = metadata
                .producer_message_id
                .as_deref()
                .filter(|id| !id.trim().is_empty());
            if current && (producer.is_some() || metadata.observation_sequence.is_some()) {
                // A native-identified current draft owns the single-slot stream
                // position whether or not every one of its blocks is consumed.
                // The legacy fallback must not resurrect a second copy of it.
                current_handled = true;
            }
            let (canonical, fully_covered) = if let Some(producer) = producer {
                let mut matching = read.timeline.iter().filter_map(message).filter(|message| {
                    message.producer_message_id.as_deref() == Some(producer)
                        && message.role == metadata.role
                        && message.tool_call_id == metadata.tool_call_id
                        && message.tool_name == metadata.tool_name
                        && message.observation_sequence == metadata.observation_sequence
                });
                let canonical = matching.next();
                if let Some(canonical) = canonical
                    && matching.next().is_none()
                {
                    if canonical.blocks.len() == draft.blocks.len()
                        && draft
                            .blocks
                            .values()
                            .zip(&canonical.blocks)
                            .all(|(live, saved)| live.matches_content(saved))
                    {
                        (None, true)
                    } else {
                        (Some(canonical), false)
                    }
                } else {
                    (None, false)
                }
            } else {
                (None, false)
            };
            if fully_covered {
                continue;
            }
            let owner = if let Some(producer) = producer {
                serde_json::json!([
                    producer,
                    format!("{:?}", metadata.role),
                    metadata.tool_call_id,
                    metadata.tool_name,
                    metadata.observation_sequence
                ])
                .to_string()
            } else {
                // Opaque display identity for an unordered anonymous observation.
                // It is scoped to this presentation namespace, not a native or
                // producer ID, and never derives from text or source position.
                let Some(sequence) = metadata.observation_sequence else {
                    continue;
                };
                // Only a non-streaming local receipt can prove this anonymous
                // observation was consumed. Saved history never supplies that
                // proof, and a closed suspended draft must not be guessed away.
                if !draft.closed
                    && read.timeline.iter().any(|item| {
                        let TimelineItem::Message(message) = item else {
                            return false;
                        };
                        message.observation_sequence == Some(sequence)
                            && message.role == metadata.role
                            && message.tool_call_id == metadata.tool_call_id
                            && message.tool_name == metadata.tool_name
                    })
                {
                    continue;
                }
                serde_json::json!([
                    "observation",
                    sequence,
                    format!("{:?}", metadata.role),
                    metadata.tool_call_id,
                    metadata.tool_name
                ])
                .to_string()
            };
            let state = if producer.is_none()
                && draft.closed
                && matches!(draft.state, None | Some(ActivityState::Running))
            {
                Some(ActivityState::Interrupted)
            } else {
                draft.state
            };
            if matches!(
                metadata.role,
                MessageRole::ToolResult | MessageRole::BashExecution
            ) {
                let mut message = metadata.clone();
                message.blocks = draft
                    .blocks
                    .values()
                    .map(|block| block.to_content_block())
                    .collect();
                message.state = state;
                message.result_presentation = draft.result_presentation.clone();
                let mut live = LiveMessage::new(format!("native:{owner}:result"), message)
                    .with_streaming(!draft.closed);
                live.block_indices = Some(draft.blocks.keys().copied().collect());
                messages.push(live);
                continue;
            }
            let covered = canonical
                .filter(|_| {
                    !matches!(
                        metadata.role,
                        MessageRole::ToolResult | MessageRole::BashExecution
                    )
                })
                .map(|canonical| {
                    draft
                        .blocks
                        .iter()
                        .filter(|(index, block)| {
                            canonical
                                .blocks
                                .get(**index)
                                .is_some_and(|saved| block.matches_content(saved))
                        })
                        .map(|(index, _)| *index)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for (index, block) in draft.blocks.iter() {
                if covered.contains(index) {
                    continue;
                }
                let mut message = metadata.clone();
                message.blocks = vec![block.to_content_block()];
                message.state = state;
                message.tool_presentations = draft.tool_presentations.clone();
                message.result_presentation = draft.result_presentation.clone();
                messages.push(
                    LiveMessage::new(format!("native:{owner}:{index}"), message)
                        .with_block_offset(Some(*index))
                        .with_streaming(!draft.closed),
                );
            }
        }
        NativePreviews {
            messages,
            current_handled,
        }
    }

    /// The anonymous single-slot path still has reducer-owned chronology. It
    /// must not lose that evidence just because it has no producer message ID.
    pub(super) fn native_stream_order(
        &self,
        read: TranscriptRead<'_>,
    ) -> HashMap<SourceKey, Option<u64>> {
        if read.streaming_hidden {
            return HashMap::new();
        }
        if !read.live_messages.is_empty() {
            // The live path keys anonymous drafts by a local observation tag.
            // Their reducer-owned sparse sequences still have to invalidate the
            // cached row order even when the stream revision itself is stable.
            let Some(epoch) = read.active.or(read.retained) else {
                return HashMap::new();
            };
            if epoch
                .producer_message_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
            {
                return HashMap::new();
            }
            let mut order = HashMap::new();
            for live in read.live_messages {
                let anonymous = live
                    .message
                    .producer_message_id
                    .as_deref()
                    .is_none_or(|id| id.trim().is_empty());
                if !anonymous
                    || live.message.role != epoch.role
                    || live.message.tool_call_id != epoch.tool_call_id
                    || live.message.tool_name != epoch.tool_name
                {
                    continue;
                }
                let Some((_, atoms)) = self.live.iter().find(|(stored, _)| stored.key == live.key)
                else {
                    continue;
                };
                for source in atoms.iter().flat_map(|atom| &atom.row.sources) {
                    if source.timeline_index.is_none() {
                        order.insert(
                            source.key,
                            live.message
                                .block_sequences
                                .get(&source.block_index)
                                .copied()
                                .or(live.message.observation_sequence),
                        );
                    }
                }
            }
            return order;
        }
        let Some(epoch) = read.active.or(read.retained) else {
            return HashMap::new();
        };
        let Some(metadata) = read.streaming.and_then(|draft| draft.message.as_ref()) else {
            return HashMap::new();
        };
        if self.stream_epoch != Some((epoch.epoch, epoch.generation))
            || metadata.producer_message_id != epoch.producer_message_id
            || metadata.role != epoch.role
            || metadata.tool_call_id != epoch.tool_call_id
            || metadata.tool_name != epoch.tool_name
        {
            return HashMap::new();
        }
        earliest_sources(
            self.stream
                .iter()
                .flat_map(|atom| &atom.row.sources)
                .filter(|source| {
                    source.timeline_index.is_none() && source.epoch == Some(epoch.epoch)
                })
                .map(|source| {
                    (
                        source.key,
                        metadata
                            .block_sequences
                            .get(&source.block_index)
                            .copied()
                            .or(metadata.observation_sequence),
                    )
                }),
        )
    }

    pub(super) fn place_observed_rows(
        &mut self,
        rows: &mut Vec<DisplayRow>,
        read: TranscriptRead<'_>,
    ) {
        let native = self.native_stream_order(read);
        let live = if read.live_messages.is_empty() {
            // A cached native live projection must not survive a fallback to the
            // legacy single-slot path that has no live messages this read.
            HashMap::new()
        } else {
            earliest_sources(self.live.iter().flat_map(|(live, atoms)| {
                atoms.iter().flat_map(move |atom| {
                    atom.row.sources.iter().map(move |source| {
                        let sequence = live
                            .message
                            .block_sequences
                            .get(&source.block_index)
                            .copied()
                            .or(live.message.observation_sequence);
                        (source.key, sequence)
                    })
                })
            }))
        };
        let tool_positions = self.tool_rows.iter().filter_map(|(index, id, _, _)| {
            let row = rows.get(*index)?;
            let DisplayBody::Information(info) = &row.body else { return None };
            let activity = read.activities.get(id)?;
            if activity.kind != ActivityKind::Tool || activity.history_derived
                || info.label.as_deref() != Some(activity.label.as_str())
                || !info.sections.iter().any(|section| section.kind == SectionKind::Input)
            { return None }
            let exact = self.activity_calls.get(&(id.clone(), activity.label.clone())).is_some_and(|call| {
                call.atom.row.key == row.key && activity.invocation_args.as_ref().is_some_and(|args| Arc::ptr_eq(args, &call.arguments))
            }) || row.sources.iter().any(|source| source.timeline_index.and_then(|index| read.timeline.get(index)).and_then(message).is_some_and(|message| {
                message.blocks.iter().any(|block| matches!(block, ContentBlock::ToolCall { id: candidate, name, arguments, .. }
                    if candidate == id && name == &activity.label && activity.invocation_args.as_ref().is_some_and(|args| arguments == args.as_ref())))
            }));
            exact.then_some((row.key, activity.start_sequence)).filter(|(_, sequence)| sequence.is_some())
        }).collect::<HashMap<_, _>>();
        let mut placed = rows
            .drain(..)
            .enumerate()
            .map(|(index, row)| {
                let sequence = tool_positions.get(&row.key).copied().flatten().or_else(|| {
                    row.sources
                        .iter()
                        .filter_map(|source| {
                            if let Some(index) = source.timeline_index {
                                let item = read.timeline.get(index)?;
                                message(item)
                                    .and_then(|message| {
                                        message
                                            .block_sequences
                                            .get(&source.block_index)
                                            .copied()
                                            .or(message.observation_sequence)
                                    })
                                    .or_else(|| {
                                        read.timeline_sequences.get(index).copied().flatten()
                                    })
                            } else {
                                native
                                    .get(&source.key)
                                    .or_else(|| live.get(&source.key))
                                    .copied()
                                    .flatten()
                            }
                        })
                        .min()
                });
                let user_boundary = sequence.is_none()
                    && row.sources.iter().any(|source| {
                        source
                            .timeline_index
                            .and_then(|index| read.timeline.get(index))
                            .and_then(message)
                            .is_some_and(|message| message.role == MessageRole::User)
                    });
                (index, sequence, row, user_boundary)
            })
            .collect::<Vec<_>>();
        // Saved user messages without local observations are canonical turn
        // boundaries. An earlier-observed reply must not cross its prompt just
        // because history delivered that prompt after streaming had started.
        // Within each region, unsequenced rows stay anchored to the preceding
        // observation; the unsequenced prefix keeps its canonical placement.
        let mut begin = 0;
        while begin < placed.len() {
            let end = (begin..placed.len())
                .find(|index| placed[*index].3)
                .unwrap_or(placed.len());
            let region = &mut placed[begin..end];
            if let Some(first) = region
                .iter()
                .position(|(_, sequence, _, _)| sequence.is_some())
            {
                let tail = &mut region[first..];
                let mut preceding = 0;
                let anchors = tail
                    .iter()
                    .map(|(index, sequence, _, _)| {
                        preceding = sequence.unwrap_or(preceding);
                        (*index, (preceding, usize::from(sequence.is_none()), *index))
                    })
                    .collect::<HashMap<_, _>>();
                tail.sort_by_key(|(index, _, _, _)| anchors[index]);
            }
            begin = end + 1;
        }
        let remap = placed
            .iter()
            .enumerate()
            .map(|(new, (old, _, _, _))| (*old, new))
            .collect::<HashMap<_, _>>();
        for (index, _, _, _) in &mut self.tool_rows {
            *index = remap[index];
        }
        rows.extend(placed.into_iter().map(|(_, _, row, _)| row));
    }
}
