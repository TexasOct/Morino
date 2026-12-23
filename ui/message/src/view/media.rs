//! User attachment strip. Keying by section keeps surviving tiles mounted
//! when prose or another occurrence is removed.
use nsh_core::prelude::*;
use octarium_domain::session::PromptFile;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone},
    style::{self, ColorRole, ModernStyled, dimension, shape::MOBILE_MEDIA, space, typography},
    viewport,
};
use octarium_ui_text::image;

use super::ViewCopy;
use crate::{
    rows::{Section, SectionKey, TranscriptRow},
    style::dimension::{
        TRANSCRIPT_MEDIA_POPUP_HEIGHT, TRANSCRIPT_MEDIA_POPUP_WIDTH, TRANSCRIPT_MEDIA_TILE,
    },
};

const INLINE_LIMIT: usize = 4;

pub(super) fn attachments(row: ReadSignal<TranscriptRow>, copy: ViewCopy) -> AnyElement {
    let items = computed(move || {
        row.with(|row| {
            row.sections
                .iter()
                .filter(|s| s.is_attachment())
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let width = signal(None::<f32>);
    let stacked = move || items.with(Vec::len) > INLINE_LIMIT;
    view()
        .flex_row()
        .items_end()
        .flex_wrap()
        .justify_end()
        .w_full()
        .min_w(px(0.0))
        .gap(px(dimension::DETAIL_GAP))
        .on_layout(move |bounds: &Bounds<Points>| width.set(Some(bounds.size.width.0)))
        .child(
            when(stacked, move || stack(items, width.read_only(), copy)).otherwise(move || {
                each(
                    move || items.get(),
                    |section| section.key,
                    move |section, _| {
                        when(
                            move || section.with(|s| s.file.is_some()),
                            move || file_tile(section, width.read_only(), copy),
                        )
                        .otherwise(move || image(section, Some(width.read_only()), copy))
                    },
                )
            }),
        )
        .into_element()
}

fn stack(items: Memo<Vec<Section>>, width: ReadSignal<Option<f32>>, copy: ViewCopy) -> AnyElement {
    let trigger = element_ref();
    let selected = signal(None);
    let labels = computed(move || image_labels(copy));
    let count_label = move || {
        copy.with(|i18n| {
            i18n.borrow_mut().tr(
                if items.with(|items| items.iter().any(|item| item.file.is_some())) {
                    MessageId::SessionAttachmentStack
                } else {
                    MessageId::SessionImageStack
                },
                &[("count", UiValue::Unsigned(items.with(Vec::len) as u64))],
            )
        })
    };
    let edge = TRANSCRIPT_MEDIA_TILE;
    view()
        .flex_none()
        .w(move || px(tile_width(width)))
        .h(px(edge))
        .child(
            octarium_ui_kit::occlusion::menu()
                .placement(Placement::Bottom)
                .align(Align::End)
                .offset(px(space::XS))
                .margin(px(space::MD))
                .popup_style(|s| {
                    s.modern_menu_card().w(move || {
                        // A host that draws the app in a window of its own
                        // reports that window instead of the app's; a report
                        // that cannot hold the popup bounds nothing.
                        px(viewport::room(
                            viewport::size().width.0,
                            2.0 * space::MD,
                            dimension::MENU_MIN_WIDTH,
                        )
                        .map_or(TRANSCRIPT_MEDIA_POPUP_WIDTH, |room| {
                            TRANSCRIPT_MEDIA_POPUP_WIDTH.min(room)
                        }))
                    })
                })
                .trigger(
                    octarium_ui_kit::button::tile_button(edge)
                        .border(px(dimension::BORDER))
                        .border_color(style::line_border())
                        .element_ref(&trigger)
                        .accessibility_label(move || Some(count_label().into()))
                        .w_full()
                        .adaptive_rounded(style::shape::CODE, MOBILE_MEDIA)
                        .gap(px(space::XS))
                        .child(
                            style::icon("window-restore")
                                .w(px(space::LG))
                                .h(px(space::LG)),
                        )
                        .child(
                            text(move || items.with(|items| items.len().to_string()))
                                .modern_type(typography::SECONDARY),
                        ),
                )
                .child(
                    scroll()
                        .w_full()
                        .min_h(px(0.0))
                        .max_h(move || {
                            px(viewport::room(
                                viewport::size().height.0,
                                0.0,
                                dimension::VIEWPORT_BOUNDING_FLOOR,
                            )
                            .map_or(TRANSCRIPT_MEDIA_POPUP_HEIGHT, |room| {
                                TRANSCRIPT_MEDIA_POPUP_HEIGHT.min(room * 0.5)
                            }))
                        })
                        .child(view().flex_col().w_full().child(each(
                            move || items.get(),
                            attachment_identity,
                            move |section, _| {
                                let section = section.get_untracked();
                                let identity = attachment_identity(&section);
                                let name = section.label.clone();
                                let thumbnail = if section.file.is_some() {
                                    file_icon()
                                } else {
                                    let (_, request) = image_request(section);
                                    image::compact_preview(request, edge, labels)
                                };
                                let display_name = move || {
                                    if name.is_empty() {
                                        labels.get().preview
                                    } else {
                                        name.clone()
                                    }
                                };
                                let label = display_name.clone();
                                let item = element_ref();
                                item.on_focus_in(move || {
                                    item.reveal(
                                        nsh_core::RevealOptions::default()
                                            .vertical(nsh_core::ScrollAlignment::Nearest)
                                            .animated(false),
                                    )
                                });
                                style::picker_option()
                                    .element_ref(&item)
                                    .accessibility_label(move || Some(display_name().into()))
                                    .on_select(move || {
                                        if items.with_untracked(|items| {
                                            items
                                                .iter()
                                                .any(|item| attachment_identity(item) == identity)
                                        }) {
                                            selected.set(Some(identity.clone()));
                                        }
                                    })
                                    .child(
                                        view()
                                            .flex_row()
                                            .w_full()
                                            .min_w(px(0.0))
                                            .items_center()
                                            .gap(px(space::SM))
                                            .child(
                                                view()
                                                    .w(px(edge))
                                                    .h(px(edge))
                                                    .flex_none()
                                                    .bg(style::color(ColorRole::Inset))
                                                    .rounded(px(style::shape::CODE))
                                                    .items_center()
                                                    .justify_center()
                                                    .child(thumbnail),
                                            )
                                            .child(
                                                text(label)
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .number_of_lines(2u32),
                                            ),
                                    )
                            },
                        ))),
                ),
        )
        .child(each(
            move || {
                let Some(identity) = selected.get() else {
                    return Vec::new();
                };
                items.with(|items| {
                    items
                        .iter()
                        .find(|section| attachment_identity(section) == identity)
                        .cloned()
                        .into_iter()
                        .collect::<Vec<_>>()
                })
            },
            attachment_identity,
            move |section, _| {
                let section = section.get_untracked();
                let close = move || {
                    selected.set(None);
                    trigger.focus();
                };
                if let Some(file) = section.file {
                    file_preview(file, copy, close)
                } else {
                    let (key, request) = image_request(section);
                    image::mount_viewer(format!("{key}-stack-viewer"), request, labels, close)
                }
            },
        ))
        .into_element()
}

pub(super) fn image(
    section: ReadSignal<Section>,
    available: Option<ReadSignal<Option<f32>>>,
    copy: ViewCopy,
) -> AnyElement {
    each(
        move || {
            section.with(|section| {
                section
                    .image
                    .as_ref()
                    .map(|_| section.clone())
                    .into_iter()
                    .collect::<Vec<_>>()
            })
        },
        image_identity,
        move |payload, _| {
            let (key, request) = image_request(payload.get_untracked());
            let labels = move || image_labels(copy);
            if let Some(available) = available {
                image::mount_transcript_thumbnail(
                    key,
                    request,
                    TRANSCRIPT_MEDIA_TILE,
                    available,
                    labels,
                )
            } else {
                image::mount_with_labels(key, request, labels)
            }
        },
    )
    .into_element()
}

fn attachment_identity(section: &Section) -> (ImageIdentity, Option<usize>) {
    (
        image_identity(section),
        section
            .file
            .as_ref()
            .map(|file| file.text.as_ptr() as usize),
    )
}

type ImageIdentity = (SectionKey, Option<(usize, &'static str)>, String);

// SectionKey distinguishes equal occurrences; changed bytes, MIME or label
// retire only this request and cannot leave a stale viewer selectable.
fn image_identity(section: &Section) -> ImageIdentity {
    (
        section.key,
        section.image.as_ref().map(|image| {
            (
                image.shared_bytes().as_ptr() as usize,
                image.format().mime_type(),
            )
        }),
        section.label.clone(),
    )
}

fn image_request(section: Section) -> (String, image::ImageRequest) {
    let image = section.image.expect("image branch has payload");
    let key = format!(
        "image-{:?}-{:p}",
        section.key,
        image.shared_bytes().as_ptr()
    );
    (
        key,
        image::ImageRequest::new(
            image.shared_bytes(),
            image.format().mime_type(),
            section.label,
        ),
    )
}

fn file_icon() -> AnyElement {
    style::icon("file-text")
        .w(px(space::LG))
        .h(px(space::LG))
        .text_color(style::color(ColorRole::Muted))
        .into_element()
}

/// The room the file preview may take from the reported window, when that
/// report can bound a dialog at all.
fn preview_room() -> Option<f32> {
    viewport::room(
        viewport::size().height.0,
        0.0,
        dimension::VIEWPORT_BOUNDING_FLOOR,
    )
}

fn file_title(copy: ViewCopy, name: &str) -> String {
    copy.with(|i18n| {
        i18n.borrow_mut().tr(
            MessageId::SessionFilePreview,
            &[("name", UiValue::Text(name.to_owned()))],
        )
    })
}

fn tile_width(width: ReadSignal<Option<f32>>) -> f32 {
    let edge = TRANSCRIPT_MEDIA_TILE;
    width.get().unwrap_or(edge).clamp(0.0, edge)
}

fn file_tile(
    section: ReadSignal<Section>,
    width: ReadSignal<Option<f32>>,
    copy: ViewCopy,
) -> AnyElement {
    each(
        move || {
            section.with(|section| {
                section
                    .file
                    .as_ref()
                    .map(|_| section.clone())
                    .into_iter()
                    .collect::<Vec<_>>()
            })
        },
        attachment_identity,
        move |section, _| {
            let file = section
                .get_untracked()
                .file
                .expect("file tile has a snapshot");
            let open = signal(false);
            let trigger = element_ref();
            let name = file.name.clone();
            let title = name.clone();
            let edge = TRANSCRIPT_MEDIA_TILE;
            view()
                .flex_none()
                .w(move || px(tile_width(width)))
                .h(px(edge))
                .child(
                    octarium_ui_kit::button::tile_button(edge)
                        .border(px(dimension::BORDER))
                        .border_color(style::line_border())
                        .element_ref(&trigger)
                        .w_full()
                        .h_full()
                        .p(px(space::XS))
                        .adaptive_rounded(style::shape::CODE, MOBILE_MEDIA)
                        .gap(px(space::XS))
                        .accessibility_label(move || Some(file_title(copy, &title).into()))
                        .on_press(move || open.set(true))
                        .child(file_icon())
                        .child(
                            text(name)
                                .w_full()
                                .number_of_lines(1u32)
                                .modern_type(typography::SECONDARY),
                        ),
                )
                .child(when(
                    move || open.get(),
                    move || {
                        file_preview(file.clone(), copy, move || {
                            open.set(false);
                            trigger.focus();
                        })
                    },
                ))
        },
    )
    .into_element()
}

// The filename is a label, never a workspace target. Only view the sent bytes.
fn file_preview(
    file: PromptFile,
    copy: ViewCopy,
    close: impl Fn() + Clone + 'static,
) -> AnyElement {
    octarium_ui_kit::occlusion::modal();
    let name = file.name.clone();
    let cancel = close.clone();
    let dismissed = close.clone();
    nsh_base::dialog()
        .test_id("attachment-file-preview")
        .label(move || file_title(copy, &name))
        .close_on_escape(true)
        .close_on_backdrop_press(true)
        .close_on_swipe(false)
        .on_cancel(cancel)
        .on_close(dismissed)
        .child(
            view()
                .modern_menu_card()
                .flex_col()
                .gap(px(space::MD))
                .p(px(space::MD))
                .w(move || {
                    px(viewport::room(
                        viewport::size().width.0,
                        2.0 * space::MD,
                        dimension::MENU_MIN_WIDTH,
                    )
                    .map_or(dimension::READING, |room| {
                        room.clamp(0.0, dimension::READING)
                    }))
                })
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::SM))
                        .child(
                            text(file.name)
                                .flex_1()
                                .min_w(px(0.0))
                                .number_of_lines(1u32)
                                .modern_type(typography::BODY),
                        )
                        .child(
                            octarium_ui_kit::button::button(
                                ButtonTone::Secondary,
                                ButtonSize::Compact,
                            )
                            .on_press(close)
                            .child(text(move || {
                                copy.with(|i18n| {
                                    i18n.borrow_mut().tr(MessageId::SessionImageClose, &[])
                                })
                            })),
                        ),
                )
                .child(
                    scroll()
                        .w_full()
                        .min_h(px(0.0))
                        // No cap when the report cannot bound the dialog.
                        .style_when(
                            move || preview_room().is_some(),
                            |s| s.max_h(move || px(preview_room().unwrap_or_default() * 0.65)),
                        )
                        .child(
                            text(SharedString::from(file.text))
                                .w_full()
                                .selectable(true)
                                .modern_type(typography::CODE),
                        ),
                ),
        )
        .into_element()
}

pub(super) fn image_labels(copy: ViewCopy) -> image::ImageLabels {
    copy.with(|i18n| {
        let mut i18n = i18n.borrow_mut();
        image::ImageLabels {
            open: i18n.tr(MessageId::SessionImageOpen, &[]),
            preview: i18n.tr(MessageId::SessionImagePreview, &[]),
            copy: i18n.tr(MessageId::SessionImageCopy, &[]),
            close: i18n.tr(MessageId::SessionImageClose, &[]),
            loading: i18n.tr(MessageId::SessionImageLoading, &[]),
            unavailable: i18n.tr(MessageId::SessionImageReadFailed, &[]),
            zoom_in: i18n.tr(MessageId::SessionImageZoomIn, &[]),
            zoom_out: i18n.tr(MessageId::SessionImageZoomOut, &[]),
            fit: i18n.tr(MessageId::SessionImageFit, &[]),
            actual_size: i18n.tr(MessageId::SessionImageActualSize, &[]),
            controls_hint: i18n.tr(MessageId::SessionImageControlsHint, &[]),
        }
    })
}
