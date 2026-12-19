//! Native rich-document preparation. The parser remains NSH's, with only the
//! application's source-preserving literal/reference compensation intercepted.
use std::{cell::Cell, collections::HashMap, rc::Rc, sync::Arc};

use nsh_base::text_view::{
    Block, Document, Inline, MarkdownOptions, MarkdownPlugin, MarkdownPlugins, ParseContext,
    Parser, TextViewCodeAction, TextViewElement, TextViewLinkPressEvent, TextViewLinks, text_view,
};
use nsh_core::{element::open_url, prelude::*};
use octarium_sync::PoisonExt;
use octarium_ui_kit::file_links::{FileOpenHost, LinkTarget, classify_link, resolve_file_at_base};

use super::{Definitions, Node, SourceContext, html_literals, references};

#[derive(Clone)]
enum MappedBlock {
    Literal(html_literals::LiteralBlock),
    Reference(references::flow::ReferenceBlock),
}
impl MappedBlock {
    fn native_block(&self) -> Block {
        match self {
            Self::Literal(b) => b.native_block(),
            Self::Reference(b) => b.native_block(),
        }
    }
    fn source_range(&self, range: std::ops::Range<usize>) -> Option<std::ops::Range<usize>> {
        match self {
            Self::Literal(b) => b.source_range(range),
            Self::Reference(b) => b.source_range(range),
        }
    }
}

#[derive(Clone)]
struct MappedEntry {
    range: std::ops::Range<usize>,
    node: Node,
    block: MappedBlock,
    alert: Option<(Node, MappedBlock)>,
}

/// Byte boundaries in NSH's normalized input, pointing into immutable source.
/// CRLF collapses to one LF; all other UTF-8 bytes retain their relative width.
struct SourceOffsets {
    original: Vec<usize>,
}
impl SourceOffsets {
    fn normalize_text(source: &str) -> std::borrow::Cow<'_, str> {
        if !source.contains('\r') {
            return std::borrow::Cow::Borrowed(source);
        }
        let mut normalized = String::with_capacity(source.len());
        let mut chars = source.char_indices().peekable();
        while let Some((_, ch)) = chars.next() {
            if ch == '\r' {
                if chars.peek().is_some_and(|(_, next)| *next == '\n') {
                    chars.next();
                }
                normalized.push('\n');
            } else {
                normalized.push(ch);
            }
        }
        std::borrow::Cow::Owned(normalized)
    }
    fn normalize(source: &str) -> (String, Self) {
        let mut normalized = String::with_capacity(source.len());
        let mut original = vec![0];
        let mut chars = source.char_indices().peekable();
        while let Some((offset, ch)) = chars.next() {
            if ch == '\r' {
                let end = if chars.peek().is_some_and(|(_, next)| *next == '\n') {
                    chars.next().unwrap().0 + 1
                } else {
                    offset + 1
                };
                normalized.push('\n');
                original.push(end);
            } else {
                normalized.push(ch);
                original.extend((1..=ch.len_utf8()).map(|bytes| offset + bytes));
            }
        }
        (normalized, Self { original })
    }
    fn range(&self, range: std::ops::Range<usize>) -> Option<std::ops::Range<usize>> {
        Some(*self.original.get(range.start)?..*self.original.get(range.end)?)
    }
}

/// Mirror only the pinned NSH alert rewrite. Keep its exact offered AST for the
/// guard, and a second AST whose first Text range excludes the removed marker.
/// The latter is a source projection, never a selected-text identity search.
fn alert_paragraph(node: &Node, source: &str) -> Option<(Node, Node)> {
    let Node::Paragraph(paragraph) = node else {
        return None;
    };
    let Node::Text(text) = paragraph.children.first()? else {
        return None;
    };
    let rest = text.value.strip_prefix("[!")?;
    let end = rest.find(']')?;
    if !matches!(
        rest[..end].to_ascii_uppercase().as_str(),
        "NOTE" | "TIP" | "IMPORTANT" | "WARNING" | "CAUTION"
    ) {
        return None;
    }
    let rest = rest[end + 1..].trim_start_matches([' ', '\t']);
    let mut offered = paragraph.clone();
    let mut projected = paragraph.clone();
    if rest.is_empty() {
        let removed = match paragraph.children.get(1) {
            None => 1,
            Some(Node::Break(_)) => 2,
            Some(_) => return None,
        };
        offered.children.drain(..removed);
        projected.children.drain(..removed);
    } else {
        let rest = rest.strip_prefix('\n')?;
        if let Some(Node::Text(first)) = offered.children.first_mut() {
            first.value = rest.to_owned();
        }
        if let Some(Node::Text(first)) = projected.children.first_mut() {
            first.value = rest.to_owned();
            let position = first.position.as_mut()?;
            // Use the parser Text's decoded-byte map, not a search for its
            // remaining value: escapes/entities and container prefixes need
            // not have the same width as the removed semantic marker line.
            let pieces = references::flow::mapped_text(
                source,
                position.start.offset..position.end.offset,
                &text.value,
            )?;
            let removed = text.value.len() - rest.len();
            let mut consumed = 0;
            let mut start = position.end.offset;
            for (value, range) in pieces {
                if consumed == removed {
                    start = range.start;
                    break;
                }
                consumed += value.len();
            }
            if consumed != removed {
                return None;
            }
            position.start.offset = start;
            position.start.line += 1;
            position.start.column = 1;
        }
    }
    if offered.children.is_empty() {
        return None;
    }
    Some((Node::Paragraph(offered), Node::Paragraph(projected)))
}

/// One top-level block whose source prefix is closed and whose native NSH
/// conversion can be reused by a later cumulative append.
///
/// `block` is an owned native value, not an `Arc` inside NSH. Reuse therefore
/// avoids the AST-to-`Block` conversion, but the parser still receives an owned
/// `Block` clone. Cache entries are shared by `Arc` only so re-indexing or
/// rebuilding the retained list does not clone the whole payload again.
pub(super) struct RetainedBlock {
    range: std::ops::Range<usize>,
    node: Node,
    block: Block,
}

/// Retained native payload for one exact source. Only the native conversion is
/// retained; the Markdown AST is still parsed in full on every preparation.
pub(super) struct RetainedMarkdown {
    source: SharedString,
    definitions: references::DocumentDefinitions,
    blocks: Vec<Arc<RetainedBlock>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PrepareReport {
    pub reused_blocks: usize,
    pub prepared_blocks: usize,
    pub invalidated: bool,
}

#[derive(Clone)]
struct SourceSemantics {
    /// Native parser offsets address its normalized input. Build this index
    /// once, never normalize or scan source prefixes during block rendering.
    indexed: Arc<HashMap<(usize, usize), MappedEntry>>,
    /// Closed top-level blocks from the previous cumulative source. The AST is
    /// still parsed in full; only native conversion of a proven-identical node
    /// is shared.
    retained: Arc<HashMap<(usize, usize), Arc<RetainedBlock>>>,
    reused: Option<Rc<Cell<usize>>>,
}
impl MarkdownPlugin for SourceSemantics {
    fn configure(&self, options: &mut ::markdown::ParseOptions) {
        // Recognize math for literal fallback, without NSH's TeX source rewrite.
        options.constructs.math_text = true;
        options.constructs.math_flow = true;
    }

    fn name(&self) -> &str {
        "octarium-source-semantics"
    }
    fn block(&self, node: &Node, cx: &mut ParseContext<'_>) -> Option<Block> {
        let position = node.position()?;
        if let Some(entry) = self
            .retained
            .get(&(position.start.offset, position.end.offset))
            && &entry.node == node
        {
            if let Some(reused) = &self.reused {
                reused.set(reused.get() + 1);
            }
            // NSH's document owns `Block` values. This is the required payload
            // clone; the retention avoids repeating the parser conversion.
            return Some(entry.block.clone());
        }
        if let Some(entry) = self
            .indexed
            .get(&(position.start.offset, position.end.offset))
        {
            // Only an exact pinned-parser rewrite may replace a changed AST.
            // In particular, never reinstate an alert's removed marker.
            if &entry.node == node {
                return Some(entry.block.native_block());
            }
            if let Some((offered, block)) = &entry.alert
                && offered == node
            {
                return Some(block.native_block());
            }
        }
        // Flow HTML remains literal, never interpreted as active UI.
        if matches!(node, Node::Html(_) | Node::Math(_)) {
            return Some(Block::paragraph(vec![Inline::text(cx.node_source(node)?)]));
        }
        None
    }
    fn inline(&self, node: &Node, cx: &mut ParseContext<'_>) -> Option<Inline> {
        matches!(node, Node::Html(_) | Node::InlineMath(_))
            .then(|| cx.node_source(node).map(Inline::text))
            .flatten()
    }
}

/// Exact source plus NSH's rich blocks and the original compensation byte maps.
/// Mounts share preparation, not selection state. Native Copy is visible text;
/// use TextDocument::copy_source for the original immutable payload.
#[derive(Clone)]
pub struct PreparedMarkdown {
    source: SharedString,
    document: Document,
    mapped: Arc<Vec<MappedEntry>>,
    offsets: Option<Arc<SourceOffsets>>,
}
impl PreparedMarkdown {
    pub fn source(&self) -> &SharedString {
        &self.source
    }
    pub fn document(&self) -> &Document {
        &self.document
    }
    #[cfg(test)]
    pub(super) fn has_offsets(&self) -> bool {
        self.offsets.is_some()
    }
    /// Map a UTF-8 display range in an HTML/reference-compensated block back to
    /// the document's original source. Native selection does not provide these
    /// coordinates, so callers must not infer them by matching selected text.
    pub fn mapped_source_range(
        &self,
        block_start: usize,
        selected: std::ops::Range<usize>,
    ) -> Option<std::ops::Range<usize>> {
        let offsets = self.offsets.as_ref()?;
        let entry = self
            .mapped
            .iter()
            .find(|entry| offsets.original.get(entry.range.start) == Some(&block_start))?;
        // Alert entries expose exactly the marker-free projection rendered by
        // NSH, but all returned bytes still address the immutable source.
        let block = entry
            .alert
            .as_ref()
            .map_or(&entry.block, |(_, block)| block);
        let range = block.source_range(selected)?;
        offsets.range(entry.range.start + range.start..entry.range.start + range.end)
    }
    pub fn render(&self, key: &str, file_host: Option<FileOpenHost>) -> TextViewElement {
        text_view()
            .key(key.to_owned())
            .document(Some(self.document.clone()))
            .selectable(true)
            .links(TextViewLinks::Report)
            .code_block_actions(vec![
                TextViewCodeAction::new("copy").with_label("Copy code"),
            ])
            .on_link_press(move |event: &TextViewLinkPressEvent| {
                activate_target(&event.url, file_host.as_ref())
            })
    }
}

pub fn prepare(source: SharedString) -> PreparedMarkdown {
    let parser_source = source.to_string();
    prepare_input(source, parser_source, None, None, false).0
}

/// Context contributes only typed definitions, never visible prose or Copy
/// bytes. The retained source and exported source ranges address the fragment.
pub fn prepare_fragment(
    source: SharedString,
    context: &super::DocumentUpdates,
) -> PreparedMarkdown {
    prepare_input(
        source.clone(),
        context.fragment_with_definitions(&source),
        Some(context.definitions.clone()),
        None,
        false,
    )
    .0
}

/// Prepare one cumulative source step. The Markdown AST is parsed in full every
/// time so stable top-level boundaries can be proven; only native NSH
/// conversion of an unchanged closed block is retained.
pub(super) fn prepare_streaming(
    source: SharedString,
    previous: Option<&RetainedMarkdown>,
) -> (PreparedMarkdown, Option<RetainedMarkdown>, PrepareReport) {
    let parser_source = source.to_string();
    prepare_input(source, parser_source, None, previous, true)
}

fn definitions_snapshot(definitions: &Definitions) -> references::DocumentDefinitions {
    definitions.lock_or_recover().clone()
}

/// Footnotes are collected and numbered across the whole document. Caching a
/// block that references or defines one would bypass that document-wide state.
fn has_footnotes(node: &Node) -> bool {
    matches!(
        node,
        Node::FootnoteDefinition(_) | Node::FootnoteReference(_)
    ) || node
        .children()
        .is_some_and(|children| children.iter().any(has_footnotes))
}

/// NSH assigns heading anchors with a document-wide slugger. A cached heading
/// would skip that side effect, including headings nested in containers.
fn has_heading(node: &Node) -> bool {
    matches!(node, Node::Heading(_))
        || node
            .children()
            .is_some_and(|children| children.iter().any(has_heading))
}

/// Pair top-level AST block nodes with the native blocks they produced. A
/// mismatch (for example a blank paragraph that produces no block) disables
/// retention rather than guessing an offset relationship. Unchanged blocks
/// reuse their previous `Arc` entry; only new entries clone the owned payload.
fn retain_markdown(
    source: &SharedString,
    root: &Node,
    definitions: &references::DocumentDefinitions,
    document: &Document,
    previous: &HashMap<(usize, usize), Arc<RetainedBlock>>,
    footnotes: bool,
) -> Option<RetainedMarkdown> {
    if footnotes {
        return None;
    }
    let children = root.children()?;
    let block_children: Vec<&Node> = children
        .iter()
        .filter(|node| {
            !matches!(
                node,
                Node::Definition(_) | Node::FootnoteDefinition(_) | Node::MdxjsEsm(_)
            )
        })
        .collect();
    if block_children.len() != document.blocks.len() {
        return None;
    }
    let mut blocks = Vec::new();
    for (node, block) in block_children.into_iter().zip(&document.blocks) {
        // Heading anchors are assigned by NSH's document-wide slugger. Let NSH
        // see every heading (including nested ones) rather than bypassing it.
        if has_heading(node) {
            continue;
        }
        let position = node.position()?;
        let range = position.start.offset..position.end.offset;
        let retained = previous
            .get(&(range.start, range.end))
            .filter(|retained| &retained.node == node)
            .cloned()
            .unwrap_or_else(|| {
                Arc::new(RetainedBlock {
                    range,
                    node: node.clone(),
                    block: block.clone(),
                })
            });
        blocks.push(retained);
    }
    Some(RetainedMarkdown {
        source: source.clone(),
        definitions: definitions.clone(),
        blocks,
    })
}

fn prepare_input(
    source: SharedString,
    parser_source: String,
    definitions: Option<Definitions>,
    previous: Option<&RetainedMarkdown>,
    retain: bool,
) -> (PreparedMarkdown, Option<RetainedMarkdown>, PrepareReport) {
    // Parse exactly NSH's normalized input once; only materialize the byte-map
    // table when compensated blocks actually exist.
    let normalized = SourceOffsets::normalize_text(&parser_source);
    let mut options = ::markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let root = ::markdown::to_mdast(&normalized, &options).ok();
    let definitions = definitions.unwrap_or_else(|| {
        std::sync::Arc::new(std::sync::Mutex::new(
            root.as_ref()
                .map(|root| super::definitions_from_root(root, &normalized))
                .unwrap_or_default(),
        ))
    });
    // Link definitions resolve globally and can change earlier visible blocks;
    // compare the complete definitions snapshot before retaining anything.
    let definitions_now =
        (retain || previous.is_some()).then(|| definitions_snapshot(&definitions));
    let mut mapped = Vec::new();
    fn project(node: &Node, source: &str, definitions: &Definitions) -> Option<MappedBlock> {
        let context = SourceContext::new(source);
        let targets = html_literals::ReferenceTargets::from_definitions(definitions.clone());
        html_literals::parse(node, &context, &targets)
            .map(MappedBlock::Literal)
            .or_else(|| {
                references::flow::parse(node, &context, definitions).map(MappedBlock::Reference)
            })
    }
    fn collect(
        node: &Node,
        source: &str,
        definitions: &Definitions,
        mapped: &mut Vec<MappedEntry>,
        alert_first: bool,
    ) {
        let alert = alert_first
            .then(|| alert_paragraph(node, source))
            .flatten()
            .and_then(|(offered, projected)| {
                Some((offered, project(&projected, source, definitions)?))
            });
        if let Some(block) = project(node, source, definitions) {
            if let Some(p) = node.position() {
                mapped.push(MappedEntry {
                    range: p.start.offset..p.end.offset,
                    node: node.clone(),
                    block,
                    alert,
                });
            }
        } else if let Some(children) = node.children() {
            for (index, child) in children.iter().enumerate() {
                collect(
                    child,
                    source,
                    definitions,
                    mapped,
                    matches!(node, Node::Blockquote(_)) && index == 0,
                );
            }
        }
    }
    if let Some(root) = &root {
        collect(root, &normalized, &definitions, &mut mapped, false);
    }
    let offsets = (!mapped.is_empty()).then(|| Arc::new(SourceOffsets::normalize(&source).1));
    let source_text: &str = &source;
    let footnotes = root.as_ref().is_some_and(has_footnotes);
    let mut retained = HashMap::new();
    let mut invalidated = false;
    if let Some(previous) = previous {
        let reusable = root.is_some()
            && parser_source == source_text
            && source_text.starts_with(previous.source.as_str())
            && definitions_now
                .as_ref()
                .is_some_and(|current| current == &previous.definitions)
            && !footnotes;
        if reusable {
            for block in &previous.blocks {
                retained.insert((block.range.start, block.range.end), block.clone());
            }
        } else {
            invalidated = true;
        }
    }
    let retained_index = Arc::new(retained);
    let reused_counter = Rc::new(Cell::new(0));
    let semantics = SourceSemantics {
        indexed: Arc::new(
            mapped
                .iter()
                .cloned()
                .map(|entry| ((entry.range.start, entry.range.end), entry))
                .collect(),
        ),
        retained: retained_index.clone(),
        reused: Some(reused_counter.clone()),
    };
    let plugins = MarkdownPlugins::new().with(semantics.clone());
    let document = Parser::new()
        .options(MarkdownOptions {
            // Preserve malformed source; do not synthesize closing delimiters.
            streaming: false,
            math: false,
            html: false,
            ..MarkdownOptions::default()
        })
        .plugins(&plugins)
        .markdown(&parser_source);
    let reused_blocks = reused_counter.get();
    let report = PrepareReport {
        reused_blocks,
        prepared_blocks: document.blocks.len().saturating_sub(reused_blocks),
        invalidated,
    };
    let next = retain
        .then(|| {
            root.as_ref().and_then(|root| {
                retain_markdown(
                    &source,
                    root,
                    definitions_now.as_ref()?,
                    &document,
                    retained_index.as_ref(),
                    footnotes,
                )
            })
        })
        .flatten();
    (
        PreparedMarkdown {
            source,
            document,
            mapped: Arc::new(mapped),
            offsets,
        },
        next,
        report,
    )
}

pub fn render(key: impl Into<String>, source: &str, host: Option<FileOpenHost>) -> AnyElement {
    render_shared(key, source.to_owned().into(), host)
}
pub fn render_shared(
    key: impl Into<String>,
    source: SharedString,
    host: Option<FileOpenHost>,
) -> AnyElement {
    crate::TextDocument::new(key, source).render_markdown(host)
}

/// Route the classified link target. Native report mode prevents a second
/// default open; local targets remain subject to the caller's authorization.
pub(crate) fn activate_target(target: &str, host: Option<&FileOpenHost>) {
    match classify_link(target) {
        LinkTarget::External(url) => {
            drop(open_url(url));
        }
        LinkTarget::Anchor(fragment) => {
            if let Some(anchor) = host.and_then(|host| host.anchor.as_ref())
                && anchor(&fragment)
            {
                return;
            }
            drop(set_clipboard_text(target.to_owned()));
        }
        LinkTarget::File(file) => {
            if let Some(host) = host
                && let Some(resolved) = resolve_file_at_base(&file, host.base.as_deref())
                && (host.open)(&resolved)
            {
                return;
            }
            drop(set_clipboard_text(target.to_owned()));
        }
        LinkTarget::Copy => {
            drop(set_clipboard_text(target.to_owned()));
        }
    }
}

/// Public activation entry for surfaces that render a TextView themselves.
pub fn activate_link(target: &str, host: Option<&FileOpenHost>) {
    activate_target(target, host);
}
