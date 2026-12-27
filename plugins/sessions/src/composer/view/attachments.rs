//! Native acquisition and source-fenced pending attachment previews.
use std::{cell::RefCell, collections::HashSet, hash::Hash, path::PathBuf};

use morino_domain::session::DraftMode;
use morino_plugin_sdk::i18n::message::{MessageId, UiText, UiValue};
use morino_ui_kit::{
    self as ui_kit,
    button::{ButtonSize, ButtonTone},
    design::FeedbackLevel,
    style::{
        self, ModernStyled, dimension,
        shape::{MEDIA, MOBILE_MEDIA, SEGMENTED_TRACK},
        space, typography,
    },
};
use morino_ui_text::image::{ImageLabels, ImageRequest};
use nsh_base::ButtonElement;
use nsh_core::prelude::*;

use super::{ComposerFeedback, Translations, tr};
use crate::{
    composer::{binding::Proposal, protocol::AttachmentPaste, state::Composer},
    controller::{AttachmentContent, AttachmentSource, AttachmentView, RemoveAttachment},
    style::dimension::{COMPOSER_ATTACHMENT_GAP, COMPOSER_ATTACHMENT_TILE},
};

#[derive(Clone, PartialEq)]
struct Capture {
    source: Option<Proposal>,
    connection_request: u64,
    intent: RemoveAttachment,
    attachment: AttachmentView,
}

fn capture_key(capture: &Capture) -> impl Hash + Eq + Clone + use<> {
    (
        capture.intent.key.clone(),
        match capture.intent.slot {
            DraftMode::Prompt => 0_u8,
            DraftMode::Steer => 1,
            DraftMode::FollowUp => 2,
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
    let notify = use_context::<ComposerFeedback>();
    let failures = state.clone();
    let failure_copy = copy;
    let failure_notify = notify.clone();
    let seen = RefCell::new(HashSet::new());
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
                                    tr(copy, crate::i18n::SessionsMessage::ComposerAttachmentSourceUnavailable, &[])
                                })
                                .and_then(|source| {
                                    remove.remove_attachment(source, remove_capture.intent.clone())
                                });
                            if let Err(error) = result {
                                feedback(
                                    &remove,
                                    notify.as_ref(),
                                    copy,
                                    UiText::from_ref(
                                        crate::i18n::SessionsMessage::ComposerAttachmentFailed,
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
        .h(px(COMPOSER_ATTACHMENT_TILE
            + space::SM
            + COMPOSER_ATTACHMENT_GAP))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(dimension::DETAIL_GAP))
                .px(px(space::SM))
                .pt(px(space::SM))
                .pb(px(COMPOSER_ATTACHMENT_GAP))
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
            crate::i18n::SessionsMessage::ComposerAttachmentMetadata,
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
        .w(px(COMPOSER_ATTACHMENT_TILE))
        .h(px(COMPOSER_ATTACHMENT_TILE))
        .test_id("composer-attachment-tile")
        .tooltip(ui_kit::menu::tooltip(move || metadata.get()))
        .child(
            ui_kit::button::tile_button(COMPOSER_ATTACHMENT_TILE)
                .element_ref(&trigger)
                .w_full()
                .h_full()
                .adaptive_rounded(SEGMENTED_TRACK, MOBILE_MEDIA)
                .bg(style::wash_surface())
                .style_when(
                    move || matches!(attachment().content, AttachmentContent::Failed(_)),
                    |s| s.bg(style::color(style::ColorRole::DangerWash)),
                )
                .accessibility_label(move || Some(metadata.get().into()))
                .on_press(move || open.set(true))
                .child(dynamic(move || {
                    let attachment = attachment();
                    if let Some(uri) = attachment.thumbnail {
                        image(uri.to_string())
                            .w_full()
                            .h_full()
                            .object_fit(ResizeMode::Cover)
                            .rounded(px(MEDIA))
                            .into_element()
                    } else {
                        view()
                            .w_full()
                            .h_full()
                            .items_center()
                            .justify_center()
                            .child(match attachment.content {
                                AttachmentContent::Loading => {
                                    ui_kit::surface::spinner(dimension::CONTROL_HEIGHT)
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
                    crate::style::attachment_remove()
                        .accessibility_label(move || {
                            Some(
                                tr(
                                    copy,
                                    crate::i18n::SessionsMessage::ComposerAttachmentRemove,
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
        return morino_ui_text::image::mount_viewer(
            format!("draft-image-{}", attachment.occurrence),
            ImageRequest::new(bytes, attachment.mime_type, attachment.name),
            move || ImageLabels {
                open: tr(copy, MessageId::MediaImageOpen, &[]),
                preview: tr(copy, MessageId::MediaImagePreview, &[]),
                copy: tr(copy, MessageId::MediaImageCopy, &[]),
                close: tr(copy, MessageId::MediaImageClose, &[]),
                loading: tr(copy, MessageId::MediaImageLoading, &[]),
                unavailable: tr(copy, MessageId::MediaImageReadFailed, &[]),
                zoom_in: tr(copy, MessageId::MediaImageZoomIn, &[]),
                zoom_out: tr(copy, MessageId::MediaImageZoomOut, &[]),
                fit: tr(copy, MessageId::MediaImageFit, &[]),
                actual_size: tr(copy, MessageId::MediaImageActualSize, &[]),
                controls_hint: tr(copy, MessageId::MediaImageControlsHint, &[]),
            },
            close,
        );
    }
    let content = match attachment.content {
        AttachmentContent::Image(_) => text(move || {
            tr(
                copy,
                crate::i18n::SessionsMessage::ComposerAttachmentSourceUnavailable,
                &[],
            )
        })
        .text_color(style::color(style::ColorRole::Muted))
        .into_element(),
        AttachmentContent::Text(file) => text(file.text.to_string())
            .selectable(true)
            .w_full()
            .text_color(style::color(style::ColorRole::Body))
            .into_element(),
        AttachmentContent::Loading => text(move || {
            tr(
                copy,
                crate::i18n::SessionsMessage::ComposerAttachmentLoading,
                &[],
            )
        })
        .text_color(style::color(style::ColorRole::Muted))
        .into_element(),
        AttachmentContent::Failed(_) => style::icon("triangle-alert")
            .text_color(style::color(style::ColorRole::Danger))
            .into_element(),
    };
    let cancel = close.clone();
    ui_kit::occlusion::modal();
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
                .element_ref(&ui_kit::occlusion::region(|| true))
                .flex_col()
                .min_w(px(0.0))
                .flex_1()
                .gap(px(space::SM))
                .child(text(attachment.name).modern_type(typography::BODY))
                .child(
                    ui_kit::button::labeled_button(
                        ButtonTone::Secondary,
                        ButtonSize::Default,
                        "close",
                    )
                    .on_press(close)
                    .child(text(move || {
                        tr(
                            copy,
                            crate::i18n::SessionsMessage::ComposerAttachmentClosePreview,
                            &[],
                        )
                    })),
                )
                .child(
                    ui_kit::style::quiet_scroll()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(content),
                ),
        )
        .into_element()
}

pub(super) fn add_button(
    copy: Translations,
    label: crate::i18n::SessionsMessage,
    unavailable: Memo<bool>,
) -> ButtonElement {
    ui_kit::button::with_availability(crate::style::composer_attach_action(), unavailable)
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
    let notify = use_context::<ComposerFeedback>();
    add_button(
        copy,
        crate::i18n::SessionsMessage::ComposerAttachmentAdd,
        unavailable,
    )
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
            let result = file_dialog()
                .button_label(tr(
                    copy,
                    crate::i18n::SessionsMessage::ComposerAttachmentAdd,
                    &[],
                ))
                .open_files()
                .await;
            let result = match result {
                Ok(paths)
                    if !paths.is_empty()
                        && state.model().with(|model| model.request()) == request =>
                {
                    state.import_attachments(
                        &source,
                        paths.into_iter().map(AttachmentSource::Path).collect(),
                    )
                }
                Ok(paths)
                    if paths.is_empty()
                        && state.model().with(|model| model.request()) == request =>
                {
                    Ok(())
                }
                Ok(_) => Err(tr(
                    copy,
                    crate::i18n::SessionsMessage::ComposerAttachmentSourceUnavailable,
                    &[],
                )),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                feedback(
                    &state,
                    notify.as_ref(),
                    copy,
                    UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentFailed)
                        .with_arg("reason", UiValue::Text(error)),
                );
            }
            busy.try_set(false);
        });
    })
}

fn feedback(
    state: &Composer,
    notify: Option<&ComposerFeedback>,
    copy: Translations,
    error: UiText,
) {
    if let Some(notify) = notify {
        (notify.0)(error, FeedbackLevel::Error);
    } else {
        // A standalone feature host without the App notification context still
        // reports the failure through its original error owner, never drops it.
        let message = copy.with(|i18n| i18n.borrow_mut().render(&error));
        untracked(|| state.model().update(|model| model.set_error(message)));
    }
}

pub(super) fn pasted(
    state: &Composer,
    copy: Translations,
    notify: Option<&ComposerFeedback>,
    paste: AttachmentPaste,
) {
    let result = if state.attachment_paste_current(&paste) {
        let proposal = paste.proposal.clone();
        attachment_paste_sources(paste).and_then(|sources| {
            state
                .import_attachments(&proposal, sources)
                .map_err(attachment_error)
        })
    } else {
        Err(UiText::from_ref(
            crate::i18n::SessionsMessage::ComposerAttachmentSourceUnavailable,
        ))
    };
    if let Err(error) = result {
        feedback(state, notify, copy, error);
    }
}

/// Interpret a native clipboard snapshot after its owner has verified the editor proposal.
pub fn attachment_paste_sources(paste: AttachmentPaste) -> Result<Vec<AttachmentSource>, UiText> {
    use crate::composer::protocol::PasteFailure;

    if let Some(failure) = paste.failure {
        return Err(UiText::from_ref(match failure {
            PasteFailure::TooLarge => crate::i18n::SessionsMessage::ComposerAttachmentFileLimit,
            PasteFailure::Unsupported => {
                crate::i18n::SessionsMessage::ComposerAttachmentClipboardUnsupported
            }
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
        .ok_or_else(|| {
            UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentClipboardEmpty)
        })
}

fn attachment_error(reason: String) -> UiText {
    UiText::from_ref(crate::i18n::SessionsMessage::ComposerAttachmentFailed)
        .with_arg("reason", UiValue::Text(reason))
}

// Only local absolute file URLs returned by the native clipboard are accepted.
fn clipboard_path(url: &str) -> Result<PathBuf, String> {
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
