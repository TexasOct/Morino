//! Kilo uses the legacy TUI plugin API, not the OpenCode 2 observer API.
use std::{ffi::OsString, fs};

use octarium_api::terminal_agents::TerminalAgentObservation as Observation;
use serde_json::json;

use super::{
    LaunchContext, NO_RESUME, ProgramSpec, TerminalAgentAdapter, TerminalAgentResume,
    ensure_resume_id,
};
use crate::{
    restore::{Context, NativeSession},
    version_at_least,
};

pub(super) struct Kilo;

impl TerminalAgentAdapter for Kilo {
    fn program(&self) -> ProgramSpec {
        ProgramSpec {
            program: "kilo",
            env_override: "MORINO_KILO_BIN",
        }
    }

    fn can_restore(&self) -> bool {
        false
    }

    fn version_supported(&self, version: &str) -> bool {
        version_at_least(version, "", [7, 8, 40])
    }

    fn configure(&self, launch: &mut LaunchContext<'_>) -> Result<(), String> {
        // KILO_TUI_CONFIG is an explicit user override, not an extra layer.
        // Preserve it rather than shadowing an existing native configuration.
        let directory = launch.directory().to_path_buf();
        let entry = directory.join("tui.mjs");
        fs::write(&entry, include_str!("../../assets/kilo/tui.mjs")).map_err(|e| e.to_string())?;
        fs::write(directory.join("package.json"), r#"{"name":"octarium-terminal-observer","type":"module","exports":{"./tui":"./tui.mjs"}}"#).map_err(|e| e.to_string())?;
        let config = directory.join("tui.json");
        fs::write(
            &config,
            json!({"plugin":[format!("file://{}/", directory.display())]}).to_string(),
        )
        .map_err(|e| e.to_string())?;
        let socket = launch.socket().as_os_str().to_owned();
        let token = launch.token().to_owned();
        launch.environment().extend([
            ("KILO_TUI_CONFIG".into(), config.into_os_string()),
            ("KILO_NO_DAEMON".into(), "1".into()),
            ("MORINO_KILO_OBSERVER_SOCKET".into(), socket),
            ("MORINO_KILO_OBSERVER_TOKEN".into(), token.into()),
        ]);
        Ok(())
    }

    fn can_observe(&self) -> bool {
        std::env::var_os("KILO_TUI_CONFIG").is_none_or(|v| v.is_empty())
    }

    fn resume_arguments(&self, target: &TerminalAgentResume) -> Result<Vec<OsString>, String> {
        Ok(match target {
            TerminalAgentResume::Last => vec!["--continue".into()],
            TerminalAgentResume::Session(id) => {
                vec!["--session".into(), ensure_resume_id(id)?.into()]
            }
        })
    }

    fn observation(&self, _event: &str) -> Option<Observation> {
        None
    }
    fn adopts_session(&self, _event: &str) -> bool {
        false
    }

    fn validate_resume(&self, _context: &Context, _session: &NativeSession) -> Result<(), String> {
        Err(NO_RESUME.into())
    }
}
