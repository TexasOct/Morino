//! Compatibility display for providers that put reasoning tags in text blocks.
//! Neither wire blocks nor source indexes are rewritten by this projection.
use std::ops::Range;

use octarium_domain::{ActivityState, session::message::ContentBlock};

use super::{
    Atom, ConversationPhase, DisplayBody, DisplayRow, InformationKind, MessageRole, Presentation,
    SectionKind, TranscriptRead, content::Content, prose_blocks,
};

pub(super) struct ThinkingProjection {
    original: DisplayRow,
    streaming: bool,
    state: Option<ActivityState>,
    children: Vec<Atom>,
}

impl Presentation {
    pub(super) fn fold_thinking(
        &mut self,
        atoms: Vec<Atom>,
        conversation: TranscriptRead<'_>,
    ) -> Vec<Atom> {
        let mut output = Vec::with_capacity(atoms.len());
        for atom in atoms {
            let DisplayBody::Prose {
                role: MessageRole::Assistant,
                blocks,
            } = &atom.row.body
            else {
                output.push(atom);
                continue;
            };
            let Some(text) = blocks.first().and_then(|block| block.text.as_ref()) else {
                output.push(atom);
                continue;
            };
            if blocks[0].literal_json || !text.contains('<') {
                output.push(atom);
                continue;
            }
            let source = &atom.row.sources[0];
            let streaming = source.timeline_index.is_none()
                && self
                    .live
                    .iter()
                    .find(|(_, atoms)| {
                        atoms
                            .iter()
                            .any(|atom| atom.row.sources.iter().any(|s| s.key == source.key))
                    })
                    .map_or(
                        *conversation.phase == ConversationPhase::Streaming,
                        |(live, _)| live.streaming,
                    );
            if let Some(cached) = self.thinking_cache.get(&atom.row.key)
                && cached.original == atom.row
                && cached.streaming == streaming
                && cached.state == atom.source_state
            {
                output.extend(cached.children.iter().cloned());
                continue;
            }
            let parts = parts(text, streaming);
            if parts.is_empty() {
                self.thinking_cache.insert(
                    atom.row.key,
                    ThinkingProjection {
                        original: atom.row.clone(),
                        streaming,
                        state: atom.source_state,
                        children: vec![atom.clone()],
                    },
                );
                output.push(atom);
                continue;
            }
            let mut children = Vec::with_capacity(parts.len());
            for (ordinal, part) in parts.into_iter().enumerate() {
                let mut child = atom.clone();
                let (source_key, key) = if ordinal == 0 {
                    (source.key, atom.row.key)
                } else if let Some(keys) = self.thinking_keys.get(&(atom.row.key, ordinal)) {
                    *keys
                } else {
                    let keys = self.allocate();
                    self.thinking_keys.insert((atom.row.key, ordinal), keys);
                    keys
                };
                child.row.key = key;
                for source in &mut child.row.sources {
                    source.key = source_key;
                }
                let slice = &text[part.range];
                child.visible = !slice.trim().is_empty();
                child.row.body = if part.thinking {
                    let mut body = Self::info(
                        InformationKind::Thinking,
                        None,
                        String::new(),
                        vec![Content::text(slice.to_owned())],
                        SectionKind::Detail,
                        true,
                    );
                    if let DisplayBody::Information(info) = &mut body {
                        info.sections[0].sources = child.row.sources.clone();
                        info.state = atom.source_state;
                    }
                    body
                } else {
                    let mut blocks = prose_blocks(&[ContentBlock::Text(slice.to_owned())]);
                    blocks[0].markdown_context = Some(text.clone());
                    DisplayBody::Prose {
                        role: MessageRole::Assistant,
                        blocks,
                    }
                };
                children.push(child);
            }
            self.thinking_cache.insert(
                atom.row.key,
                ThinkingProjection {
                    original: atom.row,
                    streaming,
                    state: atom.source_state,
                    children: children.clone(),
                },
            );
            output.extend(children);
        }
        output
    }
}

struct Part {
    range: Range<usize>,
    thinking: bool,
}

/// Parse assembled text, not individual deltas: a tag can cross any UTF-8 chunk.
/// Markdown code and escaped tags are literal. An open thought owns the remainder;
/// only an active stream withholds an ambiguous, unfinished tag suffix.
fn parts(text: &str, streaming: bool) -> Vec<Part> {
    let options = markdown::ParseOptions {
        constructs: markdown::Constructs {
            html_flow: false,
            html_text: false,
            ..markdown::Constructs::gfm()
        },
        ..markdown::ParseOptions::gfm()
    };
    let Ok(root) = markdown::to_mdast(text, &options) else {
        return Vec::new();
    };
    let mut code = Vec::new();
    code_ranges(&root, &mut code);
    let mut parts = Vec::new();
    let mut closing = None;
    let mut start = 0;
    let mut cursor = 0;
    while let Some(relative) = text[cursor..].find('<') {
        let ix = cursor + relative;
        cursor = ix + 1;
        if code.iter().any(|range| range.contains(&ix))
            || text[..ix]
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'\\')
                .count()
                % 2
                == 1
        {
            continue;
        }
        let rest = &text[ix..];
        let tag = if let Some(end) = closing {
            rest.starts_with(end).then_some((end, None))
        } else {
            [("<thinking>", "</thinking>"), ("<think>", "</think>")]
                .into_iter()
                .find(|(open, _)| rest.starts_with(open))
                .map(|(open, close)| (open, Some(close)))
        };
        if let Some((tag, next)) = tag {
            if ix > start || closing.is_some() {
                parts.push(Part {
                    range: start..ix,
                    thinking: closing.is_some(),
                });
            }
            cursor = ix + tag.len();
            start = cursor;
            closing = next;
        } else if streaming
            && closing.map_or_else(
                || {
                    ["<thinking>", "<think>"]
                        .iter()
                        .any(|tag| tag.starts_with(rest))
                },
                |tag: &str| tag.starts_with(rest),
            )
        {
            // Keep an invisible first child so its key survives when the opening
            // tag completes. No partial '<thi' / '</thin' reaches the renderer.
            parts.push(Part {
                range: start..ix,
                thinking: closing.is_some(),
            });
            return parts;
        }
    }
    if parts.is_empty() && closing.is_none() && start == 0 {
        return Vec::new();
    }
    if start < text.len() || closing.is_some() {
        parts.push(Part {
            range: start..text.len(),
            thinking: closing.is_some(),
        });
    }
    parts
}

fn code_ranges(node: &markdown::mdast::Node, ranges: &mut Vec<Range<usize>>) {
    if matches!(
        node,
        markdown::mdast::Node::Code(_) | markdown::mdast::Node::InlineCode(_)
    ) {
        if let Some(position) = node.position() {
            ranges.push(position.start.offset..position.end.offset);
        }
    } else if let Some(children) = node.children() {
        for child in children {
            code_ranges(child, ranges);
        }
    }
}
