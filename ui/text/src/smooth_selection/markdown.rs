//! Custom Markdown renderer with unified smooth rounded text selection.
//!
//! Parses Markdown via `nsh_base::text_view::{Parser, MarkdownStream}` and
//! renders every block with `SmoothTextSlot` under one shared `selectable`
//! container so cross-paragraph, list, table, and code selections stay 100%
//! native while drawing Ryan's merged rounded polygons behind the glyphs.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::Rc,
    time::Duration,
};

use nsh_base::text_view::{
    Alert, Block, CodeBlock, ColumnAlign, CustomNode, Document, Inline, ListItem, MarkdownOptions,
    MarkdownStream, Parser, Table,
};
use nsh_core::{
    Color,
    element::{Image, ImageSrc, Spawned, Text, image, scroll, set_clipboard_text},
    geometry::{DefiniteLength, Length, REM_SIZE},
    prelude::*,
};

use super::{RetainedSlotLayout, SmoothTextSlot, highlight::tokenize};
use morino_ui_kit::{
    icons,
    style::{self, ColorRole, dimension, shape, space, weight},
};

use crate::selection_shape::{
    BlockGap, SelectionBlockText, SelectionShapeConfig, hidden_native_selection_hsla,
    map_selection_to_blocks,
};

/// Link click event emitted by [`SmoothMarkdown`].
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SmoothMarkdownLinkEvent {
    /// Target URL or workspace file path.
    pub url: SharedString,
}

/// Image press event emitted by [`SmoothMarkdown`].
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SmoothMarkdownImageEvent {
    /// Source URL or URI of the pressed image.
    pub src: SharedString,
    /// Alternative text description.
    pub alt: SharedString,
}

/// Code-block copy event emitted by [`SmoothMarkdown`].
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct SmoothMarkdownCopyCodeEvent {
    /// Raw code block source text.
    pub code: SharedString,
}

/// Events emitted by [`SmoothMarkdown`].
#[derive(Event)]
pub enum SmoothMarkdownEvent {
    /// User pressed a Markdown link.
    LinkPress(SmoothMarkdownLinkEvent),
    /// User pressed a Markdown image.
    ImagePress(SmoothMarkdownImageEvent),
    /// User pressed a code block's copy button.
    CopyCode(SmoothMarkdownCopyCodeEvent),
}

/// Props for [`SmoothMarkdown`].
#[derive(Clone, Copy, PartialEq, Props)]
pub struct SmoothMarkdownProps {
    /// Markdown source text.
    pub markdown: Prop<SharedString>,
    /// Enables incremental streaming parses for growing agent replies.
    #[prop(default)]
    pub streaming: Prop<bool>,
    /// Uses compact typography and flat unframed code blocks (for tool groups).
    #[prop(default)]
    pub compact: Prop<bool>,
    /// Enables native text selection with smooth rounded polygon painting.
    #[prop(default = true)]
    pub selectable: Prop<bool>,
    /// Shows horizontal scrollbars on wide Markdown tables.
    #[prop(default = true)]
    pub table_scrollbar: Prop<bool>,
    /// Label/accessibility text for code-block copy buttons (hidden when empty/none).
    pub copy_code_label: Prop<Option<SharedString>>,
    /// Live UI font-family stack override.
    pub ui_font_family: Prop<Option<SharedString>>,
    /// Live monospace font-family stack override.
    pub mono_font_family: Prop<Option<SharedString>>,
    /// Live UI typography scale multiplier (defaults to `1.0`).
    pub font_scale: Prop<Option<f32>>,
}

#[derive(Clone)]
enum BlockMarker {
    None,
    Static(String),
    DetailsOpen(Signal<bool>),
}

impl BlockMarker {
    fn from_static(marker: String) -> Self {
        if marker.is_empty() || marker.chars().count() > 4 {
            Self::None
        } else {
            Self::Static(marker)
        }
    }

    fn resolve(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Static(s) => (!s.is_empty() && s.chars().count() <= 4).then(|| s.clone()),
            Self::DetailsOpen(open) => {
                let is_open = open.try_get().unwrap_or(false);
                Some(if is_open { "▾" } else { "▸" }.to_owned())
            }
        }
    }
}

struct RegisteredBlock {
    marker: BlockMarker,
    gap_before: BlockGap,
    slot: SmoothTextSlot,
}

#[derive(Clone)]
struct SmoothMarkdownRegistry {
    blocks: Rc<RefCell<BTreeMap<(u64, Vec<u32>), RegisteredBlock>>>,
    retained: Rc<RefCell<HashMap<Vec<u32>, RetainedSlotLayout>>>,
    generation: Rc<Cell<u64>>,
}

impl SmoothMarkdownRegistry {
    fn new() -> Self {
        Self {
            blocks: Rc::new(RefCell::new(BTreeMap::new())),
            retained: Rc::new(RefCell::new(HashMap::new())),
            generation: Rc::new(Cell::new(0)),
        }
    }

    fn begin_render(&self) -> u64 {
        let prev = self.generation.get();
        {
            let blocks = self.blocks.borrow();
            let mut retained = self.retained.borrow_mut();
            for ((render_gen, path), block) in blocks.iter() {
                if *render_gen == prev
                    && let Some(snap) = block.slot.snapshot_layout()
                {
                    retained.insert(path.clone(), snap);
                }
            }
        }
        let next = prev.wrapping_add(1);
        self.generation.set(next);
        next
    }

    fn prune_retained(&self, active_gen: u64) {
        let blocks = self.blocks.borrow();
        self.retained
            .borrow_mut()
            .retain(|path, _| blocks.contains_key(&(active_gen, path.clone())));
    }

    fn register(
        &self,
        generation: u64,
        path: Vec<u32>,
        config: SelectionShapeConfig,
        gap_before: BlockGap,
        marker: BlockMarker,
        fallback_text: String,
    ) -> SmoothTextSlot {
        let slot = SmoothTextSlot::new(config);
        if let Some(cached) = self.retained.borrow().get(&path)
            && cached.plain_text == fallback_text
        {
            slot.seed_layout(cached.clone());
        } else {
            slot.set_fallback_text(fallback_text);
        }
        self.blocks.borrow_mut().insert(
            (generation, path.clone()),
            RegisteredBlock {
                marker,
                gap_before,
                slot: slot.clone(),
            },
        );
        let blocks = self.blocks.clone();
        let retained = self.retained.clone();
        let current_gen = self.generation.clone();
        cleanup(move || {
            if let Some(removed) = blocks.borrow_mut().remove(&(generation, path.clone()))
                && generation == current_gen.get()
                && let Some(snap) = removed.slot.snapshot_layout()
            {
                retained.borrow_mut().insert(path, snap);
            }
        });
        slot
    }

    fn apply_selection(&self, selected_text: &str, start_utf16: Option<u32>) {
        let current = self.generation.get();
        let entries: Vec<(Option<String>, BlockGap, String, SmoothTextSlot)> = self
            .blocks
            .borrow()
            .iter()
            .filter(|((render_gen, _), _)| *render_gen == current)
            .map(|(_, b)| {
                (
                    b.marker.resolve(),
                    b.gap_before,
                    b.slot.plain_text(),
                    b.slot.clone(),
                )
            })
            .collect();
        if selected_text.is_empty() {
            for (_, _, _, slot) in entries {
                slot.set_range(None, true);
            }
            return;
        }
        let descriptors: Vec<SelectionBlockText<'_>> = entries
            .iter()
            .enumerate()
            .map(|(idx, (marker, gap, text, _))| SelectionBlockText {
                text: text.as_str(),
                marker: marker.as_deref(),
                gap_before: if idx == 0 { BlockGap::None } else { *gap },
            })
            .collect();
        let mapped = map_selection_to_blocks(&descriptors, selected_text, start_utf16);
        let mut by_idx: BTreeMap<usize, std::ops::Range<u32>> = BTreeMap::new();
        for (idx, range) in mapped {
            by_idx.insert(idx, range);
        }
        for (idx, (_, _, _, slot)) in entries.into_iter().enumerate() {
            slot.set_range(by_idx.remove(&idx), true);
        }
    }
}

#[derive(Clone, Copy)]
struct Typography {
    compact: bool,
    mobile: bool,
    scale: f32,
    body_size: f32,
    body_lh: f32,
    inline_code_size: f32,
    code_size: f32,
    code_lh: f32,
    para_mb: f32,
}

impl Typography {
    fn resolve(compact: bool, mobile: bool, scale: f32) -> Self {
        let s = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        if compact {
            let (body_size, body_lh, para_mb) = if mobile {
                (11.5 * s, 17.0 * s, 3.0)
            } else {
                (12.5 * s, 19.0 * s, 4.0)
            };
            Self {
                compact,
                mobile,
                scale: s,
                body_size,
                body_lh,
                inline_code_size: body_size,
                code_size: body_size,
                code_lh: body_lh,
                para_mb,
            }
        } else if mobile {
            Self {
                compact,
                mobile,
                scale: s,
                body_size: 14.0 * s,
                body_lh: 21.0 * s,
                inline_code_size: 12.0 * s,
                code_size: 12.0 * s,
                code_lh: 18.0 * s,
                para_mb: 5.0,
            }
        } else {
            Self {
                compact,
                mobile,
                scale: s,
                body_size: 14.5 * s,
                body_lh: 23.2 * s,
                inline_code_size: 11.8 * s,
                code_size: 13.0 * s,
                code_lh: 20.0 * s,
                para_mb: 8.0,
            }
        }
    }

    fn heading_metrics(&self, level: u8) -> (f32, f32, f32, f32, f32) {
        let s = self.scale;
        if self.compact {
            let (size, lh) = if self.mobile {
                (12.0 * s, 17.0 * s)
            } else {
                (13.0 * s, 19.0 * s)
            };
            return (size, lh, 0.0, 0.0, 0.0);
        }
        if self.mobile {
            return match level {
                1 => (19.0 * s, 25.0 * s, -0.35 * s, 0.0, 2.0),
                2 => (16.5 * s, 22.0 * s, -0.25 * s, 13.0, 2.0),
                3 | 4 => (14.5 * s, 20.0 * s, 0.0, 14.0, 5.0),
                _ => (14.0 * s, 21.0 * s, 0.0, 4.0, 2.0),
            };
        }
        match level {
            1 => (22.0 * s, 28.0 * s, -0.45 * s, 0.0, 2.0),
            2 => (18.0 * s, 24.0 * s, -0.3 * s, 16.0, 2.0),
            3 | 4 => (15.5 * s, 21.0 * s, 0.0, 19.0, 7.0),
            _ => (14.5 * s, 23.2 * s, 0.0, 4.0, 2.0),
        }
    }

    fn underline_thickness(&self) -> f32 {
        ((self.body_size * 0.075 * 2.0).round() / 2.0).max(1.0)
    }

    fn underline_offset(&self) -> f32 {
        ((self.body_size * 0.11 * 2.0).round() / 2.0).max(1.5)
    }

    fn tight_list_gap(&self) -> f32 {
        if self.compact {
            1.5
        } else if self.mobile {
            2.0
        } else {
            3.0
        }
    }

    fn loose_list_gap(&self) -> f32 {
        if self.compact { 4.0 } else { 8.0 }
    }
}

#[derive(Clone)]
struct RenderCx {
    scope: Scope<SmoothMarkdownEvent>,
    registry: SmoothMarkdownRegistry,
    render_gen: u64,
    typo: Typography,
    inline_code_size_override: Option<f32>,
    ui_font: Option<String>,
    mono_font: Option<String>,
    copy_code_label: Option<String>,
    table_scrollbar: bool,
}

fn plain_text_of_inlines(inlines: &[Inline]) -> String {
    let mut out = String::new();
    collect_inline_text(inlines, &mut out);
    out
}

fn collect_inline_text(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text { text } | Inline::Keyboard { text } => out.push_str(text),
            Inline::Code { code } => out.push_str(code),
            Inline::Math { tex } => {
                out.push('$');
                out.push_str(tex);
                out.push('$');
            }
            Inline::Strong { content }
            | Inline::Emphasis { content }
            | Inline::Strikethrough { content }
            | Inline::Underline { content }
            | Inline::Highlight { content, .. }
            | Inline::SearchMatch { content, .. }
            | Inline::TextStyle { content, .. }
            | Inline::Superscript { content }
            | Inline::Subscript { content }
            | Inline::Small { content }
            | Inline::Link { content, .. } => collect_inline_text(content, out),
            Inline::Image(_) => {}
            Inline::Break => out.push('\n'),
            Inline::FootnoteReference { index, .. } => {
                out.push('[');
                out.push_str(&index.to_string());
                out.push(']');
            }
            Inline::Custom(node) => {
                if node.content.is_empty() {
                    out.push_str(&node.text);
                } else {
                    collect_inline_text(&node.content, out);
                }
            }
            _ => {}
        }
    }
}

fn only_images(content: &[Inline]) -> Option<Vec<&nsh_base::text_view::Image>> {
    let mut images = Vec::new();
    for item in content {
        match item {
            Inline::Image(img) => images.push(img),
            Inline::Text { text } if text.trim().is_empty() => {}
            Inline::Break => {}
            _ => return None,
        }
    }
    (!images.is_empty()).then_some(images)
}

fn apply_align(el: View, align: ColumnAlign) -> View {
    match align {
        ColumnAlign::Center => el.items_center(),
        ColumnAlign::Right => el.items_end(),
        ColumnAlign::Left | ColumnAlign::None => el,
    }
}

fn apply_text_align(el: Text, align: ColumnAlign) -> Text {
    match align {
        ColumnAlign::Center => el.text_center(),
        ColumnAlign::Right => el.text_right(),
        ColumnAlign::Left | ColumnAlign::None => el,
    }
}

fn alert_meta(alert: Alert) -> (&'static str, ColorRole) {
    match alert {
        Alert::Note => ("Note", ColorRole::Link),
        Alert::Tip => ("Tip", ColorRole::Success),
        Alert::Important => ("Important", ColorRole::Accent),
        Alert::Warning => ("Warning", ColorRole::Warning),
        Alert::Caution => ("Caution", ColorRole::Danger),
    }
}

fn bullet_for_depth(depth: u8) -> &'static str {
    match depth % 3 {
        0 => "•",
        1 => "◦",
        _ => "▪",
    }
}

fn image_element(img: &nsh_base::text_view::Image, scope: Scope<SmoothMarkdownEvent>) -> Image {
    let src = img.src.clone();
    let alt = img.alt.clone();
    let mut el = image(img.src.clone())
        .max_w_full()
        .rounded(px(shape::MEDIA))
        .on_press(move || {
            scope.emit(SmoothMarkdownEvent::ImagePress(SmoothMarkdownImageEvent {
                src: src.clone().into(),
                alt: alt.clone().into(),
            }));
        });
    if let Some(w) = img.width {
        el = el.w(DefiniteLength::from(w));
    }
    if let Some(h) = img.height {
        el = el.h(DefiniteLength::from(h));
    }
    el
}

fn table_text_width(line: &str) -> f32 {
    line.chars()
        .map(|c| match c as u32 {
            0x20 => 0.3,
            0x1100..=0x115f
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe4f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x1f300..=0x1faff
            | 0x20000..=0x3fffd => 1.0,
            _ => 0.6,
        })
        .sum()
}

fn table_column_content<'a>(cells: impl Iterator<Item = &'a nsh_base::text_view::TableCell>) -> f32 {
    cells
        .map(|cell| {
            let text = plain_text_of_inlines(&cell.content);
            text.lines().map(table_text_width).fold(0.0, f32::max)
        })
        .fold(0.0, f32::max)
}

fn table_column_floor<'a>(cells: impl Iterator<Item = &'a nsh_base::text_view::TableCell>) -> f32 {
    const MIN: f32 = 5.0;
    const MAX: f32 = 30.0;
    const PADDING: f32 = 2.0;
    let content = table_column_content(cells);
    (content + PADDING).min((content / 2.0).clamp(MIN, MAX))
}

fn table_column_width<'a>(cells: impl Iterator<Item = &'a nsh_base::text_view::TableCell>) -> f32 {
    table_column_content(cells) + 2.0
}

fn table_grid_tracks(floors: &[f32], widths: &[f32]) -> SharedString {
    if floors.is_empty() {
        return SharedString::from("");
    }
    let share = 1.0 / floors.len() as f32;
    floors
        .iter()
        .zip(widths)
        .map(|(f, w)| {
            let floor = (((*f * REM_SIZE.0 - share).max(0.0)) * 100.0).floor() / 100.0;
            format!("minmax({floor:.2}px, {:.2}fr)", w.max(*f).max(1.0))
        })
        .collect::<Vec<_>>()
        .join(" ")
        .into()
}

fn placed_table_cells(
    row: &[nsh_base::text_view::TableCell],
    columns: usize,
) -> Vec<(usize, usize, &[Inline])> {
    const MAX_FILLED_CELLS: usize = 64;
    let mut placed = Vec::new();
    let mut col = 0;
    for cell in row {
        if col >= columns {
            break;
        }
        let span = cell.span().min(columns - col);
        placed.push((col, span, cell.content.as_slice()));
        col += span;
    }
    match columns - col {
        missing if missing > MAX_FILLED_CELLS => placed.push((col, missing, &[])),
        _ => placed.extend((col..columns).map(|c| (c, 1, &[][..]))),
    }
    placed
}

fn child_path(path: &[u32], segment: u32) -> Vec<u32> {
    let mut next = Vec::with_capacity(path.len() + 1);
    next.extend_from_slice(path);
    next.push(segment);
    next
}

impl RenderCx {
    fn inline_node(&self, inline: &Inline) -> Text {
        match inline {
            Inline::Text { text: content } => text(content.clone()),
            Inline::Strong { content } => self
                .render_inlines(content)
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text)),
            Inline::Emphasis { content } => self.render_inlines(content).italic(),
            Inline::Strikethrough { content } => self.render_inlines(content).line_through(),
            Inline::Underline { content } => self
                .render_inlines(content)
                .underline()
                .text_decoration_color(style::color(ColorRole::Body).opacity(0.35))
                .text_decoration_thickness(px(self.typo.underline_thickness()))
                .underline_offset(px(self.typo.underline_offset())),
            Inline::Highlight { content, .. } => self
                .render_inlines(content)
                .bg(style::tint(ColorRole::Warning, 0.22))
                .rounded(px(3.0)),
            Inline::SearchMatch { content, current, .. } => self
                .render_inlines(content)
                .bg(style::tint(
                    ColorRole::Warning,
                    if *current { 0.42 } else { 0.22 },
                )),
            Inline::TextStyle { content, .. } => self.render_inlines(content),
            Inline::Superscript { content } => self
                .render_inlines(content)
                .text_size(px(self.typo.body_size * 0.75))
                .align_super(),
            Inline::Subscript { content } => self
                .render_inlines(content)
                .text_size(px(self.typo.body_size * 0.75))
                .align_sub(),
            Inline::Small { content } => self
                .render_inlines(content)
                .text_size(px(self.typo.body_size * 0.88)),
            Inline::Code { code } => {
                let code_size = self
                    .inline_code_size_override
                    .unwrap_or(self.typo.inline_code_size);
                let mut el = text(code.clone())
                    .text_size(px(code_size))
                    .text_color(style::color(ColorRole::InlineCode));
                if let Some(mono) = &self.mono_font {
                    el = el.font_family(mono.clone());
                } else {
                    el = el.font_family("monospace");
                }
                if !self.typo.compact {
                    el = el
                        .bg(style::tint(ColorRole::Raised, 0.55))
                        .px(px(dimension::INLINE_CODE_X))
                        .py(px(dimension::INLINE_CODE_Y))
                        .rounded(px(shape::INLINE));
                }
                el
            }
            Inline::Keyboard { text: keys } => {
                let code_size = self
                    .inline_code_size_override
                    .unwrap_or(self.typo.inline_code_size);
                let mut el = text(keys.clone())
                    .text_size(px(code_size))
                    .text_color(style::color(ColorRole::Text))
                    .bg(style::tint(ColorRole::Raised, 0.55))
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(px(shape::KEYCAP));
                if let Some(mono) = &self.mono_font {
                    el = el.font_family(mono.clone());
                }
                el
            }
            Inline::Link { url, content, .. } => {
                let target = url.clone();
                let href = SharedString::from(url.clone());
                let scope = self.scope;
                self.render_inlines(content)
                    .text_color(style::color(ColorRole::Link))
                    .underline()
                    .text_decoration_color(style::color(ColorRole::Link).opacity(0.40))
                    .text_decoration_thickness(px(self.typo.underline_thickness()))
                    .underline_offset(px(self.typo.underline_offset()))
                    .role(AccessibilityRole::Link)
                    .__link_href(Some(href))
                    .on_press(move || {
                        scope.emit(SmoothMarkdownEvent::LinkPress(SmoothMarkdownLinkEvent {
                            url: target.clone().into(),
                        }));
                    })
            }
            Inline::Image(img) => {
                let mut el = text("");
                let img_view = image_element(img, self.scope);
                el = el.child(img_view);
                el
            }
            Inline::Math { tex } => {
                let code_size = self
                    .inline_code_size_override
                    .unwrap_or(self.typo.inline_code_size);
                let mut el = text(format!("${tex}$"))
                    .text_size(px(code_size))
                    .text_color(style::color(ColorRole::InlineCode));
                if let Some(mono) = &self.mono_font {
                    el = el.font_family(mono.clone());
                } else {
                    el = el.font_family("monospace");
                }
                el
            }
            Inline::Break => text("\n"),
            Inline::FootnoteReference { index, .. } => text(format!("[{index}]"))
                .text_size(px(self.typo.body_size * 0.72))
                .text_color(style::color(ColorRole::Link))
                .align_super()
                .role(AccessibilityRole::Link),
            Inline::Custom(node) => {
                if node.content.is_empty() {
                    text(node.text.clone())
                } else {
                    self.render_inlines(&node.content)
                }
            }
            _ => text(""),
        }
    }

    fn render_inlines(&self, inlines: &[Inline]) -> Text {
        let mut root = text("");
        for item in inlines {
            root = root.child(self.inline_node(item));
        }
        root
    }

    fn base_text(
        &self,
        inlines: &[Inline],
        path: Vec<u32>,
        align: ColumnAlign,
        gap: BlockGap,
        marker: BlockMarker,
    ) -> View {
        let fallback = plain_text_of_inlines(inlines);
        let slot = self.registry.register(
            self.render_gen,
            path,
            SelectionShapeConfig::default(),
            gap,
            marker,
            fallback,
        );
        let mut el = self
            .render_inlines(inlines)
            .w_full()
            .min_w(px(0.0))
            .text_size(px(self.typo.body_size))
            .line_height(px(self.typo.body_lh))
            .text_color(style::color(ColorRole::Body));
        if let Some(ui) = &self.ui_font {
            el = el.font_family(ui.clone());
        }
        el = apply_text_align(el, align);
        slot.wrap_text(el, false)
    }

    fn render_blocks(
        &self,
        blocks: &[Block],
        path: &[u32],
        depth: u8,
        block_gap_px: f32,
        first_marker: BlockMarker,
        first_gap: BlockGap,
    ) -> View {
        let mut col = view().w_full().min_w(px(0.0)).flex_col().gap(px(block_gap_px));
        let mut marker_slot = Some(first_marker);
        let subsequent_gap = if block_gap_px >= 8.0 {
            BlockGap::BlankLine
        } else {
            BlockGap::Newline
        };
        for (idx, block) in blocks.iter().enumerate() {
            let gap = if idx == 0 { first_gap } else { subsequent_gap };
            let marker = marker_slot.take().unwrap_or(BlockMarker::None);
            let next_path = child_path(path, idx as u32);
            col = col.child(self.render_block(
                block,
                &next_path,
                idx == 0,
                depth,
                block_gap_px,
                gap,
                marker,
            ));
        }
        col
    }

    #[allow(clippy::too_many_arguments)]
    fn render_block(
        &self,
        block: &Block,
        path: &[u32],
        is_first: bool,
        depth: u8,
        block_gap_px: f32,
        gap_before: BlockGap,
        marker: BlockMarker,
    ) -> AnyElement {
        match block {
            Block::Paragraph { content, align } => {
                if let Some(images) = only_images(content) {
                    let mut col = view()
                        .w_full()
                        .min_w(px(0.0))
                        .flex_col()
                        .gap(px(space::XS));
                    for img in images {
                        col = col.child(image_element(img, self.scope));
                    }
                    return apply_align(col, *align).into_element();
                }
                self.base_text(content, path.to_vec(), *align, gap_before, marker)
                    .into_element()
            }
            Block::Heading {
                level,
                content,
                align,
                ..
            } => {
                let (size, lh, tracking, mt, _mb) = self.typo.heading_metrics(*level);
                let extra_mt = if is_first {
                    mt
                } else {
                    (mt - block_gap_px).max(0.0)
                };
                let fallback = plain_text_of_inlines(content);
                let slot = self.registry.register(
                    self.render_gen,
                    path.to_vec(),
                    SelectionShapeConfig::default(),
                    gap_before,
                    marker,
                    fallback,
                );
                let color_role = if *level >= 6 {
                    ColorRole::Muted
                } else {
                    ColorRole::ReadingHeading
                };
                let mut heading_cx = self.clone();
                heading_cx.inline_code_size_override =
                    Some((size * 0.84).max(self.typo.inline_code_size));
                let mut el = heading_cx
                    .render_inlines(content)
                    .w_full()
                    .min_w(px(0.0))
                    .text_size(px(size))
                    .line_height(px(lh))
                    .font_weight(weight::STRONG)
                    .text_color(style::color(color_role))
                    .role(AccessibilityRole::Header);
                if tracking != 0.0 {
                    el = el.letter_spacing(px(tracking));
                }
                if let Some(ui) = &self.ui_font {
                    el = el.font_family(ui.clone());
                }
                el = apply_text_align(el, *align);
                slot.wrap_text(el, false).mt(px(extra_mt)).into_element()
            }
            Block::Blockquote {
                children,
                alert: None,
            } => {
                let pad_left = if self.typo.compact { 8.0 } else { 12.0 };
                let inner = self.render_blocks(
                    children,
                    path,
                    depth,
                    block_gap_px,
                    marker,
                    gap_before,
                );
                let mut box_el = view()
                    .w_full()
                    .min_w(px(0.0))
                    .pl(px(pad_left))
                    .py(px(if self.typo.compact { 2.0 } else { 4.0 }));
                if !self.typo.compact {
                    box_el = box_el
                        .border_l(px(2.0))
                        .border_color(style::color(ColorRole::Border));
                }
                box_el.child(inner).into_element()
            }
            Block::Blockquote {
                children,
                alert: Some(alert),
            } => {
                let (label, role) = alert_meta(*alert);
                let inner = self.render_blocks(
                    children,
                    path,
                    depth,
                    block_gap_px,
                    BlockMarker::None,
                    gap_before,
                );
                view()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_col()
                    .gap(px(4.0))
                    .pl(px(14.0))
                    .pr(px(12.0))
                    .py(px(8.0))
                    .rounded(px(10.0))
                    .border_l(px(3.0))
                    .border_color(style::color(role))
                    .bg(style::tint(role, 0.08))
                    .child(
                        text(label)
                            .select_none()
                            .text_size(px(self.typo.body_size * 0.88))
                            .font_weight(weight::STRONG)
                            .text_color(style::color(role)),
                    )
                    .child(inner)
                    .into_element()
            }
            Block::List {
                ordered,
                start,
                loose,
                items,
            } => self
                .render_list(*ordered, *start, *loose, items, path, depth, gap_before)
                .into_element(),
            Block::CodeBlock(code) => self
                .render_code_block(code, path, gap_before, marker)
                .into_element(),
            Block::Table(table) => self
                .render_table(table, path, gap_before, marker)
                .into_element(),
            Block::Rule => view()
                .w_full()
                .h(px(1.0))
                .my(px(if self.typo.compact { 2.0 } else { 4.0 }))
                .bg(style::color(ColorRole::SoftBorder))
                .into_element(),
            Block::Details {
                open,
                summary,
                children,
            } => self
                .render_details(*open, summary, children, path, depth, gap_before)
                .into_element(),
            Block::Math { tex } => {
                let slot = self.registry.register(
                    self.render_gen,
                    path.to_vec(),
                    SelectionShapeConfig::EDITOR,
                    gap_before,
                    marker,
                    tex.clone(),
                );
                let mut code_el = text(tex.clone())
                    .text_size(px(self.typo.code_size))
                    .line_height(px(self.typo.code_lh))
                    .text_color(style::color(ColorRole::Body));
                if let Some(mono) = &self.mono_font {
                    code_el = code_el.font_family(mono.clone());
                } else {
                    code_el = code_el.font_family("monospace");
                }
                view()
                    .w_full()
                    .min_w(px(0.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .border(px(dimension::BORDER))
                    .border_color(style::color(ColorRole::Border))
                    .bg(style::color(ColorRole::Inset))
                    .child(slot.wrap_text(code_el, false))
                    .into_element()
            }
            Block::Custom(node) => self
                .render_custom_block(node, path, depth, block_gap_px, gap_before, marker)
                .into_element(),
            _ => view().into_element(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_list(
        &self,
        ordered: bool,
        start: u32,
        loose: bool,
        items: &[ListItem],
        path: &[u32],
        depth: u8,
        gap_before: BlockGap,
    ) -> View {
        let list_gap = if loose {
            self.typo.loose_list_gap()
        } else {
            self.typo.tight_list_gap()
        };
        let mut col = view()
            .w_full()
            .min_w(px(0.0))
            .flex_col()
            .gap(px(list_gap));
        for (i, item) in items.iter().enumerate() {
            let marker_str = match item.checked {
                Some(true) => "☑".to_owned(),
                Some(false) => "☐".to_owned(),
                None if ordered => format!("{}.", start.saturating_add(i as u32)),
                None => bullet_for_depth(depth).to_owned(),
            };
            let item_gap = if i == 0 {
                gap_before
            } else if loose {
                BlockGap::BlankLine
            } else {
                BlockGap::Newline
            };
            let mut marker_text = text(format!("{marker_str} "))
                .select_none()
                .pointer_events(PointerEvents::None)
                .flex_none()
                .text_size(px(self.typo.body_size))
                .line_height(px(self.typo.body_lh))
                .text_color(style::color(if item.checked == Some(true) {
                    ColorRole::Accent
                } else {
                    ColorRole::Muted
                }));
            if let Some(ui) = &self.ui_font {
                marker_text = marker_text.font_family(ui.clone());
            }
            let item_path = child_path(path, i as u32);
            let content = self.render_blocks(
                &item.children,
                &item_path,
                depth.saturating_add(1),
                list_gap,
                BlockMarker::from_static(marker_str),
                item_gap,
            );
            col = col.child(
                view()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_row()
                    .items_start()
                    .pl(px(if self.typo.compact { 4.0 } else { 6.0 }))
                    .child(marker_text)
                    .child(view().flex_1().min_w(px(0.0)).child(content)),
            );
        }
        col
    }

    fn render_code_block(
        &self,
        code: &CodeBlock,
        path: &[u32],
        gap_before: BlockGap,
        marker: BlockMarker,
    ) -> View {
        let code_src = code.code.clone();
        let has_header = !self.typo.compact
            && self
                .copy_code_label
                .as_ref()
                .is_some_and(|label| !label.is_empty());
        let slot = self.registry.register(
            self.render_gen,
            path.to_vec(),
            SelectionShapeConfig::EDITOR,
            gap_before,
            if has_header {
                BlockMarker::None
            } else {
                marker
            },
            code_src.clone(),
        );
        let tokens = tokenize(&code_src, code.language.as_deref());
        let mut rich = if tokens.is_empty() {
            text(code_src.clone())
        } else {
            let mut root = text("");
            let mut cursor = 0usize;
            for (range, kind) in tokens {
                if range.start > cursor {
                    root = root.child(text(code_src[cursor..range.start].to_owned()));
                }
                root = root.child(
                    text(code_src[range.clone()].to_owned()).text_color(kind.color()),
                );
                cursor = range.end;
            }
            if cursor < code_src.len() {
                root = root.child(text(code_src[cursor..].to_owned()));
            }
            root
        };
        rich = rich
            .text_size(px(self.typo.code_size))
            .line_height(px(self.typo.code_lh))
            .text_color(style::color(ColorRole::Body));
        if !code.wrap {
            rich = rich.whitespace_nowrap();
        }
        if let Some(mono) = &self.mono_font {
            rich = rich.font_family(mono.clone());
        } else {
            rich = rich.font_family("monospace");
        }

        let scroller = scroll()
            .horizontal()
            .scrollbar(false)
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(
                view()
                    .px(px(if self.typo.compact {
                        0.0
                    } else if self.typo.mobile {
                        10.0
                    } else {
                        12.0
                    }))
                    .py(px(if self.typo.compact {
                        0.0
                    } else if self.typo.mobile {
                        7.0
                    } else {
                        8.0
                    }))
                    .child(slot.wrap_text(rich, true)),
            );

        if self.typo.compact {
            return view()
                .w_full()
                .min_w(px(0.0))
                .overflow_hidden()
                .child(scroller);
        }

        let mut card = view()
            .relative()
            .w_full()
            .min_w(px(0.0))
            .rounded(px(if self.typo.mobile { 10.0 } else { 12.0 }))
            .overflow_hidden()
            .border(px(dimension::BORDER))
            .border_color(style::color(ColorRole::Border))
            .bg(style::color(ColorRole::Raised));

        if has_header && let Some(copy_label) = &self.copy_code_label {
            let copied = signal(false);
            let reset_task: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));
            let cleanup_task = reset_task.clone();
            cleanup(move || {
                if let Some(task) = cleanup_task.borrow_mut().take() {
                    task.cancel();
                }
            });
            let copy_text_val = code_src;
            let scope = self.scope;
            let lang_label = code
                .language
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let header = view()
                .w_full()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(10.0))
                .py(px(5.0))
                .border_b(px(dimension::BORDER))
                .border_color(style::color(ColorRole::Border))
                .child(
                    text(lang_label.unwrap_or_default())
                        .select_none()
                        .text_size(px(11.0 * self.typo.scale))
                        .text_color(style::color(ColorRole::Muted)),
                )
                .child(
                    view()
                        .select_none()
                        .h(px(24.0))
                        .px(px(6.0))
                        .rounded(px(6.0))
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .label(copy_label.clone())
                        .hover(|s| s.bg(style::color(ColorRole::Hover)))
                        .on_press(move || {
                            let _ = set_clipboard_text(copy_text_val.clone());
                            scope.emit(SmoothMarkdownEvent::CopyCode(
                                SmoothMarkdownCopyCodeEvent {
                                    code: copy_text_val.clone().into(),
                                },
                            ));
                            copied.set(true);
                            if let Some(prev) = reset_task.borrow_mut().take() {
                                prev.cancel();
                            }
                            let task = spawn(async move {
                                timer(Duration::from_millis(1400)).await;
                                if copied.try_get().is_some() {
                                    copied.try_set(false);
                                }
                            });
                            *reset_task.borrow_mut() = Some(task);
                        })
                        .child(
                            svg(move || {
                                let icon = if copied.get() { "check" } else { "copy" };
                                ImageSrc::svg_markup(icons::markup(icon).unwrap_or_default())
                            })
                            .w(px(13.0))
                            .h(px(13.0))
                            .text_color(move || {
                                style::color(if copied.get() {
                                    ColorRole::Success
                                } else {
                                    ColorRole::Icon
                                })
                            }),
                        ),
                );
            card = card.child(header);
        }

        card.child(scroller)
    }

    fn render_table(
        &self,
        table: &Table,
        path: &[u32],
        gap_before: BlockGap,
        marker: BlockMarker,
    ) -> View {
        let columns = table.columns();
        if columns == 0 {
            return view();
        }
        let cell_at = |row: &'_ [nsh_base::text_view::TableCell], target: usize| -> Option<usize> {
            let mut col = 0;
            for (i, cell) in row.iter().enumerate() {
                if col == target {
                    return (cell.span() == 1).then_some(i);
                }
                col += cell.span();
                if col > target {
                    return None;
                }
            }
            None
        };
        let (floors, widths): (Vec<f32>, Vec<f32>) = (0..columns)
            .map(|c| {
                let cells = std::iter::once(&table.head)
                    .chain(&table.rows)
                    .filter_map(|row| cell_at(row, c).map(|i| &row[i]));
                (table_column_floor(cells.clone()), table_column_width(cells))
            })
            .unzip();
        let tracks = table_grid_tracks(&floors, &widths);
        let min_width_rems = floors.iter().sum::<f32>();

        let mut grid = view()
            .grid()
            .grid_template_columns(tracks)
            .w_full()
            .min_w(Length::from(rems(min_width_rems)))
            .rounded(px(8.0))
            .overflow_hidden()
            .border(px(dimension::BORDER))
            .border_color(style::color(ColorRole::Border));

        let cell_px = if self.typo.mobile { 10.0 } else { 12.0 };
        let cell_py = if self.typo.mobile { 5.0 } else { 6.0 };

        let headless = usize::from(table.head.is_empty());
        let total_rows = usize::from(!table.head.is_empty()) + table.rows.len();
        let mut marker_slot = Some(marker);
        let mut rendered_row = 0u32;

        for (r, cells) in std::iter::once(&table.head)
            .chain(&table.rows)
            .enumerate()
            .skip(headless)
        {
            let is_head = r == 0;
            let has_bottom_border = usize::try_from(rendered_row + 1).ok() < Some(total_rows);
            let line = i16::try_from(rendered_row + 1).unwrap_or(i16::MAX);
            grid = grid.child(
                view()
                    .row_start(line)
                    .col_span_full()
                    .when(is_head, |v| v.bg(style::tint(ColorRole::Raised, 0.45)))
                    .when(has_bottom_border, |v| {
                        v.border_b(px(dimension::BORDER))
                            .border_color(style::color(ColorRole::Border))
                    }),
            );
            for (c, span, cell_content) in placed_table_cells(cells, columns) {
                let align = table.align.get(c).copied().unwrap_or(ColumnAlign::None);
                let cell_marker = if rendered_row == 0 && c == 0 {
                    marker_slot.take().unwrap_or(BlockMarker::None)
                } else {
                    BlockMarker::None
                };
                let cell_gap = if c == 0 {
                    if rendered_row == 0 {
                        gap_before
                    } else {
                        BlockGap::Newline
                    }
                } else {
                    BlockGap::Tab
                };
                let cell_box = view()
                    .row_start(line)
                    .col_start(i16::try_from(c + 1).unwrap_or(i16::MAX))
                    .col_end(i16::try_from(c + 1 + span).unwrap_or(i16::MAX))
                    .min_w(px(0.0))
                    .px(px(cell_px))
                    .py(px(cell_py));
                if let Some(images) = only_images(cell_content) {
                    let mut col = view().w_full().min_w(px(0.0)).flex_col().gap(px(space::XS));
                    for img in images {
                        col = col.child(image_element(img, self.scope));
                    }
                    grid = grid.child(cell_box.child(apply_align(col, align)));
                    continue;
                }
                let cell_path = child_path(&child_path(path, rendered_row), c as u32);
                let fallback = plain_text_of_inlines(cell_content);
                let slot = self.registry.register(
                    self.render_gen,
                    cell_path,
                    SelectionShapeConfig::default(),
                    cell_gap,
                    cell_marker,
                    fallback,
                );
                let mut el = self
                    .render_inlines(cell_content)
                    .w_full()
                    .min_w(px(0.0))
                    .text_size(px(self.typo.body_size))
                    .line_height(px(self.typo.body_lh))
                    .text_color(style::color(if is_head {
                        ColorRole::Text
                    } else {
                        ColorRole::Body
                    }));
                if is_head {
                    el = el.font_weight(weight::STRONG);
                }
                if let Some(ui) = &self.ui_font {
                    el = el.font_family(ui.clone());
                }
                el = apply_text_align(el, align);
                grid = grid.child(cell_box.child(slot.wrap_text(el, false)));
            }
            rendered_row += 1;
        }

        view()
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(
                scroll()
                    .horizontal()
                    .scrollbar(self.table_scrollbar)
                    .w_full()
                    .min_w(px(0.0))
                    .child(grid),
            )
    }

    fn render_details(
        &self,
        initial_open: bool,
        summary: &[Inline],
        children: &[Block],
        path: &[u32],
        depth: u8,
        gap_before: BlockGap,
    ) -> View {
        let open = signal(initial_open);
        let summary_text = plain_text_of_inlines(summary);
        let summary_path = child_path(path, 0);
        let body_path = child_path(path, 1);
        let body_cx = self.clone();
        let body_children = children.to_vec();
        let summary_marker = if summary_text.is_empty() {
            BlockMarker::None
        } else {
            BlockMarker::DetailsOpen(open)
        };
        view()
            .w_full()
            .min_w(px(0.0))
            .flex_col()
            .gap(px(4.0))
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .on_press(move || {
                        open.update(|v| *v = !*v);
                    })
                    .child(
                        text(move || if open.get() { "▾" } else { "▸" })
                            .select_none()
                            .pointer_events(PointerEvents::None)
                            .text_size(px(self.typo.body_size * 0.9))
                            .text_color(style::color(ColorRole::Muted)),
                    )
                    .child(self.base_text(
                        summary,
                        summary_path,
                        ColumnAlign::None,
                        gap_before,
                        summary_marker,
                    )),
            )
            .child(when(
                move || open.get(),
                move || {
                    body_cx.render_blocks(
                        &body_children,
                        &body_path,
                        depth,
                        body_cx.typo.para_mb,
                        BlockMarker::None,
                        BlockGap::Newline,
                    )
                },
            ))
    }

    fn render_custom_block(
        &self,
        node: &CustomNode,
        path: &[u32],
        depth: u8,
        block_gap_px: f32,
        gap_before: BlockGap,
        marker: BlockMarker,
    ) -> View {
        if !node.children.is_empty() {
            return self.render_blocks(
                &node.children,
                path,
                depth,
                block_gap_px,
                marker,
                gap_before,
            );
        }
        if !node.content.is_empty() {
            return self.base_text(
                &node.content,
                path.to_vec(),
                ColumnAlign::None,
                gap_before,
                marker,
            );
        }
        let slot = self.registry.register(
            self.render_gen,
            path.to_vec(),
            SelectionShapeConfig::default(),
            gap_before,
            marker,
            node.text.clone(),
        );
        let mut el = text(node.text.clone())
            .w_full()
            .min_w(px(0.0))
            .text_size(px(self.typo.body_size))
            .line_height(px(self.typo.body_lh))
            .text_color(style::color(ColorRole::Body));
        if let Some(ui) = &self.ui_font {
            el = el.font_family(ui.clone());
        }
        slot.wrap_text(el, false)
    }
}

/// Markdown viewer backed by `SmoothTextSlot` so every paragraph, heading,
/// list item, table cell, and code block renders unified rounded selection
/// polygons with damped spring transitions while keeping native gestures.
#[component]
pub fn SmoothMarkdown(
    props: SmoothMarkdownProps,
    cx: Scope<SmoothMarkdownEvent>,
) -> impl IntoElement {
    let registry = SmoothMarkdownRegistry::new();
    let stream_state: Rc<RefCell<Option<MarkdownStream>>> = Rc::new(RefCell::new(None));
    let doc = computed(move || {
        let src = props.markdown.get();
        if props.streaming.get() {
            let mut slot = stream_state.borrow_mut();
            let stream = slot.get_or_insert_with(|| {
                MarkdownStream::new(Parser::new().options(MarkdownOptions::default()))
            });
            stream.update(src)
        } else {
            stream_state.borrow_mut().take();
            Parser::new()
                .options(MarkdownOptions::default())
                .markdown(src.as_ref())
        }
    });

    let selectable = props.selectable;
    let compact = props.compact;
    let selection_registry = registry.clone();
    let render_registry = registry;

    view()
        .relative()
        .w_full()
        .min_w(px(0.0))
        .when(compact.get_untracked(), |v| v.overflow_hidden())
        .flex_col()
        .gap(px(0.0))
        .selectable(selectable)
        .selection_color(move || {
            if selectable.get() {
                hidden_native_selection_hsla(style::is_touch_layout())
            } else {
                Color::TRANSPARENT.into()
            }
        })
        .on_text_selection_change(move |e: &TextSelectionEvent| {
            selection_registry.apply_selection(&e.text, e.start);
        })
        .child(dynamic(move || {
            let render_gen = render_registry.begin_render();
            let parsed: Document = doc.get();
            let is_compact = compact.get();
            let mobile = style::is_mobile_layout();
            let scale = props.font_scale.get().unwrap_or(1.0);
            let ui_font = props.ui_font_family.get().map(|s| s.to_string());
            let mono_font = props.mono_font_family.get().map(|s| s.to_string());
            let copy_code_label = props.copy_code_label.get().map(|s| s.to_string());
            let table_scrollbar = props.table_scrollbar.get();
            let typo = Typography::resolve(is_compact, mobile, scale);

            let rcx = RenderCx {
                scope: cx,
                registry: render_registry.clone(),
                render_gen,
                typo,
                inline_code_size_override: None,
                ui_font,
                mono_font,
                copy_code_label,
                table_scrollbar,
            };

            let mut root = rcx.render_blocks(
                &parsed.blocks,
                &[],
                0,
                typo.para_mb,
                BlockMarker::None,
                BlockGap::None,
            );
            if !parsed.footnotes.is_empty() {
                let rule_idx = parsed.blocks.len() as u32;
                root = root.child(
                    view()
                        .w_full()
                        .h(px(1.0))
                        .my(px(4.0))
                        .bg(style::color(ColorRole::SoftBorder)),
                );
                for (note_idx, note) in parsed.footnotes.iter().enumerate() {
                    let marker = format!("[{}]", note.index);
                    let note_path = [rule_idx.saturating_add(1), note_idx as u32];
                    let note_gap = if note_idx == 0 {
                        BlockGap::BlankLine
                    } else {
                        BlockGap::Newline
                    };
                    root = root.child(
                        view()
                            .w_full()
                            .min_w(px(0.0))
                            .flex_row()
                            .items_start()
                            .gap(px(4.0))
                            .child(
                                text(marker.clone())
                                    .select_none()
                                    .pointer_events(PointerEvents::None)
                                    .text_size(px(rcx.typo.body_size * 0.85))
                                    .text_color(style::color(ColorRole::Muted)),
                            )
                            .child(
                                view().flex_1().min_w(px(0.0)).child(
                                    rcx.render_blocks(
                                        &note.children,
                                        &note_path,
                                        0,
                                        rcx.typo.tight_list_gap(),
                                        BlockMarker::from_static(marker),
                                        note_gap,
                                    ),
                                ),
                            ),
                    );
                }
            }
            render_registry.prune_retained(render_gen);
            root.into_element()
        }))
}
