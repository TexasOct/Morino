//! Codex hook adapter.

use std::ffi::OsString;

use octarium_api::terminal_agents::TerminalAgentObservation as O;
use serde_json::{Value, json};

use super::{
    LaunchContext, ProgramSpec, TerminalAgentAdapter, TerminalAgentResume, ensure_resume_id,
};
use crate::version_at_least;

mod name;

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
            env_override: "OCTARIUM_CODEX_BIN",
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

    fn validate_resume(
        &self,
        context: &crate::restore::Context,
        session: &crate::restore::NativeSession,
    ) -> Result<(), String> {
        context.transcript(session, |record| {
            (record.get("type")?.as_str()? == "session_meta")
                .then(|| record.get("payload")?.get("id")?.as_str())
                .flatten()
        })
    }

    fn observation(&self, event: &str) -> Option<O> {
        match event {
            "UserPromptSubmit" | "PreToolUse" => Some(O::Working),
            "PermissionRequest" => Some(O::WaitingForPermission {
                request: String::new(),
            }),
            "PostToolUse" => Some(O::RequestResolved {
                request: String::new(),
            }),
            "SessionReady" => Some(O::Idle),
            "Stop" => Some(O::StopAttempt),
            "Interrupt" => Some(O::Interrupted),
            "SessionEnd" => Some(O::SessionEnded),
            _ => None,
        }
    }

    fn adopts_session(&self, event: &str) -> bool {
        matches!(event, "SessionStart" | "SessionReady" | "UserPromptSubmit")
    }

    fn configured_name_source(&self) -> Option<crate::names::Source> {
        name::source(
            std::env::var_os("OCTARIUM_CODEX_SESSION_INDEX").as_deref(),
            std::env::var_os("OCTARIUM_CODEX_STATE_DB").as_deref(),
        )
    }

    fn current_session_name(
        &self,
        source: &crate::names::Source,
        session: &str,
    ) -> Option<crate::names::CurrentName> {
        name::read(source.metadata.as_deref()?, session)
    }

    fn session_name(
        &self,
        bytes: &[u8],
        session: &str,
        _cache: &mut crate::names::Cache,
    ) -> crate::names::Name {
        for record in crate::names::records(bytes).rev() {
            if record.get("id").and_then(Value::as_str) == Some(session) {
                return record
                    .get("thread_name")
                    .and_then(Value::as_str)
                    .map(crate::names::clean);
            }
        }
        None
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
    use octarium_domain::workspace::TerminalAgentKind;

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
    fn rejects_invalid_session_ids() {
        let adapter = adapter(TerminalAgentKind::Codex);
        for id in ["", "bad\nid", "--last"] {
            assert!(
                adapter
                    .resume_arguments(&TerminalAgentResume::Session(id.into()))
                    .is_err()
            );
        }
    }

    #[test]
    fn maps_hook_lifecycle_and_interrupt() {
        let adapter = adapter(TerminalAgentKind::Codex);
        assert_eq!(
            adapter.observation("session.execution.started"),
            None,
            "Codex must not accept OpenCode event names"
        );
        assert_eq!(adapter.observation("UserPromptSubmit"), Some(O::Working));
        assert_eq!(
            adapter.observation("PermissionRequest"),
            Some(O::WaitingForPermission {
                request: String::new()
            })
        );
        assert_eq!(
            adapter.observation("PostToolUse"),
            Some(O::RequestResolved {
                request: String::new()
            })
        );
        assert_eq!(adapter.observation("Stop"), Some(O::StopAttempt));
        assert_eq!(adapter.observation("Interrupt"), Some(O::Interrupted));
        assert_eq!(adapter.observation("SessionEnd"), Some(O::SessionEnded));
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
