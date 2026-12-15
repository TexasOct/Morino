//! Translate observer identity at the IPC boundary, never stable operation keys.

use octarium_api::{
    BackendError, CommandResult, ErrorCode, QueryResult, RequestId, requests::RetainedOutcome,
};
use octarium_wire::error::WireBackendError;

pub(super) fn project(
    result: &mut CommandResult,
    internal: &RequestId,
    external: &RequestId,
) -> Result<(), WireBackendError> {
    let observer = match result {
        CommandResult::Delivered(receipt) => &mut receipt.request,
        CommandResult::QueueControlled(receipt) => &mut receipt.request,
        CommandResult::QueueItemChanged(receipt) => {
            if &receipt.operation != internal {
                return Err(WireBackendError::invalid("queue item operation changed"));
            }
            &mut receipt.request
        }
        CommandResult::StopAfterQueueReconciliation { request, .. }
        | CommandResult::QueueRecoveryClaimed { request, .. }
        | CommandResult::QueueRecoveryAcknowledged { request, .. } => request,
        _ => return Ok(()),
    };
    if observer != internal {
        return Err(WireBackendError::invalid(
            "backend receipt changed its original request",
        ));
    }
    *observer = external.clone();
    Ok(())
}

/// Retained queries can contain earlier retained queries. Each enclosed
/// command belongs to its own observer, not to the outer query's request.
pub(super) fn project_retained(
    result: &mut QueryResult,
    lookup: &impl Fn(&RequestId) -> Option<RequestId>,
) -> Result<(), WireBackendError> {
    project_nested(result, lookup, 0)
}

fn project_nested(
    result: &mut QueryResult,
    lookup: &impl Fn(&RequestId) -> Option<RequestId>,
    depth: usize,
) -> Result<(), WireBackendError> {
    let QueryResult::RequestOutcome(retained) = result else {
        return Ok(());
    };
    match retained {
        RetainedOutcome::Command(Ok(command)) => {
            let internal = match command.as_ref() {
                CommandResult::Delivered(receipt) => &receipt.request,
                CommandResult::QueueControlled(receipt) => &receipt.request,
                CommandResult::QueueItemChanged(receipt) => &receipt.request,
                CommandResult::StopAfterQueueReconciliation { request, .. }
                | CommandResult::QueueRecoveryClaimed { request, .. }
                | CommandResult::QueueRecoveryAcknowledged { request, .. } => request,
                _ => return Ok(()),
            }
            .clone();
            if let Some(external) = lookup(&internal) {
                project(command, &internal, &external)?;
            } else {
                *retained = RetainedOutcome::Command(Err(BackendError::new(
                    ErrorCode::UnknownOutcome,
                    "the original request mapping is no longer retained",
                )));
            }
        }
        RetainedOutcome::Query(Ok(query)) if depth < 32 => {
            project_nested(query, lookup, depth + 1)?;
        }
        RetainedOutcome::Query(Ok(_)) => {
            *retained = RetainedOutcome::Query(Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "retained query nesting exceeds the observation limit",
            )));
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use octarium_api::{
        BackendId, ServiceId, SessionKey, WorkspaceKey,
        commands::{
            DeliveryReceipt, QueueControlKind, QueueControlReceipt, QueueItemAction,
            QueueItemDisposition, QueueItemReceipt, QueueRecoveryKey, QueuedText,
        },
        identity::{QueueItemId, RuntimeLease},
    };
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    fn authority() -> (RequestId, RequestId, RuntimeLease) {
        let service = ServiceId {
            backend: BackendId::parse("receipt-test").unwrap(),
            epoch: 7,
        };
        let session = SessionKey {
            workspace: WorkspaceKey {
                backend: service.backend.clone(),
                workspace: WorkspaceId::parse("one").unwrap(),
            },
            session: SessionId::new("one"),
        };
        (
            RequestId {
                service: service.clone(),
                sequence: 41,
            },
            RequestId {
                service: service.clone(),
                sequence: 3,
            },
            RuntimeLease {
                service,
                session,
                generation: 2,
            },
        )
    }

    #[test]
    fn all_observer_receipts_translate_without_changing_stable_authority() {
        let (internal, external, lease) = authority();
        let stable = RequestId {
            sequence: 19,
            ..internal.clone()
        };
        let key = QueueRecoveryKey {
            operation: stable.clone(),
            lease: lease.clone(),
        };
        let item = QueueItemId::new(lease.clone(), NonZeroU64::new(1).unwrap());
        let mut results = [
            CommandResult::Delivered(DeliveryReceipt {
                lease: lease.clone(),
                request: internal.clone(),
                prompt_version: Some(5),
            }),
            CommandResult::QueueControlled(QueueControlReceipt {
                kind: QueueControlKind::StopWork,
                recovery: octarium_api::QueueControlRecovery::ControlClear,
                lease: lease.clone(),
                request: internal.clone(),
                operation: stable.clone(),
                clear: Ok(QueuedText::default()),
                abort: Some(Ok(())),
            }),
            CommandResult::QueueItemChanged(QueueItemReceipt {
                request: internal.clone(),
                operation: internal.clone(),
                lease: lease.clone(),
                item: item.clone(),
                action: QueueItemAction::Delete,
                disposition: QueueItemDisposition::Applied,
                recovery: vec![],
                error: None,
            }),
            CommandResult::StopAfterQueueReconciliation {
                request: internal.clone(),
                operation: stable.clone(),
                lease: lease.clone(),
                observed: key.clone(),
                abort: None,
                error: None,
            },
            CommandResult::QueueRecoveryClaimed {
                request: internal.clone(),
                key: key.clone(),
                claim: internal.clone(),
                payloads: vec![],
            },
            CommandResult::QueueRecoveryAcknowledged {
                request: internal.clone(),
                key: key.clone(),
                claim: internal.clone(),
            },
        ];
        for result in &mut results {
            project(result, &internal, &external).unwrap();
            match result {
                CommandResult::Delivered(receipt) => {
                    assert_eq!(receipt.request, external);
                    assert_eq!(receipt.lease, lease);
                    assert_eq!(receipt.prompt_version, Some(5));
                }
                CommandResult::QueueControlled(receipt) => {
                    assert_eq!(receipt.request, external);
                    assert_eq!(receipt.operation, stable);
                    assert_eq!(receipt.lease, lease);
                    assert_eq!(
                        receipt.recovery,
                        octarium_api::QueueControlRecovery::ControlClear
                    );
                }
                CommandResult::QueueItemChanged(receipt) => {
                    assert_eq!(receipt.request, external);
                    assert_eq!(receipt.operation, internal);
                    assert_eq!(receipt.lease, lease);
                    assert_eq!(receipt.item, item);
                }
                CommandResult::StopAfterQueueReconciliation {
                    request,
                    operation,
                    observed,
                    ..
                } => {
                    assert_eq!(*request, external);
                    assert_eq!(*operation, stable);
                    assert_eq!(*observed, key);
                }
                CommandResult::QueueRecoveryClaimed {
                    request,
                    key: actual,
                    claim,
                    ..
                }
                | CommandResult::QueueRecoveryAcknowledged {
                    request,
                    key: actual,
                    claim,
                } => {
                    assert_eq!(*request, external);
                    assert_eq!(*actual, key);
                    assert_eq!(*claim, internal, "claim is stable, not an observer mapping");
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn an_invalid_backend_observer_is_rejected_not_hidden_by_translation() {
        let (internal, external, lease) = authority();
        let wrong = RequestId {
            sequence: 42,
            ..internal.clone()
        };
        let mut result = CommandResult::Delivered(DeliveryReceipt {
            lease,
            request: wrong.clone(),
            prompt_version: None,
        });
        assert!(project(&mut result, &internal, &external).is_err());
        let CommandResult::Delivered(receipt) = result else {
            panic!("receipt changed kind")
        };
        assert_eq!(receipt.request, wrong);
    }

    #[test]
    fn a_missing_retained_mapping_returns_unknown_outcome_not_an_internal_id() {
        let (internal, _, lease) = authority();
        let mut result = QueryResult::RequestOutcome(RetainedOutcome::Command(Ok(Box::new(
            CommandResult::Delivered(DeliveryReceipt {
                lease,
                request: internal,
                prompt_version: None,
            }),
        ))));
        project_retained(&mut result, &|_| None).unwrap();
        let QueryResult::RequestOutcome(RetainedOutcome::Command(Err(error))) = result else {
            panic!("expected an unavailable retained outcome")
        };
        assert_eq!(error.code, ErrorCode::UnknownOutcome);
    }
}
