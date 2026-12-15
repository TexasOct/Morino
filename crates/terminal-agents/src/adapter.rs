//! Per-agent behavior behind the `PreparedAgent` facade.
//!
//! The caller supplies a terminal kind and a resume target; each implementation
//! owns its executable, version line, observation injection, event vocabulary
//! and resume syntax. No native CLI schema escapes this module.

use std::{ffi::OsString, path::Path};

use octarium_api::terminal_agents::TerminalAgentObservation as O;
use octarium_domain::workspace::TerminalAgentKind;
use serde_json::{Value, json};

mod claude_code;
mod codex;
mod kilo;
mod native_hooks;

pub(crate) const NO_RESUME: &str = "this terminal profile does not support Octarium-managed resume";
mod opencode;
mod pi;

use claude_code::ClaudeCode;
use codex::Codex;
use opencode::OpenCode;
use pi::Pi;

/// Resume a native CLI session. `Last` is the CLI's own "most recent" concept;
/// `Session` carries an opaque native identity observed by this adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalAgentResume {
    Last,
    Session(String),
}

impl TerminalAgentResume {
    pub fn session(id: impl Into<String>) -> Self {
        Self::Session(id.into())
    }
}

pub(crate) struct ProgramSpec {
    pub program: &'static str,
    pub env_override: &'static str,
}

pub(crate) struct LaunchContext<'a> {
    directory: &'a Path,
    socket: &'a Path,
    token: &'a str,
    helper: &'a Path,
    arguments: &'a mut Vec<OsString>,
    environment: &'a mut Vec<(OsString, OsString)>,
}

impl<'a> LaunchContext<'a> {
    pub(crate) fn new(
        directory: &'a Path,
        socket: &'a Path,
        token: &'a str,
        helper: &'a Path,
        arguments: &'a mut Vec<OsString>,
        environment: &'a mut Vec<(OsString, OsString)>,
    ) -> Self {
        Self {
            directory,
            socket,
            token,
            helper,
            arguments,
            environment,
        }
    }

    pub(crate) fn directory(&self) -> &Path {
        self.directory
    }

    pub(crate) fn socket(&self) -> &Path {
        self.socket
    }

    pub(crate) fn token(&self) -> &str {
        self.token
    }

    pub(crate) fn arguments(&mut self) -> &mut Vec<OsString> {
        self.arguments
    }

    pub(crate) fn environment(&mut self) -> &mut Vec<(OsString, OsString)> {
        self.environment
    }

    /// The helper is invoked by the native CLI through its shell hook command.
    pub(crate) fn hook_command(&self) -> String {
        format!(
            "{} --octarium-terminal-hook {} {}",
            quote(self.helper.as_os_str()),
            quote(self.socket.as_os_str()),
            quote(self.token.as_ref())
        )
    }

    pub(crate) fn product_hook_command(&self, format: &str) -> String {
        format!("{} {}", self.hook_command(), quote(format.as_ref()))
    }

    pub(crate) fn hook_map(&self, events: &[&str]) -> Value {
        let command = self.hook_command();
        let mut hooks = serde_json::Map::new();
        for event in events {
            hooks.insert(
                (*event).into(),
                json!([{ "hooks": [{ "type": "command", "command": command, "timeout": 2 }] }]),
            );
        }
        Value::Object(hooks)
    }
}

pub(crate) trait TerminalAgentAdapter: Send + Sync {
    fn program(&self) -> ProgramSpec;
    fn can_observe(&self) -> bool {
        true
    }
    fn can_restore(&self) -> bool {
        true
    }
    fn version_supported(&self, version: &str) -> bool;
    /// True when the CLI reports the Program Status Protocol (OSC 7501) for
    /// this version. Activity then comes from the program itself; the adapter
    /// keeps supplying identity, session names, resume locators and lifecycle.
    fn activity_from_program(&self, _version: &str) -> bool {
        false
    }
    /// Whether this CLI version requires Octarium to inject hook/extension
    /// flags on argv/env. Modern Codex (>= 0.174.0) reports native activity via
    /// OSC 7501; injecting deprecated `-c hooks.*` flags produces startup
    /// warnings and per-launch hook-trust prompts.
    fn inject_hooks(&self, _version: &str) -> bool {
        true
    }
    fn configure(&self, launch: &mut LaunchContext<'_>) -> Result<(), String>;
    fn resume_arguments(&self, target: &TerminalAgentResume) -> Result<Vec<OsString>, String>;
    fn configure_restore(
        &self,
        target: &str,
        arguments: &mut Vec<OsString>,
        _environment: &mut Vec<(OsString, OsString)>,
    ) -> Result<(), String> {
        arguments.extend(self.resume_arguments(&TerminalAgentResume::Session(target.into()))?);
        Ok(())
    }
    fn observation(&self, event: &str) -> Option<O>;
    fn validate_resume(
        &self,
        context: &crate::restore::Context,
        session: &crate::restore::NativeSession,
    ) -> Result<(), String>;
    fn resume_target(&self, session: &crate::restore::NativeSession) -> Result<String, String> {
        ensure_resume_id(&session.id)
    }
    fn complete_on_connect(&self) -> bool {
        false
    }
    fn adopts_session(&self, event: &str) -> bool;
    fn selects_session(&self, event: &str) -> bool {
        event == "SessionReady"
    }
    fn hook_session_name(&self, _frame: &crate::hooks::Frame) -> crate::names::Name {
        None
    }
    /// Capture explicit display-metadata authority once per launch. Native
    /// session evidence can supply a different source without guessing a home.
    fn configured_name_source(&self) -> Option<crate::names::Source> {
        None
    }
    fn session_name_source(
        &self,
        _transcript: Option<&Path>,
        configured: Option<&crate::names::Source>,
    ) -> Option<crate::names::Source> {
        configured.cloned()
    }
    fn current_session_name(
        &self,
        _source: &crate::names::Source,
        _session: &str,
    ) -> Option<crate::names::CurrentName> {
        None
    }
    fn session_name(
        &self,
        _bytes: &[u8],
        _session: &str,
        _cache: &mut crate::names::Cache,
    ) -> crate::names::Name {
        None
    }
}

pub(crate) fn adapter(kind: TerminalAgentKind) -> &'static dyn TerminalAgentAdapter {
    match kind {
        TerminalAgentKind::ClaudeCode => &ClaudeCode,
        TerminalAgentKind::OpenCode => &OpenCode,
        TerminalAgentKind::Codex => &Codex,
        TerminalAgentKind::Pi => &Pi,
        TerminalAgentKind::Antigravity => &native_hooks::Profile::Antigravity,
        TerminalAgentKind::Kilo => &kilo::Kilo,
        TerminalAgentKind::Cursor => &native_hooks::Profile::Cursor,
        TerminalAgentKind::Copilot => &native_hooks::Profile::Copilot,
        TerminalAgentKind::Droid => &native_hooks::Profile::Droid,
    }
}

fn ensure_resume_id(id: &str) -> Result<String, String> {
    if id.is_empty() || id.len() > 512 || id.chars().any(char::is_control) || id.starts_with('-') {
        return Err("native session id is empty, too long, or invalid".into());
    }
    Ok(id.to_string())
}

fn quote(value: &std::ffi::OsStr) -> String {
    format!("'{}'", value.to_string_lossy().replace('\'', "'\\''"))
}

#[cfg(test)]
pub(crate) fn resume(kind: TerminalAgentKind, target: &TerminalAgentResume) -> Vec<String> {
    adapter(kind)
        .resume_arguments(target)
        .unwrap()
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_capable_adapters_reject_invalid_session_ids() {
        let overlong = "x".repeat(513);
        for kind in [
            TerminalAgentKind::ClaudeCode,
            TerminalAgentKind::Codex,
            TerminalAgentKind::OpenCode,
            TerminalAgentKind::Pi,
            TerminalAgentKind::Kilo,
        ] {
            let adapter = adapter(kind);
            for id in ["", "bad\nid", "--continue", "--last", overlong.as_str()] {
                assert!(
                    adapter
                        .resume_arguments(&TerminalAgentResume::Session(id.into()))
                        .is_err(),
                    "{kind:?} accepted invalid session id {id:?}"
                );
            }
        }
    }
}
