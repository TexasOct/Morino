//! Production user-media flow, including source identity and literal framing.
use nsh_core::{
    ApproxTextEngine, Core, MountItem, NodeId, Points, ViewStyle, clipboard::ClipboardBackend as _,
    element::Root,
};

use super::*;

fn image_section(
    base: &TranscriptRow,
    slot: usize,
    label: &str,
    prepared: crate::content::PreparedImage,
) -> Section {
    let mut section = base.sections[0].clone();
    section.key.3 = slot;
    section.label = label.into();
    section.text = format!("original media {slot}").into();
    section.image = Some(prepared);
    section
}
fn fixture() -> TranscriptRow {
    let mut source = row(2200, 1, "before media");
    let prepared = crate::content::Content::blocks(
        &[crate::domain::session::message::ContentBlock::Image {
            mime_type: Some("image/png".into()),
            data: Some("bm90IGEgcG5n".into()),
        }],
        false,
    )
    .remove(0)
    .image
    .unwrap();
    let mut sections = vec![source.sections[0].clone()];
    for slot in 1..=5 {
        // Equal bytes (even the SAME Arc) are separate real source occurrences.
        sections.push(image_section(
            &source,
            slot,
            &format!("media-{slot}"),
            prepared.clone(),
        ));
    }
    let mut prose = source.sections[0].clone();
    prose.key.3 = 6;
    prose.text = "prose interrupts media".into();
    sections.push(prose);
    sections.push(image_section(&source, 7, "media-7", prepared.clone()));
    sections.push(image_section(&source, 8, "media-8", prepared));
    source.sections = sections;
    source
}

#[derive(Clone, PartialEq, Props)]
struct MediaProps {
    count: usize,
}

#[component]
fn Media(props: MediaProps, _: Scope<NoEvent>) -> impl IntoElement {
    let mut source = fixture();
    let mut remaining = props.count;
    source.sections.retain(|section| {
        if section.image.is_none() {
            return true;
        }
        if remaining == 0 {
            return false;
        }
        remaining -= 1;
        true
    });
    let source = signal(source);
    let current = computed(move || vec![source.get()]);
    let copy = signal_with(
        std::rc::Rc::new(std::cell::RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view()
        .w_full()
        .flex_col()
        .child(
            nsh_base::button()
                .accessibility_label(Some("remove first and boundary".into()))
                .on_press(move || {
                    source.update(|s| s.sections.retain(|s| s.key.3 != 1 && s.key.3 != 6))
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("replace second bytes".into()))
                .on_press(move || {
                    source.update(|s| {
                        let replacement = fixture().sections[2].image.clone();
                        s.sections.iter_mut().find(|s| s.key.3 == 2).unwrap().image = replacement;
                    })
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("replace third label".into()))
                .on_press(move || {
                    source.update(|s| {
                        s.sections.iter_mut().find(|s| s.key.3 == 3).unwrap().label =
                            "renamed".into()
                    })
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("replace fourth MIME".into()))
                .on_press(move || {
                    source.update(|s| {
                        s.sections.iter_mut().find(|s| s.key.3 == 4).unwrap().image =
                            crate::content::Content::blocks(
                                &[crate::domain::session::message::ContentBlock::Image {
                                    mime_type: Some("image/jpeg".into()),
                                    data: Some("bm90IGEgcG5n".into()),
                                }],
                                false,
                            )
                            .remove(0)
                            .image;
                    })
                }),
        )
        .child(message_row(
            source.read_only(),
            signal(HashMap::new()),
            current,
            RowStyle::Session,
            copy.read_only(),
        ))
}

#[derive(Default)]
struct Mounted {
    images: HashMap<NodeId, nsh_core::ImageSource>,
    ids: HashMap<String, NodeId>,
    frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    styles: HashMap<NodeId, ViewStyle>,
    parents: HashMap<NodeId, NodeId>,
    labels: HashMap<NodeId, String>,
    texts: HashMap<NodeId, String>,
    focusable: HashMap<NodeId, bool>,
    events: HashMap<NodeId, nsh_core::EventMask>,
}
impl Mounted {
    fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Image {
                        id,
                        source: Some(source),
                        ..
                    } => {
                        self.images.insert(id, source);
                    }
                    MountItem::Frame { id, frame } => {
                        self.frames.insert(id, frame);
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::ViewProps { id, props } => {
                        self.ids.retain(|_, node| *node != id);
                        if let Some(name) = props.test_id.as_deref() {
                            self.ids.insert(name.to_owned(), id);
                        }
                        self.focusable.insert(id, props.focus_stop(true));
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(id, label.to_string());
                        }
                    }
                    MountItem::AccessibilityLabel {
                        id,
                        label: Some(label),
                    } => {
                        self.labels.insert(id, label.to_string());
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, text.text.to_string());
                    }
                    MountItem::Events { id, events } => {
                        self.events.insert(id, events);
                    }
                    MountItem::Delete { id } => {
                        self.images.remove(&id);
                        self.ids.retain(|_, node| *node != id);
                        self.frames.remove(&id);
                        self.styles.remove(&id);
                        self.parents.remove(&id);
                        self.labels.remove(&id);
                        self.texts.remove(&id);
                        self.events.remove(&id);
                    }
                    _ => {}
                }
            }
        }
    }
    fn labeled(&self, label: &str) -> NodeId {
        *self
            .labels
            .iter()
            .find(|(_, l)| l.as_str() == label)
            .unwrap()
            .0
    }
    fn media(&self, name: &str) -> NodeId {
        *self
            .labels
            .iter()
            .find(|(_, l)| l.contains(&format!(" · {name} · ")))
            .unwrap()
            .0
    }
    fn user_bubble(&self) -> Option<NodeId> {
        let [_, r, g, b] = octarium_ui_theme::design::color(ColorRole::UserMessage)
            .light
            .to_be_bytes();
        let color = nsh_core::Color::rgba(
            r,
            g,
            b,
            (octarium_ui_theme::design::opacity(ColorRole::UserMessage)[0] * 255.0).round() as u8,
        );
        self.styles
            .iter()
            .find_map(|(&id, style)| (style.background_color == color).then_some(id))
    }
    fn is_inside(&self, mut id: NodeId, ancestor: NodeId) -> bool {
        while let Some(&parent) = self.parents.get(&id) {
            if parent == ancestor {
                return true;
            }
            id = parent;
        }
        false
    }
    fn origin(&self, mut id: NodeId) -> (f32, f32) {
        let mut at = (0.0, 0.0);
        while let Some(frame) = self.frames.get(&id) {
            at.0 += frame.origin.x.0;
            at.1 += frame.origin.y.0;
            let Some(parent) = self.parents.get(&id) else {
                break;
            };
            id = *parent;
        }
        at
    }
    fn text(&self, value: &str) -> NodeId {
        *self
            .texts
            .iter()
            .find(|(_, t)| t.as_str() == value)
            .unwrap()
            .0
    }
    fn press(&mut self, core: &mut Core<ApproxTextEngine>, label: &str) {
        assert!(core.component_event(
            self.labeled(label),
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        self.collect(core);
    }
}
fn mount(width: f32, count: usize) -> (Core<ApproxTextEngine>, Mounted) {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(width), Points(1800.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<Media>(move || MediaProps { count }));
    let mut mounted = Mounted::default();
    mounted.collect(&mut core);
    (core, mounted)
}
#[test]
fn small_media_wraps_above_the_bubble_without_replacing_focus_targets() {
    let (mut core, mut mounted) = mount(320.0, 3);
    let tiles = [1, 2, 3].map(|i| mounted.media(&format!("media-{i}")));
    let bubble = mounted.user_bubble().expect("text bubble");
    assert!(mounted.is_inside(mounted.text("prose interrupts media"), bubble));
    let (bubble_x, bubble_y) = mounted.origin(bubble);
    let right = bubble_x + mounted.frames[&bubble].size.width.0;
    let size = dimension::TRANSCRIPT_MEDIA_TILE;
    let step = size + dimension::DETAIL_GAP;
    for (column, tile) in tiles.into_iter().enumerate() {
        let frame = mounted.frames[&tile];
        assert_eq!((frame.size.width.0, frame.size.height.0), (size, size));
        assert_eq!(
            mounted.origin(tile),
            (
                right - size - step * (2 - column) as f32,
                bubble_y - size - space::SM
            )
        );
        assert!(mounted.focusable[&tile]);
        assert!(!mounted.is_inside(tile, bubble));
    }
    core.set_viewport(nsh_core::Size::new(Points(390.0), Points(1800.0)));
    mounted.collect(&mut core);
    assert_eq!(mounted.media("media-2"), tiles[1]);
    core.set_viewport(nsh_core::Size::new(Points(180.0), Points(1800.0)));
    mounted.collect(&mut core);
    let mut events = Vec::new();
    core.take_events(&mut events);
    for event in events {
        match event {
            nsh_core::element::JsEvent::LayoutListener {
                host,
                id,
                listener,
                frame,
            } => {
                core.component_layout(host, id, &listener, frame);
            }
            nsh_core::element::JsEvent::Event(id, kind, payload) => {
                core.component_event(id, kind, &payload);
            }
            _ => {}
        }
    }
    mounted.collect(&mut core);
    let bubble = mounted.user_bubble().expect("text bubble");
    let (x, y) = mounted.origin(bubble);
    let right = x + mounted.frames[&bubble].size.width.0;
    let mut rows = Vec::new();
    for (i, tile) in tiles.into_iter().enumerate() {
        assert_eq!(mounted.media(&format!("media-{}", i + 1)), tile);
        assert!(mounted.focusable[&tile]);
        let (tile_x, tile_y) = mounted.origin(tile);
        let frame = mounted.frames[&tile];
        assert!(tile_x >= 0.0 && tile_x + frame.size.width.0 <= right + 0.5);
        assert!(tile_y + frame.size.height.0 <= y);
        rows.push(tile_y);
    }
    assert!(
        rows[2] > rows[0],
        "a narrow strip wraps rather than swapping targets"
    );
}

#[test]
fn attachment_stack_opens_all_occurrences_and_selects_a_viewer() {
    let (mut core, mut mounted) = mount(760.0, 7);
    assert!(!mounted.labels.values().any(|label| label == "media-8"));
    let stack = mounted.labeled("Browse 7 images");
    let bubble = mounted.user_bubble().unwrap();
    assert_eq!(
        mounted.origin(stack).1 + dimension::TRANSCRIPT_MEDIA_TILE + space::SM,
        mounted.origin(bubble).1
    );
    mounted.press(&mut core, "Browse 7 images");
    for slot in [1, 2, 3, 4, 5, 7, 8] {
        assert!(mounted.focusable[&mounted.labeled(&format!("media-{slot}"))]);
    }
    mounted.press(&mut core, "media-8");
    assert!(
        mounted.texts.values().any(|text| text == "media-8"),
        "last item opens its viewer"
    );
}

#[test]
fn duplicate_removal_boundary_change_and_request_replacement_have_exact_owners() {
    let (mut core, mut m) = mount(320.0, 7);
    m.press(&mut core, "Browse 7 images");
    let first = m.labeled("media-1");
    let second = m.labeled("media-2");
    let third = m.labeled("media-3");
    let seventh = m.labeled("media-7");
    assert_ne!(first, second);
    m.press(&mut core, "remove first and boundary");
    assert!(!m.frames.contains_key(&first));
    assert_eq!(m.labeled("media-2"), second);
    assert_eq!(
        m.labeled("media-7"),
        seventh,
        "removing prose must not reparent a surviving image"
    );
    m.press(&mut core, "replace second bytes");
    assert_ne!(m.labeled("media-2"), second);
    assert!(!m.frames.contains_key(&second));
    assert_eq!(m.labeled("media-3"), third);
    m.press(&mut core, "replace third label");
    assert_ne!(m.labeled("renamed"), third);
    assert!(!m.frames.contains_key(&third));
    let fourth = m.labeled("media-4");
    m.press(&mut core, "replace fourth MIME");
    assert_ne!(m.labeled("media-4"), fourth);
    assert!(!m.frames.contains_key(&fourth));
    assert_eq!(m.labeled("media-7"), seventh);
}

#[derive(Clone, PartialEq, Props)]
struct FileAttachmentsProps {
    caption: String,
    count: usize,
}

#[component]
fn FileAttachments(props: FileAttachmentsProps, _: Scope<NoEvent>) -> impl IntoElement {
    use octarium_domain::session::{
        PromptFile, message::ContentBlock, prompt::prompt_delivery_text,
    };

    let files = (0..props.count)
        .map(|i| PromptFile {
            name: format!("notes-{i}.txt"),
            text: format!("frozen file content {i}").into(),
        })
        .collect::<Vec<_>>();
    let delivery = prompt_delivery_text(&props.caption, &files);
    let blocks = [
        ContentBlock::Text(format!(
            "{}\n\n[Image: original 3742x352, displayed at 2000x188. Multiply coordinates by 1.87 to map to original image.]",
            delivery.trim()
        )),
        ContentBlock::Image {
            mime_type: Some("image/png".into()),
            data: Some("bm90IGEgcG5n".into()),
        },
    ];
    let mut groups = ActivityGroups::default();
    groups.rows.push(DisplayRow {
        sent_at: None,
        key: DisplayKey(1),
        sources: Vec::new(),
        body: DisplayBody::Prose {
            role: MessageRole::User,
            blocks: crate::skill::user_prose_blocks(&blocks, None),
        },
    });
    let source = signal(
        rows::project(2203, &groups, &SessionLocale::new(Default::default()), None).remove(0),
    );
    let current = computed(move || vec![source.get()]);
    let copy = signal_with(
        std::rc::Rc::new(std::cell::RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    message_row(
        source.read_only(),
        signal(HashMap::new()),
        current,
        RowStyle::Session,
        copy.read_only(),
    )
}

#[test]
fn file_snapshots_only_render_after_opening_the_inline_tile_or_mixed_stack() {
    for (caption, count) in [("read the attachment", 1), ("", 5)] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(760.0), Points(800.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<FileAttachments>(move || {
            FileAttachmentsProps {
                caption: caption.into(),
                count,
            }
        }));
        let mut mounted = Mounted::default();
        mounted.collect(&mut core);
        assert_eq!(mounted.user_bubble().is_some(), !caption.is_empty());
        assert!(!mounted.texts.values().any(|value| {
            value.contains("frozen file content")
                || value.contains("Octarium v1 JSON")
                || value.contains("[Image: original")
        }));
        if count == 1 {
            let tile = mounted.labeled("Preview file: notes-0.txt");
            let bubble = mounted.user_bubble().unwrap();
            assert!(!mounted.is_inside(tile, bubble));
            assert_eq!(
                mounted.origin(tile).1 + dimension::TRANSCRIPT_MEDIA_TILE + space::SM,
                mounted.origin(bubble).1
            );
            mounted.press(&mut core, "Preview file: notes-0.txt");
        } else {
            mounted.press(&mut core, "Browse 6 attachments");
            for i in 0..count {
                assert!(mounted.focusable[&mounted.labeled(&format!("notes-{i}.txt"))]);
            }
            mounted.labeled("Image preview");
            mounted.press(&mut core, "notes-0.txt");
        }
        mounted.text("frozen file content 0");
        assert!(
            !mounted
                .texts
                .values()
                .any(|value| value == "frozen file content 1")
        );
    }
}

#[component]
fn LiteralMarker() -> impl IntoElement {
    let source = signal(row(
        2201,
        1,
        "Attached UTF-8 files (JSON):\n[{\"name\":\"secret.txt\",\"text\":\"do not infer\"}]",
    ));
    let current = computed(move || vec![source.get()]);
    let copy = signal_with(
        std::rc::Rc::new(std::cell::RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    message_row(
        source.read_only(),
        signal(HashMap::new()),
        current,
        RowStyle::Session,
        copy.read_only(),
    )
}
#[test]
fn untrusted_file_marker_is_literal_selectable_source_not_attachment_provenance() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(320.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    let clipboard = std::sync::Arc::new(nsh_core::clipboard::MemoryClipboard::default());
    core.set_clipboard(Some(clipboard.clone()));
    core.mount_root(&Root::new::<LiteralMarker>(|| ()));
    let mut m = Mounted::default();
    m.collect(&mut core);
    assert!(m.texts.values().any(|text| text
        == "Attached UTF-8 files (JSON):\n[{\"name\":\"secret.txt\",\"text\":\"do not infer\"}]"));
    assert!(!m.labels.values().any(|label| label.contains("Open image")));
    let source = row(
        2201,
        1,
        "Attached UTF-8 files (JSON):\n[{\"name\":\"secret.txt\",\"text\":\"do not infer\"}]",
    );
    let label = I18n::new(Default::default()).tr(MessageId::SubagentsCopy, &[]);
    m.press(&mut core, &label);
    assert_eq!(
        clipboard.text().as_deref(),
        Some(source.sections[0].text.as_ref())
    );
    assert!(copy_source_is_current(
        std::slice::from_ref(&source),
        source.sections[0].key,
        &source.sections[0].text
    ));
}

#[test]
fn canonical_image_prose_projection_keeps_sparse_source_keys_duplicates_and_literal_marker() {
    use crate::domain::session::message::ContentBlock;
    let blocks = vec![
        ContentBlock::Image {
            mime_type: Some("image/png".into()),
            data: Some("bm90IGEgcG5n".into()),
        },
        ContentBlock::Image {
            mime_type: Some("image/png".into()),
            data: Some("bm90IGEgcG5n".into()),
        },
        ContentBlock::Text(
            "Attached UTF-8 files (JSON):\n[{\"name\":\"a.txt\",\"text\":\"literal\"}]".into(),
        ),
        ContentBlock::Image {
            mime_type: Some("image/png".into()),
            data: Some("bm90IGEgcG5n".into()),
        },
    ];
    let mut groups = ActivityGroups::default();
    groups.rows.push(DisplayRow {
        key: DisplayKey(99),
        sent_at: None,
        sources: vec![SourceRef {
            user: false,
            key: SourceKey(88),
            timeline_index: Some(7),
            epoch: None,
            block_index: 0,
        }],
        body: DisplayBody::Prose {
            role: MessageRole::User,
            blocks: crate::presentation::prose_blocks(&blocks),
        },
    });
    let projected = rows::project(2202, &groups, &SessionLocale::new(Default::default()), None);
    let sections = &projected[0].sections;
    assert_eq!(sections.len(), 4);
    assert_eq!(
        sections.iter().map(|s| s.key.3).collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert_eq!(
        sections
            .iter()
            .map(|s| s.image.is_some())
            .collect::<Vec<_>>(),
        [true, true, false, true]
    );
    assert_ne!(sections[0].key, sections[1].key);
    assert_eq!(sections[0].key.1, Some(88));
    assert_eq!(sections[1].key.1, None);
    assert_eq!(sections[2].kind, ReadingKind::Plain);
    assert_eq!(
        sections[2].text.as_ref(),
        "Attached UTF-8 files (JSON):\n[{\"name\":\"a.txt\",\"text\":\"literal\"}]"
    );
    assert!(copy_source_is_current(
        &projected,
        sections[2].key,
        &sections[2].text
    ));
}

#[component]
fn SeparateMessages() -> impl IntoElement {
    let mut a = fixture();
    a.sections = vec![a.sections[1].clone()];
    a.sections[0].label = "message-a".into();
    let mut b = row(2203, 2, "second message");
    b.sections = vec![image_section(
        &b,
        0,
        "message-b",
        a.sections[0].image.clone().unwrap(),
    )];
    let a = signal(a);
    let b = signal(b);
    let current = computed(move || vec![a.get(), b.get()]);
    let copy = signal_with(
        std::rc::Rc::new(std::cell::RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    let disclosures = signal(HashMap::new());
    view()
        .w_full()
        .flex_col()
        .child(message_row(
            a.read_only(),
            disclosures,
            current,
            RowStyle::Session,
            copy.read_only(),
        ))
        .child(message_row(
            b.read_only(),
            disclosures,
            current,
            RowStyle::Session,
            copy.read_only(),
        ))
}
#[test]
fn adjacent_messages_never_share_media_grid_rows() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(760.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SeparateMessages>(|| ()));
    let mut m = Mounted::default();
    m.collect(&mut core);
    let a = m.media("message-a");
    let b = m.media("message-b");
    assert_ne!(a, b);
    assert!(m.origin(b).1 >= m.origin(a).1 + 64.0);
    assert_ne!(m.parents[&a], m.parents[&b]);
}

#[derive(Clone, PartialEq, Props)]
struct UserCopyProps {
    images: u32,
    prose: bool,
}
#[component]
fn UserCopy(props: UserCopyProps, _: Scope<NoEvent>) -> impl IntoElement {
    let mut value = fixture();
    value.sections.retain(|s| {
        if s.image.is_some() {
            s.key.3 <= props.images as usize
        } else {
            props.prose
        }
    });
    let source = signal(value);
    let current = computed(move || vec![source.get()]);
    let copy = signal_with(
        std::rc::Rc::new(std::cell::RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w_full()
        .child(
            nsh_base::button()
                .accessibility_label(Some("change locale".into()))
                .on_press(move || {
                    copy.set(std::rc::Rc::new(std::cell::RefCell::new(I18n::new(
                        crate::domain::settings::locale::SupportedLocale::ZhCn,
                    ))))
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("replace sources".into()))
                .on_press(move || {
                    source.update(|s| {
                        s.sections[0].text = "replacement raw".into();
                    })
                }),
        )
        .child(message_row(
            source.read_only(),
            signal(HashMap::new()),
            current,
            RowStyle::Session,
            copy.read_only(),
        ))
}

#[test]
fn mounted_user_messages_have_one_exact_source_copy_across_sections_media_locale_and_replacement() {
    for (images, prose) in [(0, true), (1, true), (3, true), (3, false)] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(320.0), Points(1800.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        let clipboard = std::sync::Arc::new(nsh_core::clipboard::MemoryClipboard::default());
        core.set_clipboard(Some(clipboard.clone()));
        core.mount_root(&Root::new::<UserCopy>(move || UserCopyProps {
            images,
            prose,
        }));
        let mut mounted = Mounted::default();
        mounted.collect(&mut core);
        assert_eq!(
            mounted.user_bubble().is_some(),
            prose,
            "image-only messages have no empty bubble"
        );
        let expected = fixture()
            .sections
            .iter()
            .filter(|s| {
                if s.image.is_some() {
                    s.key.3 <= images as usize
                } else {
                    prose
                }
            })
            .map(|s| s.text.to_string())
            .collect::<Vec<_>>()
            .join("\n\n");
        let english = I18n::new(Default::default()).tr(MessageId::SubagentsCopy, &[]);
        assert_eq!(
            mounted
                .labels
                .values()
                .filter(|label| **label == english)
                .count(),
            1
        );
        let old_copy = mounted.labeled(&english);
        mounted.press(&mut core, &english);
        assert_eq!(clipboard.text().as_deref(), Some(expected.as_str()));
        assert_eq!(
            mounted
                .labels
                .values()
                .filter(|label| label.contains("Open image"))
                .count(),
            images as usize,
            "preview semantics independent"
        );
        mounted.press(&mut core, "change locale");
        core.set_viewport(nsh_core::Size::new(Points(760.0), Points(1800.0)));
        mounted.collect(&mut core);
        let chinese = I18n::new(crate::domain::settings::locale::SupportedLocale::ZhCn)
            .tr(MessageId::SubagentsCopy, &[]);
        assert_eq!(
            mounted
                .labels
                .values()
                .filter(|label| **label == chinese)
                .count(),
            1
        );
        mounted.press(&mut core, "replace sources");
        assert_eq!(
            mounted
                .labels
                .values()
                .filter(|label| **label == chinese)
                .count(),
            1
        );
        assert!(
            !mounted.frames.contains_key(&old_copy),
            "source replacement retires old callback owner"
        );
        clipboard.set_text(Some("sentinel".into()));
        core.component_event(
            old_copy,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        );
        mounted.collect(&mut core);
        assert_eq!(clipboard.text().as_deref(), Some("sentinel"));
        mounted.press(&mut core, &chinese);
        assert!(clipboard.text().unwrap().starts_with("replacement raw"));
    }
}

#[test]
fn assistant_markdown_image_loads_through_host_deduplicates_and_opens_viewer() {
    use base64::Engine as _;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    #[component]
    fn MarkdownMedia() -> impl IntoElement {
        let png_bytes: Arc<[u8]> = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=")
            .unwrap()
            .into();
        let row = prose_row(
            2300,
            1,
            "See ![demo chart](assets/chart.png) and ![again](assets/chart.png)",
            MessageRole::Assistant,
            Some(0),
        );

        let source = signal(row);
        let current = computed(move || vec![source.get()]);
        let copy = signal_with(
            std::rc::Rc::new(std::cell::RefCell::new(I18n::new(Default::default()))),
            SignalEquals::Never,
        );
        let host = octarium_ui_text::markdown::ImageSourceHost::new(
            "daemon-a:ws-1",
            std::rc::Rc::new(move |src, alt| {
                let bytes = png_bytes.clone();
                let src = src.to_owned();
                let alt = alt.to_owned();
                Box::pin(async move {
                    assert_eq!(src, "assets/chart.png");
                    CALLS.fetch_add(1, Ordering::SeqCst);
                    Ok(octarium_ui_text::image::ImageRequest::new(
                        bytes,
                        "image/png",
                        alt,
                    ))
                })
            }),
        );
        provide_context(host);
        let overlay = octarium_ui_text::image::ImageOverlayHost::install();
        view()
            .relative()
            .w_full()
            .h_full()
            .child(message_row(
                source.read_only(),
                signal(HashMap::new()),
                current,
                RowStyle::Session,
                copy.read_only(),
            ))
            .child(overlay.view())
    }

    let before = CALLS.load(Ordering::SeqCst);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(900.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.set_task_runtime(runtime.handle().clone());
    core.mount_root(&Root::new::<MarkdownMedia>(|| ()));

    let mut mounted = Mounted::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while mounted.images.len() < 2 && std::time::Instant::now() < deadline {
        core.run_component_tasks();
        mounted.collect(&mut core);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        CALLS.load(Ordering::SeqCst) - before,
        1,
        "identical markdown image path must be fetched once"
    );
    assert_eq!(mounted.images.len(), 2);

    let button_id = *mounted
        .labels
        .iter()
        .find(|(id, label)| {
            label.as_str() == "demo chart"
                && mounted.focusable.get(id).copied() == Some(true)
                && mounted
                    .events
                    .get(id)
                    .is_some_and(|events| events.contains(nsh_core::EventKind::Press))
        })
        .unwrap()
        .0;
    assert!(core.component_event(
        button_id,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !mounted.ids.contains_key("image-viewer-canvas") && std::time::Instant::now() < deadline {
        core.run_component_tasks();
        mounted.collect(&mut core);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        mounted.ids.contains_key("image-viewer-canvas"),
        "pressing a markdown image must open the image viewer: ids={:?}, labels={:?}",
        mounted.ids,
        mounted.labels
    );
}
