use serde::{Deserialize, Serialize};

macro_rules! command_kinds {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        /// Pi command names, including names introduced by future protocol versions.
        #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(from = "String", into = "String")]
        pub enum CommandKind {
            $($variant,)+
            Unknown(String),
        }

        impl CommandKind {
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $name,)+
                    Self::Unknown(name) => name,
                }
            }
        }

        impl From<&str> for CommandKind {
            fn from(name: &str) -> Self {
                match name {
                    $($name => Self::$variant,)+
                    name => Self::Unknown(name.to_owned()),
                }
            }
        }

        impl From<String> for CommandKind {
            fn from(name: String) -> Self {
                match name.as_str() {
                    $($name => Self::$variant,)+
                    _ => Self::Unknown(name),
                }
            }
        }

        impl From<CommandKind> for String {
            fn from(kind: CommandKind) -> Self {
                match kind {
                    $(CommandKind::$variant => $name.to_owned(),)+
                    CommandKind::Unknown(name) => name,
                }
            }
        }
    };
}

command_kinds! {
    Prompt => "prompt",
    Bash => "bash",
    GetState => "get_state",
    GetCommands => "get_commands",
    GetEntries => "get_entries",
    GetAvailableModels => "get_available_models",
    SetModel => "set_model",
    GetAvailableThinkingLevels => "get_available_thinking_levels",
    SetThinkingLevel => "set_thinking_level",
    SetSessionName => "set_session_name",
    Compact => "compact",
    ClearQueue => "clear_queue",
    Abort => "abort",
    ExtensionUiResponse => "extension_ui_response",
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::CommandKind;

    #[test]
    fn known_command_kinds_roundtrip_with_exact_wire_names() {
        let cases = [
            (CommandKind::Prompt, "prompt"),
            (CommandKind::Bash, "bash"),
            (CommandKind::GetState, "get_state"),
            (CommandKind::GetCommands, "get_commands"),
            (CommandKind::GetEntries, "get_entries"),
            (CommandKind::GetAvailableModels, "get_available_models"),
            (CommandKind::SetModel, "set_model"),
            (
                CommandKind::GetAvailableThinkingLevels,
                "get_available_thinking_levels",
            ),
            (CommandKind::SetThinkingLevel, "set_thinking_level"),
            (CommandKind::SetSessionName, "set_session_name"),
            (CommandKind::Compact, "compact"),
            (CommandKind::ClearQueue, "clear_queue"),
            (CommandKind::Abort, "abort"),
            (CommandKind::ExtensionUiResponse, "extension_ui_response"),
        ];
        for (kind, name) in cases {
            assert_eq!(kind.as_str(), name);
            assert_eq!(CommandKind::from(name), kind);
            assert_eq!(CommandKind::from(name.to_owned()), kind);
            assert_eq!(serde_json::to_value(&kind).unwrap(), json!(name));
            assert_eq!(
                serde_json::from_value::<CommandKind>(json!(name)).unwrap(),
                kind
            );
        }
    }

    #[test]
    fn unknown_command_kinds_preserve_arbitrary_names() {
        for name in [
            "future_command",
            "",
            "Prompt",
            " get_state ",
            "未来\ncommand",
        ] {
            let kind = serde_json::from_value::<CommandKind>(json!(name)).unwrap();
            assert_eq!(kind, CommandKind::Unknown(name.to_owned()));
            assert_eq!(kind.as_str(), name);
            assert_eq!(serde_json::to_value(&kind).unwrap(), json!(name));
            assert_eq!(String::from(kind), name);
        }
    }

    #[test]
    fn command_kind_requires_a_string_without_coercion() {
        for value in [json!(null), json!(true), json!(42), json!([]), json!({})] {
            assert!(serde_json::from_value::<CommandKind>(value).is_err());
        }
    }
}
