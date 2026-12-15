//! UI-only readable reply copy. A footer owns only its bounded user segment.
//! No available row evidence proves steering belongs to the same work interval;
//! user boundaries conservatively fence Copy rather than fabricate a TurnId.
use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::style;
use octarium_ui_text::TextDocument;

use super::ViewCopy;
use crate::rows::{RowId, RowPresentation, SectionKey, TranscriptRow};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Reply {
    pub owner: RowId,
    pub sections: Vec<(SectionKey, std::sync::Arc<str>)>,
}

/// One pass per reading revision. User and footer fences close the preceding
/// segment; only its footer (or last assistant fallback) receives Copy.
pub(super) fn project(rows: &[TranscriptRow]) -> std::collections::HashMap<RowId, Reply> {
    let mut replies = std::collections::HashMap::new();
    let mut sections = Vec::new();
    let mut fallback = None;
    for row in rows {
        if row.work_footer || row.presentation == RowPresentation::User {
            let owner = if row.work_footer {
                Some(row.id)
            } else {
                fallback
            };
            if let Some(owner) = owner.filter(|_| !sections.is_empty()) {
                replies.insert(
                    owner,
                    Reply {
                        owner,
                        sections: std::mem::take(&mut sections),
                    },
                );
            }
            sections.clear();
            fallback = None;
            // A boundary is not part of either adjacent reply.
            continue;
        }
        if row.presentation == RowPresentation::Assistant {
            if row
                .sections
                .iter()
                .any(|section| !section.text.trim().is_empty())
            {
                fallback = Some(row.id);
            }
            sections.extend(
                row.sections
                    .iter()
                    .filter(|section| !section.text.trim().is_empty())
                    .map(|section| (section.key, section.text.clone())),
            );
        }
    }
    if let Some(owner) = fallback.filter(|_| !sections.is_empty()) {
        replies.insert(owner, Reply { owner, sections });
    }
    replies
}

pub(super) fn for_owner(rows: &[TranscriptRow], owner: RowId) -> Option<Reply> {
    let index = rows.iter().position(|row| row.id == owner)?;
    let boundary =
        |row: &TranscriptRow| row.work_footer || row.presentation == RowPresentation::User;
    let start = rows[..index]
        .iter()
        .rposition(boundary)
        .map_or(0, |i| i + 1);
    let end = if rows[index].work_footer {
        index
    } else {
        // Only the next boundary can own this prose, not any future footer in
        // the transcript. An intervening user keeps the earlier fallback stable.
        let end = rows[index + 1..]
            .iter()
            .position(boundary)
            .map_or(rows.len(), |i| index + 1 + i);
        if rows.get(end).is_some_and(|row| row.work_footer) {
            return None;
        }
        if rows[start..end]
            .iter()
            .rposition(|row| {
                row.presentation == RowPresentation::Assistant
                    && row
                        .sections
                        .iter()
                        .any(|section| !section.text.trim().is_empty())
            })
            .map(|i| i + start)
            != Some(index)
        {
            return None;
        }
        end
    };
    let sections = rows[start..end]
        .iter()
        .filter(|row| row.presentation == RowPresentation::Assistant)
        .flat_map(|row| row.sections.iter())
        .filter(|section| !section.text.trim().is_empty())
        .map(|section| (section.key, section.text.clone()))
        .collect::<Vec<_>>();
    (!sections.is_empty()).then_some(Reply { owner, sections })
}

#[cfg(test)]
mod tests;

fn selected_reply(
    row: ReadSignal<TranscriptRow>,
    replies: Memo<std::collections::HashMap<RowId, Reply>>,
    footer: bool,
    enabled: bool,
) -> Memo<Option<Reply>> {
    computed(move || {
        row.with(|row| {
            if !enabled || row.work_footer != footer {
                None
            } else {
                replies.with(|replies| replies.get(&row.id).cloned())
            }
        })
    })
}

pub(super) fn has_copy(
    row: ReadSignal<TranscriptRow>,
    replies: Memo<std::collections::HashMap<RowId, Reply>>,
    footer: bool,
    enabled: bool,
) -> Memo<bool> {
    let selected = selected_reply(row, replies, footer, enabled);
    computed(move || selected.with(Option::is_some))
}

pub(super) fn copy_action(
    row: ReadSignal<TranscriptRow>,
    current: Memo<std::sync::Arc<Vec<TranscriptRow>>>,
    replies: Memo<std::collections::HashMap<RowId, Reply>>,
    copy: ViewCopy,
    footer: bool,
    enabled: bool,
) -> impl IntoElement {
    // The shared index changes for a tail update, but unchanged owners must
    // not reconcile an action region (and its host-wide registration cleanup).
    let selected = selected_reply(row, replies, footer, enabled);
    each(
        move || selected.get().into_iter().collect::<Vec<_>>(),
        |reply| reply.owner,
        move |reply, _| {
            let owner = reply.get_untracked().owner;
            style::reply_copy_button(move || {
                let captured = reply.get_untracked();
                if current
                    .with_untracked(|rows| for_owner(rows, owner))
                    .as_ref()
                    == Some(&captured)
                {
                    // Preserve section order and raw readable prose, separated
                    // by the existing paragraph convention; no tool/Thinking.
                    let text = captured
                        .sections
                        .iter()
                        .map(|(_, text)| text.as_ref())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    TextDocument::new(format!("reply-{owner:?}"), text.into()).copy_source();
                    true
                } else {
                    false
                }
            })
            .child(
                text(move || {
                    copy.with(|i18n| i18n.borrow_mut().tr(MessageId::SessionCopyShort, &[]))
                })
                .accessibility_elements_hidden(true),
            )
            .accessibility_label(move || {
                Some(
                    copy.with(|i18n| i18n.borrow_mut().tr(MessageId::SessionCopyReply, &[]))
                        .into(),
                )
            })
        },
    )
}
