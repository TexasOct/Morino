//! Controller-lifetime recovery custody, separate from execution ownership.
use octarium_api::{
    BackendError, Command, CommandResult, ErrorCode, QueueRecoveryConsumer, QueueRecoveryOwner,
    RequestId, WorkspaceKey,
};

use crate::backend::CommandRequest;
use crate::backend::LocalBackend;
use crate::backend::LocalBackendWorker;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

pub(in crate::backend) fn withdrawn() -> BackendError {
    BackendError::new(
        ErrorCode::Denied,
        "queue recovery consumer was withdrawn or is missing",
    )
}

impl LocalBackend {
    pub(in crate::backend) fn new_queue_recovery_consumer(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<QueueRecoveryConsumer, BackendError> {
        self.inner.identity.service.validate_workspace(workspace)?;
        if workspace != &self.inner.workspace {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "queue recovery workspace mismatch",
            ));
        }
        let owner = QueueRecoveryOwner::default();
        let release = owner.clone();
        let inner = self.inner.clone();
        Ok(QueueRecoveryConsumer::new(
            move |command| {
                LocalBackend {
                    inner: inner.clone(),
                }
                .admit_queue_recovery(command, owner.clone())
            },
            move || release.revoke(),
        ))
    }

    pub(in crate::backend) fn admit_queue_recovery(
        &self,
        command: Command,
        owner: QueueRecoveryOwner,
    ) -> Result<CommandRequest, BackendError> {
        let key = match &command {
            Command::ClaimQueueRecovery { key } | Command::AcknowledgeQueueRecovery { key, .. } => {
                key
            }
            _ => {
                return Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "not a queue recovery command",
                ));
            }
        };
        self.inner
            .identity
            .service
            .validate_request(&key.operation)?;
        self.inner
            .identity
            .service
            .validate_service(&key.lease.service)?;
        if key.lease.session.workspace != self.inner.workspace {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "queue recovery workspace mismatch",
            ));
        }
        owner
            .admit(|| self.admit_owned_command(command, None, None, Some(owner.clone())))
            .ok_or_else(withdrawn)?
    }
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn apply_queue_recovery(
        &mut self,
        command: Command,
        request: &RequestId,
        consumer: Option<&QueueRecoveryOwner>,
    ) -> Result<CommandResult, BackendError> {
        let consumer = consumer.ok_or_else(withdrawn)?;
        let reclaimed = self.state.queue.queue_reconciliation.reclaim_withdrawn();
        let acknowledged = matches!(&command, Command::AcknowledgeQueueRecovery { .. });
        let result = consumer
            .admit(|| match command {
                Command::ClaimQueueRecovery { key } => {
                    let owner = super::reconciliation::RecoveryOwner {
                        operation: key.operation.clone(),
                        lease: key.lease.clone(),
                    };
                    let claim = self
                        .state
                        .queue
                        .queue_reconciliation
                        .claim(&owner, consumer, request)?;
                    Ok(CommandResult::QueueRecoveryClaimed {
                        request: request.clone(),
                        key,
                        claim,
                        payloads: Vec::new(),
                    })
                }
                Command::AcknowledgeQueueRecovery { key, claim } => {
                    self.inner.identity.service.validate_request(&claim)?;
                    let owner = super::reconciliation::RecoveryOwner {
                        operation: key.operation.clone(),
                        lease: key.lease.clone(),
                    };
                    self.state
                        .queue
                        .queue_reconciliation
                        .acknowledge(&owner, consumer, &claim)?;
                    Ok(CommandResult::QueueRecoveryAcknowledged {
                        request: request.clone(),
                        key,
                        claim,
                    })
                }
                _ => Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "not a queue recovery command",
                )),
            })
            .ok_or_else(withdrawn)
            .and_then(|result| result);
        // Payload cloning and publication can be expensive or wake arbitrary
        // observers. Neither belongs inside a revocation gate. The worker is
        // the only ledger writer, so the accepted claim remains stable here.
        let result = result.map(|mut result| {
            if let CommandResult::QueueRecoveryClaimed { key, payloads, .. } = &mut result {
                let owner = super::reconciliation::RecoveryOwner {
                    operation: key.operation.clone(),
                    lease: key.lease.clone(),
                };
                *payloads = self
                    .state
                    .queue
                    .queue_reconciliation
                    .pending_payloads(&owner)
                    .expect("accepted resolved claim")
                    .to_vec();
            }
            result
        });
        if reclaimed || acknowledged && result.is_ok() {
            self.publish_queue_recoveries()?;
        }
        result
    }
}
