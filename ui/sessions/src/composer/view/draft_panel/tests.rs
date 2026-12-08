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
                        if props.accessibility.label.as_deref() == Some("Image or text file…") {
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
