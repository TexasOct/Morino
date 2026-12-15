use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::protocol::codec;

/// Raw records remain intact alongside the known Pi history schema.
#[derive(Clone, Debug)]
pub enum HistoryEntryWire {
    Known(KnownHistoryEntryWire),
    Unknown(Value),
}

impl<'de> Deserialize<'de> for HistoryEntryWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Value::deserialize(deserializer)?;
        let fields: EntryFieldsWire = serde_json::from_value(raw.clone()).unwrap_or_default();
        // Serde can accept numeric enum variant indexes; Pi requires string tags.
        if fields.entry_type.is_some()
            && let Ok(known) = serde_json::from_value(raw.clone())
        {
            return Ok(Self::Known(known));
        }
        Ok(Self::Unknown(raw))
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type")]
pub enum KnownHistoryEntryWire {
    #[serde(rename = "message")]
    Message {
        #[serde(default)]
        message: Value,
    },
    #[serde(rename = "model_change")]
    ModelChange {
        #[serde(default, deserialize_with = "codec::optional_string")]
        provider: Option<String>,
        #[serde(
            default,
            rename = "modelId",
            deserialize_with = "codec::optional_string"
        )]
        model_id: Option<String>,
    },
    #[serde(rename = "thinking_level_change")]
    ThinkingLevelChange {
        #[serde(
            default,
            rename = "thinkingLevel",
            deserialize_with = "codec::optional_string"
        )]
        level: Option<String>,
    },
    #[serde(rename = "usage")]
    Usage,
    #[serde(rename = "context_edit")]
    ContextEdit {
        #[serde(rename = "targetId")]
        target_id: String,
        replacement: Value,
    },
    #[serde(rename = "custom")]
    Custom {
        #[serde(
            default,
            rename = "customType",
            deserialize_with = "codec::optional_string"
        )]
        custom_type: Option<String>,
    },
    #[serde(rename = "custom_message")]
    CustomMessage,
    #[serde(rename = "label")]
    Label,
    #[serde(rename = "session_info")]
    SessionInfo {
        #[serde(default)]
        name: Value,
    },
    #[serde(rename = "branch_summary")]
    BranchSummary,
    #[serde(rename = "compaction")]
    Compaction,
    #[serde(rename = "session")]
    Session,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryBatchWire {
    #[serde(default, deserialize_with = "entry_values")]
    pub entries: Vec<Value>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub leaf_id: Option<String>,
}

fn entry_values<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Value>, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::Array(entries) => entries,
        _ => Vec::new(),
    })
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EntryFieldsWire {
    #[serde(default, rename = "type", deserialize_with = "codec::optional_string")]
    pub entry_type: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub parent_id: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub timestamp: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SessionHeaderWire {
    #[serde(default, rename = "type", deserialize_with = "codec::optional_string")]
    pub record_type: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub cwd: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_u64")]
    pub version: Option<u64>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn header_version_retains_legacy_default_and_unsigned_policy() {
        for version in [Value::Null, json!("3"), json!(-1), json!(3.5), json!({})] {
            let header: SessionHeaderWire =
                serde_json::from_value(json!({"version":version})).unwrap();
            assert_eq!(header.version.unwrap_or(1), 1);
        }
        let header: SessionHeaderWire =
            serde_json::from_value(json!({"version":3,"extra":true})).unwrap();
        assert_eq!(header.version, Some(3));
        assert_eq!(SessionHeaderWire::default().version.unwrap_or(1), 1);
    }
}
