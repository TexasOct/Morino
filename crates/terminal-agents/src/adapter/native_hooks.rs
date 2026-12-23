//! Invocation-scoped observation via native TUI status and hook interfaces.
use std::{ffi::OsString, fs, io::ErrorKind, path::Path};

use octarium_api::terminal_agents::TerminalAgentObservation as Observation;
use serde_json::{Value, json};

use super::{LaunchContext, NO_RESUME, ProgramSpec, TerminalAgentAdapter, TerminalAgentResume};
use crate::{
    restore::{Context, NativeSession},
    version_at_least,
};

#[derive(Clone, Copy)]
pub(super) enum Profile {
    Antigravity,
    Cursor,
    Copilot,
    Droid,
}

impl TerminalAgentAdapter for Profile {
    fn program(&self) -> ProgramSpec {
        let (program, env_override) = match self {
            Self::Antigravity => ("agy", "MORINO_AGY_BIN"),
            Self::Cursor => ("cursor-agent", "MORINO_CURSOR_BIN"),
            Self::Copilot => ("copilot", "MORINO_COPILOT_BIN"),
            Self::Droid => ("droid", "MORINO_DROID_BIN"),
        };
        ProgramSpec {
            program,
            env_override,
        }
    }

    fn can_observe(&self) -> bool {
        match self {
            Self::Antigravity => std::env::var_os("HOME")
                .is_some_and(|home| agy_default_status_line(Path::new(&home))),
            Self::Copilot | Self::Cursor | Self::Droid => true,
        }
    }

    fn can_restore(&self) -> bool {
        false
    }

    fn version_supported(&self, version: &str) -> bool {
        match self {
            Self::Antigravity => version_at_least(version, "", [1, 5, 22]),
            Self::Copilot => version_at_least(
                version.lines().next().unwrap_or("").trim_end_matches('.'),
                "GitHub Copilot CLI ",
                [1, 0, 119],
            ),
            Self::Cursor => {
                version_at_least(version.split('-').next().unwrap_or(""), "", [2026, 12, 2])
            }
            Self::Droid => version_at_least(version, "", [1, 25, 0]),
        }
    }

    fn activity_from_program(&self, version: &str) -> bool {
        match self {
            // Verified against GitHub Copilot CLI 1.0.121: idle, working, done.
            Self::Copilot => version_at_least(
                version.lines().next().unwrap_or("").trim_end_matches('.'),
                "GitHub Copilot CLI ",
                [1, 0, 121],
            ),
            // Antigravity 1.5.24 reports blocked and idle; its working report
            // is still unverified, so native activity stays authoritative.
            Self::Antigravity | Self::Cursor | Self::Droid => false,
        }
    }

    fn configure(&self, launch: &mut LaunchContext<'_>) -> Result<(), String> {
        let directory = launch.directory().to_owned();
        match self {
            Self::Antigravity => {
                let settings = directory.join("status.json");
                let command = launch.product_hook_command("antigravity-status");
                write_json(
                    &settings,
                    json!({"statusLine":{
                        "type":"command", "command": command, "stack_with_default":true
                    }}),
                )?;
                launch
                    .arguments()
                    .extend(["--settings".into(), settings.into_os_string()]);
            }
            Self::Copilot => {
                write_json(
                    &directory.join("plugin.json"),
                    json!({"name":"octarium-terminal-observer","version":"1.0.0"}),
                )?;
                let hooks: serde_json::Map<_, _> = [
                    "sessionStart",
                    "userPromptSubmitted",
                    "agentStop",
                    "sessionEnd",
                ]
                .into_iter()
                .map(|event| {
                    // Legacy Copilot payloads omit the event name.
                    let command = launch.product_hook_command(&format!("copilot:{event}"));
                    (event.into(), json!([{"bash":command,"timeoutSec":2}]))
                })
                .collect();
                write_json(
                    &directory.join("hooks.json"),
                    json!({"version":1,"hooks":hooks}),
                )?;
                launch
                    .arguments()
                    .extend(["--plugin-dir".into(), directory.into_os_string()]);
            }
            Self::Cursor => configure_cursor(launch)?,
            Self::Droid => configure_droid(launch)?,
        }
        Ok(())
    }

    fn resume_arguments(&self, _target: &TerminalAgentResume) -> Result<Vec<OsString>, String> {
        Err(NO_RESUME.into())
    }

    fn observation(&self, event: &str) -> Option<Observation> {
        match event {
            "NativeWorking" => Some(Observation::Working),
            "NativeStop" => Some(Observation::StopAttempt),
            "NativeInterrupted" => Some(Observation::Interrupted),
            _ => None,
        }
    }

    fn adopts_session(&self, event: &str) -> bool {
        !matches!(self, Self::Antigravity) && event == "NativeStart"
    }

    fn selects_session(&self, event: &str) -> bool {
        self.adopts_session(event)
    }

    fn validate_resume(&self, _context: &Context, _session: &NativeSession) -> Result<(), String> {
        Err(NO_RESUME.into())
    }
}

fn configure_cursor(launch: &mut LaunchContext<'_>) -> Result<(), String> {
    let directory = launch.directory().to_owned();
    let manifest = directory.join(".cursor-plugin");
    let hooks_dir = directory.join("hooks");
    fs::create_dir_all(&manifest).map_err(|err| err.to_string())?;
    fs::create_dir_all(&hooks_dir).map_err(|err| err.to_string())?;
    write_json(
        &manifest.join("plugin.json"),
        json!({"name":"octarium-terminal-observer","version":"1.0.0"}),
    )?;
    let hooks: serde_json::Map<_, _> = ["sessionStart", "beforeSubmitPrompt", "stop", "sessionEnd"]
        .into_iter()
        .map(|event| {
            let command = launch.product_hook_command(&format!("cursor:{event}"));
            (
                event.into(),
                json!([{"command":command,"timeout":2,"failClosed":false}]),
            )
        })
        .collect();
    write_json(
        &hooks_dir.join("hooks.json"),
        json!({"version":1,"hooks":hooks}),
    )?;
    launch
        .arguments()
        .extend(["--plugin-dir".into(), directory.into_os_string()]);
    Ok(())
}

fn configure_droid(launch: &mut LaunchContext<'_>) -> Result<(), String> {
    let settings = launch.directory().join("hooks-settings.json");
    let hooks: serde_json::Map<_, _> = [
        "SessionStart",
        "UserPromptSubmit",
        "Stop",
        "SessionEnd",
        "Notification",
    ]
    .into_iter()
    .map(|event| {
        let command = launch.product_hook_command(&format!("droid:{event}"));
        let mut group = json!({"hooks":[{"type":"command","command":command,"timeout":2}]});
        if event == "Notification" {
            group["matcher"] = json!("idle_prompt");
        }
        (event.into(), json!([group]))
    })
    .collect();
    write_json(&settings, json!({"hooks":hooks}))?;
    launch
        .arguments()
        .extend(["--settings".into(), settings.into_os_string()]);
    Ok(())
}

fn write_json(path: &Path, value: Value) -> Result<(), String> {
    fs::write(path, value.to_string()).map_err(|err| err.to_string())
}

fn agy_default_status_line(home: &Path) -> bool {
    use std::{io::Read as _, os::unix::fs::OpenOptionsExt as _};
    if !home.is_absolute() {
        return false;
    }
    match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(home.join(".gemini/antigravity-cli/settings.json"))
    {
        Ok(file)
            if file
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= 256 * 1024) =>
        {
            serde_json::from_reader::<_, serde_json::Map<String, Value>>(file.take(256 * 1024))
                .is_ok_and(|settings| !settings.contains_key("statusLine"))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::Value;

    use super::*;
    use crate::PreparedAgent;

    #[test]
    fn cursor_and_droid_prepare_only_launch_scoped_hook_configuration() {
        use std::os::unix::fs::PermissionsExt as _;

        use octarium_domain::workspace::TerminalAgentKind;

        for (kind, version) in [
            (TerminalAgentKind::Cursor, "2026.12.02-5c6ebdc"),
            (TerminalAgentKind::Droid, "1.25.0"),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let executable = directory.path().join("native-cli");
            fs::write(
                &executable,
                format!("#!/bin/sh\nprintf '%s\\n' '{version}'\n"),
            )
            .unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let prepared =
                PreparedAgent::prepare_program(kind, executable, Path::new("/fixture/helper"))
                    .unwrap();
            assert!(prepared.supported());
            assert!(prepared.environment().is_empty());
            let [flag, location] = prepared.arguments() else {
                panic!("expected one scoped configuration argument")
            };
            let path = PathBuf::from(location);
            let read_json =
                |path: &Path| serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap();
            if kind == TerminalAgentKind::Cursor {
                assert_eq!(flag, "--plugin-dir");
                let manifest = read_json(&path.join(".cursor-plugin/plugin.json"));
                assert_eq!(manifest["name"], "octarium-terminal-observer");
                let config = read_json(&path.join("hooks/hooks.json"));
                let command = &config["hooks"]["beforeSubmitPrompt"][0];
                assert_eq!(command["failClosed"], false);
                assert!(
                    command["command"]
                        .as_str()
                        .unwrap()
                        .ends_with(" 'cursor:beforeSubmitPrompt'")
                );
            } else {
                assert_eq!(flag, "--settings");
                let config = read_json(&path);
                assert_eq!(config.as_object().unwrap().len(), 1);
                let group = &config["hooks"]["Notification"][0];
                assert_eq!(group["matcher"], "idle_prompt");
                assert!(
                    group["hooks"][0]["command"]
                        .as_str()
                        .unwrap()
                        .ends_with(" 'droid:Notification'")
                );
            }
            drop(prepared);
            assert!(!path.exists());
        }
    }

    #[test]
    fn custom_disabled_or_invalid_agy_settings_prevent_injection() {
        let home = tempfile::tempdir().unwrap();
        assert!(agy_default_status_line(home.path()));
        let dir = home.path().join(".gemini/antigravity-cli");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        fs::write(&path, "{}").unwrap();
        assert!(agy_default_status_line(home.path()));
        for config in [
            "{",
            r#"{"statusLine":{"enabled":false}}"#,
            r#"{"statusLine":{"command":"custom"}}"#,
        ] {
            fs::write(&path, config).unwrap();
            assert!(!agy_default_status_line(home.path()));
        }
    }
}
