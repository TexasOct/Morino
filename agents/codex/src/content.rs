//! Native content decomposition; remote URLs and filesystem paths are evidence,
//! never an instruction to fetch or read outside the admitted input boundary.
use octarium_domain::session::message::ContentBlock;
use serde_json::Value;

/// Remove only fields actually represented by a normalized content block.
/// An opaque block already owns its complete payload; recognized blocks may
/// still carry independent metadata that must remain visible as source data.
pub(crate) fn residual(value: &Value) -> Option<Value> {
    let fields: &[&str] = match block(value) {
        ContentBlock::Text(_) => &["type", "text"],
        ContentBlock::Image { .. } if value["type"] == "image" && value["data"].is_string() => {
            &["type", "mimeType", "data"]
        }
        ContentBlock::Image { .. } => &["type", "url", "imageUrl", "image_url"],
        _ => return None,
    };
    let mut residual = value.as_object()?.clone();
    for field in fields {
        residual.remove(*field);
    }
    (!residual.is_empty()).then_some(Value::Object(residual))
}

pub(crate) fn block(value: &Value) -> ContentBlock {
    match value["type"].as_str() {
        Some("text" | "inputText" | "input_text") if value["text"].is_string() => {
            ContentBlock::Text(value["text"].as_str().unwrap().into())
        }
        Some("image") if value["mimeType"].is_string() && value["data"].is_string() => {
            ContentBlock::Image {
                mime_type: value["mimeType"].as_str().map(Into::into),
                data: value["data"].as_str().map(Into::into),
            }
        }
        Some("image" | "inputImage" | "input_image") => {
            let url = value["url"]
                .as_str()
                .or_else(|| value["imageUrl"].as_str())
                .or_else(|| value["image_url"].as_str());
            match url
                .and_then(|url| url.strip_prefix("data:"))
                .and_then(|url| url.split_once(";base64,"))
                .filter(|(mime, _)| {
                    matches!(
                        *mime,
                        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                    )
                }) {
                Some((mime, data)) => ContentBlock::Image {
                    mime_type: Some(mime.into()),
                    data: Some(data.into()),
                },
                None => ContentBlock::Unknown(value.clone().into()),
            }
        }
        _ => ContentBlock::Unknown(value.clone().into()),
    }
}
