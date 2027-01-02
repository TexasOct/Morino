//! Typed workspace backend queries and commands on the request queue's lane.
use std::{future::poll_fn, task::Waker, time::Instant};

use morino_api::{
    BackendError, Command, CommandResult, ErrorCode, Query, QueryResult, WorkspaceKey,
};
use morino_ui_core::ipc::request::{Receipt, RequestError, Requests, generate_client_intent_id};
use morino_wire::{
    catalog::{
        OPERATION_COMMAND, OPERATION_QUERY, WireCommand, WireCommandRequest, WireCommandResult,
        WireQuery, WireQueryRequest, WireQueryResult,
    },
    error::WireBackendError,
    ids::WireWorkspaceKey,
};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug)]
pub enum ExchangeError {
    Encode(BackendError),
    Request(RequestError),
    Decode(BackendError),
}

impl From<RequestError> for ExchangeError {
    fn from(error: RequestError) -> Self {
        Self::Request(error)
    }
}

/// Use the sequence already reserved by the admitted query.
pub async fn query(
    requests: &Requests,
    workspace: &WorkspaceKey,
    sequence: u64,
    query: &Query,
) -> Result<QueryResult, ExchangeError> {
    let fragmented = matches!(
        query,
        Query::SessionHistoryPage { .. } | Query::SessionHistoryAround { .. }
    );
    let query =
        WireQuery::try_from(query).map_err(|error| ExchangeError::Encode(error.to_api()))?;
    let payload = WireQueryRequest::new(WireWorkspaceKey::from(workspace), query);
    let arguments = encode(payload)?;
    let receipt = if fragmented {
        requests.start_fragmented_call_at(sequence, OPERATION_QUERY, arguments)?
    } else {
        requests.start_call_at(sequence, OPERATION_QUERY, arguments, None)?
    };
    let reply: WireQueryResult = poll_fn(move |cx| receipt.poll_result(requests, cx)).await?;
    reply
        .try_into()
        .map_err(|error: WireBackendError| ExchangeError::Decode(error.to_api()))
}

#[must_use]
pub struct CommandReceipt {
    receipt: Receipt,
    client_intent_id: Option<String>,
}

impl CommandReceipt {
    /// Send once on the admitted sequence. The app drives the receipt from its
    /// per-session scheduler so one pending reply does not block the writer.
    pub fn start(
        requests: &Requests,
        workspace: &WorkspaceKey,
        sequence: u64,
        command: &Command,
        permission_grant: Option<u64>,
        recovery_grant: Option<u64>,
    ) -> Result<Self, ExchangeError> {
        let command = WireCommand::try_from(command)
            .map_err(|error| ExchangeError::Encode(error.to_api()))?;
        let mut payload = WireCommandRequest::new(WireWorkspaceKey::from(workspace), command);
        payload.permission_grant = permission_grant;
        payload.recovery_grant = recovery_grant;
        let client_intent_id = requests
            .supports_client_intent_id()
            .then(generate_client_intent_id);
        payload.client_intent_id = client_intent_id.clone();
        let receipt =
            requests.start_call_at(sequence, OPERATION_COMMAND, encode(payload)?, None)?;
        Ok(Self {
            receipt,
            client_intent_id,
        })
    }

    #[allow(dead_code)]
    pub fn client_intent_id(&self) -> Option<&str> {
        self.client_intent_id.as_deref()
    }

    pub fn deadline(&self) -> Instant {
        self.receipt.deadline()
    }

    pub fn register_waker(&self, waker: &Waker) {
        self.receipt.register_waker(waker);
    }

    pub fn try_result(&self, requests: &Requests) -> Result<Option<CommandResult>, ExchangeError> {
        self.receipt
            .try_result::<WireCommandResult>(requests)?
            .map(|reply| {
                reply
                    .to_api()
                    .map_err(|error| ExchangeError::Decode(error.to_api()))
            })
            .transpose()
    }
}

fn encode(value: impl Serialize) -> Result<Value, ExchangeError> {
    serde_json::to_value(value).map_err(|error| {
        ExchangeError::Encode(BackendError::new(
            ErrorCode::InvalidInput,
            format!("the request could not be encoded: {error}"),
        ))
    })
}
