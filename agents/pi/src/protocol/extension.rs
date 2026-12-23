use octarium_domain::session::message::{
    ExtensionMethod, ExtensionNotificationLevel, ExtensionRequest,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use super::{PiEvent, codec, liveness::STATUS_KEY};

/// Open extension methods retain their entire original payload.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ExtensionUiRequestWire {
    Known(Box<KnownExtensionMethodWire>),
    Unknown(Value),
}

impl<'de> Deserialize<'de> for ExtensionUiRequestWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Value::deserialize(deserializer)?;
        if raw.get("method").and_then(Value::as_str).is_some()
            && let Ok(known) = serde_json::from_value(raw.clone())
        {
            return Ok(Self::Known(known));
        }
        Ok(Self::Unknown(raw))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method")]
pub enum KnownExtensionMethodWire {
    #[serde(rename = "select")]
    Select(ExtensionFieldsWire),
    #[serde(rename = "confirm")]
    Confirm(ExtensionFieldsWire),
    #[serde(rename = "input")]
    Input(ExtensionFieldsWire),
    #[serde(rename = "editor")]
    Editor(ExtensionFieldsWire),
    #[serde(rename = "notify")]
    Notify(ExtensionFieldsWire),
    #[serde(rename = "setStatus")]
    SetStatus(ExtensionFieldsWire),
    #[serde(rename = "setWidget")]
    SetWidget(ExtensionFieldsWire),
    #[serde(rename = "setTitle")]
    SetTitle(ExtensionFieldsWire),
    #[serde(rename = "set_editor_text")]
    SetEditorText(ExtensionFieldsWire),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionFieldsWire {
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub title: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub message: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_strings")]
    pub options: Option<Vec<String>>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub placeholder: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub prefill: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_u64")]
    pub timeout: Option<u64>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub notify_type: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub status_key: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub status_text: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub widget_key: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_strings")]
    pub widget_lines: Option<Vec<String>>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub widget_placement: Option<String>,
    #[serde(default, deserialize_with = "codec::optional_string")]
    pub text: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ExtensionUiRequestWire {
    pub(crate) fn into_event(self, raw: Value) -> PiEvent {
        use KnownExtensionMethodWire::*;
        let Self::Known(method) = self else {
            return PiEvent::Unknown(raw);
        };
        let (method, fields) = match *method {
            Select(fields) => (ExtensionMethod::Select, fields),
            Confirm(fields) => (ExtensionMethod::Confirm, fields),
            Input(fields) => (ExtensionMethod::Input, fields),
            Editor(fields) => (ExtensionMethod::Editor, fields),
            Notify(fields) => {
                return PiEvent::ExtensionNotification {
                    message: fields.message.unwrap_or_default(),
                    level: ExtensionNotificationLevel::from_notify_type(fields.notify_type),
                    raw,
                };
            }
            SetStatus(fields) => {
                if fields.status_key.as_deref() == Some(STATUS_KEY) {
                    return super::liveness::decode_status(fields.status_text.as_deref(), raw);
                }
                return PiEvent::ExtensionStatus {
                    key: fields.status_key.unwrap_or_default(),
                    text: fields.status_text,
                    raw,
                };
            }
            SetWidget(fields) => {
                if let Some(event) = super::subagents::decode_widget(&raw) {
                    return PiEvent::Subagents(event);
                }
                return PiEvent::ExtensionWidget {
                    key: fields.widget_key.unwrap_or_default(),
                    lines: fields.widget_lines,
                    placement: fields.widget_placement,
                    raw,
                };
            }
            SetTitle(fields) => {
                return PiEvent::ExtensionTitle {
                    title: fields.title.unwrap_or_default(),
                    raw,
                };
            }
            SetEditorText(fields) => {
                return PiEvent::ExtensionEditorText {
                    text: fields.text.unwrap_or_default(),
                    raw,
                };
            }
        };
        PiEvent::ExtensionRequest(ExtensionRequest {
            id: fields.id.unwrap_or_default(),
            method,
            title: fields.title,
            message: fields.message,
            options: fields.options.unwrap_or_default(),
            placeholder: fields.placeholder,
            prefill: fields.prefill,
            timeout_ms: fields.timeout,
            raw,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtensionUiResponse {
    #[serde(rename = "type")]
    pub kind: ExtensionUiResponseKind,
    pub id: String,
    #[serde(flatten)]
    pub payload: ExtensionUiResponsePayload,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ExtensionUiResponseKind {
    #[serde(rename = "extension_ui_response")]
    ExtensionUiResponse,
}

/// Select, input and editor share the same flat value response shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ExtensionUiResponsePayload {
    Value { value: String },
    Confirm { confirmed: bool },
    Cancelled { cancelled: bool },
}

impl ExtensionUiResponse {
    pub fn new(id: impl Into<String>, payload: ExtensionUiResponsePayload) -> Self {
        Self {
            kind: ExtensionUiResponseKind::ExtensionUiResponse,
            id: id.into(),
            payload,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn event(raw: Value) -> PiEvent {
        serde_json::from_value::<ExtensionUiRequestWire>(raw.clone())
            .unwrap()
            .into_event(raw)
    }

    #[test]
    fn extension_responses_have_flat_shapes() {
        for (payload, expected) in [
            (
                ExtensionUiResponsePayload::Value {
                    value: "choice".into(),
                },
                json!({"value":"choice"}),
            ),
            (
                ExtensionUiResponsePayload::Confirm { confirmed: true },
                json!({"confirmed":true}),
            ),
            (
                ExtensionUiResponsePayload::Confirm { confirmed: false },
                json!({"confirmed":false}),
            ),
            (
                ExtensionUiResponsePayload::Cancelled { cancelled: true },
                json!({"cancelled":true}),
            ),
        ] {
            let response = ExtensionUiResponse::new("request", payload);
            let mut expected = expected;
            expected["type"] = json!("extension_ui_response");
            expected["id"] = json!("request");
            assert_eq!(serde_json::to_value(&response).unwrap(), expected);
            assert_eq!(
                serde_json::from_value::<ExtensionUiResponse>(expected).unwrap(),
                response
            );
        }
    }

    #[test]
    fn extension_unknown_methods_and_nonobjects_preserve_raw() {
        for raw in [
            json!(null),
            json!([]),
            json!(7),
            json!({}),
            json!({"method":false}),
            json!({"method":0}),
            json!({"method":{"notify":null}}),
            json!({"method":"future", "payload":{"x":1}}),
        ] {
            assert!(matches!(event(raw.clone()), PiEvent::Unknown(value) if value == raw));
        }
    }

    #[test]
    fn extension_blocking_fields_remain_tolerant() {
        for method in ["select", "confirm", "input", "editor"] {
            let raw = json!({"method":method,"id":3,"title":false,"message":[],
                "options":["one",null,4,"two"],"placeholder":{},"prefill":null,
                "timeout":u64::MAX,"future":{"retained":true}});
            let ExtensionUiRequestWire::Known(_) = serde_json::from_value(raw.clone()).unwrap()
            else {
                panic!()
            };
            let PiEvent::ExtensionRequest(request) = event(raw.clone()) else {
                panic!()
            };
            assert_eq!(request.raw, raw);
            assert_eq!(request.id, "");
            assert_eq!(request.options, ["one", "two"]);
            assert_eq!(request.timeout_ms, Some(u64::MAX));
            assert_eq!(
                (
                    request.title,
                    request.message,
                    request.placeholder,
                    request.prefill
                ),
                (None, None, None, None)
            );
        }
        for timeout in [json!(-1), json!(1.5), json!("1"), json!(null)] {
            let PiEvent::ExtensionRequest(request) =
                event(json!({"method":"input","timeout":timeout,"options":false}))
            else {
                panic!()
            };
            assert_eq!(request.timeout_ms, None);
            assert!(request.options.is_empty());
        }
    }

    #[test]
    fn extension_widget_absence_and_filtered_arrays_differ() {
        for lines in [json!(null), json!(false), json!({}), json!("line")] {
            assert!(matches!(
                event(json!({"method":"setWidget","widgetLines":lines})),
                PiEvent::ExtensionWidget { lines: None, .. }
            ));
        }
        assert!(matches!(
            event(json!({"method":"setWidget"})),
            PiEvent::ExtensionWidget { lines: None, .. }
        ));
        let raw = json!({"method":"setWidget","widgetKey":7,"widgetLines":[false,"line"],"widgetPlacement":"future","extra":1});
        assert!(
            matches!(event(raw.clone()), PiEvent::ExtensionWidget { key, lines: Some(lines), placement: Some(placement), raw: original } if key.is_empty() && lines == ["line"] && placement == "future" && original == raw)
        );
        assert!(
            matches!(event(json!({"method":"setWidget","widgetLines":[false]})), PiEvent::ExtensionWidget { lines: Some(lines), .. } if lines.is_empty())
        );
    }

    #[test]
    fn extension_notification_defaults_and_open_levels() {
        for (notify_type, expected) in [
            (json!(null), ExtensionNotificationLevel::Info),
            (json!(3), ExtensionNotificationLevel::Info),
            (json!("WaRnInG"), ExtensionNotificationLevel::Warning),
            (json!("ERROR"), ExtensionNotificationLevel::Error),
            (
                json!("Future"),
                ExtensionNotificationLevel::Unknown("Future".into()),
            ),
        ] {
            let raw =
                json!({"method":"notify","message":false,"notifyType":notify_type,"future":1});
            assert!(
                matches!(event(raw.clone()), PiEvent::ExtensionNotification { message, level, raw: original } if message.is_empty() && level == expected && original == raw)
            );
        }
        assert!(matches!(
            event(json!({"method":"notify"})),
            PiEvent::ExtensionNotification {
                level: ExtensionNotificationLevel::Info,
                ..
            }
        ));
        assert!(
            matches!(event(json!({"method":"setStatus","statusKey":false,"statusText":5})), PiEvent::ExtensionStatus { key, text: None, .. } if key.is_empty())
        );
        assert!(
            matches!(event(json!({"method":"setTitle","title":false})), PiEvent::ExtensionTitle { title, .. } if title.is_empty())
        );
        assert!(
            matches!(event(json!({"method":"set_editor_text","text":[]})), PiEvent::ExtensionEditorText { text, .. } if text.is_empty())
        );
    }
}
