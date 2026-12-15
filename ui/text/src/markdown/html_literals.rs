//! Toolkit-free literal HTML fallback, decoded byte maps and native block adaptation.
use std::{
    ops::Range,
    sync::{Arc, OnceLock},
};

use ::markdown::mdast::Node;
use nsh_core::element::SharedString;

type ReferenceLookup = dyn Fn(&str) -> Option<SharedString> + Send + Sync;

/// The document owner supplies one Definition store and current typed targets.
/// Canonical inline labels use that store; this provider does not parse
/// definition lines.
#[derive(Clone)]
pub(super) struct ReferenceTargets {
    lookup: Arc<ReferenceLookup>,
    definitions: Option<super::Definitions>,
}

impl ReferenceTargets {
    pub(super) fn new(
        lookup: impl Fn(&str) -> Option<SharedString> + Send + Sync + 'static,
    ) -> Self {
        Self {
            lookup: Arc::new(lookup),
            definitions: None,
        }
    }

    pub(super) fn from_definitions(definitions: super::Definitions) -> Self {
        let targets = definitions.clone();
        Self {
            lookup: Arc::new(move |identifier| {
                targets
                    .lock()
                    .ok()?
                    .target(identifier)
                    .map(|target| target.url.clone())
            }),
            definitions: Some(definitions),
        }
    }

    fn target(&self, link: &Link) -> Option<SharedString> {
        match link {
            Link::Direct(target) => Some(target.clone()),
            Link::Reference(identifier) => (self.lookup)(identifier),
            Link::Canonical(label, identifier) => {
                let document = self.definitions.as_ref()?.lock().ok()?;
                document
                    .target_label(label)
                    .or_else(|| identifier.as_deref().and_then(|id| document.target(id)))
                    .map(|target| target.url.clone())
            }
        }
    }
}

impl Default for ReferenceTargets {
    fn default() -> Self {
        static EMPTY: OnceLock<ReferenceTargets> = OnceLock::new();
        EMPTY.get_or_init(|| Self::new(|_| None)).clone()
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Link {
    Direct(SharedString),
    Reference(String),
    Canonical(String, Option<String>),
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Marks {
    strong: bool,
    emphasis: bool,
    strike: bool,
    code: bool,
    link: Option<Link>,
}

#[derive(Clone)]
struct Run {
    display: Range<usize>,
    marks: Marks,
}

#[derive(Clone, Debug)]
struct SourcePiece {
    display: Range<usize>,
    source: Range<usize>,
}

#[derive(Clone)]
pub(super) struct LiteralBlock {
    source: SharedString,
    pub(super) text: SharedString,
    pieces: Vec<SourcePiece>,
    syntax: Vec<SourcePiece>,
    runs: Vec<Run>,
    heading: Option<u8>,
    references: ReferenceTargets,
}

impl LiteralBlock {
    pub(crate) fn source_range(&self, selected: Range<usize>) -> Option<Range<usize>> {
        self.text.get(selected.clone())?;
        if selected == (0..self.text.len()) {
            return Some(0..self.source.len());
        }
        let mut covered = self.pieces.iter().filter(|piece| {
            piece.display.start < selected.end && selected.start < piece.display.end
        });
        let first = covered.next()?;
        let mut range = first.source.clone();
        for piece in covered {
            range.end = piece.source.end;
        }
        // Include original delimiters when their whole rendered construct is
        // selected, while a partial word still addresses its exact occurrence.
        for syntax in &self.syntax {
            if selected.start <= syntax.display.start && syntax.display.end <= selected.end {
                range.start = range.start.min(syntax.source.start);
                range.end = range.end.max(syntax.source.end);
            }
        }
        Some(range)
    }
}

struct Projection<'a> {
    source: &'a str,
    origin: usize,
    text: String,
    pieces: Vec<SourcePiece>,
    syntax: Vec<SourcePiece>,
    runs: Vec<Run>,
    references: Vec<super::references::flow::ResolvedReference>,
}

impl Projection<'_> {
    fn append(&mut self, text: &str, source: Range<usize>, marks: &Marks) {
        if self.references.iter().any(|reference| {
            reference.source.start <= source.start
                && source.end <= reference.source.end
                && !(reference.label.start <= source.start && source.end <= reference.label.end)
        }) {
            return;
        }
        let mut marks = marks.clone();
        if let Some(reference) = self.references.iter().find(|reference| {
            reference.label.start <= source.start && source.end <= reference.label.end
        }) {
            marks.link = Some(Link::Canonical(
                reference.lookup.clone(),
                reference.identifier.clone(),
            ));
        }
        let marks = &marks;
        let start = self.text.len();
        self.text.push_str(text);
        let display = start..self.text.len();
        self.pieces.push(SourcePiece {
            display: display.clone(),
            source: source.start - self.origin..source.end - self.origin,
        });
        if let Some(run) = self.runs.last_mut()
            && run.marks == *marks
        {
            run.display.end = display.end;
        } else {
            self.runs.push(Run {
                display,
                marks: marks.clone(),
            });
        }
    }

    fn literal(&mut self, range: Range<usize>, marks: &Marks) -> Option<()> {
        let raw = self.source.get(range.clone())?;
        for (offset, ch) in raw.char_indices() {
            self.append(
                &ch.to_string(),
                range.start + offset..range.start + offset + ch.len_utf8(),
                marks,
            );
        }
        Some(())
    }

    fn decoded(&mut self, range: Range<usize>, value: &str, marks: &Marks) -> Option<()> {
        for (text, source) in super::references::flow::mapped_text(self.source, range, value)? {
            self.append(&text, source, marks);
        }
        Some(())
    }

    fn node(&mut self, node: &Node, inherited: &Marks) -> Option<()> {
        let position = node.position()?;
        let range = position.start.offset..position.end.offset;
        let start = self.text.len();
        let mut marks = inherited.clone();
        let delimited = match node {
            Node::Text(text) => {
                self.decoded(range.clone(), &text.value, &marks)?;
                let expected = text.value.replace("\r\n", " ").replace(['\r', '\n'], " ");
                if !self.references.iter().any(|reference| {
                    reference.source.start < range.end && range.start < reference.source.end
                }) && self.text[start..] != expected
                {
                    return None;
                }
                false
            }
            Node::Html(_) | Node::Image(_) | Node::ImageReference(_) | Node::InlineMath(_) => {
                self.literal(range.clone(), &marks)?;
                false
            }
            Node::Break(_) => {
                self.append("\n", range.clone(), &marks);
                false
            }
            Node::InlineCode(code) => {
                marks.code = true;
                let raw = self.source.get(range.clone())?;
                let fence = raw.bytes().take_while(|byte| *byte == b'`').count();
                let mut content = range.start + fence..range.end - fence;
                let interior = self.source.get(content.clone())?;
                if interior != code.value && interior.starts_with(' ') && interior.ends_with(' ') {
                    content.start += 1;
                    content.end -= 1;
                }
                // The maintained value omits container prefixes on continued
                // lines. Map each semantic line to its original suffix rather
                // than render those prefixes or reinterpret code delimiters.
                let raw_lines: Vec<_> = self
                    .source
                    .get(content.clone())?
                    .split_inclusive('\n')
                    .collect();
                let value_lines: Vec<_> = code.value.split_inclusive('\n').collect();
                if raw_lines.len() != value_lines.len() {
                    return None;
                }
                let mut offset = content.start;
                for (index, (raw, value)) in raw_lines.iter().zip(value_lines).enumerate() {
                    let prefix = raw.len().checked_sub(value.len())?;
                    if !raw.ends_with(value) || (index == 0 && prefix != 0) {
                        return None;
                    }
                    self.literal(offset + prefix..offset + raw.len(), &marks)?;
                    offset += raw.len();
                }
                true
            }
            Node::Strong(_)
            | Node::Emphasis(_)
            | Node::Delete(_)
            | Node::Link(_)
            | Node::LinkReference(_) => {
                match node {
                    Node::Strong(_) => marks.strong = true,
                    Node::Emphasis(_) => marks.emphasis = true,
                    Node::Delete(_) => marks.strike = true,
                    Node::Link(link) => marks.link = Some(Link::Direct(link.url.clone().into())),
                    Node::LinkReference(link) => {
                        marks.link = Some(Link::Reference(link.identifier.clone()));
                    }
                    _ => unreachable!(),
                }
                for child in node.children()? {
                    self.node(child, &marks)?;
                }
                true
            }
            // Leave unsupported constructs on the maintained renderer rather
            // than guessing a display or source mapping for them.
            _ => return None,
        };
        if delimited && self.text.len() > start {
            self.syntax.push(SourcePiece {
                display: start..self.text.len(),
                source: range.start - self.origin..range.end - self.origin,
            });
        }
        Some(())
    }
}

fn contains_html(node: &Node) -> bool {
    matches!(node, Node::Html(_))
        || matches!(node, Node::Text(text) if incomplete_tag(&text.value))
        || node
            .children()
            .is_some_and(|children| children.iter().any(contains_html))
}

fn incomplete_tag(text: &str) -> bool {
    let Some((_, tail)) = text.rsplit_once('<') else {
        return false;
    };
    if tail.contains('>') {
        return false;
    }
    let tail = tail.strip_prefix('/').unwrap_or(tail);
    let name = tail.split_ascii_whitespace().next().unwrap_or_default();
    [
        "b", "strong", "i", "em", "u", "s", "del", "strike", "a", "code", "br", "span",
    ]
    .iter()
    .any(|tag| tag.starts_with(name) || (*tag == name && tail.len() > name.len()))
}

pub(super) fn parse(
    node: &Node,
    cx: &super::SourceContext<'_>,
    references: &ReferenceTargets,
) -> Option<LiteralBlock> {
    let heading = match node {
        Node::Paragraph(_) => None,
        Node::Heading(heading) => Some(heading.depth),
        _ => return None,
    };
    if !contains_html(node) {
        return None;
    }
    let resolved = if let Some(definitions) = &references.definitions {
        super::references::flow::resolved_references(node, cx.source(), &*definitions.lock().ok()?)?
    } else {
        Vec::new()
    };
    let source: SharedString = cx.node_source(node)?.to_owned().into();
    let mut projection = Projection {
        source: cx.source(),
        origin: node.position()?.start.offset,
        text: String::new(),
        pieces: Vec::new(),
        syntax: Vec::new(),
        runs: Vec::new(),
        references: resolved,
    };
    for child in node.children()? {
        projection.node(child, &Marks::default())?;
    }
    for reference in &projection.references {
        let mut covered = projection.pieces.iter().filter(|piece| {
            reference.label.start <= piece.source.start + projection.origin
                && piece.source.end + projection.origin <= reference.label.end
        });
        if let Some(first) = covered.next() {
            let end = covered
                .next_back()
                .map_or(first.display.end, |piece| piece.display.end);
            projection.syntax.push(SourcePiece {
                display: first.display.start..end,
                source: reference.source.start - projection.origin
                    ..reference.source.end - projection.origin,
            });
        }
    }
    Some(LiteralBlock {
        source,
        text: projection.text.into(),
        pieces: projection.pieces,
        syntax: projection.syntax,
        runs: projection.runs,
        heading,
        references: references.clone(),
    })
}

impl LiteralBlock {
    pub(super) fn native_block(&self) -> nsh_base::text_view::Block {
        let content = self
            .runs
            .iter()
            .map(|run| {
                let mut inline =
                    nsh_base::text_view::Inline::text(self.text[run.display.clone()].to_owned());
                if run.marks.code {
                    inline = nsh_base::text_view::Inline::Code {
                        code: self.text[run.display.clone()].to_owned(),
                    };
                }
                if run.marks.strong {
                    inline = nsh_base::text_view::Inline::Strong {
                        content: vec![inline],
                    };
                }
                if run.marks.emphasis {
                    inline = nsh_base::text_view::Inline::Emphasis {
                        content: vec![inline],
                    };
                }
                if run.marks.strike {
                    inline = nsh_base::text_view::Inline::Strikethrough {
                        content: vec![inline],
                    };
                }
                if let Some(url) = run
                    .marks
                    .link
                    .as_ref()
                    .and_then(|link| self.references.target(link))
                {
                    inline = nsh_base::text_view::Inline::Link {
                        url: url.to_string(),
                        title: None,
                        content: vec![inline],
                    };
                }
                inline
            })
            .collect();
        match self.heading {
            Some(level) => nsh_base::text_view::Block::Heading {
                level,
                content,
                anchor: None,
                align: Default::default(),
            },
            None => nsh_base::text_view::Block::paragraph(content),
        }
    }
}

#[cfg(test)]
mod tests {
    //! Toolkit-free semantic assertions retained from the original renderer tests.

    #[test]
    fn inline_code_mapping_uses_maintained_container_value() {
        let source = "> **before** <b>raw</b> `first\r\n> 中文\r\n> second` *tail*";
        let root = ::markdown::to_mdast(source, &::markdown::ParseOptions::gfm()).unwrap();
        let paragraph = &root.children().unwrap()[0].children().unwrap()[0];
        let mut projection = super::Projection {
            source,
            origin: paragraph.position().unwrap().start.offset,
            text: String::new(),
            pieces: Vec::new(),
            syntax: Vec::new(),
            runs: Vec::new(),
            references: Vec::new(),
        };
        for node in paragraph.children().unwrap() {
            assert!(
                projection.node(node, &super::Marks::default()).is_some(),
                "mapping node {node:?}"
            );
        }
        assert_eq!(
            projection.text,
            "before <b>raw</b> first\r\n中文\r\nsecond tail"
        );
    }
}
