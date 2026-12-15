//! Session-free SDK catalog boundary. Tests inject this reader at the controller.
use std::{path::Path, sync::Arc};

use serde::Deserialize;

use crate::pi::{
    history::saved::RecordedSelection,
    protocol::{AvailableModel, ModelIdentity, ThinkingLevel},
};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    pub model: ModelIdentity,
    pub levels: Vec<ThinkingLevel>,
    pub default_thinking: ThinkingLevel,
    pub is_virtual: bool,
    pub continuation_thinking: ThinkingLevel,
}

#[derive(Clone, Debug, Deserialize)]
pub struct OfflineSettings {
    pub models: Vec<AvailableModel>,
    pub capabilities: Vec<ModelCapabilities>,
    pub default: OfflineDefault,
}

#[derive(Clone, Debug, Deserialize)]
pub struct OfflineDefault {
    pub model: Option<ModelIdentity>,
    pub thinking: Option<ThinkingLevel>,
}

pub type OfflineReader = Arc<dyn Fn(&Path) -> Result<OfflineSettings, String> + Send + Sync>;

impl OfflineSettings {
    pub fn recorded_identity<'a>(
        capabilities: &[ModelCapabilities],
        recorded: Option<&'a RecordedSelection>,
    ) -> Option<&'a ModelIdentity> {
        recorded.and_then(|s| {
            s.preceding_model_change
                .as_ref()
                .filter(|marker| {
                    capabilities
                        .iter()
                        .any(|c| &c.model == *marker && c.is_virtual)
                })
                .or(s.model.as_ref())
        })
    }

    pub fn selection(
        models: &[AvailableModel],
        capabilities: &[ModelCapabilities],
        default: &OfflineDefault,
        recorded: Option<&RecordedSelection>,
        session: &str,
    ) -> crate::pi::protocol::SelectionSnapshot {
        let recorded_identity = Self::recorded_identity(capabilities, recorded);
        let identity = recorded_identity.or(default.model.as_ref());
        let model = models
            .iter()
            .find(|m| Some(&m.identity()) == identity)
            .cloned();
        let capability = model
            .as_ref()
            .and_then(|m| capabilities.iter().find(|c| c.model == m.identity()));
        crate::pi::protocol::SelectionSnapshot {
            session_id: session.to_owned(),
            model,
            thinking_level: recorded.and_then(|s| s.thinking.clone()).or_else(|| {
                if recorded.is_some_and(|s| s.has_messages) {
                    capability.map(|c| c.continuation_thinking.clone())
                } else if recorded_identity.is_some() {
                    capability.map(|c| c.default_thinking.clone())
                } else {
                    default.thinking.clone()
                }
            }),
            is_streaming: None,
            is_compacting: None,
            session_name: None,
            session_file: None,
        }
    }
}

pub fn read_settings(workspace: &Path) -> Result<OfflineSettings, String> {
    let output = run_helper(workspace, &[])?;
    serde_json::from_slice(&output).map_err(|e| format!("Invalid Pi SDK settings: {e}"))
}

pub(crate) fn normalize_saved(
    path: &Path,
    session: &str,
) -> Result<Vec<serde_json::Value>, String> {
    let output = run_helper(
        path.parent().unwrap_or(Path::new(".")),
        &[
            std::ffi::OsStr::new("--history"),
            path.as_os_str(),
            std::ffi::OsStr::new(session),
        ],
    )?;
    #[derive(Deserialize)]
    struct Entries {
        entries: Vec<serde_json::Value>,
    }
    serde_json::from_slice::<Entries>(&output)
        .map(|result| result.entries)
        .map_err(|e| e.to_string())
}

fn run_helper(workspace: &Path, arguments: &[&std::ffi::OsStr]) -> Result<Vec<u8>, String> {
    let mut command = crate::runtime::shared()?.helper_command();
    command
        .args([
            "--input-type=module",
            "--eval",
            crate::assets::OFFLINE_SETTINGS,
        ])
        .arg("--")
        .args(arguments)
        .current_dir(workspace);
    run_command(command)
}

/// Bounded one-shot Node execution shared by resolution and SDK reads.
pub(crate) fn run_command(mut command: std::process::Command) -> Result<Vec<u8>, String> {
    use std::{io::Read as _, process::Stdio};
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start Pi SDK reader: {e}"))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let read = |pipe: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.take(8 * 1024 * 1024)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        })
    };
    let out = read(Box::new(stdout));
    let err = read(Box::new(stderr));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(e) => e.to_string(),
                    _ => "Pi SDK helper timed out".into(),
                });
            }
        }
    };
    let output = out
        .join()
        .map_err(|_| "Pi SDK stdout reader failed")?
        .map_err(|e| e.to_string())?;
    let error = err
        .join()
        .map_err(|_| "Pi SDK stderr reader failed")?
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(String::from_utf8_lossy(&error).into_owned());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::OfflineSettings;
    use crate::pi::{history::saved::RecordedSelection, protocol::ThinkingLevel};

    #[test]
    fn installed_sdk_discovery_regressions() {
        use std::{
            io::Read as _,
            process::{Command, Stdio},
        };
        let mut child =
            Command::new(std::env::var_os("OCTARIUM_NODE_PATH").unwrap_or_else(|| "node".into()))
                .arg("--test")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/node/offline-settings.test.mjs"
                ))
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("could not start Node SDK discovery regression tests");
        // Keep draining after the diagnostic limit so verbose failures cannot block Node.
        let drain = |mut pipe: Box<dyn std::io::Read + Send>| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let mut buffer = [0; 8192];
                loop {
                    let count = pipe.read(&mut buffer).expect("could not read Node tests");
                    if count == 0 {
                        return bytes;
                    }
                    let retained = count.min((1024 * 1024_usize).saturating_sub(bytes.len()));
                    bytes.extend_from_slice(&buffer[..retained]);
                }
            })
        };
        let stdout = drain(Box::new(child.stdout.take().expect("piped stdout")));
        let stderr = drain(Box::new(child.stderr.take().expect("piped stderr")));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut timed_out = false;
        loop {
            if child
                .try_wait()
                .expect("could not poll Node tests")
                .is_some()
            {
                break;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                timed_out = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let status = child.wait().expect("could not collect Node tests");
        let stdout = stdout.join().expect("Node stdout reader failed");
        let stderr = stderr.join().expect("Node stderr reader failed");
        assert!(
            !timed_out && status.success(),
            "Node SDK discovery tests failed (timed out: {timed_out}): {}\n{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
    }

    #[test]
    fn saved_message_defaults_use_continuation_for_recorded_and_fallback_models() {
        let data: OfflineSettings = serde_json::from_value(json!({
            "models":[{"provider":"p","id":"a","name":"A","reasoning":true}],
            "capabilities":[{"model":{"provider":"p","modelId":"a"},"levels":["low","high"],
                "defaultThinking":"high","continuationThinking":"low","isVirtual":false}],
            "default":{"model":{"provider":"p","modelId":"a"},"thinking":"high"}
        }))
        .unwrap();
        for model in [None, Some(data.models[0].identity())] {
            for has_messages in [false, true] {
                for thinking in [None, Some(ThinkingLevel::Max)] {
                    let recorded = RecordedSelection {
                        model: model.clone(),
                        thinking: thinking.clone(),
                        has_messages,
                        ..Default::default()
                    };
                    let selected = OfflineSettings::selection(
                        &data.models,
                        &data.capabilities,
                        &data.default,
                        Some(&recorded),
                        "s",
                    );
                    assert_eq!(
                        selected.model.as_ref().unwrap().identity(),
                        data.models[0].identity()
                    );
                    assert_eq!(
                        selected.thinking_level,
                        thinking.or(Some(if has_messages {
                            ThinkingLevel::Low
                        } else {
                            ThinkingLevel::High
                        }))
                    );
                }
            }
        }
    }

    #[test]
    fn unavailable_registered_virtual_model_keeps_identity_without_forcing_fallback_thinking() {
        let data: OfflineSettings = serde_json::from_value(json!({
            "models":[{"provider":"physical","id":"answer","name":"Answer","reasoning":true}],
            "capabilities":[{"model":{"provider":"router","modelId":"auto"},
                "levels":["low"],"defaultThinking":"low","continuationThinking":"low","isVirtual":true}],
            "default":{"model":{"provider":"physical","modelId":"answer"},"thinking":"high"}
        })).unwrap();
        let mut recorded = RecordedSelection {
            model: Some(data.models[0].identity()),
            preceding_model_change: Some(data.capabilities[0].model.clone()),
            has_messages: true,
            ..Default::default()
        };
        assert_eq!(
            OfflineSettings::recorded_identity(&data.capabilities, Some(&recorded)),
            Some(&data.capabilities[0].model)
        );
        let select = |recorded: &RecordedSelection| {
            OfflineSettings::selection(
                &data.models,
                &data.capabilities,
                &data.default,
                Some(recorded),
                "s",
            )
        };
        let selected = select(&recorded);
        assert!(selected.model.is_none());
        assert!(selected.thinking_level.is_none());
        recorded.thinking = Some(ThinkingLevel::High);
        assert_eq!(select(&recorded).thinking_level, Some(ThinkingLevel::High));
    }
}
