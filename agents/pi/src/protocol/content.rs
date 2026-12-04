use octarium_domain::session::message::ContentBlock;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::codec;

/// Known Pi content blocks. The Value adapter preserves unrecognized payloads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ContentBlockWire {
    #[serde(rename = "text")]
    Text {
        #[serde(default, deserialize_with = "codec::optional_string")]
        text: Option<String>,
    },
    #[serde(rename = "thinking")]
    Thinking {
        #[serde(default, deserialize_with = "codec::optional_string")]
        thinking: Option<String>,
    },
    #[serde(rename = "toolCall")]
    ToolCall {
        #[serde(default, deserialize_with = "codec::optional_string")]
        id: Option<String>,
        #[serde(default, deserialize_with = "codec::optional_string")]
        name: Option<String>,
        #[serde(default)]
        arguments: Value,
    },
    #[serde(rename = "image")]
    Image {
        #[serde(
            rename = "mimeType",
            default,
            deserialize_with = "codec::optional_string"
        )]
        mime_type: Option<String>,
        #[serde(default, deserialize_with = "codec::optional_string")]
        data: Option<String>,
    },
}

impl ContentBlockWire {
    pub fn into_block(self) -> ContentBlock {
        match self {
            Self::Text { text } => ContentBlock::Text(text.unwrap_or_default()),
            Self::Thinking { thinking } => ContentBlock::Thinking(thinking.unwrap_or_default()),
            Self::ToolCall {
                id,
                name,
                arguments,
            } => ContentBlock::ToolCall {
                id: id.unwrap_or_default(),
                name: name.unwrap_or_else(|| "unknown tool".into()),
                arguments: arguments.into(),
                argument_buffer: String::new(),
            },
            Self::Image { mime_type, data } => ContentBlock::Image { mime_type, data },
        }
    }
}

pub(crate) fn normalize_block(raw: Value) -> ContentBlock {
    if raw.get("type").and_then(Value::as_str).is_none() {
        return ContentBlock::Unknown(raw.into());
    }
    match serde_json::from_value::<ContentBlockWire>(raw.clone()) {
        Ok(block) => block.into_block(),
        Err(_) => ContentBlock::Unknown(raw.into()),
    }
}

#[cfg(test)]
mod tests;
