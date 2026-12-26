//! Codex hook adapter.

use std::ffi::OsString;

use morino_api::terminal_agents::TerminalAgentObservation as Observation;
use serde_json::{Value, json};

use super::{
    LaunchContext, ProgramSpec, TerminalAgentAdapter, TerminalAgentResume, ensure_resume_id,
};
use crate::{
    restore::{Context, NativeSession},
    version_at_least,
};

pub(super) struct Codex;

const EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Stop",
    "Interrupt",
    "SessionEnd",
];

impl TerminalAgentAdapter for Codex {
    fn program(&self) -> ProgramSpec {
        ProgramSpec {
            program: "codex",
            env_override: "MORINO_CODEX_BIN",
        }
    }

    fn version_supported(&self, version: &str) -> bool {
        // Interrupt is the newest configured hook (introduced in 0.150.0).
        version_at_least(version, "codex-cli ", [0, 150, 0])
            || version_at_least(version, "", [0, 150, 0])
    }

    fn activity_from_program(&self, version: &str) -> bool {
        // Verified against codex-cli 0.174.0: idle, working and done.
        version_at_least(version, "codex-cli ", [0, 174, 0])
            || version_at_least(version, "", [0, 174, 0])
    }

    fn inject_hooks(&self, version: &str) -> bool {
        !self.activity_from_program(version)
    }

    fn configure(&self, launch: &mut LaunchContext<'_>) -> Result<(), String> {
        let command = launch.hook_command();
        let hooks = launch.hook_map(EVENTS);
        for (event, groups) in hooks.as_object().into_iter().flatten() {
            let argument = format!("hooks.{event}={}", toml_groups(groups, &command));
            launch.arguments().extend(["-c".into(), argument.into()]);
        }
        Ok(())
    }

    fn resume_arguments(&self, target: &TerminalAgentResume) -> Result<Vec<OsString>, String> {
        match target {
            TerminalAgentResume::Last => Ok(vec!["resume".into(), "--last".into()]),
            TerminalAgentResume::Session(id) => {
                Ok(vec!["resume".into(), ensure_resume_id(id)?.into()])
            }
        }
    }

    fn validate_resume(&self, context: &Context, session: &NativeSession) -> Result<(), String> {
        context.transcript(session, |record| {
            (record.get("type")?.as_str()? == "session_meta")
                .then(|| record.get("payload")?.get("id")?.as_str())
                .flatten()
        })
    }

    fn observation(&self, event: &str) -> Option<Observation> {
        match event {
            "UserPromptSubmit" | "PreToolUse" => Some(Observation::Working),
            "PermissionRequest" => Some(Observation::WaitingForPermission {
                request: String::new(),
            }),
            "PostToolUse" => Some(Observation::RequestResolved {
                request: String::new(),
            }),
            "SessionReady" => Some(Observation::Idle),
            "Stop" => Some(Observation::StopAttempt),
            "Interrupt" => Some(Observation::Interrupted),
            "SessionEnd" => Some(Observation::SessionEnded),
            _ => None,
        }
    }

    fn adopts_session(&self, event: &str) -> bool {
        matches!(event, "SessionStart" | "SessionReady" | "UserPromptSubmit")
    }
}

fn toml_groups(_groups: &Value, command: &str) -> String {
    // JSON string syntax is also valid for these TOML basic strings.
    format!(
        "[{{hooks=[{{type=\"command\",command={},timeout=2}}]}}]",
        json!(command)
    )
}

#[cfg(test)]
mod tests {
    use morino_domain::workspace::TerminalAgentKind;

    use super::*;
    use crate::adapter::{adapter, resume};

    #[test]
    fn resume_uses_resume_subcommand_and_last() {
        assert_eq!(
            resume(TerminalAgentKind::Codex, &TerminalAgentResume::Last),
            ["resume", "--last"]
        );
        assert_eq!(
            resume(
                TerminalAgentKind::Codex,
                &TerminalAgentResume::session("thread-1")
            ),
            ["resume", "thread-1"]
        );
    }

    #[test]
    fn maps_hook_lifecycle_and_interrupt() {
        let adapter = adapter(TerminalAgentKind::Codex);
        assert_eq!(
            adapter.observation("session.execution.started"),
            None,
            "Codex must not accept OpenCode event names"
        );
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
            adapter.observation("Interrupt"),
            Some(Observation::Interrupted)
        );
        assert_eq!(
            adapter.observation("SessionEnd"),
            Some(Observation::SessionEnded)
        );
        assert!(adapter.adopts_session("SessionStart"));
        assert!(!adapter.adopts_session("Stop"));
    }

    #[test]
    fn hook_toml_quotes_the_command() {
        let groups = json!([{"hooks": [{"type": "command"}]}]);
        let text = toml_groups(&groups, "/tmp/it's here");
        assert!(text.contains(r#"command="/tmp/it's here""#));
    }

    #[test]
    fn skips_hook_injection_for_modern_codex_versions() {
        let adapter = adapter(TerminalAgentKind::Codex);
        for legacy in [
            "codex-cli 0.150.0",
            "codex-cli 0.166.0",
            "codex-cli 0.173.9",
        ] {
            assert!(adapter.version_supported(legacy), "{legacy}");
            assert!(adapter.inject_hooks(legacy), "{legacy}");
        }
        for modern in ["codex-cli 0.174.0", "codex-cli 0.177.4", "0.177.4"] {
            assert!(!adapter.inject_hooks(modern), "{modern}");
        }
        assert!(adapter.version_supported("codex-cli 0.174.0"));
        assert!(adapter.version_supported("codex-cli 0.177.4"));
        assert!(adapter.version_supported("0.177.4"));
    }
}
