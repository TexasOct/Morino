//! Source-preserving Markdown preparation and native NSH rich-text adaptation.
use ::markdown::mdast::Node;

mod anchors;
mod html_literals;
mod image_targets;
mod native;
mod reading;
mod references;
mod streaming;
mod updates;
pub use anchors::{decode_fragment, destinations};
pub use image_targets::{
    ImageLoadFuture, ImageLoadSink, ImageScopeFn, ImageSourceHost, decode_data_image_uri,
    is_external_image_url,
};
pub(crate) use native::activate_target;
pub use native::{PreparedMarkdown, prepare, prepare_fragment, render, render_shared};
pub use reading::{file_reading_styles, reading_styles};
pub use streaming::{StreamingMarkdown, StreamingStats};
pub use updates::{DocumentUpdates, Update};

pub use crate::prose::has_markdown_structure;

type Definitions = std::sync::Arc<std::sync::Mutex<references::DocumentDefinitions>>;

#[cfg(test)]
fn definitions(source: &str) -> Definitions {
    std::sync::Arc::new(std::sync::Mutex::new(definition_sources(source)))
}

/// Target byte size for one rendered chunk. A chunk never splits a top-level
/// block, so a single oversized block still becomes its own chunk.
const CHUNK_TARGET_BYTES: usize = 6 * 1024;
/// Upper bound on top-level blocks per chunk, so many tiny blocks cannot make
/// one chunk as expensive as the whole document.
const CHUNK_MAX_BLOCKS: usize = 16;

/// Split a source at top-level block boundaries into contiguous ranges.
fn chunk_ranges(source_len: usize, boundaries: &[usize]) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    if boundaries.is_empty() {
        ranges.push(0..source_len);
        return ranges;
    }
    let mut chunk_start = 0usize;
    let mut chunk_bytes = 0usize;
    let mut chunk_blocks = 0usize;
    for (index, &block_start) in boundaries.iter().enumerate() {
        let block_end = boundaries.get(index + 1).copied().unwrap_or(source_len);
        let block_bytes = block_end.saturating_sub(block_start);
        if chunk_blocks > 0
            && (chunk_bytes + block_bytes > CHUNK_TARGET_BYTES || chunk_blocks >= CHUNK_MAX_BLOCKS)
        {
            ranges.push(chunk_start..block_start);
            chunk_start = block_start;
            chunk_bytes = 0;
            chunk_blocks = 0;
        }
        chunk_bytes += block_bytes;
        chunk_blocks += 1;
    }
    if chunk_start < source_len {
        ranges.push(chunk_start..source_len);
    }
    if ranges.is_empty() {
        ranges.push(0..source_len);
    }
    ranges
}

/// Parse once per source change: definitions plus the top-level block
/// boundaries the chunk plan is built from.
fn definitions_from_root(root: &Node, source: &str) -> references::DocumentDefinitions {
    let mut definitions = references::DocumentDefinitions::default();
    fn collect(node: &Node, source: &str, out: &mut references::DocumentDefinitions) {
        if let Node::Definition(definition) = node {
            if let Some(position) = node.position()
                && let Some(value) = source.get(position.start.offset..position.end.offset)
            {
                out.insert(position.start.offset, value.to_owned(), definition);
            }
        } else if let Some(children) = node.children() {
            for child in children {
                collect(child, source, out);
            }
        }
    }
    collect(root, source, &mut definitions);
    definitions
}

fn document_plan(source: &str) -> (references::DocumentDefinitions, Vec<std::ops::Range<usize>>) {
    let mut options = ::markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let mut definitions = references::DocumentDefinitions::default();
    let mut boundaries = Vec::new();
    if let Ok(root) = ::markdown::to_mdast(source, &options) {
        definitions = definitions_from_root(&root, source);
        if let Some(children) = root.children() {
            for child in children {
                if let Some(position) = child.position() {
                    boundaries.push(position.start.offset.min(source.len()));
                }
            }
        }
    }
    (definitions, chunk_ranges(source.len(), &boundaries))
}

#[cfg(test)]
fn definition_sources(source: &str) -> references::DocumentDefinitions {
    document_plan(source).0
}

#[cfg(test)]
fn definitions_revision(definitions: &Definitions) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hash = std::hash::DefaultHasher::new();
    if let Ok(definitions) = definitions.lock() {
        definitions.hash(&mut hash);
    }
    hash.finish()
}

fn fragment_with_definitions(source: &str, definitions: &Definitions) -> String {
    let mut fragment = source.to_owned();
    if let Ok(definitions) = definitions.lock() {
        for definition in definitions.values() {
            fragment.push_str("\n\n");
            fragment.push_str(definition);
        }
    }
    fragment
}

fn inline_label(node: &Node) -> String {
    match node {
        Node::Text(text) => text.value.clone(),
        Node::InlineCode(code) => code.value.clone(),
        Node::Code(code) => code.value.clone(),
        Node::Image(image) => image.alt.clone(),
        _ => node
            .children()
            .map(|children| children.iter().map(inline_label).collect())
            .unwrap_or_default(),
    }
}

pub(super) struct SourceContext<'a> {
    source: &'a str,
}
impl<'a> SourceContext<'a> {
    pub(super) fn new(source: &'a str) -> Self {
        Self { source }
    }
    pub(super) fn source(&self) -> &'a str {
        self.source
    }
    pub(super) fn node_source(&self, node: &Node) -> Option<&'a str> {
        let p = node.position()?;
        self.source.get(p.start.offset..p.end.offset)
    }
}

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkPolicy {
    External,
    CopyTarget,
}
fn link_policy(target: &str) -> LinkPolicy {
    if target.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return LinkPolicy::CopyTarget;
    }
    let Some((scheme, rest)) = target.split_once(':') else {
        return LinkPolicy::CopyTarget;
    };
    let external = match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => rest
            .strip_prefix("//")
            .and_then(|rest| rest.split(['/', '?', '#']).next())
            .is_some_and(|host| !host.is_empty() && !host.contains(['\\', '@'])),
        "mailto" => !rest.is_empty() && !rest.starts_with(['/', '\\']),
        _ => false,
    };
    if external {
        LinkPolicy::External
    } else {
        LinkPolicy::CopyTarget
    }
}
