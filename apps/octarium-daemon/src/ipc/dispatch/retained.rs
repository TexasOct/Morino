//! Retained request outcome lookup and cancellation dispatch.
use octarium_protocol::{OperationRequest, Outcome, RequestId};
use octarium_wire::{
    catalog::{WireCommandResult, WireQueryResult},
    error::{WireBackendError, WireErrorCode},
    lifecycle::{
        WireCancelReply, WireCancellation, WireCommandOutcome, WireOutcomeKind, WireQueryOutcome,
        WireRequestCancelRequest, WireRequestOutcomeRequest, WireRetainedOutcome,
    },
};
use serde_json::Value;

use super::schema_mismatch;
use crate::{
    backend::state::DaemonState,
    ipc::{
        control::ledger::{Retained, WorkKind},
        outcome::{completed, failed},
    },
};

pub(super) fn request_outcome(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    let payload: WireRequestOutcomeRequest = match serde_json::from_value(request.arguments.clone())
    {
        Ok(payload) => payload,
        Err(error) => {
            return failed(WireBackendError::invalid(format!(
                "request.outcome request: {error}"
            )));
        }
    };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    let probe = RequestId::new(
        request.id.backend.clone(),
        request.id.epoch,
        payload.sequence,
    );
    let retained = match state.ledger().outcome(origin, &probe) {
        Some(Retained::TransientCompleted) => WireRetainedOutcome::TransientCompleted,
        Some(Retained::Pending(phase)) => WireRetainedOutcome::Pending {
            phase: phase.into(),
        },
        Some(Retained::Completed(value, kind)) => retained_outcome(kind, value),
        None => WireRetainedOutcome::Expired,
    };
    completed(&retained)
}

pub(super) fn retained_outcome(kind: WorkKind, value: Value) -> WireRetainedOutcome {
    let decoded = match serde_json::from_value::<Outcome>(value) {
        Ok(decoded) => decoded,
        Err(error) => {
            return WireRetainedOutcome::Unknown {
                reason: format!("the retained outcome could not be decoded: {error}"),
            };
        }
    };
    match decoded {
        Outcome::Completed { body } => match kind {
            WorkKind::Query | WorkKind::HistoryPage => {
                match serde_json::from_value::<WireQueryResult>(body) {
                    Ok(body) => WireRetainedOutcome::Query {
                        result: WireQueryOutcome::Completed {
                            body: Box::new(body),
                        },
                    },
                    Err(error) => WireRetainedOutcome::Unknown {
                        reason: format!("the retained query result could not be decoded: {error}"),
                    },
                }
            }
            WorkKind::Command => match serde_json::from_value::<WireCommandResult>(body) {
                Ok(body) => WireRetainedOutcome::Command {
                    result: WireCommandOutcome::Completed {
                        body: Box::new(body),
                    },
                },
                Err(error) => WireRetainedOutcome::Unknown {
                    reason: format!("the retained command result could not be decoded: {error}"),
                },
            },
            WorkKind::Control | WorkKind::ViewportVerification => WireRetainedOutcome::Unknown {
                reason: "control operations retain only their direct reply".to_owned(),
            },
        },
        Outcome::Failed { error } => {
            let code = WireErrorCode::from_name(&error.code).unwrap_or(WireErrorCode::Rejected);
            let error = WireBackendError::new(code, error.message);
            match kind {
                WorkKind::HistoryPage | WorkKind::ViewportVerification
                    if code == WireErrorCode::ResultNotRetained =>
                {
                    WireRetainedOutcome::TransientCompleted
                }
                WorkKind::Query | WorkKind::HistoryPage => WireRetainedOutcome::Query {
                    result: WireQueryOutcome::Failed { error },
                },
                WorkKind::Command => WireRetainedOutcome::Command {
                    result: WireCommandOutcome::Failed { error },
                },
                WorkKind::Control | WorkKind::ViewportVerification => {
                    WireRetainedOutcome::Unknown {
                        reason: error.detail,
                    }
                }
            }
        }
        Outcome::Cancelled => WireRetainedOutcome::Cancelled {
            work: match kind {
                WorkKind::Query | WorkKind::HistoryPage => WireOutcomeKind::Query,
                WorkKind::Command => WireOutcomeKind::Command,
                WorkKind::Control | WorkKind::ViewportVerification => WireOutcomeKind::Control,
            },
        },
        Outcome::Unknown { reason } => WireRetainedOutcome::Unknown { reason },
    }
}

pub(super) fn request_cancel(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    let payload: WireRequestCancelRequest = match serde_json::from_value(request.arguments.clone())
    {
        Ok(payload) => payload,
        Err(error) => {
            return failed(WireBackendError::invalid(format!(
                "request.cancel request: {error}"
            )));
        }
    };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    let probe = RequestId::new(
        request.id.backend.clone(),
        request.id.epoch,
        payload.sequence,
    );
    let cancellation = match state.ledger().outcome(origin, &probe) {
        Some(Retained::Completed(..)) => WireCancellation::AlreadyCompleted,
        _ => state.cancel(origin, payload.sequence),
    };
    completed(&WireCancelReply {
        sequence: payload.sequence,
        cancellation,
    })
}
