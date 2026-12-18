//! Passive first paint of a previously visible, verified excerpt.
use std::sync::Arc;

use nsh_core::prelude::*;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space, typography};

use octarium_ui_message::transcripts::{CapturedViewport, ProseSpeaker};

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
    let positioned = std::cell::Cell::new(false);
    let user_moved = signal(false);
    let scroller = scroll()
        .scrollbar(false)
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
                    octarium_ui_kit::surface::reading_column()
                        .pt(px(space::LG))
                        .child(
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
                                                    typography::USER_MESSAGE
                                                } else {
                                                    typography::BODY
                                                })
                                                .style_when(
                                                    move || user,
                                                    |s| s.font_weight(style::weight::USER_MESSAGE),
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
                                                            dimension::USER_MESSAGE_FRACTION,
                                                        ))
                                                        .ml(auto())
                                                        .px(px(dimension::USER_MESSAGE_INSET_X))
                                                        .py(px(dimension::USER_MESSAGE_INSET_Y))
                                                        .bg(style::color(ColorRole::UserMessage))
                                                        .border(px(dimension::BORDER))
                                                        .border_color(style::color(
                                                            ColorRole::UserMessageBorder,
                                                        ))
                                                        .rounded(px(style::shape::MESSAGE))
                                                },
                                            )
                                            .child(body),
                                    )
                                    .child(view().h(px(if user {
                                        dimension::USER_MESSAGE_METADATA_HEIGHT
                                            + dimension::USER_MESSAGE_METADATA_GAP
                                    } else {
                                        0.0
                                    })))
                            })
                            .initial_scroll_index(index)
                            .viewport(ListViewport::Parent)
                            .element_ref(&list)
                            .estimated_item_size(px(180.0))
                            .row_gap(px(dimension::REPLY_GAP))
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
        );
    view()
        .relative()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(scroller)
        .children(style::reading_edge_fades())
}
