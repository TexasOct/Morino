//! OpenCode 2 Promise plugin adapter.

use std::{ffi::OsString, fs};

use octarium_api::terminal_agents::{TerminalAgentObservation as O, TerminalAgentTurn};
use serde_json::{Value, json};

use super::{
    LaunchContext, ProgramSpec, TerminalAgentAdapter, TerminalAgentResume, ensure_resume_id,
};
use crate::version_at_least;

pub(super) struct OpenCode;

const EVENTS: &[&str] = &[
    "session.execution.started",
    "session.execution.succeeded",
    "session.execution.failed",
    "session.execution.interrupted",
    "permission.asked",
    "permission.replied",
];

impl TerminalAgentAdapter for OpenCode {
    fn program(&self) -> ProgramSpec {
        ProgramSpec {
            program: "opencode",
            env_override: "OCTARIUM_OPENCODE_BIN",
        }
    }

    fn activity_from_program(&self, version: &str) -> bool {
        // Verified against opencode 2.4.5: idle and working reports.
        version_at_least(version, "opencode v", [2, 2, 0])
            || version_at_least(version, "", [2, 2, 0])
    }

    fn version_supported(&self, version: &str) -> bool {
        // The combined server/TUI plugin and native Data API shipped in 2.0.
        version_at_least(version, "opencode v", [2, 0, 0])
            || version_at_least(version, "", [2, 0, 0])
    }

    fn configure(&self, launch: &mut LaunchContext<'_>) -> Result<(), String> {
        let plugin = launch.directory().join("observer");
        fs::create_dir(&plugin).map_err(|e| e.to_string())?;
        fs::write(
            plugin.join("package.json"),
            r#"{"name":"octarium-terminal-observer","type":"module","exports":{"./server":"./server.js","./tui":"./tui.js"}}"#,
        )
        .map_err(|e| e.to_string())?;
        fs::write(
            plugin.join("server.js"),
            include_str!("../../assets/opencode/plugin.mjs"),
        )
        .map_err(|e| e.to_string())?;
        fs::write(
            plugin.join("tui.js"),
            include_str!("../../assets/opencode/tui.mjs"),
        )
        .map_err(|e| e.to_string())?;
        let socket = launch.socket().as_os_str().to_owned();
        let token = launch.token().to_owned();
        launch.environment().extend([
            ("OCTARIUM_OPENCODE_OBSERVER_SOCKET".into(), socket),
            ("OCTARIUM_OPENCODE_OBSERVER_TOKEN".into(), token.into()),
        ]);
        let mut config = std::env::var("OPENCODE_CONFIG_CONTENT")
            .ok()
            .map(|text| serde_json::from_str::<Value>(&text))
            .transpose()
            .map_err(|_| {
                "OPENCODE_CONFIG_CONTENT must contain valid JSON for managed observation"
                    .to_string()
            })?
            .unwrap_or_else(|| json!({}));
        let plugins = config
            .as_object_mut()
            .ok_or("OpenCode inline config must be an object")?
            .entry("plugins")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or("OpenCode plugin config must be an array")?;
        plugins.push(json!({
            "package": plugin,
            "options": {"socket": launch.socket(), "token": launch.token()}
        }));
        launch
            .environment()
            .push(("OPENCODE_CONFIG_CONTENT".into(), config.to_string().into()));
        // A private server keeps this observer local to the process we own.
        launch.arguments().push("--standalone".into());
        Ok(())
    }

    fn resume_arguments(&self, target: &TerminalAgentResume) -> Result<Vec<OsString>, String> {
        match target {
            TerminalAgentResume::Last => Ok(vec!["--continue".into()]),
            // OpenCode 2.2 creates the session when the id is missing.
            TerminalAgentResume::Session(id) => {
                Ok(vec!["--session".into(), ensure_resume_id(id)?.into()])
            }
        }
    }

    fn configure_restore(
        &self,
        target: &str,
        _arguments: &mut Vec<OsString>,
        environment: &mut Vec<(OsString, OsString)>,
    ) -> Result<(), String> {
        // --session creates missing IDs. The native TUI router only opens an
        // existing session and reports a missing selection without creating it.
        environment.push((
            "OCTARIUM_OPENCODE_RESUME_SESSION".into(),
            ensure_resume_id(target)?.into(),
        ));
        Ok(())
    }

    fn validate_resume(
        &self,
        context: &crate::restore::Context,
        session: &crate::restore::NativeSession,
    ) -> Result<(), String> {
        context.opencode_exists(&session.id)
    }

    fn observation(&self, event: &str) -> Option<O> {
        match event {
            "OpenCodeIdle" => Some(O::Idle),
            "session.execution.started" => Some(O::Working),
            "permission.asked" => Some(O::WaitingForPermission {
                request: String::new(),
            }),
            "permission.replied" => Some(O::RequestResolved {
                request: String::new(),
            }),
            "session.execution.succeeded" => Some(O::Ready {
                turn: TerminalAgentTurn::Ended,
            }),
            "session.execution.failed" => Some(O::Ready {
                turn: TerminalAgentTurn::Failed,
            }),
            "session.execution.interrupted" => Some(O::Ready {
                turn: TerminalAgentTurn::Interrupted,
            }),
            _ => None,
        }
    }

    fn complete_on_connect(&self) -> bool {
        true
    }

    fn adopts_session(&self, event: &str) -> bool {
        EVENTS.contains(&event)
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::terminal_agents::TerminalAgentKind;

    use super::*;
    use crate::adapter::{adapter, resume};

    #[test]
    fn resume_uses_continue_and_session_id() {
        assert_eq!(
            resume(TerminalAgentKind::OpenCode, &TerminalAgentResume::Last),
            ["--continue"]
        );
        assert_eq!(
            resume(
                TerminalAgentKind::OpenCode,
                &TerminalAgentResume::session("ses-1")
            ),
            ["--session", "ses-1"]
        );
    }

    #[test]
    fn rejects_invalid_session_ids() {
        let adapter = adapter(TerminalAgentKind::OpenCode);
        for id in ["", "bad\nid", "--continue"] {
            assert!(
                adapter
                    .resume_arguments(&TerminalAgentResume::Session(id.into()))
                    .is_err()
            );
        }
    }

    #[test]
    fn maps_durable_execution_and_permission_events() {
        let adapter = adapter(TerminalAgentKind::OpenCode);
        assert_eq!(
            adapter.observation("session.execution.started"),
            Some(O::Working)
        );
        assert_eq!(
            adapter.observation("permission.asked"),
            Some(O::WaitingForPermission {
                request: String::new()
            })
        );
        assert_eq!(
            adapter.observation("permission.replied"),
            Some(O::RequestResolved {
                request: String::new()
            })
        );
        assert_eq!(
            adapter.observation("session.execution.succeeded"),
            Some(O::Ready {
                turn: TerminalAgentTurn::Ended
            })
        );
        assert_eq!(
            adapter.observation("session.execution.interrupted"),
            Some(O::Ready {
                turn: TerminalAgentTurn::Interrupted
            })
        );
        assert!(adapter.complete_on_connect());
        assert!(adapter.adopts_session("session.execution.started"));
        assert!(!adapter.adopts_session("observer.connected"));
    }
}
