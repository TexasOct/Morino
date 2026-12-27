//! Actual mounted computed text/layout, disclosure ownership and raw Copy.
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use morino_domain::{
    ActivityState, ConversationPhase, DiagnosticOrigin, TimelineItem,
    session::{
        hook::HookState,
        message::{ContentBlock, ExtensionNotificationLevel, MessageRole, NormalizedMessage},
    },
};
use morino_ui_kit::{self as ui_kit, design::FeedbackLevel};

use crate::message::{
    presentation::DisplayRow,
    style::{
        dimension::{MOBILE_TOOL_GROUP_CHILD_INSET_START, TOOL_GROUP_CHILD_INSET_START},
        typography::TOOL,
    },
};
mod message_notice;
mod subagent_notice;
mod supervisor_notice;

use nsh_core::{
    ApproxTextEngine, Core, MountItem, NodeId, Points, ViewStyle, clipboard::ClipboardBackend,
    element::Root,
};

use super::*;

// Payload/disclosure fixtures exercise the canonical child independently of
// its work-turn wrapper. Group membership has separate regression coverage.
pub(super) fn canonical_children(rows: Vec<TranscriptRow>) -> Vec<TranscriptRow> {
    rows.into_iter()
        .flat_map(|row| {
            if row.group {
                row.children.clone()
            } else {
                vec![row]
            }
        })
        .collect()
}

#[derive(Clone, PartialEq, Props)]
struct CompactItemsProps {
    child: bool,
}

fn raw_output() -> String {
    format!("{}\nlast output 中文", "unbroken_output_".repeat(120))
}

fn technical(source: u64, visual: ActivityVisual, kind: ReadingKind, raw: &str) -> TranscriptRow {
    let mut r = row(408, source, raw);
    r.presentation = RowPresentation::Inset;
    r.activity_visual = visual;
    r.title = format!("item {source}");
    r.disclosure = true;
    r.sections[0].kind = kind;
    r.sections[0].label = "Output".into();
    r
}

#[component]
fn CompactItems(props: CompactItemsProps, _: Scope<NoEvent>) -> impl IntoElement {
    nsh_core::element::set_tokens(style::tokens());
    let mut tool = technical(2, ActivityVisual::Tool, ReadingKind::Plain, &raw_output());
    tool.error = true;
    tool.activity_state = Some(ActivityState::Failed);
    tool.status = "failure diagnostic".into();
    let mut input = tool.sections[0].clone();
    input.key.2 = 1;
    input.label = "Input".into();
    input.kind = ReadingKind::Code(Some("json".into()));
    input.text = "{\"input\":42}".into();
    input.formatted = Some("{\n  \"input\": 42\n}".into());
    tool.sections.push(input);
    let thinking = technical(
        3,
        ActivityVisual::Thinking,
        ReadingKind::Markdown,
        "thinking paragraph\n\n> quoted thought\n\n## thought heading",
    );
    let code = technical(
        4,
        ActivityVisual::Code,
        ReadingKind::Code(None),
        &format!("code_start_{}\ncode_end", "identifier_".repeat(120)),
    );
    let ansi = technical(
        5,
        ActivityVisual::Tool,
        ReadingKind::Terminal,
        "\u{1b}[31mANSI failure\u{1b}[0m\nlast terminal line",
    );
    let mut prose = row(408, 6, "ordinary group prose");
    prose.presentation = RowPresentation::Assistant;
    prose.sections[0].kind = ReadingKind::Markdown;
    let mut group = row(408, 1, "");
    group.presentation = RowPresentation::Inset;
    group.activity_visual = ActivityVisual::Group;
    group.group = true;
    group.title = "chain".into();
    group.status = "4 operations".into();
    group.sections.clear();
    group.children = vec![tool, thinking, code, ansi, prose];
    let source = signal(group);
    let stale = signal(false);
    let current = computed(move || {
        let mut live = source.get();
        if stale.get() {
            live.children[0].sections[0].text = "replacement".into();
        }
        vec![live]
    });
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
                .accessibility_label(Some("invalidate source".into()))
                .on_press(move || stale.set(true)),
        )
        .child(message_row(
            source.read_only(),
            disclosures,
            current,
            if props.child {
                RowStyle::Child
            } else {
                RowStyle::Session
            },
            copy.read_only(),
        ))
}

#[derive(Default)]
struct Mounted {
    frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    styles: HashMap<NodeId, ViewStyle>,
    parents: HashMap<NodeId, NodeId>,
    labels: HashMap<String, NodeId>,
    texts: HashMap<NodeId, Arc<nsh_core::AttributedText>>,
    expanded: HashMap<NodeId, Option<bool>>,
    focusable: HashMap<NodeId, bool>,
    selectable: HashSet<NodeId>,
    retired: HashSet<NodeId>,
    scrolls: HashSet<NodeId>,
    vertical_scrolls: HashSet<NodeId>,
    copy_nodes: HashSet<NodeId>,
    copy_label: Option<String>,
    drawn_canvases: HashSet<NodeId>,
    stroke_colors: HashMap<NodeId, nsh_core::Color>,
}
impl Mounted {
    fn with_copy_label(label: String) -> Self {
        Self {
            copy_label: Some(label),
            ..Self::default()
        }
    }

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
                    MountItem::ViewProps { id, props } => {
                        self.focusable.insert(id, props.focus_stop(true));
                        if props.selectable_view {
                            self.selectable.insert(id);
                        }
                        self.expanded.insert(id, props.accessibility.state.expanded);
                        if let Some(label) = props.accessibility.label {
                            self.label(id, label.to_string());
                        }
                    }
                    MountItem::AccessibilityLabel {
                        id,
                        label: Some(label),
                    } => self.label(id, label.to_string()),
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, text);
                    }
                    MountItem::ScrollConfig {
                        id,
                        horizontal: true,
                        ..
                    } => {
                        self.scrolls.insert(id);
                    }
                    MountItem::ScrollConfig {
                        id,
                        horizontal: false,
                        ..
                    } => {
                        self.vertical_scrolls.insert(id);
                    }
                    MountItem::Canvas { id, drawing } => {
                        if !drawing.ops.is_empty() {
                            self.drawn_canvases.insert(id);
                        }
                        for op in &drawing.ops {
                            if let nsh_core::canvas::CanvasOp::StrokeStyle(
                                nsh_core::canvas::Paint::Color(color),
                            )
                            | nsh_core::canvas::CanvasOp::FillStyle(
                                nsh_core::canvas::Paint::Color(color),
                            ) = op
                                && *color != nsh_core::Color::TRANSPARENT
                            {
                                self.stroke_colors.insert(id, *color);
                            }
                        }
                    }
                    MountItem::Delete { id } | MountItem::Remove { id } => {
                        self.retired.insert(id);
                    }
                    _ => {}
                }
            }
        }
    }
    fn label(&mut self, id: NodeId, label: String) {
        let copy_label = self.copy_label.get_or_insert_with(|| {
            I18n::new(Default::default()).tr_ref(crate::i18n::SessionsMessage::SubagentsCopy, &[])
        });
        if label == *copy_label {
            self.copy_nodes.insert(id);
        }
        self.labels.retain(|_, node| *node != id);
        self.labels.insert(label, id);
    }
    fn header(&self, title: &str) -> NodeId {
        *self
            .labels
            .iter()
            .find(|(label, _)| label.contains(title))
            .unwrap()
            .1
    }
    fn text(&self, prefix: &str) -> NodeId {
        *self
            .texts
            .iter()
            .filter(|(_, text)| text.text.starts_with(prefix))
            .max_by_key(|(id, text)| {
                text.is_selectable()
                    || self.selectable.contains(id)
                    || self.selectable.iter().any(|&area| self.within(**id, area))
            })
            .unwrap()
            .0
    }
    fn within(&self, mut id: NodeId, ancestor: NodeId) -> bool {
        while let Some(&parent) = self.parents.get(&id) {
            if parent == ancestor {
                return true;
            }
            id = parent;
        }
        false
    }
    fn origin(&self, mut id: NodeId) -> (f32, f32) {
        let mut p = (0.0, 0.0);
        while let Some(frame) = self.frames.get(&id) {
            p.0 += frame.origin.x.0;
            p.1 += frame.origin.y.0;
            let Some(parent) = self.parents.get(&id) else {
                break;
            };
            id = *parent;
        }
        p
    }
    fn surface(&self, header: NodeId) -> NodeId {
        self.parents[&self.parents[&self.parents[&header]]]
    }
    fn copies(&self, surface: NodeId) -> Vec<NodeId> {
        self.copy_nodes
            .iter()
            .copied()
            .filter(|&id| self.within(id, surface))
            .collect()
    }
}
fn press(core: &mut Core<ApproxTextEngine>, m: &mut Mounted, id: NodeId) {
    assert!(core.component_event(
        id,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    m.collect(core);
}
fn color(role: ColorRole, dark: bool) -> nsh_core::Color {
    let p = ui_kit::design::color(role);
    let v = if dark { p.dark } else { p.light };
    let alpha = ui_kit::design::opacity(role)[usize::from(dark)];
    nsh_core::Color::rgba(
        (v >> 16) as u8,
        (v >> 8) as u8,
        v as u8,
        (alpha * 255.0).round() as u8,
    )
}
fn tint_color(role: ColorRole, factor: f32, dark: bool) -> nsh_core::Color {
    let p = ui_kit::design::color(role);
    let v = if dark { p.dark } else { p.light };
    let alpha = ui_kit::design::opacity(role)[usize::from(dark)] * factor;
    nsh_core::Color::rgba(
        (v >> 16) as u8,
        (v >> 8) as u8,
        v as u8,
        (alpha * 255.0).round() as u8,
    )
}
fn assert_type(m: &Mounted, prefix: &str, role: style::TypeRole) -> NodeId {
    let id = m.text(prefix);
    let text = &m.texts[&id];
    assert!(
        text.is_selectable()
            || m.selectable.contains(&id)
            || m.selectable.iter().any(|&area| m.within(id, area)),
        "{prefix} remains selectable"
    );
    for span in &text.spans {
        assert_eq!(span.style.font_size.0, role.size, "computed size: {prefix}");
        assert_eq!(
            span.style.line_height.0, role.line_height,
            "computed line: {prefix}"
        );
    }
    id
}

#[test]
fn grouped_expanded_items_share_one_compact_surface_and_retain_owners_and_full_copy() {
    for child in [false, true] {
        for (width, dark) in [(320.0, false), (760.0, false), (320.0, true), (760.0, true)] {
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(width), Points(6000.0)),
            );
            core.set_components(nsh_base::registry());
            core.set_content_culling(false);
            core.set_environment(Environment {
                dark,
                ..Default::default()
            });
            core.set_appearance(if dark {
                nsh_core::platform::Appearance::Dark
            } else {
                nsh_core::platform::Appearance::Light
            });
            let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::new(Some(
                "sentinel".into(),
            )));
            core.set_clipboard(Some(clipboard.clone()));
            core.mount_root(&Root::new::<CompactItems>(move || CompactItemsProps {
                child,
            }));
            let mut m = Mounted::default();
            m.collect(&mut core);
            let group = m.header("chain");
            let group_surface = m.surface(group);
            let closed_group = &m.styles[&group_surface];
            assert!(closed_group.background_color.is_transparent());
            assert!(!closed_group.overflow_hidden);
            press(&mut core, &mut m, group);
            let open_group = &m.styles[&group_surface];
            assert!(!open_group.background_color.is_transparent());
            assert_eq!(
                open_group.border_radius.0,
                crate::message::style::shape::TOOL_GROUP
            );
            let group_scroll = *m
                .vertical_scrolls
                .iter()
                .find(|&&id| m.within(id, group_surface))
                .expect("group scroll container");
            let scroll_group = |core: &mut Core<ApproxTextEngine>, m: &mut Mounted, y: f32| {
                core.set_scroll_offset(
                    group_scroll,
                    nsh_core::Point::new(Points(0.0), Points(y.max(0.0))),
                    0,
                );
                core.component_event(
                    group_scroll,
                    nsh_core::EventKind::Scroll,
                    &nsh_core::EventPayload::Scroll(nsh_core::Point::new(
                        Points(0.0),
                        Points(y.max(0.0)),
                    )),
                );
                m.collect(core);
            };
            let header_titles = ["item 2", "item 3", "item 4", "item 5"];
            let mut cursor_y = 0.0_f32;
            for (index, title) in header_titles.iter().enumerate() {
                scroll_group(&mut core, &mut m, cursor_y);
                let header = m.header(title);
                assert_eq!(
                    m.expanded[&header],
                    Some(false),
                    "opening group does not open children"
                );
                let surface = m.surface(header);
                assert!(
                    m.styles
                        .get(&surface)
                        .is_none_or(|s| s.background_color.is_transparent())
                );
                press(&mut core, &mut m, header);
                let header_y = (m.origin(header).1 - m.origin(group_scroll).1).max(0.0);
                cursor_y = header_y;
                scroll_group(&mut core, &mut m, cursor_y);
                let header = m.header(title);
                let surface = m.surface(header);
                assert_eq!(m.expanded[&header], Some(true));
                assert!(!m.focusable[&header]);
                let s = &m.styles[&surface];
                assert_eq!(s.background_color, color(ColorRole::Inset, dark));
                assert_eq!(
                    s.borders.uniform(),
                    Some((
                        Points(dimension::BORDER),
                        color(ColorRole::SoftBorder, dark)
                    ))
                );
                assert_eq!(s.border_radius.0, style::shape::CODE);
                assert_eq!(
                    divider_count(&m, surface),
                    if index == 0 { 2 } else { 1 },
                    "one header/body divider plus one between payload blocks"
                );
                assert!(!s.overflow_hidden, "focus ring must not be clipped");
                assert!(
                    m.origin(surface).0 + m.frames[&surface].size.width.0 <= width + 0.2,
                    "expanded surface stays inside reading edge"
                );
                for (&id, nested) in &m.styles {
                    if m.within(id, surface) {
                        assert!(
                            nested.background_color != color(ColorRole::Inset, dark),
                            "no nested inset: node={id}, header={header}"
                        );
                        assert!(
                            !nested.borders.is_visible() || nested.borders.uniform().is_none(),
                            "no nested frame {id}"
                        );
                    }
                }
                if index + 1 < header_titles.len() {
                    cursor_y = (cursor_y + m.frames[&surface].size.height.0).max(0.0);
                }
            }
            // Inspect tail items while scrolled near the end of the virtualized group.
            assert_type(
                &m,
                "thinking paragraph",
                crate::message::style::typography::TOOL_COMMAND,
            );
            assert_type(
                &m,
                "quoted thought",
                crate::message::style::typography::TOOL_COMMAND,
            );
            assert_type(&m, "thought heading", TOOL);
            let code = assert_type(
                &m,
                "code_start_",
                crate::message::style::typography::TOOL_COMMAND,
            );
            assert!(
                m.scrolls.iter().any(|&id| m.within(code, id)),
                "code still has local scroll owner"
            );
            let code_scroll = *m.scrolls.iter().find(|&&id| m.within(code, id)).unwrap();
            assert!(m.origin(code_scroll).0 + m.frames[&code_scroll].size.width.0 <= width + 0.2);
            assert_type(
                &m,
                "ANSI failure",
                crate::message::style::typography::TOOL_COMMAND,
            );
            assert_type(&m, "ordinary group prose", typography::BODY);
            if !child {
                let terminal_copy = m.copies(m.surface(m.header("item 5")))[0];
                press(&mut core, &mut m, terminal_copy);
                assert_eq!(
                    clipboard.text().as_deref(),
                    Some("\u{1b}[31mANSI failure\u{1b}[0m\nlast terminal line"),
                    "ANSI source is copied intact, not only visible text"
                );
            }
            // Scroll back to the top item to verify failure diagnostics, copy and retention.
            scroll_group(&mut core, &mut m, 0.0);
            let first_header = m.header("item 2");
            assert!(
                m.labels.keys().any(|s| s.contains("failure diagnostic")),
                "failure facts stay in AX"
            );
            let diagnostic = *m
                .texts
                .iter()
                .find(|(id, text)| {
                    text.text.starts_with("failure diagnostic") && m.within(**id, first_header)
                })
                .unwrap()
                .0;
            assert!(
                m.frames[&diagnostic].size.width.0 > 0.0,
                "failure stays visible"
            );
            let mut retained =
                HashSet::from([group, group_surface, first_header, m.surface(first_header)]);
            for prefix in ["unbroken_output_", "{\n"] {
                retained.insert(assert_type(
                    &m,
                    prefix,
                    crate::message::style::typography::TOOL_COMMAND,
                ));
            }
            let output = m.text("unbroken_output_");
            assert_eq!(m.texts[&output].text.to_string(), raw_output());
            let surface = m.surface(first_header);
            let output_x = m.origin(output).0;
            assert!((output_x - m.origin(surface).0 - dimension::BORDER - space::SM).abs() < 0.2);
            assert!(
                m.origin(output).1
                    >= m.origin(first_header).1 + m.frames[&first_header].size.height.0
            );
            let output_label = *m
                .texts
                .iter()
                .find(|(id, text)| text.text == "Output" && m.within(**id, surface))
                .unwrap()
                .0;
            for span in &m.texts[&output_label].spans {
                assert_eq!(span.style.font_size.0, typography::SECONDARY.size);
                assert_eq!(span.style.line_height.0, typography::SECONDARY.line_height);
            }
            assert!(m.within(output_label, surface));
            assert!(
                m.origin(m.text("Input")).1 > m.origin(output).1,
                "Output remains before Input"
            );
            let copies = m.copies(surface);
            assert_eq!(copies.len(), if child { 0 } else { 2 });
            if !child {
                let copy = *copies
                    .iter()
                    .min_by(|&&a, &&b| m.origin(a).1.total_cmp(&m.origin(b).1))
                    .unwrap();
                retained.insert(copy);
                press(&mut core, &mut m, copy);
                assert_eq!(clipboard.text().as_deref(), Some(raw_output().as_str()));
                let input_copy = *copies.iter().find(|&&id| id != copy).unwrap();
                press(&mut core, &mut m, input_copy);
                assert_eq!(
                    clipboard.text().as_deref(),
                    Some("{\"input\":42}"),
                    "copy raw JSON, not readable projection"
                );
            }
            m.retired.clear();
            press(&mut core, &mut m, first_header);
            assert!(m.styles[&surface].background_color.is_transparent());
            // Collapsing item 2 brings item 3 into the viewport without touching its disclosure
            // state.
            let second_header = m.header("item 3");
            assert_eq!(
                m.expanded[&second_header],
                Some(true),
                "independent child expansion"
            );
            press(&mut core, &mut m, first_header);
            press(&mut core, &mut m, group);
            press(&mut core, &mut m, group);
            core.set_viewport(nsh_core::Size::new(
                Points(if width == 320.0 { 760.0 } else { 320.0 }),
                Points(6000.0),
            ));
            m.collect(&mut core);
            assert!(
                retained.is_disjoint(&m.retired),
                "no payload/disclosure/copy remount on collapse or resize"
            );
            {
                let title = "item 2";
                let header = m.header(title);
                assert_eq!(m.expanded[&header], Some(true));
                let surface = m.surface(header);
                assert!(
                    m.origin(surface).0 + m.frames[&surface].size.width.0
                        <= if width == 320.0 { 760.2 } else { 320.2 }
                );
            }
            core.set_input_modality(nsh_core::platform::InputModality::Keyboard);
            core.set_states(first_header, nsh_core::tailwind::state::FOCUSED);
            m.collect(&mut core);
            assert!(!m.styles[&first_header].outline.is_visible());
            if !child {
                let copy = *copies
                    .iter()
                    .min_by(|&&a, &&b| m.origin(a).1.total_cmp(&m.origin(b).1))
                    .unwrap();
                press(&mut core, &mut m, copy);
                assert_eq!(
                    clipboard.text().as_deref(),
                    Some(raw_output().as_str()),
                    "full copy after resize"
                );
                let invalidate = m.labels["invalidate source"];
                press(&mut core, &mut m, invalidate);
                clipboard.set_text(Some("stale sentinel".into()));
                press(&mut core, &mut m, copy);
                assert_eq!(
                    clipboard.text().as_deref(),
                    Some("stale sentinel"),
                    "stale copy performs no write"
                );
            }
            eprintln!(
                "compact-items child={child} width={width} dark={dark}: same inset/border, computed 12/18.6, retained {} owners",
                retained.len()
            );
        }
    }
}

#[component]
fn UngroupedItems() -> impl IntoElement {
    nsh_core::element::set_tokens(style::tokens());
    let mut prose = row(409, 2, "standalone prose\n\n```text\nordinary fence\n```");
    prose.presentation = RowPresentation::Assistant;
    prose.sections[0].kind = ReadingKind::Markdown;
    let rows = signal(vec![
        technical(
            1,
            ActivityVisual::Tool,
            ReadingKind::Plain,
            "standalone payload",
        ),
        prose,
    ]);
    let current = computed(move || rows.get());
    let disclosures = signal(HashMap::new());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view().flex_col().w_full().child(each(
        move || rows.get(),
        |r| r.id,
        move |row, _| message_row(row, disclosures, current, RowStyle::Child, copy.read_only()),
    ))
}

#[test]
fn auxiliary_style_alone_does_not_compact_standalone_tools_or_ordinary_markdown() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(320.0), Points(1000.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.set_environment(Environment {
        dark: false,
        ..Default::default()
    });
    core.set_appearance(nsh_core::platform::Appearance::Light);
    core.mount_root(&Root::new::<UngroupedItems>(|| ()));
    let mut m = Mounted::default();
    m.collect(&mut core);
    let header = m.header("item 1");
    press(&mut core, &mut m, header);
    let surface = m.surface(header);
    assert!(
        m.styles
            .get(&surface)
            .is_none_or(|s| s.background_color.is_transparent())
    );
    assert_type(&m, "standalone payload", typography::BODY);
    assert_type(&m, "standalone prose", typography::BODY);
    let code = assert_type(&m, "ordinary fence", typography::CODE);
    assert!(m.scrolls.iter().any(|&id| m.within(code, id)));
    assert!(
        m.styles.iter().any(|(&id, style)| m.within(code, id)
            && !style.background_color.is_transparent()
            && style.border_radius.0 == style::shape::CODE
            && style.borders.is_visible()),
        "ordinary fences retain their own frame"
    );
}

fn typed_display_item(
    kind: crate::message::presentation::InformationKind,
    state: Option<ActivityState>,
    key: u64,
) -> DisplayRow {
    use crate::message::{
        content::Content,
        presentation::{
            DetailSection, DisplayBody, DisplayKey, InformationModel, SectionKind, SourceKey,
            SourceRef,
        },
    };
    let expandable = kind.supports_disclosure();
    let source = SourceRef {
        user: false,
        key: SourceKey(key),
        timeline_index: Some(0),
        epoch: None,
        block_index: 0,
    };
    DisplayRow {
        sent_at: None,
        key: DisplayKey(key),
        sources: vec![source.clone()],
        body: DisplayBody::Information(InformationModel {
            kind,
            label: None,
            summary: Default::default(),
            sections: vec![
                DetailSection {
                    kind: SectionKind::Detail,
                    sources: vec![source.clone()],
                    contents: vec![Content::text("")],
                },
                DetailSection {
                    kind: SectionKind::Input,
                    sources: vec![source.clone()],
                    contents: vec![Content::json(&serde_json::json!({"input":42}))],
                },
                DetailSection {
                    kind: SectionKind::Output,
                    sources: vec![source.clone()],
                    contents: vec![Content::text(format!(
                        "complete detail {}\nlast detail 中文",
                        "retained_output_".repeat(90)
                    ))],
                },
                DetailSection {
                    kind: SectionKind::Source,
                    sources: vec![source],
                    contents: vec![Content::text("private source envelope")],
                },
            ],
            expandable,
            error: state == Some(ActivityState::Failed),
            state,
            timing: None,
            execution_duration: Some(Duration::from_millis(2300)),
        }),
    }
}
fn info_kind(variant: u32) -> crate::message::presentation::InformationKind {
    use crate::message::presentation::InformationKind;
    match variant {
        0 => InformationKind::Notice(ExtensionNotificationLevel::Info),
        1 => InformationKind::Notice(ExtensionNotificationLevel::Warning),
        2 => InformationKind::Notice(ExtensionNotificationLevel::Error),
        3 => InformationKind::Diagnostic(DiagnosticOrigin::Unspecified),
        4 => InformationKind::MessageError,
        5 => InformationKind::Compaction,
        6 => InformationKind::Hook {
            state: HookState::Failed,
            live: true,
        },
        7 => InformationKind::Message(MessageRole::CompactionSummary),
        _ => InformationKind::HookRetention { omitted: 3 },
    }
}
#[derive(Clone, PartialEq, Props)]
struct TypedItemProps {
    variant: u32,
    child: bool,
    outcome: bool,
    failed: bool,
}
#[component]
fn TypedItem(props: TypedItemProps, _: Scope<NoEvent>) -> impl IntoElement {
    use crate::message::presentation::InformationKind;
    nsh_core::element::set_tokens(style::tokens());
    let kind = if props.outcome {
        if props.variant == 0 {
            InformationKind::Tool
        } else {
            InformationKind::Thinking
        }
    } else {
        info_kind(props.variant)
    };
    let mut groups = ActivityGroups::default();
    let mut item = typed_display_item(
        kind,
        props.outcome.then_some(if props.failed {
            ActivityState::Failed
        } else {
            ActivityState::Succeeded
        }),
        1,
    );
    if props.variant >= 9 {
        let crate::message::presentation::DisplayBody::Information(info) = &mut item.body else {
            unreachable!()
        };
        info.sections.retain(|s| {
            if props.variant == 9 {
                s.kind == crate::message::presentation::SectionKind::Source
            } else {
                s.kind == crate::message::presentation::SectionKind::Detail
            }
        });
    }
    groups.rows.push(item);
    let rows = signal(rows::project(
        421,
        &groups,
        &SessionLocale::new(Default::default()),
        None,
    ));
    let stale = signal(false);
    let current = computed(move || {
        let mut live = rows.get();
        if stale.get() {
            for section in &mut live[0].sections {
                section.text = "updated source".into();
            }
        }
        live
    });
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    let disclosures = signal(HashMap::new());
    view()
        .flex_col()
        .w_full()
        .child(
            nsh_base::button()
                .accessibility_label(Some("invalidate typed source".into()))
                .on_press(move || stale.set(true)),
        )
        .child(each(
            move || rows.get(),
            |r| r.id,
            move |r, _| {
                message_row(
                    r,
                    disclosures,
                    current,
                    if props.child {
                        RowStyle::Child
                    } else {
                        RowStyle::Session
                    },
                    copy.read_only(),
                )
            },
        ))
}
fn mounted_typed(
    props: TypedItemProps,
    width: f32,
    dark: bool,
) -> (
    Core<ApproxTextEngine>,
    Mounted,
    Arc<nsh_core::clipboard::MemoryClipboard>,
) {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(width), Points(5000.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.set_environment(Environment {
        dark,
        ..Default::default()
    });
    core.set_appearance(if dark {
        nsh_core::platform::Appearance::Dark
    } else {
        nsh_core::platform::Appearance::Light
    });
    let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::default());
    core.set_clipboard(Some(clipboard.clone()));
    core.mount_root(&Root::new::<TypedItem>(move || props.clone()));
    let mut m = Mounted::default();
    m.collect(&mut core);
    (core, m, clipboard)
}
fn divider_count(m: &Mounted, surface: NodeId) -> usize {
    m.styles
        .iter()
        .filter(|(id, s)| {
            m.within(**id, surface)
                && s.borders.widths.top.0 == dimension::BORDER
                && s.borders.widths.right.0 == 0.0
                && s.borders.widths.bottom.0 == 0.0
                && s.borders.widths.left.0 == 0.0
                && m.frames[id].size.width.0 > 0.0
        })
        .count()
}

#[test]
fn typed_information_folds_by_kind_and_keeps_sections_and_copy() {
    for variant in 0..=8 {
        for child in [false, true] {
            for (width, dark) in [(320.0, false), (760.0, false), (320.0, true), (760.0, true)] {
                let props = TypedItemProps {
                    variant,
                    child,
                    outcome: false,
                    failed: false,
                };
                let (mut core, mut m, clipboard) = mounted_typed(props, width, dark);
                let mut groups = ActivityGroups::default();
                groups
                    .rows
                    .push(typed_display_item(info_kind(variant), None, 1));
                let expected =
                    rows::project(421, &groups, &SessionLocale::new(Default::default()), None)
                        .remove(0);
                if matches!(variant, 5 | 7) {
                    assert!(expected.status_only);
                    assert!(!expected.disclosure && !expected.expandable);
                    assert!(expected.sections.is_empty());
                    let title = m.text(&expected.title);
                    assert!(
                        !m.expanded
                            .iter()
                            .any(|(&id, expanded)| expanded.is_some() && m.within(title, id))
                    );
                    assert!(
                        !m.texts
                            .values()
                            .any(|text| text.text.contains("complete detail"))
                    );
                    continue;
                }
                let header = expected.disclosure.then(|| m.header(&expected.title));
                let detail = if let Some(header) = header {
                    press(&mut core, &mut m, header);
                    m.text("complete detail")
                } else {
                    m.text("complete detail")
                };
                assert_eq!(
                    expected.disclosure,
                    matches!(variant, 0..=4 | 6),
                    "notices, diagnostics and failures fold by kind"
                );
                for span in &m.texts[&detail].spans {
                    assert_eq!(
                        span.style.font_size.0,
                        crate::message::style::typography::TOOL_COMMAND.size,
                        "Info variant {variant}"
                    );
                    assert_eq!(
                        span.style.line_height.0,
                        crate::message::style::typography::TOOL_COMMAND.line_height
                    );
                }
                let surface = if let Some(level) = expected.alert {
                    let surface = m.surface(header.expect("alert rows disclose"));
                    let style = &m.styles[&surface];
                    let expected_wash = match level {
                        FeedbackLevel::Error => Some(tint_color(ColorRole::DangerWash, 0.12, dark)),
                        FeedbackLevel::Warning => Some(tint_color(ColorRole::Warning, 0.12, dark)),
                        FeedbackLevel::Info => None,
                    };
                    assert_eq!(
                        style.background_color,
                        expected_wash.unwrap_or(nsh_core::Color::rgba(0, 0, 0, 0)),
                        "alert row wash for {variant:?}"
                    );
                    assert!(
                        !style.borders.is_visible(),
                        "alert row has no pill border for {variant:?}"
                    );
                    surface
                } else {
                    *m.styles
                        .iter()
                        .find(|(id, s)| {
                            m.within(detail, **id)
                                && s.background_color == color(ColorRole::Inset, dark)
                                && s.borders
                                    .uniform()
                                    .is_some_and(|(w, _)| w.0 == dimension::BORDER)
                        })
                        .unwrap()
                        .0
                };
                assert_eq!(
                    divider_count(&m, surface),
                    2,
                    "empty and Source blocks produce no phantom divider"
                );
                for (&id, nested) in &m.styles {
                    if m.within(id, surface) {
                        assert!(
                            !nested.borders.is_visible() || nested.borders.uniform().is_none(),
                            "Info has no nested thick frame"
                        );
                        assert_ne!(
                            nested.background_color,
                            color(ColorRole::Inset, dark),
                            "Info shares one outer surface"
                        );
                    }
                }
                assert!(m.origin(surface).0 + m.frames[&surface].size.width.0 <= width + 0.2);
                let output = expected
                    .sections
                    .iter()
                    .find(|s| s.text.starts_with("complete detail"))
                    .unwrap();
                let visible = if output.kind == ReadingKind::Markdown {
                    morino_ui_text::markdown::prepare(output.text.to_string().into())
                        .document()
                        .plain_text()
                } else {
                    output.text.to_string()
                };
                assert_eq!(
                    m.texts[&detail].text, visible,
                    "complete prepared reading, not a bounded preview"
                );
                assert!(
                    !m.texts
                        .values()
                        .any(|t| t.text.contains("private source envelope"))
                );
                assert!(
                    m.labels.keys().all(|l| !l.contains("operation")),
                    "information is not an execution count"
                );
                let copies = m
                    .copies(surface)
                    .into_iter()
                    .filter(|id| m.frames[id].size.width.0 > 0.0)
                    .collect::<Vec<_>>();
                assert_eq!(copies.len(), if child { 0 } else { 2 });
                if !child {
                    for &copy in &copies {
                        press(&mut core, &mut m, copy);
                        assert!(
                            expected
                                .sections
                                .iter()
                                .any(|s| Some(s.text.as_ref()) == clipboard.text().as_deref())
                        );
                    }
                    let invalidate = m.labels["invalidate typed source"];
                    press(&mut core, &mut m, invalidate);
                    clipboard.set_text(Some("sentinel".into()));
                    press(&mut core, &mut m, copies[0]);
                    assert_eq!(clipboard.text().as_deref(), Some("sentinel"));
                }
            }
        }
    }
}

#[test]
fn typed_tool_and_thinking_terminal_icons_replace_only_redundant_state_and_keep_duration_and_details()
 {
    for variant in [0, 1] {
        for failed in [false, true] {
            for child in [false, true] {
                for (width, dark) in [(320.0, false), (760.0, false), (320.0, true), (760.0, true)]
                {
                    let (mut core, mut m, _) = mounted_typed(
                        TypedItemProps {
                            variant,
                            child,
                            outcome: true,
                            failed,
                        },
                        width,
                        dark,
                    );
                    let state = if failed {
                        ActivityState::Failed
                    } else {
                        ActivityState::Succeeded
                    };
                    let status = SessionLocale::new(Default::default())
                        .text(crate::message::locale::activity_state(state));
                    let header = *m
                        .labels
                        .iter()
                        .find(|(label, _)| label.starts_with("Expand ") && label.contains(&status))
                        .unwrap()
                        .1;
                    assert!(
                        m.labels
                            .keys()
                            .any(|l| l.contains(&status) && l.contains("2.3s")),
                        "AX retains typed state AND duration"
                    );
                    assert!(
                        !m.texts.iter().any(|(id, t)| m.within(*id, header)
                            && t.text == status
                            && m.frames[id].size.width.0 > 0.0),
                        "no redundant terminal state word"
                    );
                    let duration = *m
                        .texts
                        .iter()
                        .find(|(id, t)| m.within(**id, header) && t.text == "2.3s")
                        .unwrap()
                        .0;
                    assert!(
                        m.frames[&duration].size.width.0 > 0.0,
                        "Thinking duration must not disappear with status"
                    );
                    assert!(
                        m.stroke_colors.iter().any(|(&id, c)| m.within(id, header)
                            && *c
                                == color(
                                    if failed {
                                        ColorRole::Danger
                                    } else {
                                        ColorRole::Success
                                    },
                                    dark
                                )
                            && m.frames[&id].size.width.0 > 0.0),
                        "same typed outcome icon as Tool"
                    );
                    press(&mut core, &mut m, header);
                    let detail = m.text("complete detail");
                    assert!(
                        m.frames[&detail].size.height.0 > 0.0,
                        "error/source detail stays readable"
                    );
                    assert!(
                        m.origin(detail).1 < m.origin(m.text("Input")).1,
                        "terminal output stays before input for Tool and Thinking"
                    );
                }
            }
        }
    }
}

#[test]
fn compact_information_empty_and_source_only_have_no_phantom_blocks_or_actions() {
    for variant in [9, 10] {
        let (_, m, _) = mounted_typed(
            TypedItemProps {
                variant,
                child: false,
                outcome: false,
                failed: false,
            },
            320.0,
            false,
        );
        let surface = *m
            .styles
            .iter()
            .find(|(_, s)| {
                s.background_color == color(ColorRole::Inset, false)
                    && s.borders
                        .uniform()
                        .is_some_and(|(w, _)| w.0 == dimension::BORDER)
            })
            .unwrap()
            .0;
        assert_eq!(divider_count(&m, surface), 0);
        assert!(m.copies(surface).is_empty());
        assert!(
            !m.texts
                .values()
                .any(|t| t.text.contains("private source envelope"))
        );
    }
}

#[derive(Clone, PartialEq, Props)]
struct CanonicalNoticeProps {
    /// 0 Info, 1 Warning, 2 Error: Props cannot carry a domain enum directly.
    level: u32,
}
#[component]
fn CanonicalNotice(props: CanonicalNoticeProps, _: Scope<NoEvent>) -> impl IntoElement {
    use crate::message::{
        input::{TranscriptRead, TranscriptRevision},
        presentation::Presentation,
    };
    nsh_core::element::set_tokens(style::tokens());
    let level = match props.level {
        1 => ExtensionNotificationLevel::Warning,
        2 => ExtensionNotificationLevel::Error,
        _ => ExtensionNotificationLevel::Info,
    };
    let timeline = [TimelineItem::Notification {
        message: raw_output(),
        level,
    }];
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(
        TranscriptRead {
            timeline: &timeline,
            history_entries: &[],
            timeline_sequences: &[],
            suspended_streams: &[],
            live_messages: &[],
            streaming: None,
            streaming_hidden: false,
            phase: &ConversationPhase::Settled,
            activities: &activities,
            tool_timings: None,
            sources: TranscriptRevision::Canonical(0),
            stream: TranscriptRevision::NoStream,
            active: None,
            retained: None,
            completed: &[],
            work_started_at: None,
        },
        |_, _| true,
    );
    let mut groups = ActivityGroups::default();
    groups.rebuild(&p.rows, |_| false);
    let rows = signal(canonical_children(rows::project(
        422,
        &groups,
        &SessionLocale::new(Default::default()),
        None,
    )));
    let current = computed(move || rows.get());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    let disclosures = signal(HashMap::new());
    view().flex_col().w_full().child(each(
        move || rows.get(),
        |r| r.id,
        move |r, _| message_row(r, disclosures, current, RowStyle::Session, copy.read_only()),
    ))
}
#[test]
fn canonical_info_notice_folds_by_tone_and_copies_full_original() {
    for (level, tone, title) in [
        (0, ColorRole::Accent, "Info"),
        (1, ColorRole::Warning, "Warning"),
        (2, ColorRole::Danger, "Error"),
    ] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(320.0), Points(3000.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.set_appearance(nsh_core::platform::Appearance::Light);
        let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::default());
        core.set_clipboard(Some(clipboard.clone()));
        core.mount_root(&Root::new::<CanonicalNotice>(move || {
            CanonicalNoticeProps { level }
        }));
        let mut m = Mounted::default();
        m.collect(&mut core);
        let header = m.header(title);
        press(&mut core, &mut m, header);
        let payload = assert_type(
            &m,
            "unbroken_output_",
            crate::message::style::typography::TOOL_COMMAND,
        );
        assert!(
            m.frames[&payload].size.height.0 > 0.0,
            "opening the notice reveals its full text"
        );
        let surface = m.surface(header);
        let style = &m.styles[&surface];
        let expected = match level {
            2 => tint_color(ColorRole::DangerWash, 0.12, false),
            1 => tint_color(ColorRole::Warning, 0.12, false),
            _ => nsh_core::Color::rgba(0, 0, 0, 0),
        };
        assert_eq!(
            style.background_color, expected,
            "folded notice keeps a quiet tone wash (or none for info)"
        );
        assert!(
            !style.borders.is_visible(),
            "alert rows have no outlined pill frame"
        );
        let _ = tone;
        assert!(
            m.labels.keys().all(|label| !label.contains("operation")),
            "notice is not an execution group"
        );
        let copy = *m.copy_nodes.iter().next().unwrap();
        press(&mut core, &mut m, copy);
        assert_eq!(clipboard.text().as_deref(), Some(raw_output().as_str()));
    }
}

fn ordinary_role_source(custom: bool) -> String {
    format!(
        "{} payload {} 完整全文",
        if custom { "custom" } else { "system" },
        "ordinary source ".repeat(90)
    )
}

/// Exercise exactly the canonical projection path, including neighboring real
/// activities. Ordinary messages must split, not inflate or join, those chains.
fn canonical_ordinary_roles() -> Vec<TranscriptRow> {
    use crate::message::{
        input::{TranscriptRead, TranscriptRevision},
        presentation::Presentation,
    };
    let tool = |id: &str| {
        TimelineItem::Message(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::ToolCall {
                id: id.into(),
                name: "actual tool".into(),
                arguments: serde_json::json!({}).into(),
                argument_buffer: String::new(),
            }],
            serde_json::json!({}),
        ))
    };
    let thinking = || {
        TimelineItem::Message(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Thinking("actual thought".into())],
            serde_json::json!({}),
        ))
    };
    let ordinary = |custom| {
        TimelineItem::Message(NormalizedMessage::new(
            if custom {
                MessageRole::Custom("Info Tool Thinking failed".into())
            } else {
                MessageRole::System
            },
            vec![ContentBlock::Text(ordinary_role_source(custom))],
            serde_json::json!({}),
        ))
    };
    let timeline = [
        tool("before"),
        thinking(),
        ordinary(false),
        tool("between"),
        ordinary(true),
        thinking(),
    ];
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(
        TranscriptRead::new(
            &timeline,
            None,
            false,
            &ConversationPhase::Settled,
            &activities,
            TranscriptRevision::Canonical(0),
            TranscriptRevision::NoStream,
            None,
            None,
            &[],
            None,
        ),
        |_, _| true,
    );
    let mut groups = ActivityGroups::default();
    groups.rebuild(&p.rows, |_| false);
    rows::project(423, &groups, &SessionLocale::new(Default::default()), None)
}

#[derive(Clone, PartialEq, Props)]
struct OrdinaryRolesProps {
    child: bool,
}
#[component]
fn OrdinaryRoles(props: OrdinaryRolesProps, _: Scope<NoEvent>) -> impl IntoElement {
    nsh_core::element::set_tokens(style::tokens());
    let source = signal(canonical_children(canonical_ordinary_roles()));
    let stale = signal(false);
    let current = computed(move || {
        let mut live = source.get();
        if stale.get() {
            for row in &mut live {
                for section in &mut row.sections {
                    if section.text.starts_with("system payload")
                        || section.text.starts_with("custom payload")
                    {
                        section.text = "replacement source".into();
                    }
                }
            }
        }
        live
    });
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    let disclosures = signal(HashMap::new());
    view()
        .flex_col()
        .w_full()
        .child(
            nsh_base::button()
                .accessibility_label(Some("invalidate ordinary sources".into()))
                .on_press(move || stale.set(true)),
        )
        .child(each(
            move || source.get(),
            |r| r.id,
            move |r, _| {
                message_row(
                    r,
                    disclosures,
                    current,
                    if props.child {
                        RowStyle::Child
                    } else {
                        RowStyle::Session
                    },
                    copy.read_only(),
                )
            },
        ))
}

#[test]
fn canonical_system_custom_are_readable_without_fold_and_keep_exact_stale_safe_copy() {
    for child in [false, true] {
        for (width, dark) in [(320.0, false), (760.0, false), (320.0, true), (760.0, true)] {
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(width), Points(6000.0)),
            );
            core.set_components(nsh_base::registry());
            core.set_content_culling(false);
            core.set_environment(Environment {
                dark,
                ..Default::default()
            });
            core.set_appearance(if dark {
                nsh_core::platform::Appearance::Dark
            } else {
                nsh_core::platform::Appearance::Light
            });
            let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::default());
            core.set_clipboard(Some(clipboard.clone()));
            core.mount_root(&Root::new::<OrdinaryRoles>(move || OrdinaryRolesProps {
                child,
            }));
            let mut m = Mounted::default();
            m.collect(&mut core);
            let mut copies = Vec::new();
            for custom in [false, true] {
                let prefix = if custom {
                    "custom payload"
                } else {
                    "system payload"
                };
                let payload = assert_type(&m, prefix, typography::BODY);
                assert!(
                    m.frames[&payload].size.height.0 > 0.0 && m.frames[&payload].size.width.0 > 0.0,
                    "{prefix} is readable by default, without expanding an execution group"
                );
                assert_eq!(
                    m.texts[&payload].text,
                    ordinary_role_source(custom),
                    "full original prose, not summary"
                );
                assert!(m.origin(payload).0 + m.frames[&payload].size.width.0 <= width + 0.2);
                assert!(
                    !m.expanded
                        .iter()
                        .any(|(&id, expanded)| expanded.is_some() && m.within(payload, id)),
                    "ordinary prose has no disclosure ancestor"
                );
                assert!(
                    !m.styles.iter().any(|(&id, style)| m.within(payload, id)
                        && style.background_color == color(ColorRole::Inset, dark)),
                    "ordinary prose is not a compact execution card"
                );
                if !child {
                    let mut ancestor = payload;
                    let copy = loop {
                        ancestor = m.parents[&ancestor];
                        let candidates = m.copies(ancestor);
                        if candidates.len() == 1 {
                            break candidates[0];
                        }
                    };
                    press(&mut core, &mut m, copy);
                    assert_eq!(
                        clipboard.text().as_deref(),
                        Some(ordinary_role_source(custom).as_str())
                    );
                    copies.push(copy);
                }
            }
            if child {
                assert!(m.copy_nodes.is_empty(), "existing auxiliary no-Copy policy");
            }
            let projected = canonical_ordinary_roles();
            let groups = projected.iter().filter(|r| r.group).collect::<Vec<_>>();
            assert_eq!(
                groups.len(),
                1,
                "ordinary intermediate messages join the work turn"
            );
            assert_eq!(groups[0].children.len(), 6);
            assert_eq!(
                groups[0].status, "4 operations",
                "ordinary messages do not inflate counts"
            );
            assert_eq!(projected.len(), 1);
            let expected_visuals = [vec![
                ActivityVisual::Tool,
                ActivityVisual::Thinking,
                ActivityVisual::Other,
                ActivityVisual::Tool,
                ActivityVisual::Other,
                ActivityVisual::Thinking,
            ]];
            for (group, expected) in groups.iter().zip(expected_visuals) {
                assert_eq!(
                    group
                        .children
                        .iter()
                        .map(|r| r.activity_visual)
                        .collect::<Vec<_>>(),
                    expected
                );
                assert!(
                    group.disclosure && group.expandable,
                    "work-turn wrapper owns the fold; canonical payload fixture remains independent"
                );
            }
            for ordinary in projected[0]
                .children
                .iter()
                .filter(|r| r.presentation == RowPresentation::Assistant)
            {
                assert!(!ordinary.disclosure && !ordinary.expandable && !ordinary.compact_info);
                assert!(ordinary.status.is_empty() && ordinary.title.is_empty());
                assert_eq!(ordinary.sections.len(), 1);
            }
            if !child {
                let invalidate = m.labels["invalidate ordinary sources"];
                press(&mut core, &mut m, invalidate);
                for copy in copies {
                    clipboard.set_text(Some("stale sentinel".into()));
                    press(&mut core, &mut m, copy);
                    assert_eq!(
                        clipboard.text().as_deref(),
                        Some("stale sentinel"),
                        "stale original callbacks reject changed content"
                    );
                }
            }
        }
    }
}

#[test]
fn folded_alert_rows_hide_severity_prefix_and_show_icon_plus_log_summary() {
    #[derive(Clone, PartialEq, Props)]
    struct AlertProps {
        variant: u32,
    }

    #[component]
    fn AlertFixture(props: AlertProps, _: Scope<NoEvent>) -> impl IntoElement {
        nsh_core::element::set_tokens(style::tokens());
        let mut groups = ActivityGroups::default();
        let mut item = typed_display_item(info_kind(props.variant), None, 1);
        let crate::message::presentation::DisplayBody::Information(info) = &mut item.body else {
            unreachable!()
        };
        info.summary.preview = "2026-11-25 ERROR sample log line".into();
        groups.rows.push(item);
        let rows = signal(rows::project(
            421,
            &groups,
            &SessionLocale::new(Default::default()),
            None,
        ));
        let current = computed(move || rows.get());
        let disclosures = signal(HashMap::new());
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(Default::default()))),
            SignalEquals::Never,
        );
        view().flex_col().w_full().child(each(
            move || rows.get(),
            |r| r.id,
            move |r, _| message_row(r, disclosures, current, RowStyle::Child, copy.read_only()),
        ))
    }

    for variant in [1, 2, 3, 4] {
        let mut groups = ActivityGroups::default();
        let mut item = typed_display_item(info_kind(variant), None, 1);
        let crate::message::presentation::DisplayBody::Information(info) = &mut item.body else {
            unreachable!()
        };
        info.summary.preview = "2026-11-25 ERROR sample log line".into();
        groups.rows.push(item);
        let expected =
            rows::project(421, &groups, &SessionLocale::new(Default::default()), None).remove(0);
        assert!(expected.alert.is_some());
        assert!(!expected.summary.is_empty());

        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(480.0), Points(400.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<AlertFixture>(move || AlertProps { variant }));
        let mut m = Mounted::default();
        m.collect(&mut core);

        let header_id = m.header(&expected.title);
        let title_id = m
            .texts
            .iter()
            .find(|(id, span)| span.text == expected.title && m.within(**id, header_id))
            .map(|(id, _)| *id);
        if let Some(id) = title_id {
            assert_eq!(
                m.frames[&id].size,
                nsh_core::Size::new(Points(0.0), Points(0.0)),
                "alert row variant {variant} must hide severity label '{}'",
                expected.title
            );
        }
        let summary_id = *m
            .texts
            .iter()
            .find(|(id, text)| {
                text.text.starts_with(&expected.summary) && m.within(**id, header_id)
            })
            .unwrap()
            .0;
        assert!(
            m.frames[&summary_id].size.width.0 > 0.0 && m.frames[&summary_id].size.height.0 > 0.0,
            "log summary must remain visible for alert row variant {variant}, frame={:?}",
            m.frames[&summary_id]
        );
    }
}

#[test]
fn expanded_group_omits_vertical_guide_and_uses_compact_child_indent() {
    for (width, expected_inset) in [
        (760.0, TOOL_GROUP_CHILD_INSET_START),
        (320.0, MOBILE_TOOL_GROUP_CHILD_INSET_START),
    ] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(width), Points(800.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<CompactItems>(|| CompactItemsProps {
            child: false,
        }));
        let mut m = Mounted::default();
        m.collect(&mut core);
        let group = m.header("chain");
        let group_surface = m.surface(group);
        press(&mut core, &mut m, group);

        // No 1pt vertical guide bar should be rendered inside the expanded group.
        let vertical_guide = m.styles.iter().find(|(id, s)| {
            m.within(**id, group_surface)
                && !s.background_color.is_transparent()
                && m.frames.get(*id).is_some_and(|f| {
                    (f.size.width.0 - dimension::BORDER).abs() < 0.1 && f.size.height.0 > 10.0
                })
        });
        assert!(
            vertical_guide.is_none(),
            "width={width}: expanded group must not render vertical guide line, found {vertical_guide:?}"
        );

        let child_header = m.header("item 2");
        let group_x = m.origin(group_surface).0;
        let child_x = m.origin(child_header).0;
        let actual_inset = child_x - group_x - dimension::BORDER;
        assert!(
            (actual_inset - expected_inset).abs() < 0.5,
            "width={width}: expected child inset {expected_inset}, got {actual_inset}"
        );
        assert!(
            actual_inset
                < crate::message::style::dimension::ACTIVITY_ICON
                    + crate::message::style::dimension::TOOL_ROW_GAP
                    - 1.0,
            "width={width}: child inset must be tighter than old icon+gap indent"
        );
    }
}

mod diagnostic_report;
mod literal_output;
