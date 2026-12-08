//! Opaque durable locators. Callers never interpret native IDs or CLI flags.
#[cfg(test)]
mod tests;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use octarium_api::terminal_agents::TerminalAgentObservation as O;
use octarium_domain::workspace::TerminalAgentKind;
use octarium_domain::workspace::TerminalAgentRestore;
use serde::{Deserialize, Serialize};

const STORAGE_ENV: &[&str] = &[
    "HOME",
    "CODEX_HOME",
    "CODEX_SQLITE_HOME",
    "OCTARIUM_CODEX_SESSION_INDEX",
    "OCTARIUM_CODEX_STATE_DB",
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
    pub(crate) fn wrap(&self, events: &mut [O]) {
        for event in events {
            if let O::ResumeLocator { locator } = event {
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
        identity: impl Fn(&serde_json::Value) -> Option<&str>,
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
            .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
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
        let value: serde_json::Value = serde_json::from_reader(output.take(64 * 1024))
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
