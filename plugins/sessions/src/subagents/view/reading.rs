//! Canonical child conversation reading in the auxiliary pane.
//!
//! Rows, tool pairing and disclosure identity come from the shared
//! `morino_ui_message` presentation; rows render through the one shared
//! `message_row` in its child style. Bounded producer evidence stays visible
//! beside it, and an unavailable canonical reading keeps its own typed line.
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use crate::message::{
    rows::{RowId, TranscriptRow},
    view::{Disclosures, Reading, RowStyle},
};
use morino_plugin_sdk::i18n::message::UiValue;
use morino_ui_kit::style::{ColorRole, space};
use nsh_core::prelude::*;

use super::copy::{SubagentsCopy, args, tr};
use crate::subagents::reading::{ChildReading, ReadingStatus};

pub(super) fn child_conversation(
    reading: Memo<Option<Arc<ChildReading>>>,
    copy: SubagentsCopy,
) -> impl IntoElement {
    let disclosures: Disclosures = signal(HashMap::new());
    let rows = computed(move || {
        reading
            .get()
            .map(|reading| reading.rows.as_ref().clone())
            .unwrap_or_default()
    });
    let prepared = Reading::new(rows);
    // Keep only disclosures owned by the current reading tree (rows and their
    // group children), so a replaced child or a retired row never survives as
    // unbounded state.
    effect(move || {
        let mut keys = HashSet::new();
        rows.with(|rows| collect_keys(rows, &mut keys));
        let needed =
            disclosures.with_untracked(|states| states.keys().any(|key| !keys.contains(key)));
        if needed {
            spawn(async move {
                let next: HashMap<_, _> = disclosures.with_untracked(|states| {
                    states
                        .iter()
                        .filter(|(key, _)| keys.contains(*key))
                        .map(|(key, open)| (*key, *open))
                        .collect()
                });
                let _ = disclosures.try_set(next);
            });
        }
    });
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .child(when(
            move || {
                reading.with(|reading| {
                    reading.as_ref().is_none_or(|reading| {
                        reading.last_good || matches!(reading.status, ReadingStatus::Unavailable(_))
                    })
                })
            },
            move || {
                morino_ui_kit::surface::pane_notice(ColorRole::Warning, move || {
                    status(copy, reading.get().as_deref())
                })
            },
        ))
        .child(each(
            move || rows.get(),
            |row| row.id,
            move |row, _| prepared.message_row(row, disclosures, RowStyle::Child, copy),
        ))
}

fn status(copy: SubagentsCopy, reading: Option<&ChildReading>) -> String {
    let Some(reading) = reading else {
        return tr(
            copy,
            crate::i18n::SessionsMessage::SubagentsStreamUnavailable,
        );
    };
    let mut lines = vec![match &reading.status {
        ReadingStatus::Canonical { ancestry, tail } => args(
            copy,
            crate::i18n::SessionsMessage::SubagentsCanonicalReading,
            &[
                ("count", UiValue::Unsigned(*ancestry as u64)),
                ("number", UiValue::Unsigned(*tail as u64)),
            ],
        ),
        ReadingStatus::LiveOnly { tail } => args(
            copy,
            crate::i18n::SessionsMessage::SubagentsLiveReading,
            &[("number", UiValue::Unsigned(*tail as u64))],
        ),
        // Owner-projected diagnostic remains exact evidence, below localized context.
        ReadingStatus::Unavailable(reason) => format!(
            "{}\n{reason}",
            tr(
                copy,
                crate::i18n::SessionsMessage::SubagentsStreamUnavailable
            )
        ),
    }];
    if reading.last_good {
        lines.push(tr(
            copy,
            crate::i18n::SessionsMessage::SubagentsRefreshingReading,
        ));
    }
    lines.join("\n")
}

/// Every row identity in the current tree, used to keep only live disclosures.
fn collect_keys(rows: &[TranscriptRow], keys: &mut HashSet<RowId>) {
    for row in rows {
        keys.insert(row.id);
        collect_keys(&row.children, keys);
    }
}
