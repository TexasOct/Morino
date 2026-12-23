//! Pi public extension adapter.

use std::{ffi::OsString, fs, path::Path};

use octarium_api::terminal_agents::{
    TerminalAgentObservation as Observation, TerminalAgentTurn as AgentTurn,
};

use super::{
    LaunchContext, ProgramSpec, TerminalAgentAdapter, TerminalAgentResume, ensure_resume_id,
};
use crate::{
    restore::{Context, NativeSession},
    version_at_least,
};

pub(super) struct Pi;

impl TerminalAgentAdapter for Pi {
    fn program(&self) -> ProgramSpec {
        ProgramSpec {
            program: "pi",
            env_override: "MORINO_PI_BIN",
        }
    }

    fn version_supported(&self, version: &str) -> bool {
        // ui_prompt_start/end completed the required public API in 0.84.4.
        version_at_least(version, "", [0, 84, 4])
    }

    fn activity_from_program(&self, version: &str) -> bool {
        // Verified against Pi 1.8.0: idle, working and done reports.
        version_at_least(version, "", [1, 1, 0])
    }

    fn configure(&self, launch: &mut LaunchContext<'_>) -> Result<(), String> {
        let directory = launch.directory();
        let extension = directory.join("pi.js");
        fs::create_dir(directory.join("vendor")).map_err(|e| e.to_string())?;
        for (path, source) in [
            ("pi.js", include_str!("../../assets/pi/extension.mjs")),
            (
                "markdown-links.mjs",
                include_str!("../../assets/pi/markdown-links.mjs"),
            ),
            (
                "vendor/lezer-markdown.mjs",
                include_str!("../../assets/pi/vendor/lezer-markdown.mjs"),
            ),
        ] {
            fs::write(directory.join(path), source).map_err(|e| e.to_string())?;
        }
        let socket = launch.socket().as_os_str().to_owned();
        let token = launch.token().to_owned();
        launch.environment().extend([
            ("MORINO_PI_OBSERVER_SOCKET".into(), socket),
            ("MORINO_PI_OBSERVER_TOKEN".into(), token.into()),
            // The Octarium terminal supports OSC 8 even when Pi cannot infer
            // that from TERM. Respect an explicit disable in the launch env.
            (
                "PI_HYPERLINKS".into(),
                if std::env::var_os("PI_HYPERLINKS").as_deref() == Some("0".as_ref()) {
                    "0".into()
                } else {
                    "1".into()
                },
            ),
        ]);
        launch.arguments().push("--extension".into());
        launch.arguments().push(extension.into_os_string());
        Ok(())
    }

    fn resume_arguments(&self, target: &TerminalAgentResume) -> Result<Vec<OsString>, String> {
        match target {
            TerminalAgentResume::Last => Ok(vec!["--continue".into()]),
            TerminalAgentResume::Session(id) => {
                Ok(vec!["--session".into(), ensure_resume_id(id)?.into()])
            }
        }
    }

    fn validate_resume(&self, context: &Context, session: &NativeSession) -> Result<(), String> {
        context.transcript(session, |record| {
            (record.get("type")?.as_str()? == "session")
                .then(|| record.get("id")?.as_str())
                .flatten()
        })
    }
    fn resume_target(&self, session: &NativeSession) -> Result<String, String> {
        let file = session
            .file
            .as_ref()
            .and_then(|path| path.to_str())
            .ok_or("Pi resume requires a native session file")?;
        if file.len() > 4096 || file.chars().any(char::is_control) || !Path::new(file).is_absolute()
        {
            return Err("Pi resume requires a valid absolute native session path".into());
        }
        Ok(file.into())
    }

    fn configure_restore(
        &self,
        target: &str,
        arguments: &mut Vec<OsString>,
        _environment: &mut Vec<(OsString, OsString)>,
    ) -> Result<(), String> {
        arguments.extend(["--session".into(), target.into()]);
        Ok(())
    }

    fn observation(&self, event: &str) -> Option<Observation> {
        match event {
            "PiIdle" => Some(Observation::Idle),
            "PiAgentStart" | "PiToolCall" => Some(Observation::Working),
            "PiPromptStart" => Some(Observation::WaitingForInput {
                request: String::new(),
            }),
            "PiPromptEnd" => Some(Observation::RequestResolved {
                request: String::new(),
            }),
            "PiSettled" => Some(Observation::Ready {
                turn: AgentTurn::Ended,
            }),
            "PiSettledAborted" => Some(Observation::Ready {
                turn: AgentTurn::Interrupted,
            }),
            "PiSessionEnd" => Some(Observation::SessionEnded),
            _ => None,
        }
    }

    fn adopts_session(&self, event: &str) -> bool {
        matches!(
            event,
            "PiAgentStart" | "PiSettled" | "PiSettledAborted" | "SessionStart"
        )
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::workspace::TerminalAgentKind;

    use super::*;
    use crate::adapter::{adapter, resume};

    #[test]
    fn resume_uses_continue_and_session_id() {
        assert_eq!(
            resume(TerminalAgentKind::Pi, &TerminalAgentResume::Last),
            ["--continue"]
        );
        assert_eq!(
            resume(
                TerminalAgentKind::Pi,
                &TerminalAgentResume::session("session-1")
            ),
            ["--session", "session-1"]
        );
    }

    #[test]
    fn settles_on_agent_settled_not_agent_end() {
        let adapter = adapter(TerminalAgentKind::Pi);
        assert_eq!(
            adapter.observation("PiAgentStart"),
            Some(Observation::Working)
        );
        assert_eq!(
            adapter.observation("PiPromptStart"),
            Some(Observation::WaitingForInput {
                request: String::new()
            })
        );
        assert_eq!(
            adapter.observation("PiPromptEnd"),
            Some(Observation::RequestResolved {
                request: String::new()
            })
        );
        assert_eq!(
            adapter.observation("PiSettled"),
            Some(Observation::Ready {
                turn: AgentTurn::Ended
            })
        );
        assert_eq!(
            adapter.observation("PiSettledAborted"),
            Some(Observation::Ready {
                turn: AgentTurn::Interrupted
            })
        );
        assert_eq!(
            adapter.observation("PiSessionEnd"),
            Some(Observation::SessionEnded)
        );
        assert!(adapter.adopts_session("PiAgentStart"));
        assert!(!adapter.adopts_session("agent_end"));
    }
}
