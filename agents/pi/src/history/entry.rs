use std::collections::HashSet;

use octarium_domain::session::{
    history::{EntryMeta, HistoryBatch, HistoryRaw, SessionEntry, SessionEntryKind},
    message::HistoryReconciliation,
};
use serde::Deserialize as _;
use serde_json::Value;

use super::wire::{EntryFieldsWire, HistoryBatchWire, KnownHistoryEntryWire};
use crate::protocol::normalize_message;

/// Child identity must survive the compatibility decoder unchanged. Validate
/// original native records before optional-string coercion can erase a corrupt
/// type, ID or parent. Full captured files share these rules, not wire-tail caps.
pub(crate) fn validate_child_history_records(
    entries: &[Value],
    leaf_id: Option<&str>,
) -> Result<(), String> {
    if leaf_id.is_some_and(|id| id.encode_utf16().count() > 256) {
        return Err("string exceeds protocol bound".into());
    }
    let mut ids = HashSet::new();
    for entry in entries {
        if let Some(identity) = saved_record_identity(entry)?
            && !ids.insert(identity.id)
        {
            return Err("duplicate child entry ID".into());
        }
    }
    Ok(())
}

pub(crate) struct SavedRecordIdentity<'a> {
    pub id: &'a str,
    pub parent: Option<&'a str>,
}

/// Exact source ID and parent before decoding can coerce either field. A
/// session header has no entry identity; callers decide where it is allowed.
pub(crate) fn saved_record_identity(
    entry: &Value,
) -> Result<Option<SavedRecordIdentity<'_>>, &'static str> {
    let bounded = |s: &str| !s.is_empty() && s.len() <= 256;
    let kind = entry
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| bounded(s))
        .ok_or("invalid child history entry type")?;
    if kind == "session" {
        return Ok(None);
    }
    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| bounded(s))
        .ok_or("missing original child entry ID")?;
    let parent = match entry.get("parentId") {
        Some(Value::Null) => None,
        Some(Value::String(id)) if bounded(id) => Some(id.as_str()),
        _ => return Err("invalid child parent ID"),
    };
    Ok(Some(SavedRecordIdentity { id, parent }))
}

pub fn decode_history_batch(data: Value) -> HistoryBatch {
    let batch = if data.is_object() {
        serde_json::from_value(data).unwrap_or_default()
    } else {
        HistoryBatchWire::default()
    };
    decode_history_wire(batch)
}

pub fn decode_history_wire(batch: HistoryBatchWire) -> HistoryBatch {
    HistoryBatch {
        entries: batch
            .entries
            .into_iter()
            .map(decode_session_entry)
            .collect(),
        leaf_id: batch.leaf_id,
        usage: None,
        hooks: vec![],
        hook_retention: None,
    }
}

pub(crate) fn decode_session_entry(raw: Value) -> SessionEntry {
    if raw.get("type").and_then(Value::as_str) == Some("custom") {
        let field = |name| raw.get(name).and_then(Value::as_str).map(str::to_owned);
        let (id, parent, timestamp, custom_type) = (
            field("id"),
            field("parentId"),
            field("timestamp"),
            field("customType"),
        );
        return SessionEntry {
            meta: EntryMeta::new(id, parent, timestamp, HistoryRaw::compact(raw)),
            kind: SessionEntryKind::CustomState { custom_type },
        };
    }
    let fields = if raw.is_object() {
        EntryFieldsWire::deserialize(&raw).unwrap_or_default()
    } else {
        EntryFieldsWire::default()
    };
    // Require a native string tag; the typed decoder may accept numeric enum
    // discriminants. Borrow for decoding so metadata can own the original tree.
    let known = fields
        .entry_type
        .as_ref()
        .and_then(|_| KnownHistoryEntryWire::deserialize(&raw).ok());

    let mut kind = match known {
        Some(KnownHistoryEntryWire::Message { message }) => {
            SessionEntryKind::Message(normalize_message(message))
        }
        Some(KnownHistoryEntryWire::ModelChange { provider, model_id }) => {
            SessionEntryKind::ModelChange { provider, model_id }
        }
        Some(KnownHistoryEntryWire::ThinkingLevelChange { level }) => {
            SessionEntryKind::ThinkingLevelChange { level }
        }
        Some(KnownHistoryEntryWire::Usage) => SessionEntryKind::Usage,
        Some(KnownHistoryEntryWire::ContextEdit {
            target_id,
            replacement,
        }) if !target_id.trim().is_empty() && replacement.is_null() => {
            // Pi context edits affect future model input, never the raw transcript.
            SessionEntryKind::ContextMetadata
        }
        Some(KnownHistoryEntryWire::Custom { custom_type }) => {
            SessionEntryKind::CustomState { custom_type }
        }
        Some(KnownHistoryEntryWire::CustomMessage) => {
            SessionEntryKind::CustomMessage(normalize_message(with_role(raw.clone(), "custom")))
        }
        Some(KnownHistoryEntryWire::Label) => SessionEntryKind::Label,
        Some(KnownHistoryEntryWire::SessionInfo { name }) if name.is_null() || name.is_string() => {
            SessionEntryKind::SessionInfo {
                name: name.as_str().map(str::to_owned),
            }
        }
        Some(KnownHistoryEntryWire::SessionInfo { .. }) => SessionEntryKind::CustomState {
            custom_type: Some("session_info".into()),
        },
        Some(KnownHistoryEntryWire::BranchSummary) => SessionEntryKind::BranchSummary(
            normalize_message(with_role(raw.clone(), "branchSummary")),
        ),
        Some(KnownHistoryEntryWire::Compaction) => SessionEntryKind::Compaction(normalize_message(
            with_role(raw.clone(), "compactionSummary"),
        )),
        Some(KnownHistoryEntryWire::Session) => SessionEntryKind::SessionHeader,
        Some(KnownHistoryEntryWire::ContextEdit { .. }) | None => SessionEntryKind::Unknown {
            entry_type: fields.entry_type,
        },
    };
    let meta = EntryMeta::new(
        fields.id,
        fields.parent_id,
        fields.timestamp,
        HistoryRaw::compact(raw),
    );

    // Only these native saved wrappers may reconcile semantically with their
    // differently enveloped live message. Ordinary `message` entries remain
    // exact-source-only even if their payload has a convincing native type tag.
    if let SessionEntryKind::CustomMessage(message)
    | SessionEntryKind::BranchSummary(message)
    | SessionEntryKind::Compaction(message) = &mut kind
    {
        message.history_reconciliation = HistoryReconciliation::NormalizedContent;
    }

    // Assign stable correspondence before sharing this immutable message into
    // snapshots/provisional entries; projection should not clone its JSON tree.
    if let SessionEntryKind::Message(message)
    | SessionEntryKind::CustomMessage(message)
    | SessionEntryKind::BranchSummary(message)
    | SessionEntryKind::Compaction(message) = &mut kind
    {
        message.source_entry_id = meta.id.clone();
    }
    SessionEntry { meta, kind }
}

fn with_role(mut value: Value, role: &str) -> Value {
    if let Value::Object(fields) = &mut value {
        fields.insert("role".into(), Value::String(role.into()));
    }
    value
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use octarium_domain::session::message::{MessageRole, MessageVisibility};
    use serde_json::json;

    use super::*;

    #[test]
    fn large_opaque_custom_entry_remains_exact_and_shares_its_compact_body() {
        use octarium_domain::{
            ConversationSnapshot, ConversationState, session::conversation::HistoryApplyMode,
        };

        let raw = json!({"type":"custom","id":"opaque","parentId":null,"timestamp":42,
            "customType":"codemode-store","data":{"set":{"payload":"ab
中".repeat(2000),
                "integer":u64::MAX,"float":0.125,"negative_zero":-0.0}}});
        let row = decode_session_entry(raw.clone());
        assert_eq!(row.meta.id.as_deref(), Some("opaque"));
        assert_eq!(row.meta.timestamp, None);
        assert!(
            matches!(&row.kind, SessionEntryKind::CustomState { custom_type: Some(t) } if t == "codemode-store")
        );
        assert!(
            matches!(row.meta.raw.value(), Cow::Owned(_)),
            "body must be stored as text"
        );
        assert_eq!(serde_json::to_value(&row.meta.raw).unwrap(), raw);
        assert_eq!(
            row.meta.raw.value()["data"]["set"]["negative_zero"]
                .as_f64()
                .unwrap()
                .to_bits(),
            (-0.0f64).to_bits()
        );
        let mut state = ConversationState::default();
        state.apply_history_batch(
            HistoryBatch {
                entries: vec![row],
                leaf_id: Some("opaque".into()),
                usage: None,
                hooks: vec![],
                hook_retention: None,
            },
            HistoryApplyMode::Full,
        );
        let snapshot = ConversationSnapshot::from(&state);
        assert!(
            snapshot.history_entries[0]
                .raw
                .ptr_eq(&snapshot.hidden_history_entries[0])
        );
        state.history_entries[0].raw.value_mut()["data"] = Value::Null;
        assert_eq!(snapshot.hidden_history_entries[0], raw);
    }

    #[test]
    fn tolerant_history_fields_preserve_raw_and_session_info_policy() {
        let records = vec![
            json!({"type":"model_change","id":7,"parentId":false,"timestamp":[],"provider":{},"modelId":null}),
            json!({"type":"thinking_level_change","thinkingLevel":3}),
            json!({"type":"session_info","name":false}),
            json!({"type":"session_info","name":null}),
            json!({"type":4,"payload":[1]}),
            json!({"type":"future","payload":{"keep":true}}),
            json!(["nonobject"]),
            json!({"type":"message","message":false}),
        ];
        let batch = decode_history_batch(json!({"entries":records,"leafId":42}));
        assert_eq!(batch.leaf_id, None);
        assert_eq!(batch.entries.len(), records.len());
        for (entry, raw) in batch.entries.iter().zip(&records) {
            assert_eq!(&entry.meta.raw, raw);
            assert_eq!(entry.meta.id, None);
            assert_eq!(entry.meta.parent_id, None);
            assert_eq!(entry.meta.timestamp, None);
        }
        assert!(matches!(
            &batch.entries[0].kind,
            SessionEntryKind::ModelChange {
                provider: None,
                model_id: None
            }
        ));
        assert!(matches!(
            &batch.entries[1].kind,
            SessionEntryKind::ThinkingLevelChange { level: None }
        ));
        assert!(
            matches!(&batch.entries[2].kind, SessionEntryKind::CustomState { custom_type: Some(kind) } if kind == "session_info")
        );
        assert!(matches!(
            &batch.entries[3].kind,
            SessionEntryKind::SessionInfo { name: None }
        ));
        assert!(matches!(
            &batch.entries[4].kind,
            SessionEntryKind::Unknown { entry_type: None }
        ));
        assert!(
            matches!(&batch.entries[7].kind, SessionEntryKind::Message(message) if message.raw == json!(false))
        );
        for raw in [
            Value::Null,
            json!([]),
            json!([[{"type":"usage"}], "sequence-leaf"]),
            json!(false),
            json!({"entries":{},"leafId":false}),
        ] {
            let batch = decode_history_batch(raw);
            assert!(batch.entries.is_empty());
            assert_eq!(batch.leaf_id, None);
        }
        let raw = json!(["usage", "sequence-id", "sequence-parent", "sequence-time"]);
        let entry = decode_session_entry(raw.clone());
        assert_eq!(entry.meta.raw, raw);
        assert_eq!(entry.meta.id, None);
        assert_eq!(entry.meta.parent_id, None);
        assert_eq!(entry.meta.timestamp, None);
        assert!(matches!(
            entry.kind,
            SessionEntryKind::Unknown { entry_type: None }
        ));
    }

    #[test]
    fn realistic_history_batch_decodes_known_and_future_entries() {
        let batch = decode_history_batch(json!({
            "leafId":"future-1",
            "entries":[
                {"type":"message","id":"system-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"system","content":"prompt"}},
                {"type":"message","id":"user-1","parentId":"system-1","timestamp":"2025-01-01T00:00:01Z","message":{"role":"user","content":"hello"}},
                {"type":"message","id":"assistant-1","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}},
                {"type":"model_change","id":"model-1","provider":"openai","modelId":"gpt-4o"},
                {"type":"thinking_level_change","id":"thinking-1","thinkingLevel":"high"},
                {"type":"usage","id":"usage-1","kind":"cache_warm"},
                {"type":"custom","id":"state-1","customType":"extension-state","data":{"value":1}},
                {"type":"custom_message","id":"hidden-1","customType":"hidden-context","content":"secret","display":false},
                {"type":"custom_message","id":"visible-1","customType":"notice","content":"visible","display":true},
                {"type":"label","id":"label-1","targetId":"user-1","label":"checkpoint"},
                {"type":"session_info","id":"info-1","name":"Named session"},
                {"type":"branch_summary","id":"branch-1","summary":"branch summary"},
                {"type":"compaction","id":"compact-1","summary":"compact summary"},
                {"type":"future_entry","id":"future-1","payload":{"answer":42}}
            ]
        }));

        assert_eq!(batch.leaf_id.as_deref(), Some("future-1"));
        assert_eq!(batch.entries.len(), 14);
        assert_eq!(batch.entries[0].meta.id.as_deref(), Some("system-1"));
        assert_eq!(batch.entries[0].meta.parent_id, None);
        assert!(matches!(
            &batch.entries[0].kind,
            SessionEntryKind::Message(message)
                if message.role == MessageRole::System
                    && message.visibility == MessageVisibility::Hidden
        ));
        assert!(matches!(
            &batch.entries[7].kind,
            SessionEntryKind::CustomMessage(message)
                if message.visibility == MessageVisibility::Hidden
        ));
        assert!(matches!(
            &batch.entries[8].kind,
            SessionEntryKind::CustomMessage(message)
                if message.visibility == MessageVisibility::Visible
                    && message.custom_type.as_deref() == Some("notice")
        ));
        assert!(matches!(
            &batch.entries[13].kind,
            SessionEntryKind::Unknown { entry_type: Some(kind) } if kind == "future_entry"
        ));
    }

    #[test]
    fn only_saved_wrapper_branches_authorize_semantic_reconciliation() {
        use octarium_domain::session::message::HistoryReconciliation;
        for kind in ["custom_message", "branch_summary", "compaction"] {
            let raw = json!({"type":kind,"id":"wrapper","content":"body","summary":"body"});
            let entry = decode_session_entry(raw.clone());
            let (SessionEntryKind::CustomMessage(message)
            | SessionEntryKind::BranchSummary(message)
            | SessionEntryKind::Compaction(message)) = entry.kind
            else {
                panic!("known wrapper");
            };
            assert_eq!(
                message.history_reconciliation,
                HistoryReconciliation::NormalizedContent
            );
            assert_eq!(entry.meta.raw, raw);
        }
        let payload =
            json!({"type":"custom_message","role":"custom","content":"same","customType":"notice"});
        let entry =
            decode_session_entry(json!({"type":"message","id":"ordinary","message":payload}));
        let SessionEntryKind::Message(message) = entry.kind else {
            panic!("ordinary");
        };
        assert_eq!(
            message.history_reconciliation,
            HistoryReconciliation::ExactSource
        );
        assert_eq!(
            message.raw, payload,
            "a convincing raw tag is evidence, not reconciliation authority"
        );
    }

    #[test]
    fn malformed_entry_does_not_block_later_entries() {
        let batch = decode_history_batch(json!({
            "leafId":"user-2",
            "entries":[null,{"type":"future","id":"future-1"},{"type":"message","id":"user-2","message":{"role":"user","content":"later"}}]
        }));

        assert!(matches!(
            batch.entries[0].kind,
            SessionEntryKind::Unknown { entry_type: None }
        ));
        assert!(matches!(
            batch.entries[2].kind,
            SessionEntryKind::Message(_)
        ));
    }

    #[test]
    fn medium_message_entry_compacts_entry_meta_raw_without_losing_fields() {
        let raw = json!({
            "type": "message",
            "id": "msg-compact",
            "parentId": "root",
            "timestamp": "2026-11-24T00:00:00Z",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "repeated content block ".repeat(30)}]
            }
        });
        let entry = decode_session_entry(raw.clone());
        assert!(
            matches!(entry.meta.raw.value(), Cow::Owned(_)),
            "message EntryMeta.raw should be stored compacted"
        );
        assert_eq!(entry.meta.raw, raw);
    }
}
