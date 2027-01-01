use std::{collections::HashMap, sync::Arc};

use nsh_core::{
    ApproxTextEngine, AttributedText, Bounds, Core, EventKind, EventPayload, MountBatch, MountItem,
    NodeId, PayloadValue, Point, Points, ROOT_ID, Size, ViewKind,
    element::Root,
    geometry::{point, size},
    prelude::*,
    selection::{ListedText, SelectionModel, SelectionTexts, TextPosition, TextTree, list_texts},
};

use super::{markdown::smooth_markdown, smooth_text};

#[derive(Default)]
struct TestNode {
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    frame: Bounds<Points>,
    text: Option<(Arc<AttributedText>, Bounds<Points>)>,
    selectable_view: bool,
    hidden: bool,
    continues_text: bool,
    document_line: Option<u32>,
    events: nsh_core::EventMask,
    canvas_ops: usize,
}

struct MountedTree {
    nodes: HashMap<NodeId, TestNode>,
}

impl MountedTree {
    fn new() -> Self {
        let mut nodes = HashMap::new();
        nodes.insert(ROOT_ID, TestNode::default());
        Self { nodes }
    }

    fn apply(&mut self, batch: &MountBatch) {
        for item in &batch.items {
            match item {
                MountItem::Create { id, kind } => {
                    let _ = kind;
                    self.nodes.entry(*id).or_default();
                }
                MountItem::Delete { id } => {
                    self.detach(*id);
                    self.nodes.remove(id);
                }
                MountItem::Remove { id } => {
                    self.detach(*id);
                }
                MountItem::Insert {
                    parent,
                    child,
                    before,
                } => {
                    self.detach(*child);
                    self.nodes.entry(*child).or_default().parent = Some(*parent);
                    let parent_node = self.nodes.entry(*parent).or_default();
                    if let Some(before_id) = before
                        && let Some(pos) = parent_node.children.iter().position(|c| c == before_id)
                    {
                        parent_node.children.insert(pos, *child);
                    } else {
                        parent_node.children.push(*child);
                    }
                }
                MountItem::Frame { id, frame } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        node.frame = *frame;
                    }
                }
                MountItem::ViewStyle { id, style } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        node.hidden = style.hidden;
                    }
                }
                MountItem::ViewProps { id, props } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        node.selectable_view = props.selectable_view;
                        node.continues_text = props.continues_text;
                        node.document_line = props.document_line;
                    }
                }
                MountItem::Text {
                    id, text, content, ..
                } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        node.text = Some((Arc::clone(text), *content));
                    }
                }
                MountItem::Events { id, events } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        node.events = *events;
                    }
                }
                MountItem::Canvas { id, drawing } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        node.canvas_ops = drawing.ops.len();
                    }
                }
                _ => {}
            }
        }
    }

    fn detach(&mut self, id: NodeId) {
        let parent = self.nodes.get_mut(&id).and_then(|n| n.parent.take());
        if let Some(pid) = parent
            && let Some(pnode) = self.nodes.get_mut(&pid)
        {
            pnode.children.retain(|&c| c != id);
        }
    }

    fn first_selectable_area(&self) -> NodeId {
        let mut stack = vec![ROOT_ID];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.get(&id) {
                if node.selectable_view {
                    return id;
                }
                for &c in node.children.iter().rev() {
                    stack.push(c);
                }
            }
        }
        panic!("no selectable area found in mounted tree");
    }

    fn painted_canvases_in_subtree(&self, root: NodeId) -> usize {
        let mut count = 0;
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.get(&id) {
                if node.canvas_ops > 0 {
                    count += 1;
                }
                stack.extend(node.children.iter().copied());
            }
        }
        count
    }

    fn painted_canvas_for_text(&self, text_id: NodeId) -> usize {
        let Some(parent_id) = self.nodes.get(&text_id).and_then(|n| n.parent) else {
            return 0;
        };
        let Some(parent) = self.nodes.get(&parent_id) else {
            return 0;
        };
        parent
            .children
            .iter()
            .filter_map(|cid| self.nodes.get(cid))
            .filter(|n| n.canvas_ops > 0)
            .count()
    }
}

impl TextTree for &MountedTree {
    type View = NodeId;

    fn hidden(&self, view: &NodeId) -> bool {
        self.nodes.get(view).is_none_or(|n| n.hidden)
    }

    fn text(&self, view: &NodeId) -> Option<(Arc<AttributedText>, Bounds<Points>)> {
        self.nodes.get(view)?.text.clone()
    }

    fn children(&self, view: &NodeId, out: &mut Vec<(NodeId, Bounds<Points>)>) {
        if let Some(node) = self.nodes.get(view) {
            for &child in &node.children {
                if let Some(cn) = self.nodes.get(&child) {
                    out.push((child, cn.frame));
                }
            }
        }
    }
}

struct MountedTexts<'a> {
    tree: &'a MountedTree,
    listed: Vec<ListedText<NodeId>>,
}

impl<'a> MountedTexts<'a> {
    fn collect(tree: &'a MountedTree, area: NodeId) -> Self {
        let listed = list_texts(&tree, &area);
        Self { tree, listed }
    }
}

impl SelectionTexts for MountedTexts<'_> {
    fn len(&self) -> usize {
        self.listed.len()
    }

    fn content(&self, i: usize) -> &str {
        &self.listed[i].text.text
    }

    fn copied(&self, i: usize, range: std::ops::Range<u32>) -> String {
        self.listed[i].text.copied_text(range)
    }

    fn attributed(&self, i: usize) -> Option<&AttributedText> {
        Some(&self.listed[i].text)
    }

    fn frame(&self, i: usize) -> Bounds<Points> {
        self.listed[i].frame
    }

    fn offset_at(&self, _i: usize, _p: Point<Points>) -> u32 {
        0
    }

    fn key(&self, i: usize) -> u64 {
        u64::from(self.listed[i].view)
    }

    fn continues(&self, i: usize) -> bool {
        self.tree
            .nodes
            .get(&self.listed[i].view)
            .is_some_and(|n| n.continues_text)
    }

    fn marker(&self, i: usize) -> Option<&str> {
        self.listed[i].marker.as_deref()
    }

    fn document_line(&self, i: usize) -> Option<u32> {
        self.tree.nodes.get(&self.listed[i].view)?.document_line
    }

    fn range_bounds(&self, _i: usize, _range: std::ops::Range<u32>) -> Option<Bounds<Points>> {
        Some(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(10.0), px(10.0)),
        ))
    }
}

fn flush_text_layout(core: &mut Core<ApproxTextEngine>) {
    let mut events = Vec::new();
    core.take_events(&mut events);
    for ev in events {
        if let nsh_core::element::JsEvent::Event(id, kind, payload) = ev
            && kind == EventKind::TextLayout
        {
            core.component_event(id, kind, &payload);
        }
    }
}

fn commit_and_sync(core: &mut Core<ApproxTextEngine>, tree: &mut MountedTree) -> MountBatch {
    let batch = core.commit().unwrap();
    tree.apply(&batch);
    flush_text_layout(core);
    let follow_up = core.commit();
    if let Some(ref b) = follow_up {
        tree.apply(b);
        flush_text_layout(core);
    }
    batch
}

fn dispatch_selection(
    core: &mut Core<ApproxTextEngine>,
    tree: &mut MountedTree,
    area: NodeId,
    text: &str,
    start: u32,
) {
    let payload = EventPayload::Map(vec![
        ("text", PayloadValue::Str(text.to_owned())),
        ("start", PayloadValue::Number(f64::from(start))),
        ("dragging", PayloadValue::Bool(false)),
    ]);
    core.component_event(area, EventKind::SelectionChange, &payload);
    if let Some(batch) = core.commit() {
        tree.apply(&batch);
    }
}

fn select_all_copy_and_paint(
    core: &mut Core<ApproxTextEngine>,
    tree: &mut MountedTree,
    area: NodeId,
) -> (String, Option<String>, Vec<NodeId>) {
    let (plain, html, start, ids) = {
        let texts = MountedTexts::collect(tree, area);
        let mut model = SelectionModel::new();
        assert!(
            model.select_all(&texts),
            "expected non-empty selectable texts"
        );
        let plain = model.text(&texts);
        let html = model.html(&texts);
        let start = model.start_offset(&texts);
        let ids: Vec<NodeId> = texts.listed.iter().map(|t| t.view).collect();
        (plain, html, start, ids)
    };
    dispatch_selection(core, tree, area, &plain, start);
    (plain, html, ids)
}

#[test]
fn smooth_text_mounts_canvas_behind_text_and_paints_on_selection() {
    #[component]
    fn Probe() -> impl IntoElement {
        smooth_text()
            .text("Hello smooth selection")
            .font_size(Some(14.0))
            .line_height(Some(21.0))
            .selectable(true)
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.0), Points(300.0)));
    core.mount_root(&Root::new::<Probe>(|| ()));
    let batch = core.commit().unwrap();
    let has_canvas_node = batch.items.iter().any(|item| {
        matches!(
            item,
            MountItem::Create {
                kind: ViewKind::Canvas,
                ..
            }
        )
    });
    assert!(has_canvas_node, "expected Canvas node created behind text");

    let mut selection_targets = Vec::new();
    for item in &batch.items {
        if let MountItem::Create { id, .. } = item
            && core.listens(*id, EventKind::SelectionChange)
        {
            selection_targets.push(*id);
        }
    }
    assert!(
        !selection_targets.is_empty(),
        "expected selectable container listening for SelectionChange"
    );
    flush_text_layout(&mut core);
    let payload = EventPayload::Map(vec![
        ("text", PayloadValue::Str("smooth".into())),
        ("start", PayloadValue::Number(6.0)),
        ("dragging", PayloadValue::Bool(false)),
    ]);
    for target in selection_targets {
        core.component_event(target, EventKind::SelectionChange, &payload);
    }
    let sel_batch = core.commit().unwrap();
    let painted_canvas = sel_batch.items.iter().any(|item| match item {
        MountItem::Canvas { drawing, .. } => !drawing.ops.is_empty(),
        _ => false,
    });
    assert!(
        painted_canvas,
        "expected non-empty rounded selection Canvas drawing"
    );
}

#[test]
fn smooth_markdown_mounts_canvas_layers_for_prose_list_table_and_code() {
    #[component]
    fn Probe() -> impl IntoElement {
        smooth_markdown()
            .markdown("# Title\n\nParagraph with `code`.\n\n- one\n- two\n\n```rust\nfn main() {}\n```\n\n| A | B |\n| - | - |\n| 1 | 2 |\n")
            .selectable(true)
            .copy_code_label("Copy code")
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(480.0), Points(640.0)));
    core.mount_root(&Root::new::<Probe>(|| ()));
    let batch = core.commit().unwrap();
    let canvas_count = batch
        .items
        .iter()
        .filter(|item| {
            matches!(
                item,
                MountItem::Create {
                    kind: ViewKind::Canvas,
                    ..
                }
            )
        })
        .count();
    assert!(
        canvas_count >= 5,
        "expected smooth-selection canvas per block, got {canvas_count}"
    );
}

#[test]
fn smooth_markdown_copies_and_paints_across_inline_special_styles() {
    #[component]
    fn Probe() -> impl IntoElement {
        smooth_markdown()
            .markdown(
                "Lead **bold** *italic* `code` [link](https://example.com) **`boldcode`** [`linkcode`](https://a.test)\n\n\
**only bold**\n\n\
`only code`\n\n\
[only link](https://b.test)\n",
            )
            .selectable(true)
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.0), Points(800.0)));
    let mut tree = MountedTree::new();
    core.mount_root(&Root::new::<Probe>(|| ()));
    commit_and_sync(&mut core, &mut tree);
    let area = tree.first_selectable_area();

    let (plain, html, text_ids) = select_all_copy_and_paint(&mut core, &mut tree, area);
    assert!(
        !plain.contains('\u{FFFC}') && !plain.contains('\u{2060}'),
        "copied text must not leak attachment or padding glue chars: {plain:?}"
    );
    assert_eq!(
        plain,
        "Lead bold italic code link boldcode linkcode\n\nonly bold\n\nonly code\n\nonly link"
    );
    let html = html.expect("expected HTML flavor with bold, italic, and link tags");
    assert!(html.contains("<b>bold</b>"), "missing bold in html: {html}");
    assert!(
        html.contains("<i>italic</i>"),
        "missing italic in html: {html}"
    );
    assert!(
        html.contains("<a href=\"https://example.com\">link</a>"),
        "missing link href in html: {html}"
    );
    assert!(
        html.contains("<a href=\"https://a.test\">linkcode</a>"),
        "missing inline-code link href in html: {html}"
    );
    assert!(
        html.contains("<b>only bold</b>"),
        "single-inline bold paragraph clobbered: {html}"
    );
    assert!(
        html.contains("<a href=\"https://b.test\">only link</a>"),
        "single-inline link paragraph clobbered: {html}"
    );

    assert_eq!(text_ids.len(), 4, "expected 4 paragraphs");
    // Single-inline link paragraph must not turn the outer block <Text> into a press target.
    let link_para = tree.nodes.get(&text_ids[3]).unwrap();
    assert!(
        !link_para.events.contains(EventKind::Press),
        "single-inline link paragraph must keep link press on child span, not root text"
    );
    let link_pair = morino_ui_kit::design::color(morino_ui_kit::design::ColorRole::Link);
    let link_light = nsh_core::Color((link_pair.light << 8) | 0xff);
    let link_dark = nsh_core::Color((link_pair.dark << 8) | 0xff);
    let link_text = &link_para.text.as_ref().unwrap().0;
    assert!(
        link_text
            .spans
            .iter()
            .any(|s| s.style.color == link_light || s.style.color == link_dark),
        "single-inline link must preserve ColorRole::Link (got {:?})",
        link_text
            .spans
            .iter()
            .map(|s| s.style.color)
            .collect::<Vec<_>>()
    );
    // Single-inline code paragraph must preserve inline code font size and color,
    // and must NOT leak horizontal padding onto the outer block text box.
    let code_para = tree.nodes.get(&text_ids[2]).unwrap();
    let code_content_box = code_para.text.as_ref().unwrap().1;
    assert_eq!(
        code_content_box.origin.x,
        px(0.0),
        "single-inline code must not shift outer paragraph content box by code span px"
    );
    for id in &text_ids {
        assert_eq!(
            tree.painted_canvas_for_text(*id),
            1,
            "expected painted selection canvas for paragraph node {id}"
        );
    }
}

#[test]
fn smooth_markdown_tight_list_copies_single_newlines_and_paints_all_items() {
    #[component]
    fn Probe() -> impl IntoElement {
        smooth_markdown()
            .markdown("- one\n- two\n\nMiddle\n\n- loose one\n\n- loose two\n")
            .selectable(true)
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(640.0)));
    let mut tree = MountedTree::new();
    core.mount_root(&Root::new::<Probe>(|| ()));
    commit_and_sync(&mut core, &mut tree);
    let area = tree.first_selectable_area();

    let (plain, _, ids) = select_all_copy_and_paint(&mut core, &mut tree, area);
    assert_eq!(
        plain, "• one\n• two\n\nMiddle\n\n• loose one\n\n• loose two",
        "tight list items must copy with single newline and loose items with blank line"
    );
    for id in &ids {
        assert_eq!(
            tree.painted_canvas_for_text(*id),
            1,
            "expected painted canvas on list item node {id}"
        );
    }
}

#[test]
fn smooth_markdown_copies_and_paints_across_heading_quote_alert_code_table() {
    #[component]
    fn Probe() -> impl IntoElement {
        smooth_markdown()
            .markdown(
                "# Title `fn`\n\n\
Intro with `x` and [docs](https://docs.test).\n\n\
> Quoted line\n\n\
> [!NOTE]\n\
> Alert body\n\n\
- alpha\n\
- beta\n\n\
```rust\n\
fn f<'a>(s: &'a str) -> char {\n\
    let _ = \"\\\\中文\";\n\
    'x'\n\
}\n\
```\n\n\
| Name | Link | Empty |\n\
| - | - | - |\n\
| row1 | [go](https://go.test) | |\n\n\
Outro\n",
            )
            .selectable(true)
            .copy_code_label("Copy code")
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.0), Points(1200.0)));
    let mut tree = MountedTree::new();
    core.mount_root(&Root::new::<Probe>(|| ()));
    commit_and_sync(&mut core, &mut tree);
    let area = tree.first_selectable_area();

    let (plain, html, ids) = select_all_copy_and_paint(&mut core, &mut tree, area);
    assert!(
        !plain.contains('\u{FFFC}') && !plain.contains('\u{2060}'),
        "copied markdown must not contain synthetic chars: {plain:?}"
    );
    assert!(plain.contains("Title fn"), "missing heading: {plain:?}");
    assert!(plain.contains("Quoted line"), "missing quote: {plain:?}");
    assert!(plain.contains("Alert body"), "missing alert: {plain:?}");
    assert!(
        plain.contains("• alpha\n• beta"),
        "tight list inside mixed doc must use single newline: {plain:?}"
    );
    assert!(
        plain.contains("fn f<'a>(s: &'a str) -> char {"),
        "missing code block: {plain:?}"
    );
    assert!(
        plain.contains("row1\tgo"),
        "missing table row copy: {plain:?}"
    );
    assert!(plain.ends_with("Outro"), "missing outro: {plain:?}");

    let html = html.expect("expected html flavor");
    assert!(
        html.contains("<a href=\"https://docs.test\">docs</a>"),
        "missing paragraph link href: {html}"
    );
    assert!(
        html.contains("<a href=\"https://go.test\">go</a>"),
        "missing table link href: {html}"
    );

    let painted = tree.painted_canvases_in_subtree(area);
    assert!(
        painted >= ids.len().saturating_sub(2),
        "expected smooth-selection canvases painted across doc blocks (painted={painted}, texts={})",
        ids.len()
    );
}

#[test]
fn smooth_markdown_preserves_selection_registry_across_streaming_updates() {
    #[component]
    fn Probe() -> impl IntoElement {
        let step = signal(0u8);
        let md = computed(move || match step.get() {
            0 => SharedString::from("First chunk."),
            1 => SharedString::from("First chunk.\n\nSecond paragraph with `code`."),
            _ => SharedString::from(
                "First chunk.\n\nSecond paragraph with `code` and **bold**.\n\n- item",
            ),
        });
        view()
            .flex_col()
            .child(
                view()
                    .label("advance-md")
                    .on_press(move || step.update(|v| *v = v.saturating_add(1))),
            )
            .child(
                smooth_markdown()
                    .markdown(md)
                    .streaming(true)
                    .selectable(true),
            )
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(640.0)));
    let mut tree = MountedTree::new();
    core.mount_root(&Root::new::<Probe>(|| ()));
    let initial_batch = commit_and_sync(&mut core, &mut tree);
    let trigger_id = initial_batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ViewProps { id, props }
                if props.accessibility.label.as_deref() == Some("advance-md") =>
            {
                Some(*id)
            }
            _ => None,
        })
        .expect("advance button node");

    // Mutate markdown multiple times to exercise dynamic rebuild + old scope cleanup.
    for _ in 0..2 {
        core.component_event(trigger_id, EventKind::Press, &EventPayload::None);
        commit_and_sync(&mut core, &mut tree);
    }

    let area = tree.first_selectable_area();
    let (plain, _, ids) = select_all_copy_and_paint(&mut core, &mut tree, area);
    assert_eq!(
        plain,
        "First chunk.\n\nSecond paragraph with code and bold.\n\n• item"
    );
    for (idx, id) in ids.iter().enumerate() {
        let node = tree.nodes.get(id).unwrap();
        let txt = node
            .text
            .as_ref()
            .map(|(t, _)| t.text.as_str())
            .unwrap_or("");
        assert_eq!(
            tree.painted_canvas_for_text(*id),
            1,
            "old scope cleanup must not erase live registry block idx={idx} id={id} text={txt:?} frame={:?} canvas_ops={:?}",
            node.frame,
            tree.nodes.get(&node.parent.unwrap()).map(|p| p
                .children
                .iter()
                .map(|c| (*c, tree.nodes.get(c).map(|n| n.canvas_ops).unwrap_or(0)))
                .collect::<Vec<_>>())
        );
    }
}

#[test]
fn smooth_markdown_handles_inline_image_selection_mapping() {
    #[component]
    fn Probe() -> impl IntoElement {
        smooth_markdown()
            .markdown("before ![pic](https://example.com/a.png) after")
            .selectable(true)
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(480.0), Points(400.0)));
    let mut tree = MountedTree::new();
    core.mount_root(&Root::new::<Probe>(|| ()));
    commit_and_sync(&mut core, &mut tree);
    let area = tree.first_selectable_area();

    let (plain, _, ids) = select_all_copy_and_paint(&mut core, &mut tree, area);
    assert_eq!(plain, "before  after");
    assert_eq!(ids.len(), 1);
    assert_eq!(
        tree.painted_canvas_for_text(ids[0]),
        1,
        "full selection across inline image must paint canvas"
    );

    // Partial slices before and after the inline image.
    dispatch_selection(&mut core, &mut tree, area, "before ", 0);
    assert_eq!(tree.painted_canvas_for_text(ids[0]), 1);
    dispatch_selection(&mut core, &mut tree, area, " after", 7);
    assert_eq!(tree.painted_canvas_for_text(ids[0]), 1);
}

#[test]
fn smooth_markdown_handles_collapsed_and_expanded_details() {
    #[component]
    fn Probe() -> impl IntoElement {
        smooth_markdown()
            .markdown("Above\n\n<details><summary>Sum</summary>\n\nHidden\n\n</details>\n\nBelow\n")
            .selectable(true)
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(480.0), Points(640.0)));
    let mut tree = MountedTree::new();
    core.mount_root(&Root::new::<Probe>(|| ()));
    commit_and_sync(&mut core, &mut tree);
    let area = tree.first_selectable_area();

    let (plain, _, ids) = select_all_copy_and_paint(&mut core, &mut tree, area);
    assert!(plain.contains("Above"), "missing Above: {plain:?}");
    assert!(plain.contains("Below"), "missing Below: {plain:?}");
    assert!(
        !plain.contains("Hidden"),
        "collapsed details body must not be in copied text: {plain:?}"
    );
    let below_id = *ids.last().unwrap();
    assert_eq!(
        tree.painted_canvas_for_text(below_id),
        1,
        "selecting across collapsed details must paint trailing paragraph"
    );

    // Partial selection spanning from Above to Below across collapsed details.
    let texts = MountedTexts::collect(&tree, area);
    let mut model = SelectionModel::new();
    model.select_range(
        &texts,
        TextPosition::new(0, 0),
        TextPosition::new(texts.len() - 1, 5),
    );
    let partial = model.text(&texts);
    let start = model.start_offset(&texts);
    drop(texts);
    dispatch_selection(&mut core, &mut tree, area, &partial, start);
    assert_eq!(tree.painted_canvas_for_text(below_id), 1);
}

#[test]
fn smooth_markdown_surfaces_track_theme_intensity_changes() {
    use morino_ui_kit::style::{self, ColorRole, ThemeIntensity, ThemePreset};

    fn chroma(c: nsh_core::Color) -> i32 {
        let r = ((c.0 >> 24) & 0xff) as i32;
        let g = ((c.0 >> 16) & 0xff) as i32;
        let b = ((c.0 >> 8) & 0xff) as i32;
        r.max(g).max(b) - r.min(g).min(b)
    }

    #[component]
    fn Probe() -> impl IntoElement {
        let intensity = signal(ThemeIntensity::clamped(1));
        style::install_preset_with_intensity(
            computed(|| ThemePreset::Blue),
            computed(move || intensity.get()),
        );
        view()
            .flex_col()
            .child(
                smooth_markdown()
                    .markdown(
                        "```rust\nlet x = 1;\n```\n\n$$\nx + y\n$$\n\n| A | B |\n| - | - |\n| 1 | 2 |\n",
                    )
                    .selectable(true),
            )
            .child(
                nsh_base::button()
                    .test_id("pick-l5")
                    .on_press(move || intensity.set(ThemeIntensity::clamped(5))),
            )
            .child(
                nsh_base::button()
                    .test_id("pick-l9")
                    .on_press(move || intensity.set(ThemeIntensity::clamped(9))),
            )
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(640.0)));
    core.set_components(nsh_base::registry());
    core.set_appearance(nsh_core::platform::Appearance::Light);
    core.mount_root(&Root::new::<Probe>(|| ()));

    let mut ids: HashMap<String, NodeId> = HashMap::new();
    let mut styles: HashMap<NodeId, nsh_core::Color> = HashMap::new();
    let drain = |core: &mut Core<ApproxTextEngine>,
                 ids: &mut HashMap<String, NodeId>,
                 styles: &mut HashMap<NodeId, nsh_core::Color>|
     -> (usize, usize) {
        let mut created = 0;
        let mut removed = 0;
        for _ in 0..4 {
            core.run_component_tasks();
            let Some(batch) = core.commit() else {
                continue;
            };
            for item in batch.items {
                match item {
                    MountItem::Create { .. } => created += 1,
                    MountItem::Remove { .. } => removed += 1,
                    MountItem::ViewProps { id, props } => {
                        if let Some(test_id) = props.test_id {
                            ids.insert(test_id.to_string(), id);
                        }
                    }
                    MountItem::ViewStyle { id, style } => {
                        styles.insert(id, style.background_color);
                    }
                    _ => {}
                }
            }
        }
        (created, removed)
    };

    drain(&mut core, &mut ids, &mut styles);

    let expected_for = |level: u8| {
        let preset = ThemePreset::Blue;
        let ti = ThemeIntensity::clamped(level);
        let vars = style::theme_css_vars_with_intensity(Some(preset), ti);
        let parse_hex = |name: &str| {
            let hex = vars
                .iter()
                .find(|(k, _, _)| *k == name)
                .map(|(_, l, _)| l.as_str())
                .expect(name);
            let raw = u32::from_str_radix(&hex[1..], 16).unwrap();
            nsh_core::Color(raw)
        };
        let raised = parse_hex("secondary");
        let inset = parse_hex("inset");
        let header_alpha = (0.45_f32 * 255.0).round() as u32;
        let table_head = nsh_core::Color((raised.0 & 0xffff_ff00) | header_alpha);
        (raised, inset, table_head)
    };

    let find_matching =
        |styles: &HashMap<NodeId, nsh_core::Color>, target: nsh_core::Color| -> Option<NodeId> {
            styles
                .iter()
                .find_map(|(&id, &bg)| (bg == target).then_some(id))
        };
    let (r1, i1, t1) = expected_for(1);
    let code_id = find_matching(&styles, r1).expect("code block Raised bg at L1");
    let math_id = find_matching(&styles, i1).expect("math block Inset bg at L1");
    let head_id = find_matching(&styles, t1).expect("table header Raised@0.45 bg at L1");

    let code_bg_1 = styles[&code_id];
    let math_bg_1 = styles[&math_id];
    let head_bg_1 = styles[&head_id];
    assert_eq!(code_bg_1, r1);
    assert_eq!(math_bg_1, i1);
    assert_eq!(head_bg_1, t1);
    let _ = ColorRole::Raised;

    assert!(core.component_event(ids["pick-l5"], EventKind::Press, &EventPayload::None));
    let (created5, removed5) = drain(&mut core, &mut ids, &mut styles);
    assert_eq!(
        (created5, removed5),
        (0, 0),
        "L1->L5 must not remount nodes"
    );
    let (r5, i5, t5) = expected_for(5);
    assert_eq!(styles[&code_id], r5);
    assert_eq!(styles[&math_id], i5);
    assert_eq!(styles[&head_id], t5);

    assert!(core.component_event(ids["pick-l9"], EventKind::Press, &EventPayload::None));
    let (created9, removed9) = drain(&mut core, &mut ids, &mut styles);
    assert_eq!(
        (created9, removed9),
        (0, 0),
        "L5->L9 must not remount nodes"
    );
    let (r9, i9, t9) = expected_for(9);
    assert_eq!(styles[&code_id], r9);
    assert_eq!(styles[&math_id], i9);
    assert_eq!(styles[&head_id], t9);

    assert!(
        chroma(r1) < chroma(r5) && chroma(r5) < chroma(r9),
        "code block chroma must rise L1 < L5 < L9: {} {} {}",
        chroma(r1),
        chroma(r5),
        chroma(r9)
    );
    assert!(
        chroma(i1) < chroma(i5) && chroma(i5) < chroma(i9),
        "math block chroma must rise L1 < L5 < L9: {} {} {}",
        chroma(i1),
        chroma(i5),
        chroma(i9)
    );
    assert_ne!(t1, t5);
    assert_ne!(t5, t9);
}
