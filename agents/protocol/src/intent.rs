//! What the product asks an agent to do.
//!
//! This replaces sending a wire command as untyped JSON. Every intent names the
//! capability it needs, so the caller can refuse before transport and the
//! implementation can refuse with [`crate::AgentCommandError::Unsupported`]
//! instead of silently ignoring unknown fields.

use octarium_domain::session::PromptImage;

use octarium_domain::session::model::ThinkingLevel;

use crate::{Capability, SessionOperation, model::ModelIdentity};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_reasoning_levels_requires_the_same_optional_capability_as_setting_them() {
        assert_eq!(
            SessionIntent::ReadThinkingLevels.required_capability(),
            Some(Capability::ThinkingLevels)
        );
        assert_eq!(
            SessionIntent::SetThinking {
                level: ThinkingLevel::High
            }
            .required_capability(),
            Some(Capability::ThinkingLevels)
        );
    }

    #[test]
    fn command_target_admission_is_additive_to_delivery_and_rejects_application_routes() {
        use crate::{AgentCapabilities, AgentCommandError};
        let prompt = |text: &str, delivery| SessionIntent::Prompt {
            text: text.into(),
            images: Vec::new(),
            delivery,
        };
        let intent = prompt(" /agent:new args ", PromptDelivery::FollowUp);
        assert!(matches!(
            intent.validate_command_target(AgentCapabilities::none()),
            Err(AgentCommandError::Unsupported {
                capability: Capability::CommandTargets
            })
        ));
        let capabilities = AgentCapabilities::none().with(Capability::CommandTargets);
        assert!(intent.validate_command_target(capabilities).is_ok());
        assert_eq!(
            intent.required_capability(),
            Some(Capability::QueueFollowUp)
        );
        assert!(!capabilities.supports(Capability::QueueFollowUp));
        for text in ["/app:new", "/agent:", "newer text\n\n/agent:new"] {
            assert!(matches!(
                prompt(text, PromptDelivery::Now)
                    .validate_command_target(AgentCapabilities::full()),
                Err(AgentCommandError::InvalidCommand)
            ));
        }
        assert!(
            prompt("explain /agent:new", PromptDelivery::Now)
                .validate_command_target(AgentCapabilities::none())
                .is_ok()
        );
    }

    #[test]
    fn intents_share_operation_identity_and_keep_compatibility_labels() {
        let cases = [
            (
                SessionIntent::Prompt {
                    text: String::new(),
                    images: Vec::new(),
                    delivery: PromptDelivery::Now,
                },
                SessionOperation::Prompt,
                "prompt",
            ),
            (
                SessionIntent::SetModel {
                    model: ModelIdentity::new("provider", "model"),
                },
                SessionOperation::SetModel,
                "set_model",
            ),
            (
                SessionIntent::SetThinking {
                    level: ThinkingLevel::High,
                },
                SessionOperation::SetThinking,
                "set_thinking_level",
            ),
            (
                SessionIntent::SetOption(
                    octarium_domain::session::settings::SessionOptionChange::new("mode", "safe"),
                ),
                SessionOperation::SetOption,
                "set_option",
            ),
            (
                SessionIntent::RenameSession { name: None },
                SessionOperation::RenameSession,
                "set_session_name",
            ),
            (
                SessionIntent::Compact { instructions: None },
                SessionOperation::Compact,
                "compact",
            ),
            (
                SessionIntent::ClearQueue,
                SessionOperation::ClearQueue,
                "clear_queue",
            ),
            (SessionIntent::Abort, SessionOperation::Abort, "abort"),
            (
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
                SessionOperation::ReadHistory,
                "get_entries",
            ),
            (
                SessionIntent::ReadSelection,
                SessionOperation::ReadSelection,
                "get_state",
            ),
            (
                SessionIntent::ReadModels,
                SessionOperation::ReadModels,
                "get_available_models",
            ),
            (
                SessionIntent::ReadThinkingLevels,
                SessionOperation::ReadThinkingLevels,
                "get_available_thinking_levels",
            ),
            (
                SessionIntent::DiscoverCommands,
                SessionOperation::DiscoverCommands,
                "get_commands",
            ),
            (
                SessionIntent::RunBash {
                    command: "echo hi".into(),
                },
                SessionOperation::RunBash,
                "bash",
            ),
        ];
        for (intent, operation, name) in cases {
            assert_eq!(intent.operation(), operation);
            assert_eq!(intent.name(), name);
            assert_eq!(operation.as_str(), name);
        }
        assert_eq!(
            SessionIntent::SetOption(
                octarium_domain::session::settings::SessionOptionChange::new("mode", "safe")
            )
            .required_capability(),
            Some(Capability::SessionOptions)
        );
        // Unknown native response evidence must still be lossless; its diagnostic
        // category is not a new universally supported operation.
        let unknown = SessionOperation::Other("future-native-verb".into());
        assert_eq!(unknown.as_str(), "future-native-verb");
        assert_eq!(unknown.name(), "other");
    }
}

/// How a prompt enters the agent's turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PromptDelivery {
    /// Deliver as the next turn (default).
    #[default]
    Now,
    /// Steer at the next agent boundary. Requires [`Capability::QueueSteering`].
    Steer,
    /// Append behind the current turn. Requires [`Capability::QueueFollowUp`].
    FollowUp,
}

/// Where a history read starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryAnchor {
    /// Latest tail of the transcript.
    Head,
    /// Everything after the entry with this id, exclusive.
    After(String),
}

/// Answer to an extension dialog, in product shape.
///
/// Mirrors `octarium_domain::session::message::ExtensionRequest`: one of a chosen
/// value, a confirmation, or a cancellation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionReply {
    pub id: String,
    pub answer: ExtensionAnswer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtensionAnswer {
    Value(String),
    Confirmed(bool),
    Cancelled,
}

/// Opaque correlation handle for one accepted intent.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Receipt(pub String);

impl Receipt {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One product-level request against a live session.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionIntent {
    Prompt {
        /// Canonical delivered text: Backend trims outer whitespace before
        /// transport, while retaining the original draft for refusal/recovery.
        /// Adapters preserve this text in normalized user-message blocks.
        text: String,
        images: Vec<PromptImage>,
        delivery: PromptDelivery,
    },
    SetModel {
        model: ModelIdentity,
    },
    SetThinking {
        level: ThinkingLevel,
    },
    SetOption(octarium_domain::session::settings::SessionOptionChange),
    DecidePermission {
        request: String,
        decision: octarium_domain::session::permission::PermissionDecision,
    },
    RenameSession {
        name: Option<String>,
    },
    Compact {
        instructions: Option<String>,
    },
    ClearQueue,
    /// Resume only known-unsent queued input after explicit user authorization.
    ResumeQueue,
    Abort,
    /// Read committed transcript entries. The answer arrives as
    /// [`crate::AgentEvent::Response`] carrying the same receipt.
    ReadHistory {
        anchor: HistoryAnchor,
    },
    /// Ask for the current confirmed selection/state.
    ReadSelection,
    ReadModels,
    ReadThinkingLevels,
    /// Discover installed session commands (extension control seam).
    DiscoverCommands,
    RunBash {
        command: String,
    },
}

impl SessionIntent {
    /// Additive target validation; delivery capability remains independently
    /// required for a queued command. Application routes never cross this port.
    pub fn validate_command_target(
        &self,
        capabilities: crate::AgentCapabilities,
    ) -> Result<(), crate::AgentCommandError> {
        use octarium_domain::session::prompt::{CommandTarget, targeted_command};
        let Self::Prompt { text, .. } = self else {
            return Ok(());
        };
        let target =
            targeted_command(text).map_err(|_| crate::AgentCommandError::InvalidCommand)?;
        match target {
            Some(command) if command.target() == CommandTarget::Application => {
                Err(crate::AgentCommandError::InvalidCommand)
            }
            Some(_) if !capabilities.supports(Capability::CommandTargets) => {
                Err(crate::AgentCommandError::Unsupported {
                    capability: Capability::CommandTargets,
                })
            }
            _ => Ok(()),
        }
    }

    /// Capability this intent requires, or `None` when it is universally
    /// supported (`Abort`, `ReadHistory`, `ReadSelection`).
    pub fn required_capability(&self) -> Option<Capability> {
        match self {
            Self::Prompt { delivery, .. } => match delivery {
                PromptDelivery::Now => None,
                PromptDelivery::Steer => Some(Capability::QueueSteering),
                PromptDelivery::FollowUp => Some(Capability::QueueFollowUp),
            },
            Self::SetModel { .. } => Some(Capability::ModelSwitch),
            Self::SetOption(_) => Some(Capability::SessionOptions),
            Self::DecidePermission { .. } => Some(Capability::Approvals),
            Self::SetThinking { .. } | Self::ReadThinkingLevels => Some(Capability::ThinkingLevels),
            Self::RenameSession { .. } => Some(Capability::SessionRename),
            Self::Compact { .. } => Some(Capability::Compaction),
            Self::ClearQueue => Some(Capability::QueueControl),
            Self::ResumeQueue => Some(Capability::QueueResume),
            Self::Abort
            | Self::ReadHistory { .. }
            | Self::ReadSelection
            | Self::ReadModels
            | Self::DiscoverCommands => None,
            Self::RunBash { .. } => Some(Capability::Bash),
        }
    }

    /// Shared operation identity, independent of the adapter's native verb.
    pub fn operation(&self) -> SessionOperation {
        match self {
            Self::Prompt { .. } => SessionOperation::Prompt,
            Self::SetModel { .. } => SessionOperation::SetModel,
            Self::SetOption(_) => SessionOperation::SetOption,
            Self::DecidePermission { .. } => SessionOperation::DecidePermission,
            Self::SetThinking { .. } => SessionOperation::SetThinking,
            Self::RenameSession { .. } => SessionOperation::RenameSession,
            Self::Compact { .. } => SessionOperation::Compact,
            Self::ClearQueue => SessionOperation::ClearQueue,
            Self::ResumeQueue => SessionOperation::ResumeQueue,
            Self::Abort => SessionOperation::Abort,
            Self::ReadHistory { .. } => SessionOperation::ReadHistory,
            Self::ReadSelection => SessionOperation::ReadSelection,
            Self::ReadModels => SessionOperation::ReadModels,
            Self::ReadThinkingLevels => SessionOperation::ReadThinkingLevels,
            Self::DiscoverCommands => SessionOperation::DiscoverCommands,
            Self::RunBash { .. } => SessionOperation::RunBash,
        }
    }

    /// Short stable name for logs and diagnostics. Not a wire command.
    pub fn name(&self) -> &'static str {
        self.operation().name()
    }
}
