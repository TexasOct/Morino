//! Passive first paint of a previously visible, verified excerpt.
use std::{cell::Cell, sync::Arc};

use nsh_core::prelude::*;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, space, typography};
use octarium_ui_message::{
    style::{
        dimension::{
            MOBILE_REPLY_GAP, REPLY_GAP, USER_MESSAGE_FRACTION, USER_MESSAGE_INSET_X,
            USER_MESSAGE_INSET_Y, USER_MESSAGE_METADATA_GAP, USER_MESSAGE_METADATA_HEIGHT,
        },
        shape::MESSAGE,
    },
    transcripts::{CapturedViewport, ProseSpeaker},
};

pub fn captured_reading(
    excerpt: Arc<CapturedViewport>,
    inset: Memo<f32>,
    mounted: impl Fn() + 'static,
    moved: impl Fn() + 'static,
) -> impl IntoElement {
    let index = excerpt
        .rows
        .iter()
        .position(|row| {
            row.blocks
                .first()
                .is_some_and(|block| block.location == excerpt.anchor)
        })
        .unwrap_or_default();
    let intra = excerpt.intra;
    let count = excerpt.rows.len();
    let list = element_ref();
    let positioned = Cell::new(false);
    let user_moved = signal(false);
    scroll()
        .scrollbar(false)
        .fading_edge_length(style::reading_fading_edge)
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .on_scroll(|_: &nsh_core::element::ScrollEvent| {})
        .on_wheel(move |_: &WheelEvent| {
            user_moved.set(true);
            moved();
        })
        .child(
            view()
                .w_full()
                .min_w(px(0.0))
                .px(move || px(inset.get()))
                .child(
                    super::transcript_column().pt(px(space::LG)).child(
                        nsh_core::element::list(count, move |position| {
                            let row = &excerpt.rows[position.index()];
                            let user = row.speaker == ProseSpeaker::User;
                            // Render literal source as prose, not as actionable markup.
                            // No links, remote images, selectable spans or code actions.
                            let body = row.blocks.iter().fold(
                                view().flex_col().w_full().min_w(px(0.0)).gap(px(space::XS)),
                                |column, block| {
                                    column.child(
                                        text(block.text.to_string())
                                            .modern_type(if user {
                                                octarium_ui_message::style::typography::USER_MESSAGE
                                            } else {
                                                typography::BODY
                                            })
                                            .style_when(
                                                move || user,
                                                |s| {
                                                    s.font_weight(
                                                        octarium_ui_message::style::weight::USER_MESSAGE,
                                                    )
                                                },
                                            )
                                            .text_color(style::color(if user {
                                                ColorRole::Text
                                            } else {
                                                ColorRole::Body
                                            })),
                                    )
                                },
                            );
                            view()
                                .flex_col()
                                .w_full()
                                .min_w(px(0.0))
                                .child(
                                    view()
                                        .flex_col()
                                        .w_full()
                                        .min_w(px(0.0))
                                        .style_when(
                                            move || user,
                                            |s| {
                                                s.w(auto())
                                                    .max_w(nsh_core::geometry::relative(
                                                        USER_MESSAGE_FRACTION,
                                                    ))
                                                    .ml(auto())
                                                    .px(px(USER_MESSAGE_INSET_X))
                                                    .py(px(USER_MESSAGE_INSET_Y))
                                                    .bg(style::color(ColorRole::UserMessage))
                                                    .rounded(px(MESSAGE))
                                            },
                                        )
                                        .child(body),
                                )
                                .child(view().h(px(if user {
                                    USER_MESSAGE_METADATA_HEIGHT
                                        + USER_MESSAGE_METADATA_GAP
                                } else {
                                    0.0
                                })))
                        })
                        .initial_scroll_index(index)
                        .viewport(ListViewport::Parent)
                        .element_ref(&list)
                        .estimated_item_size(px(180.0))
                        .row_gap(|| {
                            px(if style::is_mobile_layout() {
                                MOBILE_REPLY_GAP
                            } else {
                                REPLY_GAP
                            })
                        })
                        .on_viewable_items_change(
                            move |_: &nsh_core::element::ViewableItems| {
                                if !positioned.replace(true) {
                                    if intra > 0.0 && !user_moved.get_untracked() {
                                        list.scroll_to_index(
                                            index as u32,
                                            percentage(0.0),
                                            px(-intra),
                                            false,
                                        );
                                    }
                                    mounted();
                                }
                            },
                        ),
                    ),
                ),
        )
}
