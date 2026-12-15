//! Off-thread captured-source validation; no canonical session registration.
use std::{path::PathBuf, sync::Arc};

use octarium_api::{
    BackendError, ErrorCode, QueryResult, RecordedHistorySelection, SessionHistoryPreview,
    SessionHistoryPreviewSource, identity::SessionKey,
};

use crate::sessions::service::HistoryPreviewPolicy;

/// Caller must run this on the accounted opening executor after scope admission.
pub(in crate::backend) fn read_preview(
    session: SessionKey,
    source: PathBuf,
    session_root: PathBuf,
    workspace_root: PathBuf,
    catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
    policy: HistoryPreviewPolicy,
) -> Result<QueryResult, BackendError> {
    let relative = source.strip_prefix(&session_root).map_err(|_| {
        BackendError::new(
            ErrorCode::Denied,
            "history source is outside the session root",
        )
    })?;
    // Constructor opens/verifies the existing directory; it creates no store.
    let directory = crate::files::WorkspaceService::for_workspace(
        &session_root,
        session.workspace.workspace.clone(),
    )
    .map_err(|error| BackendError::new(ErrorCode::ReadFailed, error.to_string()))?;
    let (path, bytes, fingerprint) = directory
        .capture_history_preview(relative, policy.max_bytes)
        .map_err(|error| crate::files::map_file_error(&session.workspace, error))?;
    let native = catalog.native_ref(&workspace_root, &path).ok_or_else(|| {
        BackendError::new(ErrorCode::Unsupported, "history source is unsupported")
    })?;
    let map_catalog_error = |error: octarium_agent_protocol::AgentCatalogError| {
        let code = match &error {
            octarium_agent_protocol::AgentCatalogError::Denied { .. } => ErrorCode::Denied,
            octarium_agent_protocol::AgentCatalogError::Unsupported
            | octarium_agent_protocol::AgentCatalogError::UnsupportedFormat { .. } => {
                ErrorCode::Unsupported
            }
            _ => ErrorCode::ReadFailed,
        };
        BackendError::new(code, error.to_string())
    };
    let (cwd, version, saved) = match policy.reader {
        Some(reader) => {
            let source = catalog
                .validate_captured(&workspace_root, &session.session, &native, &bytes)
                .map_err(map_catalog_error)?;
            let saved = reader(&path, &session.session, &bytes)
                .map_err(|message| BackendError::new(ErrorCode::ReadFailed, message))?;
            (source.recorded_workspace, source.format_version, saved)
        }
        None => {
            let captured = catalog
                .read_captured(&workspace_root, &session.session, &native, &bytes)
                .map_err(map_catalog_error)?;
            (
                captured.recorded_workspace,
                captured.format_version,
                captured.history,
            )
        }
    };
    let mut conversation = crate::domain::ConversationState::default();
    conversation.apply_history_batch(saved.batch.clone(), crate::domain::HistoryApplyMode::Full);
    conversation.subagent_observation = (*saved.observation).clone();
    let conversation = Box::new(crate::domain::ConversationSnapshot::from(&conversation));
    let model =
        |identity: octarium_agent_protocol::ModelIdentity| octarium_api::commands::ModelChoice {
            provider: identity.provider,
            id: identity.id,
        };
    Ok(QueryResult::SessionHistoryPreview(Arc::new(
        SessionHistoryPreview {
            session,
            source: SessionHistoryPreviewSource {
                path,
                fingerprint,
                recorded_cwd: cwd,
                format_version: version,
            },
            history: saved.batch,
            conversation,
            recorded: RecordedHistorySelection {
                model: saved.selection.model.map(model),
                thinking: saved
                    .selection
                    .thinking
                    .map(|level| octarium_api::commands::ThinkingChoice(level.as_str().into())),
                preceding_model_change: saved.selection.preceding_model_change.map(model),
                has_messages: saved.selection.has_messages,
            },
            observation: saved.observation,
        },
    )))
}
