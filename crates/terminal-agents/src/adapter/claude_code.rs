//! Claude Code hook adapter.

use std::{ffi::OsString, fs};

use morino_api::terminal_agents::{
    TerminalAgentObservation as Observation, TerminalAgentTurn as AgentTurn,
};
use serde_json::json;

use super::{
    LaunchContext, ProgramSpec, TerminalAgentAdapter, TerminalAgentResume, ensure_resume_id,
};
use crate::{
    restore::{Context, NativeSession},
    version_at_least,
};

pub(super) struct ClaudeCode;

const EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "PermissionDenied",
    "Stop",
    "StopFailure",
    "SessionEnd",
    "Notification",
];

impl TerminalAgentAdapter for ClaudeCode {
    fn program(&self) -> ProgramSpec {
        ProgramSpec {
            program: "claude",
            env_override: "MORINO_CLAUDE_BIN",
        }
    }

    fn version_supported(&self, version: &str) -> bool {
        // PermissionDenied is the newest configured hook (introduced in 2.1.89).
        version_at_least(version, "", [2, 1, 89])
    }

    fn activity_from_program(&self, version: &str) -> bool {
        // Verified against Claude Code 2.1.337: working, done and idle.
        version_at_least(version, "", [2, 1, 295])
    }

    fn configure(&self, launch: &mut LaunchContext<'_>) -> Result<(), String> {
        let path = launch.directory().join("settings.json");
        fs::write(&path, json!({"hooks": launch.hook_map(EVENTS)}).to_string())
            .map_err(|e| e.to_string())?;
        launch
            .arguments()
            .extend([OsString::from("--settings"), path.into_os_string()]);
        Ok(())
    }

    fn resume_arguments(&self, target: &TerminalAgentResume) -> Result<Vec<OsString>, String> {
        match target {
            TerminalAgentResume::Last => Ok(vec!["--continue".into()]),
            TerminalAgentResume::Session(id) => {
                Ok(vec!["--resume".into(), ensure_resume_id(id)?.into()])
            }
        }
    }

    fn validate_resume(&self, context: &Context, session: &NativeSession) -> Result<(), String> {
        context.transcript(session, |record| record.get("sessionId")?.as_str())
    }

    fn observation(&self, event: &str) -> Option<Observation> {
        match event {
            "UserPromptSubmit" | "PreToolUse" => Some(Observation::Working),
            "PermissionRequest" => Some(Observation::WaitingForPermission {
                request: String::new(),
            }),
            "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
                Some(Observation::RequestResolved {
                    request: String::new(),
                })
            }
            "Stop" => Some(Observation::StopAttempt),
            "SessionEnd" => Some(Observation::SessionEnded),
            "SessionReady" | "NotificationIdle" => Some(Observation::Idle),
            "StopFailure" => Some(Observation::Ready {
                turn: AgentTurn::Failed,
            }),
            _ => None,
        }
    }

    fn adopts_session(&self, event: &str) -> bool {
        matches!(event, "SessionStart" | "SessionReady" | "UserPromptSubmit")
    }
}

#[cfg(test)]
mod tests {
    use morino_domain::workspace::TerminalAgentKind;

    use super::*;
    use crate::adapter::{adapter, resume};

    #[test]
    fn resume_uses_continue_and_native_id() {
        assert_eq!(
            resume(TerminalAgentKind::ClaudeCode, &TerminalAgentResume::Last),
            ["--continue"]
        );
        assert_eq!(
            resume(
                TerminalAgentKind::ClaudeCode,
                &TerminalAgentResume::session("claude-1")
            ),
            ["--resume", "claude-1"]
        );
    }

    #[test]
    fn maps_hook_lifecycle_without_treating_stop_as_ready() {
        let adapter = adapter(TerminalAgentKind::ClaudeCode);
        assert_eq!(
            adapter.observation("UserPromptSubmit"),
            Some(Observation::Working)
        );
        assert_eq!(
            adapter.observation("PermissionRequest"),
            Some(Observation::WaitingForPermission {
                request: String::new()
            })
        );
        assert_eq!(
            adapter.observation("PostToolUse"),
            Some(Observation::RequestResolved {
                request: String::new()
            })
        );
        assert_eq!(adapter.observation("Stop"), Some(Observation::StopAttempt));
        assert_eq!(
            adapter.observation("StopFailure"),
            Some(Observation::Ready {
                turn: AgentTurn::Failed
            })
        );
        assert_eq!(
            adapter.observation("SessionEnd"),
            Some(Observation::SessionEnded)
        );
        assert!(adapter.adopts_session("SessionStart"));
        assert!(adapter.adopts_session("UserPromptSubmit"));
        assert!(!adapter.adopts_session("Stop"));
    }
}
