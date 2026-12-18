//! Public, read-only native thread discovery and history hydration.
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use octarium_agent_protocol::{
    AgentCatalog, AgentCatalogError, ModelCatalog, NativeSessionIdentity, NativeSessionRef,
    RecordedSelection, SavedHistory, SavedOpening, SavedSession, catalog::ExecutionSource,
};
use octarium_domain::{RuntimeState, SessionId, SessionSummary};
use serde_json::{Value, json};

use crate::{protocol::Projection, runtime::CatalogConnection, storage};

mod history_pages;

/// Native history and model discovery under one captured launch policy.
pub struct CodexCatalog(pub(crate) crate::CodexConfig);
impl CodexCatalog {
    pub fn new(config: crate::CodexConfig) -> Self {
        Self(config)
    }
}
fn corrupt(error: impl ToString) -> AgentCatalogError {
    AgentCatalogError::Corrupt {
        detail: error.to_string(),
    }
}
fn unavailable(error: impl ToString) -> AgentCatalogError {
    AgentCatalogError::Unavailable {
        reason: error.to_string(),
        hint: None,
    }
}
fn validate_thread(
    thread: &Value,
    workspace: &Path,
    expected: Option<&SessionId>,
) -> Result<(), AgentCatalogError> {
    let id =
        crate::protocol::token(&thread["id"]).ok_or_else(|| corrupt("missing native thread ID"))?;
    if expected.is_some_and(|expected| expected.0 != id)
        || thread["ephemeral"].as_bool() != Some(false)
        || thread["cwd"]
            .as_str()
            .and_then(|cwd| std::fs::canonicalize(cwd).ok())
            != Some(std::fs::canonicalize(workspace).map_err(corrupt)?)
    {
        return Err(corrupt(
            "native Codex thread identity or workspace mismatch",
        ));
    }
    Ok(())
}
/// Bound every native page, total page count, and cursor independently.
fn pages(
    connection: &mut CatalogConnection,
    method: &'static str,
    mut params: Value,
    mut admit: impl FnMut(&Value) -> Result<(), AgentCatalogError>,
) -> Result<(), AgentCatalogError> {
    let mut cursors = HashSet::new();
    for _ in 0..100 {
        let result = connection
            .request(method, params.clone())
            .map_err(unavailable)?;
        let data = result["data"]
            .as_array()
            .filter(|data| data.len() <= 100)
            .ok_or_else(|| corrupt("invalid native Codex page"))?;
        for row in data {
            admit(row)?;
        }
        match result.get("nextCursor") {
            None | Some(Value::Null) => return Ok(()),
            Some(Value::String(cursor))
                if !cursor.is_empty() && cursor.len() <= 8192 && cursors.insert(cursor.clone()) =>
            {
                params["cursor"] = json!(cursor)
            }
            _ => return Err(corrupt("invalid or repeated native Codex cursor")),
        }
    }
    Err(corrupt("native Codex pagination exceeds bound"))
}
fn history(
    connection: &mut CatalogConnection,
    workspace: &Path,
    expected: &SessionId,
) -> Result<SavedHistory, AgentCatalogError> {
    let read = connection
        .request(
            "thread/read",
            json!({"threadId":expected.0,"includeTurns":false}),
        )
        .map_err(unavailable)?;
    let thread = &read["thread"];
    validate_thread(thread, workspace, Some(expected))?;
    let mut projection = Projection::from_saved_thread(thread).map_err(corrupt)?;
    pages(
        connection,
        "thread/turns/list",
        json!({"threadId":expected.0,"sortDirection":"asc","itemsView":"notLoaded","limit":100}),
        |turn| projection.hydrate_terminal_turn(turn).map_err(corrupt),
    )?;
    pages(
        connection,
        "thread/items/list",
        json!({"threadId":expected.0,"sortDirection":"asc","limit":100}),
        |record| {
            projection
                .hydrate_saved_record(record, None)
                .map_err(corrupt)
        },
    )?;
    let batch = projection.history(None).map_err(corrupt)?;
    Ok(SavedHistory {
        selection: RecordedSelection {
            model: projection
                .selection
                .model
                .as_ref()
                .map(octarium_agent_protocol::AvailableModel::identity),
            thinking: projection.selection.thinking_level.clone(),
            has_messages: !batch.entries.is_empty(),
            ..Default::default()
        },
        batch,
        observation: Default::default(),
    })
}
impl AgentCatalog for CodexCatalog {
    fn validate_identity(&self, identity: &NativeSessionIdentity) -> Result<(), AgentCatalogError> {
        if storage::decode(&identity.locator).map_err(corrupt)? != *identity {
            return Err(corrupt("native Codex identity or authority mismatch"));
        }
        Ok(())
    }
    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        // A routing hint only: discovery uses the public app-server, not this directory.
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
                let native = storage::decode(locator).map_err(corrupt)?;
                if native.session_id != request.session {
                    return Err(corrupt("native Codex identity mismatch"));
                }
                let NativeSessionRef::Opaque { namespace, value } = native.locator else {
                    unreachable!()
                };
                Ok(ExecutionSource::Opaque {
                    namespace,
                    key: value,
                })
            })
            .transpose()
    }
    fn saved_identity(
        &self,
        saved: &SavedSession,
    ) -> Result<NativeSessionIdentity, AgentCatalogError> {
        let native = storage::decode(&saved.native).map_err(corrupt)?;
        if native.session_id != saved.summary.id {
            return Err(corrupt("native Codex identity mismatch"));
        }
        Ok(native)
    }
    fn saved_sessions(
        &self,
        workspace: &Path,
        _: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        let mut connection =
            CatalogConnection::open(self.0.clone(), workspace, None).map_err(unavailable)?;
        let home = connection.home.clone();
        let mut saved = Vec::new();
        let result = pages(
            &mut connection,
            "thread/list",
            json!({"cwd":workspace,"modelProviders":[],"sourceKinds":["cli","vscode","exec","appServer"],"sortKey":"updated_at","sortDirection":"desc","limit":100,"useStateDbOnly":true}),
            |thread| {
                validate_thread(thread, workspace, None)?;
                if saved.len() >= 4096 {
                    return Err(corrupt("Codex saved session count exceeds bound"));
                }
                let native =
                    storage::identity(&home, thread["id"].as_str().expect("validated identity"))
                        .map_err(corrupt)?;
                let name = thread["name"].as_str().map(str::to_owned);
                saved.push(SavedSession {
                    summary: SessionSummary {
                        id: native.session_id,
                        session_file: None,
                        workspace_root: workspace.into(),
                        name: name.clone(),
                        name_display: name.map(Into::into),
                        first_message: thread["preview"]
                            .as_str()
                            .filter(|value| !value.is_empty())
                            .map(Into::into),
                        last_activity: thread["updatedAt"]
                            .as_u64()
                            .ok_or_else(|| corrupt("invalid native thread timestamp"))?,
                        runtime_state: RuntimeState::Dormant,
                        unread_activity: false,
                    },
                    native: native.locator,
                    binding: None,
                });
                Ok(())
            },
        );
        let closed = connection.close().map_err(unavailable);
        result?;
        closed?;
        Ok(saved)
    }
    fn open_saved(
        &self,
        workspace: &Path,
        expected: &SessionId,
        locator: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        let native = storage::decode(locator).map_err(corrupt)?;
        if native.session_id != *expected {
            return Err(corrupt("native Codex identity mismatch"));
        }
        let mut connection =
            CatalogConnection::open(self.0.clone(), workspace, native.authority.as_deref())
                .map_err(unavailable)?;
        let result = history(&mut connection, workspace, expected);
        let closed = connection.close().map_err(unavailable);
        let history = result?;
        closed?;
        Ok(SavedOpening {
            session: expected.clone(),
            native: locator.clone(),
            binding: None,
            history,
        })
    }
    fn open_history_pages(
        &self,
        workspace: &Path,
        identity: &NativeSessionIdentity,
        limits: octarium_agent_protocol::HistoryOpenLimits,
    ) -> Result<
        Box<dyn octarium_agent_protocol::HistoryPageSource>,
        octarium_agent_protocol::HistoryPageError,
    > {
        self.validate_identity(identity)?;
        Ok(Box::new(history_pages::CodexHistoryPages::open(
            self.0.clone(),
            workspace,
            identity,
            limits,
        )?))
    }
    fn read_captured(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
        _: &[u8],
    ) -> Result<octarium_agent_protocol::CapturedHistory, AgentCatalogError> {
        // Opaque native threads have no Morino-owned file to capture.
        Err(AgentCatalogError::Unsupported)
    }
    fn model_catalog(&self, workspace: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        crate::runtime::model_catalog(self.0.clone(), workspace).map_err(unavailable)
    }
}
