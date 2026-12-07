//! Claude Code hook adapter.

use std::{ffi::OsString, fs};

use octarium_api::terminal_agents::{TerminalAgentObservation as O, TerminalAgentTurn};
use serde_json::{Value, json};

use super::{
    LaunchContext, ProgramSpec, TerminalAgentAdapter, TerminalAgentResume, ensure_resume_id,
};
use crate::version_at_least;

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
            env_override: "OCTARIUM_CLAUDE_BIN",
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

    fn validate_resume(
        &self,
        context: &crate::restore::Context,
        session: &crate::restore::NativeSession,
    ) -> Result<(), String> {
        context.transcript(session, |record| record.get("sessionId")?.as_str())
    }

    fn observation(&self, event: &str) -> Option<O> {
        match event {
            "UserPromptSubmit" | "PreToolUse" => Some(O::Working),
            "PermissionRequest" => Some(O::WaitingForPermission {
                request: String::new(),
            }),
            "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => Some(O::RequestResolved {
                request: String::new(),
            }),
            "Stop" => Some(O::StopAttempt),
            "SessionEnd" => Some(O::SessionEnded),
            "SessionReady" | "NotificationIdle" => Some(O::Idle),
            "StopFailure" => Some(O::Ready {
                turn: TerminalAgentTurn::Failed,
            }),
            _ => None,
        }
    }

    fn adopts_session(&self, event: &str) -> bool {
        matches!(event, "SessionStart" | "SessionReady" | "UserPromptSubmit")
    }

    fn hook_session_name(&self, frame: &crate::hooks::Frame) -> crate::names::Name {
        frame.name.clone()
    }

    fn session_name_source(
        &self,
        transcript: Option<&std::path::Path>,
        _configured: Option<&crate::names::Source>,
    ) -> Option<crate::names::Source> {
        transcript
            .filter(|path| path.is_absolute())
            .map(|path| crate::names::Source::index(path.to_owned()))
    }

    fn current_session_name(
        &self,
        source: &crate::names::Source,
        session: &str,
    ) -> Option<crate::names::CurrentName> {
        use std::{io::Read as _, os::unix::fs::OpenOptionsExt as _, path::Component};
        let path = source.index.as_deref()?;
        // Native Claude also writes a title-only sidecar, including when the
        // transcript has not been created yet. Never treat a session ID as a
        // path: it must be exactly one ordinary directory component.
        let mut components = std::path::Path::new(session).components();
        if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
            return None;
        }
        let sidecar = path.parent()?.join(session).join("custom-title.json");
        let file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(sidecar)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Some(crate::names::CurrentName {
                    explicit: None,
                    automatic: None,
                    use_index_automatic: true,
                });
            }
            Err(_) => return None,
        };
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || metadata.len() > 8192 {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(8193).read_to_end(&mut bytes).ok()?;
        if bytes.len() > 8192 {
            return None;
        }
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        let name = crate::names::clean(value.get("customTitle")?.as_str()?);
        Some(crate::names::CurrentName {
            explicit: Some(name),
            automatic: None,
            use_index_automatic: true,
        })
    }

    fn session_name(
        &self,
        bytes: &[u8],
        session: &str,
        cache: &mut crate::names::Cache,
    ) -> crate::names::Name {
        let mut custom = None;
        let mut automatic = None;
        let mut summary = None;
        let mut last_prompt = None;
        let mut first_prompt = None;
        for record in crate::names::records(bytes) {
            if record.get("sessionId").and_then(Value::as_str) != Some(session) {
                continue;
            }
            match record.get("type").and_then(Value::as_str) {
                Some("custom-title") => {
                    if let Some(value) = record.get("customTitle").and_then(Value::as_str) {
                        custom = Some(crate::names::clean(value));
                    }
                }
                Some("ai-title") => {
                    if let Some(value) = record.get("aiTitle").and_then(Value::as_str) {
                        automatic = Some(crate::names::clean(value));
                    }
                }
                Some("summary") => {
                    if let Some(value) = record.get("summary").and_then(Value::as_str) {
                        summary = Some(crate::names::clean(value));
                    }
                }
                Some("last-prompt") => {
                    if let Some(value) = record.get("lastPrompt").and_then(Value::as_str) {
                        last_prompt = Some(native_prompt_label(value));
                    }
                }
                Some("user") if first_prompt.is_none() => {
                    first_prompt = first_user_label(&record);
                }
                _ => {}
            }
        }
        // Match native session-list priority, not a generated summary:
        // custom title, AI title, stored summary, last-prompt checkpoint, first
        // meaningful user text. Explicit metadata always beats this fallback.
        cache.update_claude(custom, automatic, summary, last_prompt, first_prompt)
    }
}

fn native_prompt_label(text: &str) -> Option<String> {
    let text = text.replace(['\n', '\r'], " ");
    let text = text.trim();
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(200).collect();
    let label = if chars.next().is_some() {
        format!("{}…", prefix.trim_end())
    } else {
        prefix
    };
    crate::names::clean(&label)
}

fn first_user_label(record: &Value) -> Option<String> {
    if ["isMeta", "isCompactSummary", "isSidechain"]
        .iter()
        .any(|field| record.get(field).and_then(Value::as_bool) == Some(true))
    {
        return None;
    }
    let content = record.get("message")?.get("content")?;
    let texts: Vec<&str> = if let Some(text) = content.as_str() {
        vec![text]
    } else {
        let blocks = content.as_array()?;
        if blocks
            .iter()
            .any(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
        {
            return None;
        }
        blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect()
    };
    texts.into_iter().find_map(|text| {
        let text = text.trim();
        // Internal command/task wrappers are not ordinary user display text.
        // Prefer their persisted last-prompt label rather than parsing markup.
        if text.starts_with('<') || text.starts_with("[Request interrupted by user") {
            None
        } else {
            native_prompt_label(text)
        }
    })
}

#[cfg(test)]
mod tests {
    use octarium_api::terminal_agents::TerminalAgentKind;

    use super::*;
    use crate::adapter::{adapter, resume};

    #[test]
    fn unnamed_session_uses_native_display_fallbacks_without_overriding_titles() {
        let reader = adapter(TerminalAgentKind::ClaudeCode);
        let record = |value: Value| format!("{value}\n").into_bytes();
        let mut cache = crate::names::Cache::default();
        let bytes = [
            record(json!({"type":"user","sessionId":"s1","isMeta":true,"message":{"content":"Hidden metadata"}})),
            record(json!({"type":"user","sessionId":"other","message":{"content":"Foreign"}})),
            record(json!({"type":"user","sessionId":"s1","message":{"content":[{"type":"tool_result","content":"Tool result"}]}})),
            record(json!({"type":"user","sessionId":"s1","message":{"content":[{"type":"text","text":"Native default\nlabel"}]}})),
        ].concat();
        assert_eq!(
            reader.session_name(&bytes, "s1", &mut cache),
            Some(Some("Native default label".into()))
        );
        assert_eq!(reader.session_name(&record(json!({"type":"user","sessionId":"s1","message":{"content":"Not the first prompt"}})), "s1", &mut cache), None);
        assert_eq!(reader.session_name(&record(json!({"type":"last-prompt","sessionId":"s1","lastPrompt":"Native latest checkpoint"})), "s1", &mut cache), Some(Some("Native latest checkpoint".into())));
        assert_eq!(
            reader.session_name(
                &record(json!({"type":"summary","sessionId":"s1","summary":"Native summary"})),
                "s1",
                &mut cache
            ),
            Some(Some("Native summary".into()))
        );
        assert_eq!(
            reader.session_name(
                &record(json!({"type":"ai-title","sessionId":"s1","aiTitle":"Generated title"})),
                "s1",
                &mut cache
            ),
            Some(Some("Generated title".into()))
        );
        assert_eq!(
            reader.session_name(
                &record(
                    json!({"type":"custom-title","sessionId":"s1","customTitle":"Explicit title"})
                ),
                "s1",
                &mut cache
            ),
            Some(Some("Explicit title".into()))
        );
        assert_eq!(reader.session_name(&record(json!({"type":"summary","sessionId":"s1","summary":"New lower-priority summary"})), "s1", &mut cache), Some(Some("Explicit title".into())));
    }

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
    fn rejects_invalid_session_ids() {
        let adapter = adapter(TerminalAgentKind::ClaudeCode);
        for id in ["", "bad\nid", "--continue"] {
            assert!(
                adapter
                    .resume_arguments(&TerminalAgentResume::Session(id.into()))
                    .is_err()
            );
        }
    }

    #[test]
    fn maps_hook_lifecycle_without_treating_stop_as_ready() {
        let adapter = adapter(TerminalAgentKind::ClaudeCode);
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
        assert_eq!(
            adapter.observation("StopFailure"),
            Some(O::Ready {
                turn: TerminalAgentTurn::Failed
            })
        );
        assert_eq!(adapter.observation("SessionEnd"), Some(O::SessionEnded));
        assert!(adapter.adopts_session("SessionStart"));
        assert!(adapter.adopts_session("UserPromptSubmit"));
        assert!(!adapter.adopts_session("Stop"));
    }
}
