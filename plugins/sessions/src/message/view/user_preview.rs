//! The preview is a viewport over the retained body, not a shortened copy of
//! the source. Measure the unconstrained inner flow so soft wraps count too.
use std::sync::Arc;

use morino_ui_kit::style::{ModernStyled, space};
use nsh_core::prelude::*;

use super::{Disclosures, ViewCopy};
use crate::message::{
    rows::{RowPresentation, TranscriptRow, find_row},
    style::{
        dimension::USER_PREVIEW_LINES,
        typography::{REPLY_ACTION, USER_MESSAGE},
    },
};

const PREVIEW_HEIGHT: f32 = USER_PREVIEW_LINES as f32 * USER_MESSAGE.line_height;

pub(super) fn body(
    row: ReadSignal<TranscriptRow>,
    disclosures: Disclosures,
    current: Memo<Arc<Vec<TranscriptRow>>>,
    copy: ViewCopy,
    content: impl IntoElement,
) -> View {
    let id = row.get_untracked().id;
    let tall = signal(false);
    let open =
        computed(move || disclosures.with(|states| states.get(&id).copied().unwrap_or(false)));
    let label = move || {
        copy.with(|copy| {
            copy.borrow_mut().tr_ref(
                if open.get() {
                    crate::i18n::SessionsMessage::SessionCollapseUserMessage
                } else {
                    crate::i18n::SessionsMessage::SessionExpandUserMessage
                },
                &[],
            )
        })
    };
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .child(
            view()
                .flex_col()
                .min_w(px(0.0))
                .style_when(
                    move || !open.get(),
                    |s| s.max_h(px(PREVIEW_HEIGHT)).overflow_hidden(),
                )
                .child(
                    view()
                        .flex_col()
                        .flex_none()
                        .w_full()
                        .min_w(px(0.0))
                        .on_layout(move |bounds: &Bounds<Points>| {
                            let next = bounds.size.height.0 > PREVIEW_HEIGHT;
                            if tall.get_untracked() != next {
                                tall.set(next);
                            }
                        })
                        .child(content),
                ),
        )
        .child(when(
            move || tall.get(),
            move || {
                morino_ui_kit::button::disclosure_view(
                    move || open.get(),
                    label,
                    move || {
                        if current.with_untracked(|rows| {
                            find_row(rows, id)
                                .is_some_and(|row| row.presentation == RowPresentation::User)
                        }) && tall.get_untracked()
                        {
                            disclosures.update(|states| {
                                let open = states.entry(id).or_insert(false);
                                *open = !*open;
                            });
                        }
                    },
                )
                .mr(auto())
                .mt(px(space::XS))
                .modern_type(REPLY_ACTION)
            },
        ))
}
