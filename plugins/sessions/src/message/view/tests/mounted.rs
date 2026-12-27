//! Headless NSH mounts of the production message renderer (not a layout mock).
use std::{cell::RefCell, collections::HashSet, rc::Rc, sync::Arc, time::Instant};

use morino_plugin_sdk::i18n::format::{SentAt, SystemTimeZone};
use morino_ui_kit as ui_kit;
use nsh_core::{ApproxTextEngine, Core, MountItem, NodeId, Points, ViewStyle, element::Root};

use super::*;

mod lazy_groups;
mod lazy_sections;

#[component]
fn ShortSession() -> impl IntoElement {
    fixture(false, false)
}
#[component]
fn LongSession() -> impl IntoElement {
    fixture(true, false)
}
#[component]
fn ShortChild() -> impl IntoElement {
    fixture(false, true)
}
#[component]
fn LongChild() -> impl IntoElement {
    fixture(true, true)
}

fn fixture(multiline: bool, child: bool) -> impl IntoElement {
    let raw = if multiline {
        "first line\nsecond line"
    } else {
        "分析一下项目的内容"
    };
    fixture_row(row(991, 1, raw), child, false)
}

fn fixture_row(row: TranscriptRow, child: bool, stale: bool) -> AnyElement {
    fixture_row_with_disclosures(row, child, stale, signal(HashMap::new()))
}

fn fixture_row_with_disclosures(
    row: TranscriptRow,
    child: bool,
    stale: bool,
    disclosures: Disclosures,
) -> AnyElement {
    let source = signal(row);
    let current = computed(move || {
        let mut live = source.get();
        if stale {
            live.sections[0].text = "replacement".into();
        }
        vec![live]
    });
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w_full()
        .child(message_row(
            source.read_only(),
            disclosures,
            current,
            if child {
                RowStyle::Child
            } else {
                RowStyle::Session
            },
            copy.read_only(),
        ))
        .into_element()
}

#[component]
fn Timestamp() -> impl IntoElement {
    let mut row = row(992, 1, "timestamp source");
    row.sent_at = SentAt::parse("2025-03-09T09:59:00Z");
    fixture_row(row, false, false)
}
#[component]
fn TimestampChild() -> impl IntoElement {
    let mut row = row(992, 1, "timestamp source");
    row.sent_at = SentAt::parse("2025-03-09T09:59:00Z");
    fixture_row(row, true, false)
}
#[component]
fn StaleSource() -> impl IntoElement {
    fixture_row(row(993, 1, "original source"), false, true)
}
#[component]
fn Assistant() -> impl IntoElement {
    let mut row = row(994, 1, "assistant source");
    row.presentation = RowPresentation::Assistant;
    fixture_row(row, false, false)
}
#[component]
fn Tool() -> impl IntoElement {
    let mut row = row(995, 1, "tool source");
    row.presentation = RowPresentation::Inset;
    row.sections[0].kind = ReadingKind::Terminal;
    fixture_row(row, false, false)
}

#[derive(Default)]
struct Mount {
    frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    styles: HashMap<NodeId, ViewStyle>,
    parents: HashMap<NodeId, NodeId>,
    labels: HashMap<String, NodeId>,
    texts: HashMap<String, NodeId>,
    focusable: HashMap<NodeId, bool>,
    reply_copy_nodes: HashSet<NodeId>,
    vertical_scrolls: HashMap<NodeId, nsh_core::Size<Points>>,
    horizontal_scrolls: HashMap<NodeId, nsh_core::Size<Points>>,
}
impl Mount {
    fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Frame { id, frame } => {
                        self.frames.insert(id, frame);
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::ScrollConfig {
                        id,
                        horizontal: false,
                        ..
                    } => {
                        self.vertical_scrolls.entry(id).or_default();
                    }
                    MountItem::ScrollConfig {
                        id,
                        horizontal: true,
                        ..
                    } => {
                        self.horizontal_scrolls.entry(id).or_default();
                    }
                    MountItem::ScrollContent { id, size } => {
                        if let Some(content) = self.horizontal_scrolls.get_mut(&id) {
                            *content = size;
                        }
                        self.vertical_scrolls.insert(id, size);
                    }
                    MountItem::ViewProps { id, props } => {
                        // Native Button installs on_press; NSH's documented default is
                        // focusable=None => press targets are keyboard stops.
                        self.focusable.insert(id, props.focus_stop(true));
                        if let Some(label) = props.accessibility.label {
                            if label.as_ref() == "Copy reply" {
                                self.reply_copy_nodes.insert(id);
                            }
                            self.labels.insert(label.to_string(), id);
                        }
                    }
                    MountItem::AccessibilityLabel { id, label } => {
                        self.labels.retain(|_, node| *node != id);
                        if let Some(label) = label {
                            if label.as_ref() == "Copy reply" {
                                self.reply_copy_nodes.insert(id);
                            }
                            self.labels.insert(label.to_string(), id);
                        }
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(text.text.to_string(), id);
                    }
                    MountItem::Delete { id } => {
                        self.frames.remove(&id);
                        self.styles.remove(&id);
                        self.parents.remove(&id);
                        self.focusable.remove(&id);
                        self.reply_copy_nodes.remove(&id);
                        self.vertical_scrolls.remove(&id);
                        self.horizontal_scrolls.remove(&id);
                        self.labels.retain(|_, node| *node != id);
                        self.texts.retain(|_, node| *node != id);
                    }
                    _ => {}
                }
            }
        }
    }
    fn origin(&self, mut id: NodeId) -> (f32, f32) {
        let mut origin = (0.0, 0.0);
        while let Some(frame) = self.frames.get(&id) {
            origin.0 += frame.origin.x.0;
            origin.1 += frame.origin.y.0;
            let Some(parent) = self.parents.get(&id) else {
                break;
            };
            id = *parent;
        }
        origin
    }
}

#[test]
fn actual_timestamp_and_missing_time_keep_metadata_geometry() {
    let mut frames = Vec::new();
    for (root, expected) in [
        (
            Root::new::<Timestamp>(|| ()),
            SentAt::parse("2025-03-09T09:59:00Z")
                .unwrap()
                .local_hhmm(&SystemTimeZone),
        ),
        (
            Root::new::<TimestampChild>(|| ()),
            SentAt::parse("2025-03-09T09:59:00Z")
                .unwrap()
                .local_hhmm(&SystemTimeZone),
        ),
        (Root::new::<ShortSession>(|| ()), None),
    ] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(640.0), Points(500.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&root);
        let mut mount = Mount::default();
        mount.collect(&mut core);
        if let Some(expected) = expected {
            assert_eq!(expected.len(), 5);
            let stamp = mount.texts[&expected];
            let label = I18n::new(Default::default())
                .tr_ref(crate::i18n::SessionsMessage::SubagentsCopy, &[]);
            let copy = mount.labels[&label];
            assert_eq!(
                mount.parents[&stamp], mount.parents[&copy],
                "timestamp next to external Copy"
            );
            assert!(
                mount.origin(stamp).0 + mount.frames[&stamp].size.width.0 <= mount.origin(copy).0
            );
            let metadata = mount.parents[&copy];
            let area = mount.parents[&metadata];
            let before = mount.frames.clone();
            let assert_opacity = |mount: &Mount, expected, stage| {
                assert_eq!(
                    mount.styles[&metadata].opacity, expected,
                    "timestamp metadata follows Copy at {stage}"
                );
                assert_eq!(mount.styles[&copy].opacity, expected);
                assert_eq!(mount.frames, before, "metadata keeps its reserved layout");
            };
            assert_opacity(&mount, 0.0, "rest");
            core.set_states(area, nsh_core::tailwind::state::HOVERED);
            mount.collect(&mut core);
            assert_opacity(&mount, 1.0, "hover message");
            core.set_states(metadata, nsh_core::tailwind::state::HOVERED);
            mount.collect(&mut core);
            assert_opacity(&mount, 1.0, "hover metadata");
            core.set_states(area, 0);
            core.set_states(metadata, 0);
            mount.collect(&mut core);
            assert_opacity(&mount, 0.0, "leave");
            core.set_input_modality(nsh_core::platform::InputModality::Keyboard);
            core.set_states(copy, nsh_core::tailwind::state::FOCUSED);
            mount.collect(&mut core);
            assert_opacity(&mount, 1.0, "keyboard focus");
            assert!(mount.focusable[&copy] && !mount.styles[&copy].outline.is_visible());
            core.set_states(copy, 0);
            // NSH coalesces blur/focus reports until the next display frame.
            core.run_frame(Instant::now());
            mount.collect(&mut core);
            assert_opacity(&mount, 0.0, "blur");
        } else {
            assert!(
                !mount
                    .texts
                    .keys()
                    .any(|value| value.len() == 5 && value.as_bytes()[2] == b':')
            );
        }
        let label =
            I18n::new(Default::default()).tr_ref(crate::i18n::SessionsMessage::SubagentsCopy, &[]);
        let metadata = mount.parents[&mount.labels[&label]];
        frames.push(mount.frames[&metadata]);
    }
    assert_eq!(
        frames[0], frames[2],
        "missing time retains the external strip bounds"
    );
}

#[test]
fn actual_external_copy_rejects_stale_source_and_nonuser_actions_stay_inside() {
    use nsh_core::clipboard::ClipboardBackend;
    for (root, expected) in [
        (Root::new::<StaleSource>(|| ()), "sentinel"),
        (Root::new::<Assistant>(|| ()), "assistant source"),
        (Root::new::<Tool>(|| ()), "tool source"),
    ] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(640.0), Points(500.0)),
        );
        core.set_components(nsh_base::registry());
        let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::new(Some(
            "sentinel".into(),
        )));
        core.set_clipboard(Some(clipboard.clone()));
        core.mount_root(&root);
        let mut mount = Mount::default();
        mount.collect(&mut core);
        let label = I18n::new(Default::default()).tr_ref(
            if expected == "assistant source" {
                crate::i18n::SessionsMessage::SessionCopyReply
            } else {
                crate::i18n::SessionsMessage::SubagentsCopy
            },
            &[],
        );
        let copy = *mount
            .labels
            .get(&label)
            .unwrap_or_else(|| panic!("missing {label:?} for {expected:?}: {:?}", mount.labels));
        if expected != "sentinel" {
            assert_eq!(
                mount.styles.get(&copy).map_or(1.0, |style| style.opacity),
                1.0,
                "nonuser action remains visible"
            );
            if expected == "assistant source" {
                assert!(
                    !mount.texts.contains_key("Copy"),
                    "reply copy is icon-only without a visible text label"
                );
            }
            let (copy_x, copy_y) = mount.origin(copy);
            let (text_x, text_y) = mount.origin(mount.texts[expected]);
            assert!(
                copy_y >= text_y + mount.frames[&mount.texts[expected]].size.height.0,
                "nonuser action owns a bottom slot, never a body-width right column"
            );
            assert!(
                (copy_x - text_x).abs()
                    <= crate::message::style::dimension::TOOL_ROW_INSET_X + dimension::BORDER,
                "nonuser copy aligns to the reading edge"
            );
        }
        assert!(core.component_event(
            copy,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        mount.collect(&mut core);
        assert_eq!(clipboard.text().as_deref(), Some(expected));
    }
}

const WRAPPING_USER_TEXT: &str = concat!(
    "This message is one long paragraph, with no explicit line breaks. ",
    "The preview is based on the actual width of the text. ",
    "A narrow pane should count soft wraps and expose an expansion control. ",
    "A wide pane should show the entire paragraph without offering an action."
);

#[component]
fn UserPreviewFixture() -> impl IntoElement {
    let slot = signal(false);
    let disclosures = signal(HashMap::new());
    view()
        .flex_col()
        .w_full()
        .child(
            view()
                .optional_label("Swap user row")
                .on_press(move || slot.update(|value| *value = !*value)),
        )
        .child(each(
            move || vec![slot.get()],
            |slot| *slot,
            move |slot, _| {
                let id = if slot.get_untracked() { 2 } else { 1 };
                fixture_row_with_disclosures(
                    row(996, id, WRAPPING_USER_TEXT),
                    false,
                    false,
                    disclosures,
                )
            },
        ))
}

#[test]
fn wrapped_user_preview_keeps_full_copy_and_remembers_expansion_by_row_id() {
    use nsh_core::clipboard::ClipboardBackend;
    let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(208.0), px(720.0)));
    core.set_components(nsh_base::registry());
    let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::default());
    core.set_clipboard(Some(clipboard.clone()));
    core.mount_root(&Root::new::<UserPreviewFixture>(|| ()));
    let mut mount = Mount::default();
    let commit = |mount: &mut Mount, core: &mut Core<ApproxTextEngine>| {
        // Native hosts deliver these callbacks between commits. A layout
        // callback can schedule another commit to mount the disclosure.
        for _ in 0..4 {
            mount.collect(core);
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
        }
    };
    let press = |mount: &mut Mount, core: &mut Core<ApproxTextEngine>, label: &str| {
        let id = *mount
            .labels
            .get(label)
            .unwrap_or_else(|| panic!("missing {label}: {:?}", mount.labels));
        assert!(core.component_event(
            id,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        commit(mount, core);
    };
    commit(&mut mount, &mut core);
    let expand = "Expand message";
    let collapse = "Collapse message";
    let copy =
        I18n::new(Default::default()).tr_ref(crate::i18n::SessionsMessage::SubagentsCopy, &[]);
    let disclosure = *mount
        .labels
        .get(expand)
        .expect("soft wraps exceed the preview");
    assert!(mount.focusable[&disclosure]);
    let collapsed_y = mount.origin(mount.labels[&copy]).1;
    press(&mut mount, &mut core, &copy);
    assert_eq!(clipboard.text().as_deref(), Some(WRAPPING_USER_TEXT));
    press(&mut mount, &mut core, expand);
    assert!(mount.labels.contains_key(collapse));
    assert!(mount.origin(mount.labels[&copy]).1 > collapsed_y + typography::BODY.line_height);

    press(&mut mount, &mut core, "Swap user row");
    assert!(
        mount.labels.contains_key(expand),
        "a distinct id starts collapsed"
    );
    press(&mut mount, &mut core, "Swap user row");
    assert!(
        mount.labels.contains_key(collapse),
        "remount restores this id's expansion"
    );
    press(&mut mount, &mut core, collapse);
    assert_eq!(mount.origin(mount.labels[&copy]).1, collapsed_y);

    core.set_viewport(nsh_core::Size::new(px(640.0), px(720.0)));
    commit(&mut mount, &mut core);
    assert!(
        !mount.labels.contains_key(expand),
        "no control when the whole message fits"
    );
}

#[test]
fn actual_user_bubble_has_symmetric_compact_text_insets_and_external_stable_copy() {
    for multiline in [false, true] {
        for child in [false, true] {
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(640.0), Points(500.0)),
            );
            core.set_components(nsh_base::registry());
            let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::default());
            core.set_clipboard(Some(clipboard.clone()));
            let root = match (multiline, child) {
                (false, false) => Root::new::<ShortSession>(|| ()),
                (true, false) => Root::new::<LongSession>(|| ()),
                (false, true) => Root::new::<ShortChild>(|| ()),
                (true, true) => Root::new::<LongChild>(|| ()),
            };
            core.mount_root(&root);
            let mut mount = Mount::default();
            mount.collect(&mut core);
            let raw = if multiline {
                "first line\nsecond line"
            } else {
                "分析一下项目的内容"
            };
            let text_id = mount.texts[raw];
            let rgb = ui_kit::design::color(ColorRole::UserMessage).light;
            let color = nsh_core::Color::rgba(
                (rgb >> 16) as u8,
                (rgb >> 8) as u8,
                rgb as u8,
                (ui_kit::design::opacity(ColorRole::UserMessage)[0] * 255.0).round() as u8,
            );
            let bubble = *mount
                .styles
                .iter()
                .find(|(_, s)| s.background_color == color)
                .expect("user bubble")
                .0;
            let corners = mount.styles[&bubble].corner_radius;
            for radius in [corners.top_left, corners.top_right, corners.bottom_left] {
                assert_eq!(
                    radius.map(|r| r.0),
                    Some(crate::message::style::shape::MESSAGE),
                    "user bubble keeps the rounded body corners"
                );
            }
            assert_eq!(
                corners.bottom_right.map(|r| r.0),
                Some(crate::message::style::shape::MESSAGE_TAIL),
                "right-aligned user bubble points toward its trailing edge"
            );
            let (_, text_y) = mount.origin(text_id);
            let (_, bubble_y) = mount.origin(bubble);
            let top = text_y - bubble_y;
            let bottom = bubble_y + mount.frames[&bubble].size.height.0
                - text_y
                - mount.frames[&text_id].size.height.0;
            assert!(
                (top - bottom).abs() < 0.1,
                "real text gaps: top={top}, bottom={bottom}, multiline={multiline}"
            );
            assert!(
                top <= crate::message::style::dimension::MESSAGE_BUBBLE_Y
                    + ui_kit::style::dimension::BORDER,
                "compact real inset, got {top}"
            );
            let copy_label = I18n::new(Default::default())
                .tr_ref(crate::i18n::SessionsMessage::SubagentsCopy, &[]);
            let copy = mount.labels[&copy_label];
            assert!(
                mount.origin(copy).1 >= bubble_y + mount.frames[&bubble].size.height.0,
                "Copy must be below/outside bubble"
            );
            assert_eq!(
                mount.styles[&copy].opacity, 0.0,
                "resting Copy is visually quiet"
            );
            assert!(
                mount.focusable[&copy],
                "real keyboard-focusable native action"
            );
            let before = mount.frames.clone();
            // Walk from Copy through the permanently reserved metadata to its message group.
            let metadata = mount.parents[&copy];
            let area = mount.parents[&metadata];
            assert!(mount.origin(metadata).1 >= bubble_y + mount.frames[&bubble].size.height.0);
            assert!(mount.frames[&metadata].size.height.0 > 0.0);
            core.set_states(area, nsh_core::tailwind::state::HOVERED);
            mount.collect(&mut core);
            assert_eq!(mount.styles[&copy].opacity, 1.0);
            assert_eq!(mount.frames, before, "hover must not change geometry");
            // The strip is within the same ancestor, so pointer movement
            // onto metadata retains the group's hovered state.
            core.set_states(metadata, nsh_core::tailwind::state::HOVERED);
            mount.collect(&mut core);
            assert_eq!(mount.styles[&copy].opacity, 1.0);
            assert_eq!(mount.frames, before);
            core.set_states(area, 0);
            core.set_states(metadata, 0);
            mount.collect(&mut core);
            assert_eq!(
                mount.styles[&copy].opacity, 0.0,
                "leaving the whole area hides Copy"
            );
            core.set_input_modality(nsh_core::platform::InputModality::Keyboard);
            core.set_states(copy, nsh_core::tailwind::state::FOCUSED);
            mount.collect(&mut core);
            assert_eq!(
                mount.styles[&copy].opacity, 1.0,
                "descendant focus reveals Copy"
            );
            assert_eq!(mount.frames, before, "focus must not change geometry");
            assert!(
                !mount.styles[&copy].outline.is_visible(),
                "buttons avoid focus outline rings"
            );
            assert!(core.component_event(
                copy,
                nsh_core::EventKind::Press,
                &nsh_core::EventPayload::None
            ));
            mount.collect(&mut core);
            use nsh_core::clipboard::ClipboardBackend;
            assert_eq!(
                clipboard.text().as_deref(),
                Some(raw),
                "actual external action copies exact source"
            );
            eprintln!(
                "child={child} multiline={multiline}: text gaps={top}/{bottom}; bubble height={}; metadata={}",
                mount.frames[&bubble].size.height.0, mount.frames[&metadata].size.height.0
            );
        }
    }
}

#[component]
fn SharedEdges() -> impl IntoElement {
    let mut assistant = row(
        1800,
        2,
        &format!(
            "## Shared heading\n\n{}\n\n> {}\n\n```rust\n{}\n```",
            "long/path/without/spaces".repeat(80),
            "quoted prose ".repeat(60),
            "long_code_identifier_".repeat(90)
        ),
    );
    assistant.presentation = RowPresentation::Assistant;
    assistant.sections[0].kind = ReadingKind::Markdown;
    let mut tool = row(1800, 3, &"tool_output_without_spaces_".repeat(120));
    tool.presentation = RowPresentation::Inset;
    tool.sections[0].kind = ReadingKind::Terminal;
    let rows = signal(vec![row(1800, 1, "user"), assistant, tool]);
    let current = computed(move || rows.get());
    let disclosures = signal(HashMap::new());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w_full()
        .max_w(px(dimension::READING))
        .mx(auto())
        .px(px(dimension::READING_INSET_X))
        .child(each(
            move || rows.get(),
            |row| row.id,
            move |row, _| {
                message_row(
                    row,
                    disclosures,
                    current,
                    RowStyle::Session,
                    copy.read_only(),
                )
            },
        ))
}

#[component]
fn MixedLanguageTable() -> impl IntoElement {
    let source = format!(
        "| 范围 | 实际改动 | 最后一列 |\n|---|---|---|\n| `{}` | 语义表面与 Markdown | 末列校验 |",
        "ui/very_long_module_name/".repeat(30),
    );
    let mut message = row(1800, 11, &source);
    message.presentation = RowPresentation::Assistant;
    message.sections[0].kind = ReadingKind::Markdown;
    fixture_row(message, false, false)
}

#[test]
fn wide_mixed_language_table_has_a_local_scroll_to_the_last_column() {
    let width = 320.0;
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(width), Points(640.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<MixedLanguageTable>(|| ()));
    let mut mount = Mount::default();
    mount.collect(&mut core);
    let (&scroll, content) = mount
        .horizontal_scrolls
        .iter()
        .next()
        .expect("wide table scroller");
    let viewport = mount.frames[&scroll].size.width.0;
    let viewport_x = mount.origin(scroll).0;
    assert!(viewport_x + viewport <= width + 0.2, "outer overflow");
    let end = content.width.0 - viewport;
    assert!(end > 0.0, "the wide table must scroll locally");
    core.set_scroll_offset(scroll, nsh_core::Point::new(Points(end), Points(0.0)), 0);
    mount.collect(&mut core);
    for label in ["最后一列", "末列校验"] {
        let cell = *mount
            .texts
            .get(label)
            .unwrap_or_else(|| panic!("{label} not mounted at scroll end"));
        let left = mount.origin(cell).0 - viewport_x - end;
        let right = left + mount.frames[&cell].size.width.0;
        assert!(
            left >= -0.2 && right <= viewport + 0.2,
            "{label}: {left}..{right} outside {viewport}"
        );
    }
}

#[test]
fn actual_long_markdown_code_and_tool_keep_the_user_right_boundary() {
    for width in [320.0, 640.0, 1000.0] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(width), Points(2000.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<SharedEdges>(|| ()));
        let mut mount = Mount::default();
        mount.collect(&mut core);
        let rgb = ui_kit::design::color(ColorRole::UserMessage).light;
        let color = nsh_core::Color::rgba(
            (rgb >> 16) as u8,
            (rgb >> 8) as u8,
            rgb as u8,
            (ui_kit::design::opacity(ColorRole::UserMessage)[0] * 255.0).round() as u8,
        );
        let bubble = *mount
            .styles
            .iter()
            .find(|(_, style)| style.background_color == color)
            .unwrap()
            .0;
        let right = mount.origin(bubble).0 + mount.frames[&bubble].size.width.0;
        let expected = (width + width.min(dimension::READING)) / 2.0 - dimension::READING_INSET_X;
        assert!(
            (right - expected).abs() < 0.2,
            "user edge {right} != {expected}"
        );
        // Full-width assistant paragraph and terminal payload, not just their
        // outer row: long content must not grow the reading column or lose a
        // right-side action column from its usable measure.
        for prefix in ["long/path/", "tool_output_"] {
            let (&id, _) = mount
                .texts
                .iter()
                .find_map(|(text, id)| text.starts_with(prefix).then_some((id, text)))
                .unwrap();
            let edge = mount.origin(id).0 + mount.frames[&id].size.width.0;
            if prefix == "long/path/" {
                assert!(
                    (edge - right).abs() < 0.2,
                    "assistant edge {edge} != user {right}; width={width}"
                );
            } else {
                // Terminal frame has its intentional inset, but not a Copy column.
                assert!(
                    edge <= right
                        && right - edge <= ui_kit::style::space::LG + dimension::BORDER + 0.2,
                    "tool edge={edge}, reading={right}"
                );
            }
        }
        // Code text may exceed its local horizontal scroll viewport; the
        // framed code block itself must stay inside the shared edge.
        let inset_rgb = ui_kit::design::color(ColorRole::Inset).light;
        let inset = nsh_core::Color::rgba(
            (inset_rgb >> 16) as u8,
            (inset_rgb >> 8) as u8,
            inset_rgb as u8,
            255,
        );
        for (&id, style) in &mount.styles {
            if style.background_color == inset {
                let edge = mount.origin(id).0 + mount.frames[&id].size.width.0;
                assert!(
                    edge <= right + 0.2,
                    "local frame overflow: {edge} > {right}; width={width}"
                );
            }
        }
    }
}

#[component]
fn MixedReply() -> impl IntoElement {
    let mut first = row(1901, 2, "first fallback");
    first.presentation = RowPresentation::Assistant;
    let mut second = row(1901, 4, "second current");
    second.presentation = RowPresentation::Assistant;
    let rows = signal(vec![
        row(1901, 1, "User A"),
        first,
        row(1901, 3, "User B"),
        second,
    ]);
    let current = computed(move || rows.get());
    let disclosures = signal(HashMap::new());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w_full()
        .child(
            nsh_base::button()
                .accessibility_label(Some("append live footer".into()))
                .on_press(move || {
                    let mut footer = row(1901, 5, "");
                    footer.presentation = RowPresentation::Notice;
                    footer.sections.clear();
                    footer.work_footer = true;
                    footer.work_started_at = Some(Instant::now());
                    rows.update(|rows| rows.push(footer));
                }),
        )
        .child(each(
            move || rows.get(),
            |row| row.id,
            move |row, _| {
                message_row(
                    row,
                    disclosures,
                    current,
                    RowStyle::Session,
                    copy.read_only(),
                )
            },
        ))
}

#[test]
fn mounted_later_live_footer_keeps_first_fallback_copy_and_copies_only_current_segment() {
    use nsh_core::clipboard::ClipboardBackend;
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(390.0), Points(600.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::default());
    core.set_clipboard(Some(clipboard.clone()));
    core.mount_root(&Root::new::<MixedReply>(|| ()));
    let mut mount = Mount::default();
    mount.collect(&mut core);
    assert_eq!(mount.reply_copy_nodes.len(), 2);
    let first = *mount
        .reply_copy_nodes
        .iter()
        .min_by(|&&a, &&b| mount.origin(a).1.total_cmp(&mount.origin(b).1))
        .unwrap();
    assert!(core.component_event(
        first,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    mount.collect(&mut core);
    assert_eq!(clipboard.text().as_deref(), Some("first fallback"));
    core.component_event(
        mount.labels["append live footer"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    let mut current_copy = None;
    let mut removed = HashSet::new();
    if let Some(batch) = core.commit() {
        for item in batch.items {
            match item {
                MountItem::Remove { id } => {
                    removed.insert(id);
                }
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("Copy reply") =>
                {
                    current_copy = Some(id);
                }
                _ => {}
            }
        }
    }
    assert!(
        !removed.contains(&first),
        "unrelated live work never retires the prior fallback action"
    );
    core.component_event(
        current_copy.expect("new footer owns current Copy"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    core.commit();
    assert_eq!(clipboard.text().as_deref(), Some("second current"));
    core.component_event(
        first,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    core.commit();
    assert_eq!(clipboard.text().as_deref(), Some("first fallback"));
}

#[component]
fn WorkReply() -> impl IntoElement {
    let mut commentary = row(1900, 1, "commentary 中文");
    commentary.presentation = RowPresentation::Assistant;
    let mut final_reply = row(1900, 2, "final reply");
    final_reply.presentation = RowPresentation::Assistant;
    let mut footer = row(1900, 3, "");
    footer.presentation = RowPresentation::Notice;
    footer.sections.clear();
    footer.title = "Worked for 43.6s".into();
    footer.work_footer = true;
    let rows = signal(vec![commentary, final_reply, footer]);
    let current = computed(move || rows.get());
    let disclosures = signal(HashMap::new());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view().flex_col().w_full().child(each(
        move || rows.get(),
        |row| row.id,
        move |row, _| {
            message_row(
                row,
                disclosures,
                current,
                RowStyle::Session,
                copy.read_only(),
            )
        },
    ))
}

#[test]
fn mounted_work_footer_owns_one_compact_accessible_copy_for_multiple_prose_rows() {
    use nsh_core::clipboard::ClipboardBackend;
    for width in [320.0, 900.0] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(width), Points(280.0)),
        );
        core.set_components(nsh_base::registry());
        let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::default());
        core.set_clipboard(Some(clipboard.clone()));
        core.mount_root(&Root::new::<WorkReply>(|| ()));
        let mut mount = Mount::default();
        mount.collect(&mut core);
        let copy_label = I18n::new(Default::default())
            .tr_ref(crate::i18n::SessionsMessage::SessionCopyReply, &[]);
        let copy = mount.labels[&copy_label];
        assert_eq!(
            mount.reply_copy_nodes.len(),
            1,
            "one native aggregate copy, not one per prose"
        );
        // Collecting labels into a map is insufficient to prove cardinality;
        // the actual tree has only one native press root for the work aggregate.
        let footer = mount.texts["Worked for 43.6s"];
        let (copy_x, copy_y) = mount.origin(copy);
        let (footer_x, footer_y) = mount.origin(footer);
        assert!(copy_x >= footer_x + mount.frames[&footer].size.width.0);
        assert!(
            (copy_y + mount.frames[&copy].size.height.0 / 2.0
                - footer_y
                - mount.frames[&footer].size.height.0 / 2.0)
                .abs()
                < 0.2
        );
        assert!(mount.frames[&copy].size.width.0 >= 24.0 && mount.focusable[&copy]);
        assert_eq!(
            mount.styles[&copy].border_radius,
            Points(if width == 320.0 {
                morino_ui_kit::style::shape::MOBILE_CONTROL
            } else {
                morino_ui_kit::style::shape::CONTROL
            })
        );
        assert!(copy_x + mount.frames[&copy].size.width.0 <= width);
        assert!(core.component_event(
            copy,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        mount.collect(&mut core);
        assert_eq!(
            clipboard.text().as_deref(),
            Some("commentary 中文\n\nfinal reply")
        );
    }
}

#[component]
fn ThinkingAction() -> impl IntoElement {
    let mut thinking = row(2100, 1, "thinking paragraph");
    thinking.presentation = RowPresentation::Inset;
    thinking.activity_visual = ActivityVisual::Thinking;
    thinking.title = "Thinking".into();
    thinking.disclosure = true;
    thinking.expandable = true;
    let id = thinking.id;
    let source = signal(thinking);
    let current = computed(move || vec![source.get()]);
    let disclosures = signal(HashMap::from([(id, true)]));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view().flex_col().w_full().child(message_row(
        source.read_only(),
        disclosures,
        current,
        RowStyle::Session,
        copy.read_only(),
    ))
}

#[test]
fn thinking_copy_aligns_with_the_reading_edge() {
    let width = 420.0;
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(width), Points(400.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ThinkingAction>(|| ()));
    let mut mount = Mount::default();
    mount.collect(&mut core);
    let label =
        I18n::new(Default::default()).tr_ref(crate::i18n::SessionsMessage::SubagentsCopy, &[]);
    let copy = mount.labels[&label];
    let text = mount.texts["thinking paragraph"];
    let (copy_x, copy_y) = mount.origin(copy);
    let (text_x, text_y) = mount.origin(text);
    assert!(copy_x <= text_x, "copy stays on the reading edge");
    assert!(
        copy_y >= text_y + mount.frames[&text].size.height.0,
        "copy sits below the thinking body"
    );
    assert_eq!(
        mount.frames[&copy].size.width.0,
        dimension::COMPACT_CONTROL_HEIGHT
    );
    assert!(
        (copy_x - text_x).abs()
            <= crate::message::style::dimension::TOOL_ROW_INSET_X + dimension::BORDER,
        "copy aligns to the reading edge"
    );
}
