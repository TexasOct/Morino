use octarium_domain::session::{
    history::{EntryMeta, HistoryRaw, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry<'a> {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    #[serde(borrow)]
    parent_id: &'a RawValue,
    timestamp: Option<String>,
    #[serde(borrow)]
    message: &'a RawValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    role: String,
    content: Content,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Block>),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum Block {
    Text { text: String },
    Thinking { thinking: String },
}

/// Decode text-only records whose entire message envelope is represented by
/// the typed fields. Rich or compatibility records use the adapter decoder.
pub(super) fn decode(line: &[u8]) -> Option<SessionEntry> {
    let Entry {
        kind,
        id,
        parent_id,
        timestamp,
        message,
    } = serde_json::from_slice(line).ok()?;
    let parent_id: Option<String> = serde_json::from_str(parent_id.get()).ok()?;
    let bounded = |id: &str| !id.is_empty() && id.len() <= 256;
    if kind != "message" || !bounded(&id) || parent_id.as_deref().is_some_and(|id| !bounded(id)) {
        return None;
    }
    let source: Message = serde_json::from_str(message.get()).ok()?;
    let blocks = match source.content {
        Content::Text(text) => vec![ContentBlock::Text(text)],
        Content::Blocks(blocks) => blocks
            .into_iter()
            .map(|block| match block {
                Block::Text { text } => ContentBlock::Text(text),
                Block::Thinking { thinking } => ContentBlock::Thinking(thinking),
            })
            .collect(),
    };
    let role = match source.role.as_str() {
        "user" => MessageRole::User,
        "assistant" => MessageRole::Assistant,
        _ => return None,
    };
    let mut normalized = NormalizedMessage::new(role, blocks, serde_json::Value::Null);
    normalized.raw = serde_json::from_str::<HistoryRaw>(message.get()).ok()?;
    normalized.source_entry_id = Some(id.clone());
    crate::tools::annotate(&mut normalized);
    let raw = serde_json::from_slice::<HistoryRaw>(line).ok()?;
    Some(SessionEntry {
        meta: EntryMeta::new(Some(id), parent_id, timestamp, raw),
        kind: SessionEntryKind::Message(normalized),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_records_match_the_legacy_projection() {
        for message in [
            r#"{"role":"user","content":"\u4f60"}"#,
            r#"{"role":"assistant","content":[{"type":"thinking","thinking":"why"},{"type":"text","text":"ok"}]}"#,
        ] {
            let line =
                format!(r#"{{"type":"message","id":"e","parentId":null,"message":{message}}}"#);
            let decoded = decode(line.as_bytes()).expect("plain record");
            let legacy =
                super::super::entry::decode_session_entry(serde_json::from_str(&line).unwrap());
            assert_eq!(decoded, legacy);
            assert_eq!(serde_json::to_string(&decoded.meta.raw).unwrap(), line);
        }
    }

    #[test]
    fn typed_records_defer_to_legacy_for_residual_or_ambiguous_fields() {
        for line in [
            br#"{"type":"message","id":"e","message":{"role":"user","content":"x"}}"#.as_slice(),
            br#"{"type":"message","id":"e","parentId":null,"message":{"role":"user","content":[{"type":"text","text":"x","signature":"keep"}]}}"#.as_slice(),
            br#"{"type":"message","id":"e","parentId":null,"message":{"role":"assistant","content":"x","details":null}}"#.as_slice(),
        ] {
            assert!(decode(line).is_none(), "{}", String::from_utf8_lossy(line));
        }
    }
}
