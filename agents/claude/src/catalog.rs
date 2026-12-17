//! Public, read-only native session discovery and history hydration.
//!
//! Claude Code owns its transcripts; this catalog reads them without activating
//! a conversation. Model discovery performs one bounded handshake with the
//! installed CLI and never starts or resumes a session.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use octarium_agent_protocol::{
    AgentCatalog, AgentCatalogError, AgentKey, CapturedHistory, HistoryIndexLimits,
    HistoryOpenLimits, HistoryPageSource, ModelCatalog, NativeSessionIdentity, NativeSessionRef,
    SavedHistory, SavedOpening, SavedSession, SavedSessionBinding,
    catalog::{ExecutionSource, SavedSourceIdentity},
};
use octarium_domain::{
    SessionId,
    session::catalog::{RuntimeState, SessionSummary},
};

use crate::{ClaudeConfig, history, process, protocol, storage};

mod history_pages;

/// Native history and model discovery under one captured launch policy.
pub struct ClaudeCatalog(pub(crate) ClaudeConfig);

impl ClaudeCatalog {
    pub fn new(config: ClaudeConfig) -> Self {
        Self(config)
    }

    fn home(&self) -> Result<PathBuf, AgentCatalogError> {
        storage::home(&self.0).map_err(|detail| AgentCatalogError::Unavailable {
            reason: detail,
            hint: Some("Set CLAUDE_CONFIG_DIR or a native home for the adapter".into()),
        })
    }

    /// One bounded handshake with the installed CLI: no prompt, no thread, no
    /// resume. The process is reclaimed before this returns.
    fn probe_models(&self, workspace: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        let (_commands, receiver) = std::sync::mpsc::sync_channel(1);
        let home = self.home()?;
        let (child, stdin, pipes) = process::spawn::<()>(
            &self.0.executable,
            &[
                "--print".into(),
                "--input-format".into(),
                "stream-json".into(),
                "--output-format".into(),
                "stream-json".into(),
                "--verbose".into(),
            ],
            workspace,
            &home,
            receiver,
        )
        .map_err(|detail| AgentCatalogError::Unavailable {
            reason: detail,
            hint: None,
        })?;
        let mut owned = process::Owned::new(child, stdin, pipes);
        let frame = serde_json::to_string(&protocol::initialize_frame()).map_err(|error| {
            AgentCatalogError::Unavailable {
                reason: error.to_string(),
                hint: None,
            }
        })?;
        owned
            .write(&frame)
            .map_err(|error| AgentCatalogError::Unavailable {
                reason: error.to_string(),
                hint: None,
            })?;
        let deadline = Instant::now() + self.0.startup_timeout;
        let mut models = None;
        let mut init_permission_mode: Option<String> = None;
        let settings_id = "octarium-catalog-settings";
        let mut settings = serde_json::Value::Null;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok(line) = owned
                .lines
                .recv_timeout(remaining.min(Duration::from_secs(30)))
            else {
                break;
            };
            let Ok(raw) = protocol::decode_line(&line) else {
                continue;
            };
            if raw["type"] == "control_response"
                && raw["response"]["request_id"].as_str() == Some(protocol::INITIALIZE_ID)
            {
                if raw["response"]["subtype"] != "success" {
                    break;
                }
                let value = &raw["response"]["response"];
                init_permission_mode = value["current_permission_mode"]
                    .as_str()
                    .map(str::to_owned);
                models = Some(
                    value["models"]
                        .as_array()
                        .map(|models| {
                            models
                                .iter()
                                .filter_map(protocol::model_from_wire)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default(),
                );
                // Same bounded, turn-free subprocess. Older CLI versions may
                // omit this readback; their model list is still usable.
                if owned
                    .write(&protocol::settings_frame(settings_id).to_string())
                    .is_err()
                {
                    break;
                }
            } else if raw["type"] == "control_response"
                && raw["response"]["request_id"].as_str() == Some(settings_id)
                && models.is_some()
            {
                if raw["response"]["subtype"] == "success" {
                    settings = raw["response"]["response"].clone();
                }
                break;
            }
        }
        owned.close_input();
        let models = models.ok_or_else(|| AgentCatalogError::Unavailable {
            reason: "Claude Code did not publish a model catalog".into(),
            hint: None,
        })?;
        if let Some(mode) = init_permission_mode {
            match &mut settings {
                serde_json::Value::Object(map) => {
                    map.entry("current_permission_mode")
                        .or_insert_with(|| serde_json::Value::String(mode));
                }
                _ => {
                    settings = serde_json::json!({ "current_permission_mode": mode });
                }
            }
        }
        Ok(protocol::catalog_from_models(models, &settings))
    }
}

fn same_workspace(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn decode_identity(native: &NativeSessionRef) -> Result<NativeSessionIdentity, AgentCatalogError> {
    storage::decode(native).map_err(|detail| AgentCatalogError::Corrupt { detail })
}

impl AgentCatalog for ClaudeCatalog {
    fn validate_identity(&self, identity: &NativeSessionIdentity) -> Result<(), AgentCatalogError> {
        if decode_identity(&identity.locator)? != *identity {
            return Err(AgentCatalogError::Corrupt {
                detail: "native Claude Code identity or authority mismatch".into(),
            });
        }
        Ok(())
    }

    fn saved_identity(
        &self,
        saved: &SavedSession,
    ) -> Result<NativeSessionIdentity, AgentCatalogError> {
        let native = decode_identity(&saved.native)?;
        if native.session_id != saved.summary.id {
            return Err(AgentCatalogError::Corrupt {
                detail: "native Claude Code identity mismatch".into(),
            });
        }
        Ok(native)
    }

    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        // A routing hint only: Octarium never writes inside the agent's store.
        Ok(workspace.to_path_buf())
    }

    fn execution_source(
        &self,
        request: &octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<Option<ExecutionSource>, AgentCatalogError> {
        request
            .resume
            .as_ref()
            .map(|locator| {
                let native = decode_identity(locator)?;
                if native.session_id != request.session {
                    return Err(AgentCatalogError::Corrupt {
                        detail: "native Claude Code identity mismatch".into(),
                    });
                }
                Ok(ExecutionSource::Opaque {
                    namespace: storage::NAMESPACE.into(),
                    key: native.session_id.0,
                })
            })
            .transpose()
    }

    fn native_ref(&self, _workspace: &Path, path: &Path) -> Option<NativeSessionRef> {
        let home = self.home().ok()?;
        let relative = path.strip_prefix(home.join("projects")).ok()?;
        if relative.components().count() != 2 {
            return None;
        }
        let session = path.file_stem()?.to_str()?;
        storage::identity(&home, session)
            .ok()
            .map(|identity| identity.locator)
    }

    fn saved_sessions(
        &self,
        workspace: &Path,
        _storage_root: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        let home = self.home()?;
        let directory = storage::sessions_directory(&home, workspace);
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(AgentCatalogError::Io {
                    detail: error.to_string(),
                });
            }
        };
        let mut saved = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| AgentCatalogError::Io {
                detail: error.to_string(),
            })?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(session) = path.file_stem().and_then(|value| value.to_str()) else {
                continue;
            };
            let native = match storage::identity(&home, session) {
                Ok(native) => native,
                Err(_) => continue,
            };
            let facts = match history::facts(&path, 256 * 1024) {
                Ok(facts) => facts,
                Err(_) => continue,
            };
            // A project directory is a native routing hint; the transcript's own
            // recorded workspace is the fact this listing is scoped by. The agent
            // records its resolved directory, so the comparison resolves both.
            if facts
                .recorded_workspace
                .as_ref()
                .is_some_and(|recorded| !same_workspace(recorded, workspace))
            {
                continue;
            }
            saved.push(SavedSession {
                summary: SessionSummary {
                    id: native.session_id.clone(),
                    session_file: Some(path),
                    workspace_root: workspace.to_path_buf(),
                    name: None,
                    name_display: None,
                    first_message: facts.first_message.map(Arc::from),
                    last_activity: facts.last_activity,
                    runtime_state: RuntimeState::Dormant,
                    unread_activity: false,
                },
                native: native.locator.clone(),
                binding: Some(SavedSessionBinding {
                    agent: AgentKey::new(crate::KEY),
                    native,
                }),
            });
            if saved.len() >= 4096 {
                break;
            }
        }
        saved.sort_by_key(|session| std::cmp::Reverse(session.summary.last_activity));
        Ok(saved)
    }

    fn open_saved(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        let identity = decode_identity(native)?;
        if identity.session_id != *expected {
            return Err(AgentCatalogError::Corrupt {
                detail: "native Claude Code identity mismatch".into(),
            });
        }
        let path = storage::identity_path(&identity, workspace)
            .map_err(|detail| AgentCatalogError::Corrupt { detail })?;
        let batch = history::read_batch(&path, None)?;
        let selection = history::recorded_selection(&batch);
        Ok(SavedOpening {
            session: expected.clone(),
            native: native.clone(),
            binding: Some(SavedSessionBinding {
                agent: AgentKey::new(crate::KEY),
                native: identity,
            }),
            history: SavedHistory {
                batch,
                selection,
                observation: Box::default(),
            },
        })
    }

    fn read_captured(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        let identity = decode_identity(native)?;
        if identity.session_id != *expected {
            return Err(AgentCatalogError::Corrupt {
                detail: "native Claude Code identity mismatch".into(),
            });
        }
        let batch = history::decode(bytes, None)?;
        let recorded_workspace =
            history::recorded_workspace(bytes).unwrap_or_else(|| workspace.to_path_buf());
        Ok(CapturedHistory {
            recorded_workspace,
            format_version: 1,
            history: SavedHistory {
                selection: history::recorded_selection(&batch),
                batch,
                observation: Box::default(),
            },
        })
    }

    fn validate_captured(
        &self,
        _workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
    ) -> Result<octarium_agent_protocol::CapturedHistorySource, AgentCatalogError> {
        let identity = decode_identity(native)?;
        if identity.session_id != *expected {
            return Err(AgentCatalogError::Corrupt {
                detail: "native Claude Code identity mismatch".into(),
            });
        }
        let source = history::source_identity(bytes).ok_or_else(|| AgentCatalogError::Corrupt {
            detail: "captured source is not a Claude Code transcript".into(),
        })?;
        if source.session != expected.0 {
            return Err(AgentCatalogError::Corrupt {
                detail: "captured transcript belongs to another native session".into(),
            });
        }
        Ok(octarium_agent_protocol::CapturedHistorySource {
            recorded_workspace: source.workspace,
            format_version: 1,
        })
    }

    fn source_identity(&self, prefix: &[u8]) -> Result<SavedSourceIdentity, AgentCatalogError> {
        let source =
            history::source_identity(prefix).ok_or_else(|| AgentCatalogError::Corrupt {
                detail: "captured source is not a Claude Code transcript".into(),
            })?;
        Ok(SavedSourceIdentity {
            session: SessionId::new(source.session),
            workspace: source.workspace,
            format_version: Some(1),
        })
    }

    fn open_history_pages(
        &self,
        workspace: &Path,
        identity: &NativeSessionIdentity,
        limits: HistoryOpenLimits,
    ) -> Result<Box<dyn HistoryPageSource>, octarium_agent_protocol::HistoryPageError> {
        let path = storage::identity_path(identity, workspace).map_err(|detail| {
            octarium_agent_protocol::HistoryPageError::Catalog(AgentCatalogError::Corrupt {
                detail,
            })
        })?;
        history_pages::open(&path, limits)
    }

    fn supports_history_index(&self) -> bool {
        false
    }

    fn open_history_index(
        &self,
        _workspace: &Path,
        _identity: &NativeSessionIdentity,
        _limits: HistoryIndexLimits,
    ) -> Result<Box<dyn HistoryPageSource>, octarium_agent_protocol::HistoryPageError> {
        Err(AgentCatalogError::Unsupported.into())
    }

    fn model_catalog(&self, workspace: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        self.probe_models(workspace)
    }
}
