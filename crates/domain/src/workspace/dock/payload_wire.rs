//! Leaf payload schema. Semantic validation belongs to the public Value adapter.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Known discriminator spellings with unvalidated fields. Wrong field types
/// remain values so the adapter can preserve its validation error precedence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum KnownPanelPayloadWire {
    #[serde(rename = "subagents_browser")]
    SubagentsBrowser,
    #[serde(rename = "session")]
    Session {
        #[serde(rename = "sessionId", default)]
        session_id: Value,
    },
    #[serde(rename = "subagents")]
    Subagents {
        #[serde(rename = "sessionId", default)]
        session_id: Value,
    },
    #[serde(rename = "agent")]
    Agent {
        #[serde(rename = "sessionId", default)]
        session_id: Value,
        #[serde(default)]
        identity: Value,
    },
    #[serde(rename = "file")]
    File {
        #[serde(default)]
        path: Value,
    },
    #[serde(rename = "git")]
    Git,
    #[serde(rename = "browser")]
    Browser {
        #[serde(default)]
        id: Value,
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        url: Option<Value>,
    },
    #[serde(rename = "terminal")]
    Terminal {
        #[serde(rename = "id", default)]
        terminal_id: Value,
        #[serde(
            default,
            deserialize_with = "present_value",
            skip_serializing_if = "Option::is_none"
        )]
        managed: Option<Value>,
    },
}

fn present_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

/// Future or malformed discriminators preserve their complete original value.
/// Known fields are extracted without reserializing the original leaf.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PanelPayloadWire {
    Known(KnownPanelPayloadWire),
    Unknown(Value),
}

#[derive(Deserialize)]
pub(super) struct PanelKindWire {
    #[serde(default)]
    pub kind: Value,
}

#[derive(Deserialize)]
pub(super) struct FuturePanelFieldsWire {
    #[serde(default)]
    pub id: Value,
    #[serde(default)]
    pub path: Value,
}
