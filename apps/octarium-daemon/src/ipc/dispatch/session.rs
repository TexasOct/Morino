//! Session query, command and history-page execution with inflight tracking.
use std::{sync::Arc, time::Instant};

use octarium_api::{Command, CommandResult, QueryResult, RequestHandle, RequestId, WorkspaceKey};
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    catalog::{
        OPERATION_QUERY, WireCommandRequest, WireCommandResult, WireQueryRequest, WireQueryResult,
    },
    error::{WireBackendError, WireErrorCode},
};
use tokio::sync::OwnedRwLockReadGuard;

use super::{
    InflightGuard, OPERATION_TIMEOUT, admit_before_handle, await_result_async, receipts,
    schema_mismatch,
};
use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

pub(crate) fn is_history_query(request: &OperationRequest) -> bool {
    // Inspect only the query kind; malformed history requests are still logged.
    request.name.as_str() == OPERATION_QUERY
        && matches!(
            request.arguments["query"]["kind"].as_str(),
            Some(
                "history"
                    | "session_history_page"
                    | "session_history_around"
                    | "preview_session_history"
            )
        )
}

pub(crate) enum QueryAdmission {
    Ready(Box<WireQueryResult>),
    Pending(QueryObservation),
}

pub(crate) enum EncodedQueryResult {
    Wire(Box<WireQueryResult>),
    History(Box<octarium_domain::session::history::HistoryBatch>),
    SessionHistoryPage(Arc<octarium_api::SessionHistoryPage>),
}

pub(crate) struct QueryObservation {
    pending: RequestHandle<QueryResult>,
    deadline: Instant,
    inflight: InflightGuard,
    workspace: WorkspaceKey,
    project_retained: bool,
}

pub(crate) fn admit_query(
    state: &Arc<DaemonState>,
    origin: u64,
    request: &mut OperationRequest,
    stage: &mut &'static str,
) -> Result<QueryAdmission, Outcome> {
    let payload: WireQueryRequest = match serde_json::from_value(request.arguments.take()) {
        Ok(payload) => payload,
        Err(error) => {
            return Err(failed(WireBackendError::invalid(format!(
                "query request: {error}"
            ))));
        }
    };
    *stage = "schema";
    if !octarium_wire::schema_is_supported(payload.schema) {
        return Err(schema_mismatch(payload.schema));
    }
    *stage = "workspace";
    let workspace = payload.workspace.to_api().map_err(failed)?;
    *stage = "decode";
    let mut query: octarium_api::Query = payload.query.try_into().map_err(failed)?;
    let admission = state.workspace_operation().map_err(failed)?;
    *stage = "workspace";
    let handle = state.handle(origin, &workspace).map_err(failed)?;
    let retained = if let octarium_api::Query::RequestOutcome { request: external } = &query {
        let Some(internal) = state.ledger().resolve_api(origin, external, &workspace) else {
            return WireQueryResult::try_from(&QueryResult::RequestOutcome(
                octarium_api::requests::RetainedOutcome::Expired,
            ))
            .map(|result| QueryAdmission::Ready(Box::new(result)))
            .map_err(failed);
        };
        query = octarium_api::Query::RequestOutcome { request: internal };
        true
    } else {
        false
    };
    *stage = "admit";
    let owner = matches!(
        query,
        octarium_api::Query::SessionHistoryPage { .. }
            | octarium_api::Query::SessionHistoryAround { .. }
    )
    .then(|| state.history_page_owner(origin))
    .transpose()
    .map_err(failed)?;
    let pending = admit_before_handle(|| match &owner {
        Some(owner) => handle.history_page_query(query.clone(), owner.clone()),
        None => handle.query(query.clone()),
    })
    .map_err(|error| failed(WireBackendError::from(&error)))?;
    drop(admission);
    let early = state.begin_inflight(
        origin,
        request.id.sequence,
        &workspace,
        pending.id().clone(),
    );
    let inflight = InflightGuard::new(state.clone(), origin, request.id.sequence);
    if early {
        let _ = state.cancel(origin, request.id.sequence);
    }
    state.ledger().bind_api(
        origin,
        &request.id,
        octarium_api::RequestId {
            service: handle.identity(),
            sequence: request.id.sequence,
        },
        workspace.clone(),
        pending.id().clone(),
    );
    *stage = "await";
    Ok(QueryAdmission::Pending(QueryObservation {
        pending,
        deadline: Instant::now() + OPERATION_TIMEOUT,
        inflight,
        workspace,
        project_retained: retained,
    }))
}

impl QueryObservation {
    pub(crate) fn sequence(&self) -> u64 {
        self.pending.id().sequence
    }

    pub(crate) async fn wait(&self) -> Result<QueryResult, WireBackendError> {
        await_result_async(&self.pending, self.deadline).await
    }

    pub(crate) fn encode(
        self,
        result: Result<QueryResult, WireBackendError>,
        stage: &mut &'static str,
    ) -> Result<EncodedQueryResult, Outcome> {
        let mut result = match result {
            Ok(result) => result,
            Err(error) if error.code == WireErrorCode::Cancelled => return Err(Outcome::Cancelled),
            Err(error) => return Err(failed(error)),
        };
        *stage = "encode";
        if self.project_retained {
            let ledger = self.inflight.state.ledger();
            let origin = self.inflight.origin;
            receipts::project_retained(&mut result, &|internal| {
                ledger.external_api(origin, internal, &self.workspace)
            })
            .map_err(failed)?;
        }
        match result {
            QueryResult::SessionHistoryPage(page) => {
                Ok(EncodedQueryResult::SessionHistoryPage(page))
            }
            QueryResult::History(batch) => Ok(EncodedQueryResult::History(Box::new(batch))),
            other => WireQueryResult::try_from(&other)
                .map(Box::new)
                .map(EncodedQueryResult::Wire)
                .map_err(failed),
        }
    }
}

pub(crate) struct CommandObservation {
    pending: RequestHandle<CommandResult>,
    deadline: Instant,
    inflight: InflightGuard,
    // Do not release before observing a release proof and projecting the receipt.
    _admission: OwnedRwLockReadGuard<()>,
    workspace: WorkspaceKey,
    release_revision: u64,
    command: Command,
    external: RequestId,
}

pub(crate) fn admit_command(
    state: &Arc<DaemonState>,
    origin: u64,
    request: &mut OperationRequest,
) -> Result<CommandObservation, Outcome> {
    let payload: WireCommandRequest = match serde_json::from_value(request.arguments.take()) {
        Ok(payload) => payload,
        Err(error) => {
            return Err(failed(WireBackendError::invalid(format!(
                "command request: {error}"
            ))));
        }
    };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return Err(schema_mismatch(payload.schema));
    }
    let workspace = payload.workspace.to_api().map_err(failed)?;
    let command: Command = payload.command.try_into().map_err(failed)?;
    let admission = state.owned_workspace_operation().map_err(failed)?;
    let handle = state.handle(origin, &workspace).map_err(failed)?;
    let close_owner = if matches!(
        command,
        octarium_api::Command::PrepareSessionClose { .. }
            | octarium_api::Command::PrepareSessionCloseAt { .. }
            | octarium_api::Command::PrepareSessionCloseAtBy { .. }
            | octarium_api::Command::CommitSessionClose { .. }
            | octarium_api::Command::CancelSessionClose { .. }
    ) {
        Some(state.close_owner(origin).map_err(failed)?)
    } else {
        None
    };
    let permission_owner = if matches!(&command, octarium_api::Command::DecidePermission { .. }) {
        Some(
            state
                .permission_owner(origin, &workspace, payload.permission_grant)
                .map_err(|error| failed(WireBackendError::from(&error)))?,
        )
    } else {
        None
    };
    let recovery_owner = if matches!(
        &command,
        octarium_api::Command::ClaimQueueRecovery { .. }
            | octarium_api::Command::AcknowledgeQueueRecovery { .. }
    ) {
        Some(
            state
                .recovery_owner(origin, &workspace, payload.recovery_grant)
                .map_err(|error| failed(WireBackendError::from(&error)))?,
        )
    } else {
        None
    };
    let preferred_recovery = if matches!(
        &command,
        octarium_api::Command::ClearQueue { .. }
            | octarium_api::Command::StopWork { .. }
            | octarium_api::Command::ChangeQueueItem { .. }
    ) {
        state.active_recovery_owner_for_origin(origin, &workspace)
    } else {
        None
    };
    let (pending, release_revision) = admit_before_handle(|| {
        state.admit_command(&workspace, &command, || {
            if let Some(owner) = &recovery_owner {
                handle.queue_recovery_command(command.clone(), owner.clone())
            } else if let Some(owner) = &permission_owner {
                handle.permission_decision_command(command.clone(), owner.clone())
            } else if let Some(owner) = &close_owner {
                handle.session_close_command(command.clone(), owner.clone())
            } else if preferred_recovery.is_some() {
                handle.queue_control_command(command.clone(), preferred_recovery.clone())
            } else {
                handle.command(command.clone())
            }
        })
    })
    .map_err(|error| failed(WireBackendError::from(&error)))?;
    let early = state.begin_inflight(
        origin,
        request.id.sequence,
        &workspace,
        pending.id().clone(),
    );
    let inflight = InflightGuard::new(state.clone(), origin, request.id.sequence);
    if early {
        let _ = state.cancel(origin, request.id.sequence);
    }
    let internal = pending.id().clone();
    let external = octarium_api::RequestId {
        service: handle.identity(),
        sequence: request.id.sequence,
    };
    state.ledger().bind_api(
        origin,
        &request.id,
        external.clone(),
        workspace.clone(),
        internal.clone(),
    );
    Ok(CommandObservation {
        pending,
        deadline: Instant::now() + OPERATION_TIMEOUT,
        inflight,
        _admission: admission,
        workspace,
        release_revision,
        command,
        external,
    })
}

impl CommandObservation {
    pub(crate) async fn wait(&self) -> Result<CommandResult, WireBackendError> {
        await_result_async(&self.pending, self.deadline).await
    }

    pub(crate) fn encode(self, result: Result<CommandResult, WireBackendError>) -> Outcome {
        match result {
            Ok(mut result) => {
                self.inflight.state.observe_release_command(
                    &self.workspace,
                    self.release_revision,
                    &self.command,
                    &result,
                );
                let surface = &self.inflight.state.surface;
                match &result {
                    CommandResult::SessionOpened(key) | CommandResult::SessionCreated(key) => {
                        surface.on_session_opened(key, None, true);
                    }
                    CommandResult::SessionClosePrepared { token, session, .. } => {
                        surface.on_session_close_prepared(token.clone(), session.clone());
                    }
                    _ => match &self.command {
                        Command::CancelSessionClose { token } => {
                            surface.on_session_close_cancelled(token);
                        }
                        Command::CommitSessionClose { token } => {
                            surface.on_session_closed_by_token(token);
                        }
                        Command::ArchiveSession { session, .. } => {
                            surface.on_session_closed(session);
                        }
                        Command::RenameSession { session, name, .. } => {
                            surface.on_session_renamed(session, name.clone());
                        }
                        Command::SetSessionTitle { session, name } => {
                            surface.on_session_renamed(session, name.clone().unwrap_or_default());
                        }
                        _ => {}
                    },
                }
                if let Err(error) =
                    receipts::project(&mut result, self.pending.id(), &self.external)
                {
                    return failed(error);
                }
                match WireCommandResult::try_from(&result) {
                    Ok(result) => completed(&result),
                    Err(error) => failed(error),
                }
            }
            Err(error) if error.code == WireErrorCode::Cancelled => Outcome::Cancelled,
            Err(error) => failed(error),
        }
    }
}
