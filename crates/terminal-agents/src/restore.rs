//! Opaque durable locators. Callers never interpret native IDs or CLI flags.
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use octarium_api::terminal_agents::TerminalAgentObservation as Observation;
use octarium_domain::workspace::{TerminalAgentKind, TerminalAgentRestore};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const STORAGE_ENV: &[&str] = &[
    "HOME",
    "CODEX_HOME",
    "CODEX_SQLITE_HOME",
    "MORINO_CODEX_SESSION_INDEX",
    "MORINO_CODEX_STATE_DB",
    "CLAUDE_CONFIG_DIR",
    "PI_CODING_AGENT_DIR",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
];
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Context {
    version: u32,
    kind: TerminalAgentKind,
    executable: PathBuf,
    root: PathBuf,
    environment: BTreeMap<String, String>,
    storage_paths: BTreeMap<String, PathBuf>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Locator {
    context: Context,
    session: NativeSession,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeSession {
    pub id: String,
    pub file: Option<PathBuf>,
}
impl Context {
    pub(crate) fn capture(
        kind: TerminalAgentKind,
        executable: &Path,
        root: &Path,
    ) -> Result<Self, String> {
        let root = fs::canonicalize(root).map_err(|e| e.to_string())?;
        let environment = storage_environment()?;
        let storage_paths = storage_paths(&environment, &root)?;
        Ok(Self {
            version: 1,
            kind,
            executable: fs::canonicalize(executable).map_err(|e| e.to_string())?,
            root,
            environment,
            storage_paths,
        })
    }
    pub(crate) fn wrap(&self, events: &mut [Observation]) {
        for event in events {
            if let Observation::ResumeLocator { locator } = event {
                *locator = locator
                    .take()
                    .and_then(|raw| serde_json::from_str::<NativeSession>(&raw).ok())
                    .and_then(|session| {
                        serde_json::to_string(&Locator {
                            context: self.clone(),
                            session,
                        })
                        .ok()
                    })
                    .filter(|raw| raw.len() <= 8192);
            }
        }
    }
}
fn storage_environment() -> Result<BTreeMap<String, String>, String> {
    STORAGE_ENV
        .iter()
        .filter_map(|key| {
            std::env::var_os(key).map(|value| {
                value
                    .into_string()
                    .map(|value| ((*key).into(), value))
                    .map_err(|_| format!("terminal agent storage variable {key} is not UTF-8"))
            })
        })
        .collect()
}

fn storage_paths(
    environment: &BTreeMap<String, String>,
    root: &Path,
) -> Result<BTreeMap<String, PathBuf>, String> {
    environment
        .iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .map(|(key, value)| {
            let path = PathBuf::from(value);
            let path = if path.is_absolute() {
                path
            } else {
                root.join(path)
            };
            let mut ancestor = path.as_path();
            let mut suffix = Vec::new();
            while !ancestor.exists() {
                suffix.push(
                    ancestor
                        .file_name()
                        .ok_or("invalid terminal agent storage path")?
                        .to_owned(),
                );
                ancestor = ancestor
                    .parent()
                    .ok_or("invalid terminal agent storage path")?;
            }
            let mut physical = fs::canonicalize(ancestor).map_err(|e| e.to_string())?;
            for component in suffix.into_iter().rev() {
                physical.push(component);
            }
            Ok((key.clone(), physical))
        })
        .collect()
}

pub(crate) fn native(id: &str, file: Option<&Path>) -> Option<String> {
    if id.is_empty()
        || id.len() > 512
        || id.starts_with('-')
        || id.chars().any(char::is_control)
        || file.is_some_and(|p| !p.is_absolute() || p.as_os_str().len() > 4096)
    {
        return None;
    }
    serde_json::to_string(&NativeSession {
        id: id.into(),
        file: file.map(Path::to_path_buf),
    })
    .ok()
}

pub(crate) fn decode(
    restore: &TerminalAgentRestore,
    root: &Path,
) -> Result<(Context, NativeSession), String> {
    let kind = restore
        .kind()
        .ok_or("unsupported terminal agent restore version or kind")?;
    let raw = restore
        .locator()
        .ok_or("terminal agent has no saved native session; refusing to start a new session")?;
    let locator: Locator =
        serde_json::from_str(raw).map_err(|_| "invalid terminal agent resume locator")?;
    let context = locator.context;
    if context.version != 1
        || context.kind != kind
        || !context.executable.is_absolute()
        || !context.executable.is_file()
        || fs::canonicalize(root).map_err(|e| e.to_string())? != context.root
        || context
            .environment
            .keys()
            .any(|key| !STORAGE_ENV.contains(&key.as_str()))
        || native(&locator.session.id, locator.session.file.as_deref()).is_none()
    {
        return Err("terminal agent resume authority no longer matches this workspace".into());
    }
    Ok((context, locator.session))
}
impl Context {
    pub(crate) fn executable(&self) -> &Path {
        &self.executable
    }
    pub(crate) fn environment(&self) -> Vec<(OsString, OsString)> {
        self.environment
            .iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect()
    }
    pub(crate) fn validate_environment(&self) -> Result<(), String> {
        let current = storage_environment()?;
        if current != self.environment || storage_paths(&current, &self.root)? != self.storage_paths
        {
            return Err(
                "terminal agent storage environment changed; refusing to resume in another profile"
                    .into(),
            );
        }
        Ok(())
    }
    pub(crate) fn preflight(&self, session: &NativeSession) -> Result<(), String> {
        crate::adapter::adapter(self.kind).validate_resume(self, session)
    }
    pub(crate) fn transcript(
        &self,
        session: &NativeSession,
        identity: impl Fn(&Value) -> Option<&str>,
    ) -> Result<(), String> {
        let file = session
            .file
            .as_ref()
            .ok_or("native session has no saved transcript locator")?;
        use std::os::unix::fs::OpenOptionsExt;
        let input = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(file)
            .map_err(|_| "saved native session no longer exists or is not a regular file")?;
        if !file.is_absolute() || !input.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("saved native session is not a regular file".into());
        }
        let mut bytes = Vec::new();
        input
            .take(256 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let found = bytes
            .split(|b| *b == b'\n')
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .any(|v| identity(&v) == Some(session.id.as_str()));
        if !found {
            return Err("saved native session identity does not match its transcript".into());
        }
        Ok(())
    }
    pub(crate) fn opencode_exists(&self, id: &str) -> Result<(), String> {
        let output = tempfile::tempfile().map_err(|e| e.to_string())?;
        let mut command = Command::new(&self.executable);
        command
            .current_dir(&self.root)
            .args([
                "--standalone",
                "api",
                "session.get",
                "--param",
                &format!("sessionID={id}"),
            ])
            .stdin(Stdio::null())
            .stdout(output.try_clone().map_err(|e| e.to_string())?)
            .stderr(Stdio::null());
        for key in STORAGE_ENV {
            command.env_remove(key);
        }
        command.envs(&self.environment);
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("native session existence check failed or timed out".into());
                }
            }
        };
        use std::io::{Seek, SeekFrom};
        let mut output = output;
        output.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let value: Value = serde_json::from_reader(output.take(64 * 1024))
            .map_err(|_| "invalid native session existence response")?;
        if status.success()
            && value
                .get("data")
                .and_then(|data| data.get("id"))
                .and_then(|v| v.as_str())
                == Some(id)
        {
            Ok(())
        } else {
            Err("saved OpenCode session no longer exists; refusing to create it".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn fixture(kind: TerminalAgentKind) -> (tempfile::TempDir, Context, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let program = root.join("agent");
        fs::write(&program, "#!/bin/sh\nprintf '%s\\n' '{}'\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let context = Context::capture(kind, &program, &root).unwrap();
        (dir, context, root)
    }

    #[test]
    fn opaque_restore_binds_kind_workspace_executable_and_environment() {
        let (_dir, context, root) = fixture(TerminalAgentKind::Pi);
        let mut events = vec![Observation::ResumeLocator {
            locator: native("session-one", Some(&root.join("s.jsonl"))),
        }];
        context.wrap(&mut events);
        let Observation::ResumeLocator { locator: Some(raw) } = &events[0] else {
            panic!()
        };
        let restore =
            TerminalAgentRestore::new(TerminalAgentKind::Pi).with_locator(Some(raw.clone()));
        let (captured, session) = decode(&restore, &root).unwrap();
        assert_eq!(session.id, "session-one");
        captured.validate_environment().unwrap();
        let mut changed = captured.clone();
        changed
            .environment
            .insert("CODEX_HOME".into(), "/different".into());
        assert!(changed.validate_environment().is_err());
        assert!(decode(&restore, &root.join("missing")).is_err());
        assert!(
            decode(
                &TerminalAgentRestore::new(TerminalAgentKind::Codex)
                    .with_locator(Some(raw.clone())),
                &root
            )
            .is_err()
        );
        assert!(decode(&TerminalAgentRestore::new(TerminalAgentKind::Pi), &root).is_err());
        assert!(native("--last", None).is_none());
        assert!(native("id", Some(Path::new("relative"))).is_none());
    }

    #[test]
    fn transcript_preflight_requires_the_exact_native_header_and_existing_file() {
        for (kind, header) in [
            (
                TerminalAgentKind::Pi,
                serde_json::json!({"type":"session","id":"same"}),
            ),
            (
                TerminalAgentKind::Codex,
                serde_json::json!({"type":"session_meta","payload":{"id":"same"}}),
            ),
            (
                TerminalAgentKind::ClaudeCode,
                serde_json::json!({"type":"user","sessionId":"same"}),
            ),
        ] {
            let (_dir, context, root) = fixture(kind);
            let file = root.join("session.jsonl");
            let session = NativeSession {
                id: "same".into(),
                file: Some(file.clone()),
            };
            assert!(context.preflight(&session).is_err());
            fs::write(&file, format!("{header}\n")).unwrap();
            context.preflight(&session).unwrap();
            assert!(
                context
                    .preflight(&NativeSession {
                        id: "foreign".into(),
                        file: Some(file.clone())
                    })
                    .is_err()
            );
            fs::write(&file, "{\"type\":\"message\",\"id\":\"same\"}\n").unwrap();
            assert!(context.preflight(&session).is_err());
        }
    }

    #[test]
    fn opencode_preflight_never_treats_missing_session_as_create_permission() {
        let (_dir, context, root) = fixture(TerminalAgentKind::OpenCode);
        let script = "#!/bin/sh\n[ \"$1\" = --standalone ] && [ \"$2\" = api ] && [ \"$3\" = session.get ] && [ \"$4\" = --param ] || exit 2\nprintf '%s\\n' '{\"data\":{\"id\":\"ses-one\"}}'\n";
        fs::write(context.executable(), script).unwrap();
        context
            .preflight(&NativeSession {
                id: "ses-one".into(),
                file: None,
            })
            .unwrap();
        assert!(
            context
                .preflight(&NativeSession {
                    id: "missing".into(),
                    file: None
                })
                .is_err()
        );
        fs::write(
            context.executable(),
            "#!/bin/sh\nprintf '%s\\n' '{\"data\":{\"id\":\"ses-one\"}}'\nexit 1\n",
        )
        .unwrap();
        assert!(
            context
                .preflight(&NativeSession {
                    id: "ses-one".into(),
                    file: None
                })
                .is_err()
        );
        assert!(!root.join("created-session").exists());
    }
}
