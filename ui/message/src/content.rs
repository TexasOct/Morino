//! Complete detail payloads, formatted once during presentation projection.
use base64::Engine as _;

use crate::SharedString;
mod image;
use image::ImageFormat;
pub use image::{ImageFormat as PreparedImageFormat, PreparedImage};

pub(crate) const MAX_ENCODED_IMAGE: usize = 32 * 1024 * 1024;
use serde_json::Value;

use crate::domain::{
    MarkerKind,
    session::{history::HistoryRaw, message::ContentBlock},
};

#[cfg(any(test, feature = "test-support"))]
static IMAGE_DECODES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Number of payload decode attempts since process start. Tests compare deltas
/// to prove a source revision is prepared once, so the counter never resets.
#[cfg(any(test, feature = "test-support"))]
pub fn image_decodes() -> usize {
    IMAGE_DECODES.load(std::sync::atomic::Ordering::Relaxed)
}

mod json;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentKind {
    Json,
    IncompleteJson,
    Text,
    Thinking,
    Code,
    Terminal,
    Image,
}

/// Prepare encoded image bytes once for the native renderer.
///
/// Called only while a payload is prepared for a source revision; the result is
/// retained by the cached [`Content`], so ordinary wheel redraws and repeated
/// projection passes over unchanged sources never decode again. Any unusable
/// combination (unknown mime type, malformed base64) returns `None`, which
/// keeps the existing text placeholder.
fn decode_image(mime_type: Option<&str>, data: &str) -> Option<PreparedImage> {
    #[cfg(any(test, feature = "test-support"))]
    IMAGE_DECODES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let format = ImageFormat::from_mime_type(mime_type?)?;
    // Reject before allocating the decoded byte vector. The original wire data
    // remains retained in the domain even when presentation cannot load it.
    if data.len() > MAX_ENCODED_IMAGE.div_ceil(3) * 4 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    if bytes.len() > MAX_ENCODED_IMAGE {
        return None;
    }
    Some(PreparedImage::from_bytes(format, bytes))
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Content {
    pub kind: ContentKind,
    pub text: SharedString,
    /// Presentation language hint, never a parser object or source protocol key.
    language: Option<SharedString>,
    /// Optional readable JSON view. Never replaces the original Copy source.
    formatted: Option<SharedString>,
    /// Markdown-structure eligibility, computed once per payload so stable
    /// content never rescans the whole string on ordinary wheel redraws.
    pub markdown: bool,
    /// Prepared bytes for an image payload, also computed once per payload. A
    /// `None` here keeps the text placeholder for absent, malformed or
    /// unreadable data.
    pub image: Option<PreparedImage>,
}

impl Content {
    fn new(kind: ContentKind, text: SharedString) -> Self {
        let markdown =
            kind == ContentKind::Text && octarium_ui_text::prose::has_markdown_structure(&text);
        let formatted = (kind == ContentKind::Json)
            .then(|| json::formatted(&text))
            .flatten()
            .filter(|formatted| formatted.as_str() != text.as_ref())
            .map(SharedString::from);
        Self {
            kind,
            text,
            formatted,
            language: matches!(kind, ContentKind::Json | ContentKind::IncompleteJson)
                .then(|| SharedString::from("json")),
            markdown,
            image: None,
        }
    }
    pub(crate) fn text(text: impl Into<SharedString>) -> Self {
        Self::new(ContentKind::Text, text.into())
    }
    /// Adapter-designated fenced input: render only the code, retain the exact
    /// fenced source for section Copy and source revalidation.
    pub(crate) fn execution(source: &str) -> Self {
        let mut content = Self::new(ContentKind::Code, source.into());
        if let Some((opening, rest)) = source.split_once('\n') {
            let marker = opening.chars().next().unwrap_or('`');
            let hint = opening.trim_start_matches(marker).trim();
            content.language = hint
                .split_whitespace()
                .next()
                .filter(|s| !s.is_empty())
                .map(SharedString::from);
            if let Some((body, closing)) = rest.trim_end().rsplit_once('\n')
                && closing.chars().all(|c| c == marker)
            {
                content.formatted = Some(body.into());
            }
        }
        content
    }
    pub(crate) fn terminal(text: impl Into<String>) -> Self {
        Self::new(ContentKind::Terminal, SharedString::from(text.into()))
    }
    fn image(mime_type: Option<&str>, data: Option<&str>) -> Self {
        let placeholder = format!("[image: {}]", mime_type.unwrap_or("unknown"));
        match data.and_then(|data| decode_image(mime_type, data)) {
            Some(prepared) => Self {
                kind: ContentKind::Image,
                text: SharedString::from(placeholder),
                language: None,
                formatted: None,
                markdown: false,
                image: Some(prepared),
            },
            None => Self::text(placeholder),
        }
    }
    pub(crate) fn json(value: &Value) -> Self {
        Self::new(
            ContentKind::Json,
            SharedString::from({
                let source = value.to_string();
                json::formatted(&source).unwrap_or(source)
            }),
        )
    }
    pub(crate) fn evidence(raw: &HistoryRaw) -> Self {
        let source = serde_json::to_string(raw).expect("history evidence serializes to JSON");
        Self::new(
            ContentKind::Json,
            SharedString::from(json::format_valid(&source)),
        )
    }
    pub(crate) fn marker_details(
        kind: MarkerKind,
        detail: Option<&str>,
        raw: Option<&Value>,
    ) -> Vec<Self> {
        if matches!(
            kind,
            MarkerKind::ModelChange | MarkerKind::ThinkingLevelChange
        ) {
            let readable = detail
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    let raw = raw?;
                    let string = |field| {
                        raw.get(field)
                            .and_then(Value::as_str)
                            .filter(|value| !value.trim().is_empty())
                    };
                    match kind {
                        MarkerKind::ModelChange => match (string("provider"), string("modelId")) {
                            (Some(provider), Some(model)) => Some(format!("{provider} / {model}")),
                            (Some(value), None) | (None, Some(value)) => Some(value.to_owned()),
                            _ => None,
                        },
                        MarkerKind::ThinkingLevelChange => {
                            string("thinkingLevel").map(str::to_owned)
                        }
                        _ => None,
                    }
                });
            return readable.map(Self::text).into_iter().collect();
        }
        let represented = raw.is_some_and(|raw| {
            let raw_detail = match kind {
                MarkerKind::ModelChange | MarkerKind::ThinkingLevelChange => None,
                MarkerKind::BackgroundTask | MarkerKind::Subagent => {
                    raw.get("detail").and_then(Value::as_str)
                }
            };
            detail.is_some() && raw_detail == detail
        });
        let mut contents: Vec<Self> = detail
            .filter(|_| !represented)
            .map(Self::text)
            .into_iter()
            .collect();
        if let Some(raw) = raw {
            contents.push(Self::json(raw));
        }
        contents
    }
    pub(crate) fn arguments(value: &Value, buffer: &str) -> Self {
        if buffer.is_empty() {
            Self::new(ContentKind::Json, SharedString::from(value.to_string()))
        } else if serde_json::from_str::<Value>(buffer).is_ok_and(|parsed| &parsed == value) {
            // The parsed value proves completeness, not identical source spelling.
            // Keep original whitespace/number/escape lexemes for selection/Copy.
            Self::new(ContentKind::Json, SharedString::from(buffer))
        } else {
            Self::new(ContentKind::IncompleteJson, SharedString::from(buffer))
        }
    }
    pub(crate) fn blocks(blocks: &[ContentBlock], terminal: bool) -> Vec<Self> {
        blocks
            .iter()
            .map(|block| match block {
                ContentBlock::Thinking(text) => {
                    Self::new(ContentKind::Thinking, SharedString::from(text.as_str()))
                }
                ContentBlock::Text(text) => {
                    if terminal {
                        Self::terminal(text.clone())
                    } else if serde_json::from_str::<Value>(text).is_ok() {
                        Self::new(ContentKind::Json, SharedString::from(text.as_str()))
                    } else {
                        Self::text(text.clone())
                    }
                }
                ContentBlock::ToolCall {
                    arguments,
                    argument_buffer,
                    ..
                } => Self::arguments(&arguments.value(), argument_buffer),
                ContentBlock::Unknown(value) => Self::evidence(value),
                ContentBlock::Image { mime_type, data } => {
                    Self::image(mime_type.as_deref(), data.as_deref())
                }
            })
            .collect()
    }
    /// Original language hint, prepared by the existing source classifier.
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }
    /// Optional readable JSON. `text` remains the exact original Copy source.
    pub fn formatted(&self) -> Option<&str> {
        self.formatted.as_deref()
    }
    /// Payloads that use the inset reading surface in the native adapter.
    pub fn has_surface(&self) -> bool {
        !matches!(self.kind, ContentKind::Text | ContentKind::Thinking)
    }
    pub fn image_payload(&self) -> Option<&PreparedImage> {
        self.image.as_ref()
    }
    pub(crate) fn read_output(&mut self, reading: bool, target: Option<&str>) {
        let source = reading
            && target
                .and_then(|path| std::path::Path::new(path).extension())
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext,
                        "rs" | "js"
                            | "jsx"
                            | "ts"
                            | "tsx"
                            | "py"
                            | "go"
                            | "c"
                            | "h"
                            | "cpp"
                            | "hpp"
                            | "sh"
                            | "bash"
                            | "json"
                            | "toml"
                            | "yaml"
                            | "yml"
                            | "css"
                            | "html"
                            | "sql"
                    )
                });
        if source && self.kind == ContentKind::Text {
            self.kind = ContentKind::Code;
            self.language = target
                .and_then(|path| std::path::Path::new(path).extension())
                .and_then(|extension| extension.to_str())
                .map(|extension| SharedString::from(extension.to_owned()));
            self.markdown = false;
        }
    }
}

/// Preserve additional envelope fields without rendering a second payload.
/// An unfamiliar envelope is represented once in full by its owning section.
#[cfg(test)]
#[non_exhaustive]
pub(crate) struct Metadata {
    pub contents: Vec<Content>,
    pub owns_payload: bool,
}
#[cfg(test)]
impl std::ops::Deref for Metadata {
    type Target = [Content];
    fn deref(&self) -> &Self::Target {
        &self.contents
    }
}
#[cfg(test)]
pub(crate) fn metadata(message: &crate::domain::session::message::NormalizedMessage) -> Metadata {
    let coverage = &message.coverage;
    Metadata {
        contents: if coverage.owns_payload() {
            vec![Content::evidence(&message.raw)]
        } else {
            coverage
                .additional()
                .iter()
                .map(Content::evidence)
                .collect()
        },
        owns_payload: coverage.owns_payload(),
    }
}
