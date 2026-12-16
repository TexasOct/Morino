//! Native acquisition and source-fenced pending attachment previews.
use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::style::{self, ModernStyled, dimension, space, typography};

use super::{Translations, tr};
use crate::{
    composer::{binding::Proposal, state::Composer},
    controller::{AttachmentContent, AttachmentSource, AttachmentView, RemoveAttachment},
};

#[derive(Clone, PartialEq)]
struct Capture {
    source: Option<Proposal>,
    connection_request: u64,
    intent: RemoveAttachment,
    attachment: AttachmentView,
}

fn capture_key(capture: &Capture) -> impl std::hash::Hash + Eq + Clone + use<> {
    (
        capture.intent.key.clone(),
        match capture.intent.slot {
            octarium_domain::session::DraftMode::Prompt => 0_u8,
            octarium_domain::session::DraftMode::Steer => 1,
            octarium_domain::session::DraftMode::FollowUp => 2,
        },
        capture.intent.binding,
        capture.intent.restoration,
        capture.intent.occurrence,
        capture.connection_request,
        capture
            .source
            .as_ref()
            .map(|source| source.request.request_id),
    )
}

pub(super) fn tray(state: Composer, copy: Translations) -> impl IntoElement {
    let notify = use_context::<super::ComposerFeedback>();
    let failures = state.clone();
    let failure_copy = copy;
    let failure_notify = notify.clone();
    let seen = std::cell::RefCell::new(std::collections::HashSet::new());
    // Occurrence-owned transitions, not rendered/translated string equality:
    // resize, locale changes and proposal refreshes never replay a toast.
    effect(move || {
        if let Some(row) = failures.current().get() {
            for attachment in row.composer.attachments.iter().cloned() {
                if let AttachmentContent::Failed(error) = attachment.content
                    && seen
                        .borrow_mut()
                        .insert((row.key.clone(), attachment.occurrence))
                {
                    feedback(&failures, failure_notify.as_ref(), failure_copy, error);
                }
            }
        }
    });
    let rows_state = state.clone();
    let rows = computed(move || {
        let source = rows_state.editor_proposal();
        let connection_request = rows_state.model().with(|model| model.request());
        rows_state
            .current()
            .get()
            .map(|row| {
                row.composer
                    .attachments
                    .iter()
                    .cloned()
                    .map(|attachment| Capture {
                        source: source.clone(),
                        connection_request,
                        intent: RemoveAttachment {
                            key: row.key.clone(),
                            slot: row.composer.slot,
                            binding: row.composer.binding,
                            restoration: row.composer.restoration,
                            occurrence: attachment.occurrence,
                        },
                        attachment,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    when(
        move || !rows.with(Vec::is_empty),
        move || {
            let state = state.clone();
            let notify = notify.clone();
            composer_attachment_tray(each(
                move || rows.get(),
                capture_key,
                move |capture, _| {
                    let captured = capture.get_untracked();
                    let gate = state.clone();
                    let avail = state.clone();
                    let remove = state.clone();
                    let notify = notify.clone();
                    let enabled_capture = captured.clone();
                    let avail_capture = captured.clone();
                    let remove_capture = captured;
                    attachment_tile(
                        copy,
                        move || capture.get().attachment,
                        move || {
                            gate.attachment_remove_disabled()
                                || gate.permission_source() != enabled_capture.source
                                || gate.model().with(|model| {
                                    model.request() != enabled_capture.connection_request
                                })
                        },
                        move || {
                            avail.attachment_remove_unavailable(
                                &avail_capture.source,
                                avail_capture.connection_request,
                            )
                        },
                        move || {
                            let result = remove_capture
                                .source
                                .as_ref()
                                .ok_or_else(|| {
                                    tr(copy, MessageId::ComposerAttachmentSourceUnavailable, &[])
                                })
                                .and_then(|source| {
                                    remove.remove_attachment(source, remove_capture.intent.clone())
                                });
                            if let Err(error) = result {
                                feedback(
                                    &remove,
                                    notify.as_ref(),
                                    copy,
                                    octarium_i18n::message::UiText::message(
                                        MessageId::ComposerAttachmentFailed,
                                    )
                                    .with_arg("reason", UiValue::Text(error)),
                                );
                            }
                        },
                    )
                },
            ))
        },
    )
}

/// Scrolling tray geometry shared by session and workspace draft attachments.
pub fn composer_attachment_tray(children: impl IntoElement) -> impl IntoElement {
    style::quiet_scroll()
        .horizontal()
        .flex_none()
        .w_full()
        .min_w(px(0.0))
        .h(px(dimension::COMPOSER_ATTACHMENT_TILE
            + space::SM
            + dimension::COMPOSER_ATTACHMENT_GAP))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(dimension::DETAIL_GAP))
                .px(px(space::SM))
                .pt(px(space::SM))
                .pb(px(dimension::COMPOSER_ATTACHMENT_GAP))
                .child(children),
        )
}

/// Shared preview tile; the owner decides when and how the attachment is removed.
pub fn composer_attachment_tile(
    copy: Translations,
    attachment: impl Fn() -> AttachmentView + Copy + 'static,
    disabled: impl Fn() -> bool + 'static,
    remove: impl Fn() + 'static,
) -> impl IntoElement {
    attachment_tile(copy, attachment, disabled, || false, remove)
}

fn attachment_tile(
    copy: Translations,
    attachment: impl Fn() -> AttachmentView + Copy + 'static,
    disabled: impl Fn() -> bool + 'static,
    unavailable: impl Fn() -> bool + 'static,
    remove: impl Fn() + 'static,
) -> impl IntoElement {
    let open = signal(false);
    let trigger = element_ref();
    let metadata = computed(move || {
        let attachment = attachment();
        tr(
            copy,
            MessageId::ComposerAttachmentMetadata,
            &[
                ("name", UiValue::Text(attachment.name)),
                ("type", UiValue::Text(attachment.mime_type)),
                ("count", UiValue::Unsigned(attachment.encoded_bytes as u64)),
            ],
        )
    });
    view()
        .group()
        .flex_none()
        .relative()
        .w(px(dimension::COMPOSER_ATTACHMENT_TILE))
        .h(px(dimension::COMPOSER_ATTACHMENT_TILE))
        .test_id("composer-attachment-tile")
        .tooltip(octarium_ui_kit::menu::tooltip(move || metadata.get()))
        .child(
            octarium_ui_kit::button::tile_button(dimension::COMPOSER_ATTACHMENT_TILE)
                .element_ref(&trigger)
                .w_full()
                .h_full()
                .rounded(px(style::shape::SEGMENTED_TRACK))
                .bg(style::wash_surface())
                .border_color(move || {
                    if matches!(attachment().content, AttachmentContent::Failed(_)) {
                        style::tint(style::ColorRole::Danger, 0.45).into()
                    } else {
                        style::line_border()
                    }
                })
                .accessibility_label(move || Some(metadata.get().into()))
                .on_press(move || open.set(true))
                .child(dynamic(move || {
                    let attachment = attachment();
                    if let Some(uri) = attachment.thumbnail {
                        image(uri.to_string())
                            .w_full()
                            .h_full()
                            .object_fit(ResizeMode::Cover)
                            .rounded(px(style::shape::MEDIA))
                            .into_element()
                    } else {
                        view()
                            .w_full()
                            .h_full()
                            .items_center()
                            .justify_center()
                            .child(match attachment.content {
                                AttachmentContent::Loading => {
                                    octarium_ui_kit::surface::spinner(dimension::CONTROL_HEIGHT)
                                        .into_element()
                                }
                                AttachmentContent::Failed(_) => style::icon("triangle-alert")
                                    .w(px(dimension::CONTROL_HEIGHT))
                                    .h(px(dimension::CONTROL_HEIGHT))
                                    .text_color(style::color(style::ColorRole::Danger))
                                    .into_element(),
                                AttachmentContent::Text(_) => style::icon("file-text")
                                    .w(px(dimension::CONTROL_HEIGHT))
                                    .h(px(dimension::CONTROL_HEIGHT))
                                    .text_color(style::color(style::ColorRole::Muted))
                                    .into_element(),
                                AttachmentContent::Image(_) => style::icon("image")
                                    .w(px(dimension::CONTROL_HEIGHT))
                                    .h(px(dimension::CONTROL_HEIGHT))
                                    .text_color(style::color(style::ColorRole::Muted))
                                    .into_element(),
                            })
                            .into_element()
                    }
                })),
        )
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .z_index(1)
                .child(
                    style::attachment_remove()
                        .accessibility_label(move || {
                            Some(
                                tr(
                                    copy,
                                    MessageId::ComposerAttachmentRemove,
                                    &[("name", UiValue::Text(attachment().name))],
                                )
                                .into(),
                            )
                        })
                        .disabled_style(move |s| {
                            s.opacity(move || style::availability_opacity(unavailable(), 1.0))
                        })
                        .disabled(disabled)
                        .on_press(remove),
                ),
        )
        .child(when(
            move || open.get(),
            move || {
                preview(attachment(), copy, move || {
                    open.set(false);
                    trigger.focus();
                })
            },
        ))
}

fn preview(
    attachment: AttachmentView,
    copy: Translations,
    close: impl Fn() + Clone + 'static,
) -> AnyElement {
    if matches!(attachment.content, AttachmentContent::Image(_))
        && let Some(bytes) = attachment.preview
    {
        return octarium_ui_text::image::mount_viewer(
            format!("draft-image-{}", attachment.occurrence),
            octarium_ui_text::image::ImageRequest::new(
                bytes,
                attachment.mime_type,
                attachment.name,
            ),
            move || octarium_ui_text::image::ImageLabels {
                open: tr(copy, MessageId::SessionImageOpen, &[]),
                preview: tr(copy, MessageId::SessionImagePreview, &[]),
                copy: tr(copy, MessageId::SessionImageCopy, &[]),
                close: tr(copy, MessageId::SessionImageClose, &[]),
                loading: tr(copy, MessageId::SessionImageLoading, &[]),
                unavailable: tr(copy, MessageId::SessionImageReadFailed, &[]),
                zoom_in: tr(copy, MessageId::SessionImageZoomIn, &[]),
                zoom_out: tr(copy, MessageId::SessionImageZoomOut, &[]),
                fit: tr(copy, MessageId::SessionImageFit, &[]),
                actual_size: tr(copy, MessageId::SessionImageActualSize, &[]),
                controls_hint: tr(copy, MessageId::SessionImageControlsHint, &[]),
            },
            close,
        );
    }
    let content = match attachment.content {
        AttachmentContent::Image(_) => {
            text(move || tr(copy, MessageId::ComposerAttachmentSourceUnavailable, &[]))
                .text_color(style::color(style::ColorRole::Muted))
                .into_element()
        }
        AttachmentContent::Text(file) => text(file.text.to_string())
            .selectable(true)
            .w_full()
            .text_color(style::color(style::ColorRole::Body))
            .into_element(),
        AttachmentContent::Loading => {
            text(move || tr(copy, MessageId::ComposerAttachmentLoading, &[]))
                .text_color(style::color(style::ColorRole::Muted))
                .into_element()
        }
        AttachmentContent::Failed(_) => style::icon("triangle-alert")
            .text_color(style::color(style::ColorRole::Danger))
            .into_element(),
    };
    let cancel = close.clone();
    octarium_ui_kit::occlusion::modal();
    nsh_base::dialog()
        .close_on_escape(true)
        .label(attachment.name.clone())
        .on_cancel(cancel)
        .on_close({
            let close = close.clone();
            move || close()
        })
        .child(
            view()
                .element_ref(&octarium_ui_kit::occlusion::region(|| true))
                .flex_col()
                .min_w(px(0.0))
                .flex_1()
                .gap(px(space::SM))
                .child(text(attachment.name).modern_type(typography::BODY))
                .child(
                    octarium_ui_kit::button::labeled_button(
                        octarium_ui_kit::button::ButtonTone::Secondary,
                        octarium_ui_kit::button::ButtonSize::Default,
                        "close",
                    )
                    .on_press(close)
                    .child(text(move || {
                        tr(copy, MessageId::ComposerAttachmentClosePreview, &[])
                    })),
                )
                .child(
                    octarium_ui_kit::style::quiet_scroll()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(content),
                ),
        )
        .into_element()
}

pub(super) fn add_button(
    copy: Translations,
    label: MessageId,
    unavailable: Memo<bool>,
) -> nsh_base::ButtonElement {
    octarium_ui_kit::button::with_availability(
        octarium_ui_kit::button::icon_button(
            octarium_ui_kit::button::ButtonTone::Ghost,
            octarium_ui_kit::button::ButtonSize::Dense,
            "paperclip",
        )
        .size(px(dimension::COMPOSER_ACTION))
        .rounded_full()
        .bg(style::wash_surface())
        .hover(|s| {
            s.bg(style::tile_surface())
                .text_color(style::color(style::ColorRole::Text))
        })
        .active(|s| s.bg(style::raised_surface())),
        unavailable,
    )
    .accessibility_label(move || Some(tr(copy, label, &[]).into()))
}

pub(super) fn add(state: Composer, copy: Translations) -> impl IntoElement {
    let busy = signal(false);
    let gate = state.clone();
    let disabled = computed(move || busy.get() || gate.attachment_add_disabled());
    let skin = state.clone();
    let unavailable = computed(move || {
        busy.get() || (skin.attachment_add_disabled() && !skin.ordinary_edit_transient_for_add())
    });
    let notify = use_context::<super::ComposerFeedback>();
    add_button(copy, MessageId::ComposerAttachmentAdd, unavailable)
        .disabled(move || {
            #[cfg(test)]
            super::probes::attachment();
            disabled.get()
        })
        .on_press(move || {
            let Some(source) = state.attachment_add_source() else {
                return;
            };
            let request = state.model().with(|model| model.request());
            let state = state.clone();
            let notify = notify.clone();
            busy.set(true);
            spawn(async move {
                let result = pick_paths(
                    nsh_core::file_dialog::OpenDialog::files()
                        .multiple(true)
                        .button_label(tr(copy, MessageId::ComposerAttachmentAdd, &[])),
                )
                .await;
                let result = match result {
                    Ok(Some(paths)) if state.model().with(|model| model.request()) == request => {
                        state.import_attachments(
                            &source,
                            paths.into_iter().map(AttachmentSource::Path).collect(),
                        )
                    }
                    Ok(None) => Ok(()),
                    Ok(_) => Err(tr(
                        copy,
                        MessageId::ComposerAttachmentSourceUnavailable,
                        &[],
                    )),
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    feedback(
                        &state,
                        notify.as_ref(),
                        copy,
                        octarium_i18n::message::UiText::message(
                            MessageId::ComposerAttachmentFailed,
                        )
                        .with_arg("reason", UiValue::Text(error)),
                    );
                }
                busy.try_set(false);
            });
        })
}

fn feedback(
    state: &Composer,
    notify: Option<&super::ComposerFeedback>,
    copy: Translations,
    error: octarium_i18n::message::UiText,
) {
    if let Some(notify) = notify {
        (notify.0)(error, octarium_ui_kit::design::FeedbackLevel::Error);
    } else {
        // A standalone feature host without the App notification context still
        // reports the failure through its original error owner, never drops it.
        state
            .model()
            .update(|model| model.set_error(copy.with(|i18n| i18n.borrow_mut().render(&error))));
    }
}

pub(super) fn pasted(
    state: &Composer,
    copy: Translations,
    notify: Option<&super::ComposerFeedback>,
    paste: crate::composer::protocol::AttachmentPaste,
) {
    let result = if state.attachment_paste_current(&paste) {
        let proposal = paste.proposal.clone();
        attachment_paste_sources(paste).and_then(|sources| {
            state
                .import_attachments(&proposal, sources)
                .map_err(attachment_error)
        })
    } else {
        Err(octarium_i18n::message::UiText::message(
            MessageId::ComposerAttachmentSourceUnavailable,
        ))
    };
    if let Err(error) = result {
        feedback(state, notify, copy, error);
    }
}

/// Interpret a native clipboard snapshot after its owner has verified the editor proposal.
pub fn attachment_paste_sources(
    paste: crate::composer::protocol::AttachmentPaste,
) -> Result<Vec<AttachmentSource>, octarium_i18n::message::UiText> {
    use crate::composer::protocol::PasteFailure;
    use octarium_i18n::message::UiText;

    if let Some(failure) = paste.failure {
        return Err(UiText::message(match failure {
            PasteFailure::TooLarge => MessageId::ComposerAttachmentFileLimit,
            PasteFailure::Unsupported => MessageId::ComposerAttachmentClipboardUnsupported,
        }));
    }
    if !paste.files.is_empty() {
        return paste
            .files
            .iter()
            .map(|url| {
                clipboard_path(url)
                    .map(AttachmentSource::Path)
                    .map_err(attachment_error)
            })
            .collect();
    }
    paste
        .image
        .map(|image| vec![AttachmentSource::ClipboardImage(image)])
        .ok_or_else(|| UiText::message(MessageId::ComposerAttachmentClipboardEmpty))
}

fn attachment_error(reason: String) -> octarium_i18n::message::UiText {
    octarium_i18n::message::UiText::message(MessageId::ComposerAttachmentFailed)
        .with_arg("reason", UiValue::Text(reason))
}

// Only local absolute file URLs returned by the native clipboard are accepted.
fn clipboard_path(url: &str) -> Result<std::path::PathBuf, String> {
    let path = url
        .strip_prefix("file://localhost/")
        .or_else(|| url.strip_prefix("file:///"))
        .ok_or("Clipboard contains a nonlocal file URL")?;
    let mut decoded = vec![b'/'];
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let a = bytes
                .next()
                .and_then(|b| (b as char).to_digit(16))
                .ok_or("Invalid file URL")?;
            let b = bytes
                .next()
                .and_then(|b| (b as char).to_digit(16))
                .ok_or("Invalid file URL")?;
            (a * 16 + b) as u8
        } else {
            byte
        });
    }
    let path = String::from_utf8(decoded).map_err(|_| "Clipboard file name is not UTF-8")?;
    if path.contains('\0') {
        return Err("Invalid file URL".into());
    }
    Ok(path.into())
}

#[cfg(test)]
mod tests {
    use super::clipboard_path;

    #[test]
    fn clipboard_file_urls_preserve_utf8_and_spaces_but_never_admit_remote_or_malformed_urls() {
        assert_eq!(
            clipboard_path("file:///tmp/my%20%E4%B8%AD.txt").unwrap(),
            std::path::PathBuf::from("/tmp/my 中.txt")
        );
        assert_eq!(
            clipboard_path("file://localhost/tmp/a.txt").unwrap(),
            std::path::PathBuf::from("/tmp/a.txt")
        );
        for url in [
            "https://example.test/a.txt",
            "file://foreign/tmp/a.txt",
            "file:///tmp/%",
            "file:///tmp/%GG",
            "file:///tmp/%ff",
            "file:///tmp/%00",
        ] {
            assert!(clipboard_path(url).is_err(), "{url}");
        }
    }
}
