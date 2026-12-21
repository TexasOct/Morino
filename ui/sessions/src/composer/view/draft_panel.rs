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
    options_picker: impl IntoElement,
    send_actions: impl IntoElement,
) -> impl IntoElement {
    draft_panel_with_ref(
        panel,
        model_picker,
        thinking_picker,
        options_picker,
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
    options_picker: impl IntoElement,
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
            || {
                if octarium_ui_kit::style::is_mobile_layout() {
                    octarium_ui_kit::style::shape::MOBILE_COMPOSER
                } else {
                    octarium_ui_kit::style::shape::COMPOSER
                }
            },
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
                        .child(thinking_picker)
                        .child(options_picker),
                )
                .child(send_actions),
        )
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        collections::HashSet,
    };

    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Size, element::Root,
    };

    use super::*;
    use crate::composer::{NATIVE_COMPONENT, local_draft::LocalDraftEditor};

    thread_local! {
        static REMOVED: Cell<Option<u64>> = const { Cell::new(None) };
        static ADDED: Cell<usize> = const { Cell::new(0) };
    }

    #[component]
    fn Fixture() -> impl IntoElement {
        let attachment = WorkspaceDraftAttachment::TextFile {
            name: "same.txt".into(),
            text: "same payload".into(),
        };
        let attachments = signal(vec![
            DraftAttachment {
                occurrence: 7,
                attachment: attachment.clone(),
            },
            DraftAttachment {
                occurrence: 19,
                attachment,
            },
        ]);
        let editor = LocalDraftEditor::new("unsent".into(), "Draft");
        let copy = signal_with(
            Rc::new(RefCell::new(octarium_i18n::I18n::new(
                octarium_domain::settings::locale::SupportedLocale::EnUs,
            ))),
            SignalEquals::Never,
        );
        draft_panel(
            DraftComposerPanel {
                source: editor.source(|_| {}, |_| {}, |_| {}, |_| {}, || {}),
                measurement: editor.measurement(),
                options: ComposerOptions {
                    ui_font_family: computed(|| None),
                    focus: None,
                },
                copy: copy.read_only(),
                attachments: attachments.read_only(),
                image_label: "Image".into(),
                add_attachment: Rc::new(|| ADDED.set(ADDED.get() + 1)),
                add_attachment_disabled: computed(|| false),
                remove_attachment: Rc::new(move |id| {
                    REMOVED.set(Some(id));
                    attachments.update(|rows| rows.retain(|row| row.occurrence != id));
                }),
            },
            view(),
            view(),
            view(),
            view(),
        )
    }

    #[derive(Default)]
    struct Mounted {
        editors: Vec<NodeId>,
        tiles: HashSet<NodeId>,
        remove_buttons: HashSet<NodeId>,
        add_button: Option<NodeId>,
    }
    impl Mounted {
        fn settle(&mut self, core: &mut Core<ApproxTextEngine>) {
            for _ in 0..16 {
                let Some(batch) = core.commit() else { continue };
                for item in batch.items {
                    match item {
                        MountItem::Component { id, name } if name.as_ref() == NATIVE_COMPONENT => {
                            self.editors.push(id)
                        }
                        MountItem::ViewProps { id, props } => {
                            if props.accessibility.label.as_deref() == Some("Image or text file…")
                            {
                                self.add_button = Some(id);
                            }
                            if props.test_id.as_deref() == Some("composer-attachment-tile") {
                                self.tiles.insert(id);
                            }
                            if props
                                .accessibility
                                .label
                                .as_deref()
                                .is_some_and(|s| s.starts_with("Remove") && s.contains("same.txt"))
                            {
                                self.remove_buttons.insert(id);
                            }
                        }
                        MountItem::Delete { id } => {
                            self.tiles.remove(&id);
                            self.remove_buttons.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    #[test]
    fn removing_one_of_two_equal_attachments_keeps_the_other_tile_and_native_editor() {
        REMOVED.set(None);
        ADDED.set(0);
        let size = Size::new(Points(640.0), Points(420.0));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(nsh_core::element::Environment {
            window: size,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut mounted = Mounted::default();
        mounted.settle(&mut core);
        assert_eq!(mounted.editors.len(), 1);
        let editor = mounted.editors[0];
        assert_eq!(mounted.tiles.len(), 2);
        assert_eq!(mounted.remove_buttons.len(), 2);
        assert!(core.component_event(
            mounted.add_button.unwrap(),
            EventKind::Press,
            &EventPayload::None
        ));
        assert_eq!(ADDED.get(), 1);
        let x = |id: &NodeId| core.measure(*id).unwrap().page.x.0;
        let first_tile = *mounted
            .tiles
            .iter()
            .min_by(|a, b| x(a).total_cmp(&x(b)))
            .unwrap();
        let second_remove = *mounted
            .remove_buttons
            .iter()
            .max_by(|a, b| x(a).total_cmp(&x(b)))
            .unwrap();
        assert!(core.component_event(second_remove, EventKind::Press, &EventPayload::None));
        mounted.settle(&mut core);
        assert_eq!(REMOVED.get(), Some(19));
        assert_eq!(mounted.tiles, HashSet::from([first_tile]));
        assert_eq!(mounted.editors, [editor]);
        assert!(core.measure(editor).is_some());
    }
}
