//! Typed selection payloads. Unknown model metadata and future levels survive decoding.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct ModelIdentity {
    pub provider: String,
    #[serde(rename = "modelId", alias = "id")]
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct AvailableModel {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub reasoning: bool,
    #[serde(flatten)]
    pub metadata: serde_json::Map<String, Value>,
}

impl AvailableModel {
    pub fn identity(&self) -> ModelIdentity {
        ModelIdentity {
            provider: self.provider.clone(),
            id: self.id.clone(),
        }
    }
}

// Both Serde's wire names and borrowed API names come from the variant spelling.
const fn lowercase<const N: usize>(name: &[u8]) -> [u8; N] {
    let mut bytes = [0; N];
    let mut i = 0;
    while i < N {
        bytes[i] = name[i].to_ascii_lowercase();
        i += 1;
    }
    bytes
}

macro_rules! thinking_levels {
    ($($variant:ident),+ $(,)?) => {
        #[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
        #[serde(from = "String", into = "String")]
        pub enum ThinkingLevel {
            $($variant,)+
            Unknown(String),
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "lowercase")]
        enum KnownThinkingLevel {
            $($variant,)+
        }

        impl ThinkingLevel {
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => {
                        const NAME: &[u8] = &lowercase::<{ stringify!($variant).len() }>(
                            stringify!($variant).as_bytes(),
                        );
                        std::str::from_utf8(NAME).expect("ASCII thinking variant")
                    },)+
                    Self::Unknown(value) => value,
                }
            }
        }

        impl From<String> for ThinkingLevel {
            fn from(value: String) -> Self {
                match KnownThinkingLevel::deserialize(
                    serde::de::value::StrDeserializer::<serde::de::value::Error>::new(&value),
                ) {
                    $(Ok(KnownThinkingLevel::$variant) => Self::$variant,)+
                    Err(_) => Self::Unknown(value),
                }
            }
        }
    };
}

thinking_levels!(Off, Minimal, Low, Medium, High, Xhigh, Max);

impl ThinkingLevel {
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }
}
impl From<ThinkingLevel> for String {
    fn from(value: ThinkingLevel) -> Self {
        value.as_str().to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionSnapshot {
    pub session_id: String,
    pub model: Option<AvailableModel>,
    pub thinking_level: Option<ThinkingLevel>,
    #[serde(default)]
    pub is_streaming: Option<bool>,
    #[serde(default)]
    pub is_compacting: Option<bool>,
    pub session_name: Option<String>,
    pub session_file: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ModelCatalog {
    pub models: Vec<AvailableModel>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ThinkingLevels {
    pub levels: Vec<ThinkingLevel>,
}

pub fn decode_payload<T: DeserializeOwned>(data: Value) -> Result<T, String> {
    serde_json::from_value(data).map_err(|error| error.to_string())
}
pub fn decode_selection(data: Value) -> Result<SelectionSnapshot, String> {
    decode_payload(data)
}
pub fn decode_model(data: Value) -> Result<AvailableModel, String> {
    decode_payload(data)
}
pub fn decode_models(data: Value) -> Result<Vec<AvailableModel>, String> {
    decode_payload::<ModelCatalog>(data).map(|v| v.models)
}
pub fn decode_levels(data: Value) -> Result<Vec<ThinkingLevel>, String> {
    decode_payload::<ThinkingLevels>(data).map(|v| v.levels)
}

#[cfg(test)]
mod tests {
    use octarium_domain::ConversationState;
    use serde_json::json;

    use super::{ThinkingLevel, decode_levels, decode_model, decode_models, decode_selection};
    #[test]
    fn string_serde_and_conversion_apis_preserve_known_and_future_levels() {
        let cases = [
            ("off", ThinkingLevel::Off),
            ("minimal", ThinkingLevel::Minimal),
            ("low", ThinkingLevel::Low),
            ("medium", ThinkingLevel::Medium),
            ("high", ThinkingLevel::High),
            ("xhigh", ThinkingLevel::Xhigh),
            ("max", ThinkingLevel::Max),
            ("Future-Ω", ThinkingLevel::Unknown("Future-Ω".into())),
            ("HIGH", ThinkingLevel::Unknown("HIGH".into())),
            ("", ThinkingLevel::Unknown("".into())),
        ];
        for (wire, level) in cases {
            assert_eq!(ThinkingLevel::from(wire.to_owned()), level);
            assert_eq!(level.as_str(), wire);
            assert_eq!(String::from(level.clone()), wire);
            assert_eq!(
                level.is_known(),
                !matches!(level, ThinkingLevel::Unknown(_))
            );
            assert_eq!(serde_json::to_value(&level).unwrap(), json!(wire));
            assert_eq!(
                serde_json::from_value::<ThinkingLevel>(json!(wire)).unwrap(),
                level
            );
        }
        for invalid in [
            json!(null),
            json!(false),
            json!(1),
            json!([]),
            json!({"High":null}),
        ] {
            assert!(serde_json::from_value::<ThinkingLevel>(invalid.clone()).is_err());
            assert!(decode_levels(json!({"levels":[invalid]})).is_err());
        }
    }

    #[test]
    fn generic_payloads_keep_envelopes_aliases_and_optional_state_fields() {
        use super::{
            AvailableModel, ModelCatalog, ModelIdentity, SelectionSnapshot, ThinkingLevels,
            decode_payload,
        };
        let model = json!({"provider":"p","id":"m","name":"M","reasoning":false,"future":[1]});
        let typed: AvailableModel = decode_payload(model.clone()).unwrap();
        assert_eq!(typed.metadata["future"], json!([1]));
        let catalog: ModelCatalog = decode_payload(json!({"models":[model.clone()]})).unwrap();
        assert_eq!(catalog.models, vec![typed.clone()]);
        assert_eq!(
            decode_models(json!({"models":[model]})).unwrap(),
            catalog.models
        );
        assert!(decode_payload::<ModelCatalog>(json!([])).is_err());
        assert!(decode_payload::<AvailableModel>(json!({"model":typed.metadata})).is_err());
        let levels: ThinkingLevels = decode_payload(json!({"levels":["off","future"]})).unwrap();
        assert_eq!(
            levels.levels,
            vec![ThinkingLevel::Off, ThinkingLevel::Unknown("future".into())]
        );
        for key in ["id", "modelId"] {
            let identity: ModelIdentity = decode_payload(json!({"provider":"p",key:"m"})).unwrap();
            assert_eq!(identity.id, "m");
            assert_eq!(
                serde_json::to_value(identity).unwrap(),
                json!({"provider":"p","modelId":"m"})
            );
        }
        let state: SelectionSnapshot = decode_payload(json!({"sessionId":"s"})).unwrap();
        assert_eq!(state, decode_selection(json!({"sessionId":"s"})).unwrap());
        assert!(state.model.is_none() && state.thinking_level.is_none());
        assert!(state.is_streaming.is_none() && state.is_compacting.is_none());
        assert!(state.session_name.is_none() && state.session_file.is_none());
        assert!(
            decode_payload::<SelectionSnapshot>(json!({"sessionId":"s","isStreaming":1})).is_err()
        );
        let invalid = json!({"levels":[false]});
        assert_eq!(
            decode_levels(invalid.clone()).unwrap_err(),
            decode_payload::<ThinkingLevels>(invalid).unwrap_err()
        );
    }
    #[test]
    fn exact_payload_shapes_and_future_values() {
        let model = json!({"provider":"p","id":"m","name":"M","reasoning":true,"future":{"x":1}});
        assert!(
            decode_model(model.clone())
                .unwrap()
                .metadata
                .contains_key("future")
        );
        assert_eq!(
            decode_models(json!({"models":[model.clone()]}))
                .unwrap()
                .len(),
            1
        );
        assert!(decode_model(json!({"model":model})).is_err());
        assert!(decode_levels(json!({"levels":[false]})).is_err());
        assert_eq!(
            decode_levels(json!({"levels":["xhigh","max","future"]})).unwrap(),
            vec![
                ThinkingLevel::Xhigh,
                ThinkingLevel::Max,
                ThinkingLevel::Unknown("future".into())
            ]
        );
        assert!(
            decode_selection(json!({"sessionId":"s","thinkingLevel":"off"}))
                .unwrap()
                .model
                .is_none()
        );
    }
    #[test]
    fn live_thinking_feedback_has_no_recorded_marker_or_cursor() {
        let decoded =
            super::super::decode_record(json!({"type":"thinking_level_changed","level":"max"}));
        let super::super::DecodedRecord::Event(event) = decoded else {
            panic!("typed event")
        };
        let mut state = ConversationState::default();
        state.apply(*event);
        assert_eq!(state.current_thinking_level.as_deref(), Some("max"));
        assert!(state.timeline.is_empty());
        assert!(state.last_entry_id.is_none());
        assert!(
            matches!(super::super::decode_record(json!({"type":"thinking_level_changed"})),super::super::DecodedRecord::Event(e) if matches!(*e,super::super::PiEvent::Unknown(_)))
        );
    }
}
