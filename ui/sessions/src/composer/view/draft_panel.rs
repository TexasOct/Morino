//! Local draft editing surface. The caller supplies settings controls and Send;
//! neither persistence nor a live session is needed to mount the editor.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::workspace::drafts::WorkspaceDraftAttachment;
use octarium_ui_kit::design::breakpoint::SHORT_HEIGHT;

use super::{
    ComposerOptions, SourceEditor, Translations, composer_attachment_tile,
    composer_attachment_tray, composer_picker_group, composer_surface, composer_textarea_height,
    composer_toolbar, source_editor::source_editor_with_ref,
};
use crate::{composer::protocol::EditorMeasure, controller::AttachmentView};
use octarium_ui_kit::viewport;

#[cfg(test)]
mod tests;

/// Equal payloads may appear more than once. The occurrence, not the payload,
/// identifies a tile for its entire mounted lifetime.
#[derive(Clone, PartialEq, Eq)]
pub struct DraftAttachment {
    pub occurrence: u64,
    pub attachment: WorkspaceDraftAttachment,
}

pub struct DraftComposerPanel {
    pub source: SourceEditor,
    pub measurement: ReadSignal<Option<EditorMeasure>>,
    pub options: ComposerOptions,
    pub copy: Translations,
    pub attachments: ReadSignal<Vec<DraftAttachment>>,
    pub image_label: String,
    pub remove_attachment: Rc<dyn Fn(u64)>,
    pub add_attachment: Rc<dyn Fn()>,
    pub add_attachment_disabled: Memo<bool>,
}

/// Mount the source editor once; changing attachments only rebuilds keyed tiles.
pub fn draft_panel(
    panel: DraftComposerPanel,
    model_picker: impl IntoElement,
    thinking_picker: impl IntoElement,
    send_actions: impl IntoElement,
) -> impl IntoElement {
    draft_panel_with_ref(
        panel,
        model_picker,
        thinking_picker,
        send_actions,
        element_ref(),
    )
}

/// Mount the local draft panel with a caller-owned editor element handle so
/// Send can commit active IME composition before creating the workspace.
pub fn draft_panel_with_ref(
    panel: DraftComposerPanel,
    model_picker: impl IntoElement,
    thinking_picker: impl IntoElement,
    send_actions: impl IntoElement,
    editor_ref: ElementRef,
) -> impl IntoElement {
    let DraftComposerPanel {
        source,
        measurement,
        options,
        copy,
        attachments,
        image_label,
        remove_attachment,
        add_attachment,
        add_attachment_disabled,
    } = panel;
    let attachment_height = signal(0.0_f32);
    let toolbar_extra = signal(0.0_f32);
    let editor_height = computed(move || {
        // A host that draws the app in a window of its own reports that window
        // instead of the app's; a report that cannot hold the composer must not
        // shorten it.
        let height = viewport::room(
            viewport::size().height.0,
            0.0,
            octarium_ui_kit::style::dimension::VIEWPORT_BOUNDING_FLOOR,
        );
        composer_textarea_height(
            measurement.get(),
            height,
            height.is_some_and(|height| height < SHORT_HEIGHT),
            attachment_height.get() + toolbar_extra.get(),
        )
    });
    let card_ref = element_ref();
    composer_surface()
        .element_ref(&card_ref)
        .child(
            view()
                .flex_col()
                .flex_none()
                .min_w(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| {
                    let height = bounds.size.height.0;
                    if height.is_finite()
                        && height >= 0.0
                        && attachment_height.get_untracked() != height
                    {
                        attachment_height.set(height);
                    }
                })
                .child(when(
                    move || !attachments.with(Vec::is_empty),
                    move || {
                        let image_label = image_label.clone();
                        let remove = remove_attachment.clone();
                        composer_attachment_tray(each(
                            move || attachments.get(),
                            |entry| entry.occurrence,
                            move |entry, _| {
                                let entry = entry.get_untracked();
                                let occurrence = entry.occurrence;
                                let attachment = stored(AttachmentView::from_workspace_draft(
                                    occurrence,
                                    &entry.attachment,
                                    &image_label,
                                ));
                                let remove = remove.clone();
                                composer_attachment_tile(
                                    copy,
                                    move || attachment.with(|item| item.clone()),
                                    || false,
                                    move || remove(occurrence),
                                )
                            },
                        ))
                    },
                )),
        )
        .child(octarium_ui_kit::native::clip_scope(
            card_ref,
            || octarium_ui_kit::style::shape::COMPOSER,
            move || {
                source_editor_with_ref(
                    source.clone(),
                    editor_height,
                    options.clone(),
                    "workspace-draft-editor",
                    editor_ref,
                    super::source_editor::editor_placeholder(copy, || false),
                )
                .into_element()
            },
        ))
        .child(
            composer_toolbar()
                .on_layout(move |bounds: &Bounds<Points>| {
                    toolbar_extra.set(super::layout::toolbar_extra(bounds))
                })
                .child(
                    super::attachments::add_button(
                        copy,
                        octarium_i18n::message::MessageId::ComposerAttachmentAdd,
                        add_attachment_disabled,
                    )
                    .disabled(move || add_attachment_disabled.get())
                    .on_press(move || add_attachment()),
                )
                .child(
                    composer_picker_group()
                        .child(model_picker)
                        .child(thinking_picker),
                )
                .child(send_actions),
        )
}
