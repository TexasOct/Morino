use octarium_domain::session::message::MessageDelta;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{codec, normalize_block};

/// Known Pi streaming deltas, retaining start/delta/end wire distinctions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum MessageDeltaWire {
    #[serde(rename = "text_start")]
    TextStart {
        #[serde(
            rename = "contentIndex",
            default,
            deserialize_with = "codec::index_zero"
        )]
        index: usize,
    },
    #[serde(rename = "thinking_start")]
    ThinkingStart {
        #[serde(
            rename = "contentIndex",
            default,
            deserialize_with = "codec::index_zero"
        )]
        index: usize,
    },
    #[serde(rename = "text_delta")]
    TextDelta {
        #[serde(
            rename = "contentIndex",
            default,
            deserialize_with = "codec::index_zero"
        )]
        index: usize,
        #[serde(default, deserialize_with = "codec::optional_string")]
        delta: Option<String>,
    },
    #[serde(rename = "text_end")]
    TextEnd {
        #[serde(
            rename = "contentIndex",
            default,
            deserialize_with = "codec::index_zero"
        )]
        index: usize,
        #[serde(default, deserialize_with = "codec::optional_string")]
        content: Option<String>,
    },
    #[serde(rename = "thinking_delta")]
    ThinkingDelta {
        #[serde(
            rename = "contentIndex",
            default,
            deserialize_with = "codec::index_zero"
        )]
        index: usize,
        #[serde(default, deserialize_with = "codec::optional_string")]
        delta: Option<String>,
    },
    #[serde(rename = "thinking_end")]
    ThinkingEnd {
        #[serde(
            rename = "contentIndex",
            default,
            deserialize_with = "codec::index_zero"
        )]
        index: usize,
        #[serde(default, deserialize_with = "codec::optional_string")]
        content: Option<String>,
    },
    #[serde(rename = "toolcall_start")]
    ToolCallStart {
        #[serde(
            rename = "contentIndex",
            default,
            deserialize_with = "codec::index_zero"
        )]
        index: usize,
        #[serde(default, deserialize_with = "codec::optional_string")]
        id: Option<String>,
        #[serde(
            rename = "toolName",
            default,
            deserialize_with = "codec::optional_string"
        )]
        tool_name: Option<String>,
    },
    #[serde(rename = "toolcall_delta")]
    ToolCallDelta {
        #[serde(
            rename = "contentIndex",
            default,
            deserialize_with = "codec::index_zero"
        )]
        index: usize,
        #[serde(default, deserialize_with = "codec::optional_string")]
        delta: Option<String>,
    },
    #[serde(rename = "toolcall_end")]
    ToolCallEnd {
        #[serde(
            rename = "contentIndex",
            default,
            deserialize_with = "codec::index_zero"
        )]
        index: usize,
        #[serde(rename = "toolCall", default)]
        tool_call: Value,
    },
}

impl MessageDeltaWire {
    pub fn into_delta(self) -> MessageDelta {
        match self {
            Self::TextStart { index } => MessageDelta::Text {
                index,
                delta: String::new(),
            },
            Self::ThinkingStart { index } => MessageDelta::Thinking {
                index,
                delta: String::new(),
            },
            Self::TextDelta { index, delta } => MessageDelta::Text {
                index,
                delta: delta.unwrap_or_default(),
            },
            Self::TextEnd { index, content } => MessageDelta::TextEnd {
                index,
                content: content.unwrap_or_default(),
            },
            Self::ThinkingDelta { index, delta } => MessageDelta::Thinking {
                index,
                delta: delta.unwrap_or_default(),
            },
            Self::ThinkingEnd { index, content } => MessageDelta::ThinkingEnd {
                index,
                content: content.unwrap_or_default(),
            },
            Self::ToolCallStart {
                index,
                id,
                tool_name,
            } => MessageDelta::ToolStart {
                index,
                id: id.unwrap_or_default(),
                name: tool_name.unwrap_or_else(|| "unknown tool".into()),
            },
            Self::ToolCallDelta { index, delta } => MessageDelta::ToolArguments {
                index,
                delta: delta.unwrap_or_default(),
            },
            Self::ToolCallEnd { index, tool_call } => MessageDelta::ToolEnd {
                index,
                block: normalize_block(tool_call),
            },
        }
    }
}

pub(super) fn unknown_delta(raw: Value) -> MessageDelta {
    MessageDelta::Unknown {
        index: raw
            .get("contentIndex")
            .and_then(Value::as_u64)
            .and_then(|index| usize::try_from(index).ok()),
        raw,
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::session::message::{ContentBlock, MessageDelta};
    use serde_json::{Value, json};

    use super::MessageDeltaWire;
    use crate::protocol::{DecodedRecord, PiEvent, decode_record};

    fn decode(raw: Value) -> MessageDelta {
        let DecodedRecord::Event(event) =
            decode_record(json!({"type":"message_update","assistantMessageEvent":raw}))
        else {
            panic!("expected event")
        };
        let PiEvent::MessageUpdate { delta } = *event else {
            panic!("expected delta")
        };
        delta
    }

    #[test]
    fn unknown_delta_indices_are_checked_without_losing_source() {
        for (value, expected) in [
            (json!(0), Some(0)),
            (json!(7), Some(7)),
            (json!(-1), None),
            (json!(1.0), None),
            (json!("4"), None),
            (json!(null), None),
            (json!({}), None),
        ] {
            let raw = json!({"type":"future_delta","contentIndex":value,"payload":[1,2]});
            assert_eq!(
                decode(raw.clone()),
                MessageDelta::Unknown {
                    index: expected,
                    raw
                }
            );
        }
        // An invalid discriminator still retains a validated source index.
        let raw = json!({"type":false,"contentIndex":3});
        assert_eq!(
            decode(raw.clone()),
            MessageDelta::Unknown {
                index: Some(3),
                raw
            }
        );
    }

    #[test]
    fn delta_wire_interleaved_forms_keep_indices_and_tags() {
        for (kind, index, expected) in [
            (
                "text_start",
                3,
                MessageDelta::Text {
                    index: 3,
                    delta: "".into(),
                },
            ),
            (
                "thinking_start",
                0,
                MessageDelta::Thinking {
                    index: 0,
                    delta: "".into(),
                },
            ),
            (
                "text_delta",
                3,
                MessageDelta::Text {
                    index: 3,
                    delta: "part".into(),
                },
            ),
            (
                "thinking_delta",
                0,
                MessageDelta::Thinking {
                    index: 0,
                    delta: "part".into(),
                },
            ),
            (
                "text_end",
                3,
                MessageDelta::TextEnd {
                    index: 3,
                    content: "whole".into(),
                },
            ),
            (
                "thinking_end",
                0,
                MessageDelta::ThinkingEnd {
                    index: 0,
                    content: "whole".into(),
                },
            ),
            (
                "toolcall_start",
                7,
                MessageDelta::ToolStart {
                    index: 7,
                    id: "call".into(),
                    name: "bash".into(),
                },
            ),
            (
                "toolcall_delta",
                7,
                MessageDelta::ToolArguments {
                    index: 7,
                    delta: "part".into(),
                },
            ),
            (
                "toolcall_end",
                7,
                MessageDelta::ToolEnd {
                    index: 7,
                    block: ContentBlock::Text("nested".into()),
                },
            ),
        ] {
            let raw = json!({"type":kind,"contentIndex":index,"delta":"part","content":"whole","id":"call","toolName":"bash","toolCall":{"type":"text","text":"nested"},"future":true});
            let wire: MessageDeltaWire = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(serde_json::to_value(&wire).unwrap()["type"], kind);
            assert_eq!(wire.into_delta(), expected);
            assert_eq!(decode(raw), expected);
        }
    }

    #[test]
    fn delta_wire_malformed_fields_and_future_payloads() {
        for bad in [
            Value::Null,
            json!(false),
            json!(-1),
            json!(1.5),
            json!([]),
            json!({}),
            json!(18446744073709551616.0),
        ] {
            assert_eq!(
                decode(json!({"type":"text_delta","contentIndex":bad,"delta":bad})),
                MessageDelta::Text {
                    index: 0,
                    delta: String::new()
                }
            );
            assert_eq!(
                decode(json!({"type":"thinking_end","contentIndex":bad,"content":bad})),
                MessageDelta::ThinkingEnd {
                    index: 0,
                    content: String::new()
                }
            );
            assert_eq!(
                decode(json!({"type":"toolcall_start","contentIndex":bad,"id":bad,"toolName":bad})),
                MessageDelta::ToolStart {
                    index: 0,
                    id: String::new(),
                    name: "unknown tool".into()
                }
            );
        }
        assert_eq!(
            decode(json!({"type":"text_delta","contentIndex":"2","delta":"2"})),
            MessageDelta::Text {
                index: 0,
                delta: "2".into()
            }
        );
        assert_eq!(
            decode(json!({"type":"text_start","delta":"ignored"})),
            MessageDelta::Text {
                index: 0,
                delta: String::new()
            }
        );
        assert_eq!(
            decode(json!({"type":"toolcall_end"})),
            MessageDelta::ToolEnd {
                index: 0,
                block: ContentBlock::Unknown(Value::Null.into())
            }
        );
        let nested = json!({"type":"future","payload":[null,42]});
        assert_eq!(
            decode(json!({"type":"toolcall_end","toolCall":nested})),
            MessageDelta::ToolEnd {
                index: 0,
                block: ContentBlock::Unknown(nested.into())
            }
        );
        for raw in [
            Value::Null,
            json!(true),
            json!(3),
            json!("delta"),
            json!([]),
            json!({}),
            json!({"type":false}),
            json!({"type":0}),
            json!({"type":"future","delta":"keep","extra":[1]}),
        ] {
            assert_eq!(
                decode(raw.clone()),
                MessageDelta::Unknown { index: None, raw }
            );
        }
    }
}
