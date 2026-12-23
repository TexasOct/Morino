//! Translation between shared session intents/operations and Pi's command
//! vocabulary. No process state, request custody or lifecycle policy lives here.
use octarium_agent_protocol::{
    AgentCapabilities, AgentCommandError, Capability, HistoryAnchor, ModelIdentity, PromptDelivery,
    SessionIntent, SessionOperation,
};
use octarium_domain::session::PromptImage;
use serde_json::Value;

use crate::protocol::{CommandKind, PiCommand, StreamingBehavior};

pub fn encode_intent(intent: SessionIntent) -> Result<Value, AgentCommandError> {
    intent.validate_command_target(AgentCapabilities::none())?;
    let command = match intent {
        SessionIntent::Prompt {
            text,
            images,
            delivery,
        } => PiCommand::prompt(
            &text,
            &images,
            match delivery {
                PromptDelivery::Now => None,
                PromptDelivery::Steer => Some(StreamingBehavior::Steer),
                PromptDelivery::FollowUp => Some(StreamingBehavior::FollowUp),
            },
        ),
        SessionIntent::SetModel { model } => PiCommand::SetModel {
            provider: model.provider,
            model_id: model.id,
        },
        SessionIntent::DecidePermission { .. } => {
            return Err(AgentCommandError::Unsupported {
                capability: Capability::Approvals,
            });
        }
        SessionIntent::SetOption(_) => {
            return Err(AgentCommandError::Unsupported {
                capability: Capability::SessionOptions,
            });
        }
        SessionIntent::SetThinking { level } => PiCommand::SetThinkingLevel {
            level: level.into(),
        },
        SessionIntent::RenameSession { name } => PiCommand::SetSessionName {
            name: name.unwrap_or_default(),
        },
        SessionIntent::Compact { instructions } => PiCommand::Compact {
            custom_instructions: instructions,
        },
        SessionIntent::ResumeQueue => {
            return Err(AgentCommandError::Unsupported {
                capability: Capability::QueueResume,
            });
        }
        SessionIntent::ClearQueue => PiCommand::ClearQueue,
        SessionIntent::Abort => PiCommand::Abort,
        SessionIntent::ReadSelection => PiCommand::GetState,
        SessionIntent::ReadModels => PiCommand::GetAvailableModels,
        SessionIntent::ReadThinkingLevels => PiCommand::GetAvailableThinkingLevels,
        SessionIntent::DiscoverCommands => PiCommand::GetCommands,
        SessionIntent::ReadHistory { anchor } => PiCommand::GetEntries {
            since: match anchor {
                HistoryAnchor::Head => None,
                HistoryAnchor::After(since) => Some(since),
            },
        },
        SessionIntent::RunBash { command } => PiCommand::Bash { command },
    };
    serde_json::to_value(command).map_err(|_| AgentCommandError::InvalidCommand)
}

/// Compatibility ingress for wire fixtures and deferred extension controls.
/// Live product orchestration constructs SessionIntent directly.
pub fn intent_from_command(command: Value) -> Result<SessionIntent, AgentCommandError> {
    let text = |key: &str| {
        command
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Ok(match CommandKind::from(text("type")) {
        CommandKind::GetState => SessionIntent::ReadSelection,
        CommandKind::GetEntries => SessionIntent::ReadHistory {
            anchor: command
                .get("since")
                .and_then(Value::as_str)
                .map(|v| HistoryAnchor::After(v.into()))
                .unwrap_or(HistoryAnchor::Head),
        },
        CommandKind::GetAvailableModels => SessionIntent::ReadModels,
        CommandKind::GetAvailableThinkingLevels => SessionIntent::ReadThinkingLevels,
        CommandKind::GetCommands => SessionIntent::DiscoverCommands,
        CommandKind::SetModel => SessionIntent::SetModel {
            model: ModelIdentity::new(text("provider"), text("modelId")),
        },
        CommandKind::SetThinkingLevel => SessionIntent::SetThinking {
            level: text("level").into(),
        },
        CommandKind::SetSessionName => SessionIntent::RenameSession {
            name: Some(text("name")),
        },
        CommandKind::Compact => SessionIntent::Compact {
            instructions: command
                .get("customInstructions")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        CommandKind::ClearQueue => SessionIntent::ClearQueue,
        CommandKind::Abort => SessionIntent::Abort,
        CommandKind::Bash => SessionIntent::RunBash {
            command: text("command"),
        },
        CommandKind::Prompt => {
            let images = command
                .get("images")
                .and_then(Value::as_array)
                .map(|images| {
                    images
                        .iter()
                        .filter_map(|v| {
                            Some(PromptImage {
                                mime_type: v.get("mimeType")?.as_str()?.to_owned(),
                                data: v.get("data")?.as_str()?.into(),
                                display_name: None,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            SessionIntent::Prompt {
                text: text("message"),
                images,
                delivery: match text("streamingBehavior").as_str() {
                    "steer" => PromptDelivery::Steer,
                    "followUp" => PromptDelivery::FollowUp,
                    _ => PromptDelivery::Now,
                },
            }
        }
        _ => return Err(AgentCommandError::InvalidCommand),
    })
}

pub(super) fn operation_from_wire(tag: &str) -> SessionOperation {
    match CommandKind::from(tag) {
        CommandKind::Prompt => SessionOperation::Prompt,
        CommandKind::Bash => SessionOperation::RunBash,
        CommandKind::GetState => SessionOperation::ReadSelection,
        CommandKind::GetEntries => SessionOperation::ReadHistory,
        CommandKind::GetAvailableModels => SessionOperation::ReadModels,
        CommandKind::SetModel => SessionOperation::SetModel,
        CommandKind::GetAvailableThinkingLevels => SessionOperation::ReadThinkingLevels,
        CommandKind::SetThinkingLevel => SessionOperation::SetThinking,
        CommandKind::SetSessionName => SessionOperation::RenameSession,
        CommandKind::Compact => SessionOperation::Compact,
        CommandKind::ClearQueue => SessionOperation::ClearQueue,
        CommandKind::Abort => SessionOperation::Abort,
        CommandKind::GetCommands => SessionOperation::DiscoverCommands,
        other => SessionOperation::Other(other.as_str().to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use octarium_agent_protocol::{ModelIdentity, ThinkingLevel};
    use octarium_domain::session::PromptImage;
    use serde_json::json;

    use super::*;

    #[test]
    fn shared_intents_have_exact_pi_wire_shapes_and_operation_identity() {
        let cases = [
            (SessionIntent::ReadSelection, json!({"type":"get_state"})),
            (
                SessionIntent::ReadModels,
                json!({"type":"get_available_models"}),
            ),
            (
                SessionIntent::ReadThinkingLevels,
                json!({"type":"get_available_thinking_levels"}),
            ),
            (
                SessionIntent::DiscoverCommands,
                json!({"type":"get_commands"}),
            ),
            (
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
                json!({"type":"get_entries"}),
            ),
            (
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::After("entry-雪".into()),
                },
                json!({"type":"get_entries","since":"entry-雪"}),
            ),
            (
                SessionIntent::SetModel {
                    model: ModelIdentity::new("p", "m"),
                },
                json!({"type":"set_model","provider":"p","modelId":"m"}),
            ),
            (
                SessionIntent::SetThinking {
                    level: ThinkingLevel::Unknown("future".into()),
                },
                json!({"type":"set_thinking_level","level":"future"}),
            ),
            (
                SessionIntent::RenameSession {
                    name: Some(" name \n".into()),
                },
                json!({"type":"set_session_name","name":" name \n"}),
            ),
            (
                SessionIntent::Compact {
                    instructions: Some(" keep 🦀 \n".into()),
                },
                json!({"type":"compact","customInstructions":" keep 🦀 \n"}),
            ),
            (
                SessionIntent::Compact { instructions: None },
                json!({"type":"compact"}),
            ),
            (SessionIntent::ClearQueue, json!({"type":"clear_queue"})),
            (SessionIntent::Abort, json!({"type":"abort"})),
            (
                SessionIntent::RunBash {
                    command: " echo hi \n".into(),
                },
                json!({"type":"bash","command":" echo hi \n"}),
            ),
        ];
        for (intent, wire) in cases {
            assert_eq!(encode_intent(intent.clone()).unwrap(), wire);
            assert_eq!(intent_from_command(wire.clone()).unwrap(), intent);
            assert_eq!(
                operation_from_wire(wire["type"].as_str().unwrap()),
                intent.operation()
            );
            assert_eq!(intent.operation().as_str(), intent.name());
        }
        assert_eq!(
            encode_intent(SessionIntent::RenameSession { name: None }).unwrap(),
            json!({"type":"set_session_name","name":""})
        );
    }

    #[test]
    fn prompts_preserve_image_bytes_and_delivery_while_normalizing_only_text() {
        let image = PromptImage {
            mime_type: "image/png".into(),
            data: "YWJj\nZGVm".into(),
            display_name: Some("private-photo.png".into()),
        };
        for (delivery, behavior) in [
            (PromptDelivery::Now, None),
            (PromptDelivery::Steer, Some("steer")),
            (PromptDelivery::FollowUp, Some("followUp")),
        ] {
            for (text, trimmed) in [(" \n caption 🦀\t", "caption 🦀"), ("\t", "")] {
                let mut expected = json!({"type":"prompt","message":trimmed,"images":[{"type":"image","data":"YWJj\nZGVm","mimeType":"image/png"}]});
                if let Some(behavior) = behavior {
                    expected["streamingBehavior"] = behavior.into();
                }
                let wire = encode_intent(SessionIntent::Prompt {
                    text: text.into(),
                    images: vec![image.clone()],
                    delivery,
                })
                .unwrap();
                assert_eq!(wire, expected);
                let SessionIntent::Prompt {
                    text,
                    images,
                    delivery: decoded,
                } = intent_from_command(wire).unwrap()
                else {
                    panic!("prompt");
                };
                assert_eq!(text, trimmed);
                assert_eq!(decoded, delivery);
                assert_eq!(images[0].mime_type, image.mime_type);
                assert_eq!(images[0].data, image.data);
                assert_eq!(images[0].display_name, None);
            }
        }
        assert_eq!(
            encode_intent(SessionIntent::Prompt {
                text: " text ".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now
            })
            .unwrap(),
            json!({"type":"prompt","message":"text"})
        );
    }

    #[test]
    fn compatibility_ingress_and_unknown_operations_remain_bounded() {
        for command in [
            json!({}),
            json!({"type":"future_command"}),
            json!({"type":"extension_ui_response"}),
        ] {
            assert!(matches!(
                intent_from_command(command),
                Err(AgentCommandError::InvalidCommand)
            ));
        }
        assert_eq!(
            operation_from_wire("future_command"),
            SessionOperation::Other("future_command".into())
        );
        assert_eq!(
            operation_from_wire("extension_ui_response"),
            SessionOperation::Other("extension_ui_response".into())
        );
    }
}
