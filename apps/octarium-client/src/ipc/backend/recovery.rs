//! Independent controller-lifetime recovery grants. Destruction queues cleanup
//! on a control lane, never on the bounded business command queue.
#[cfg(all(test, unix))]
mod tests;
#[cfg(test)]
use std::sync::mpsc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use octarium_api::{
    BackendError, Command, CommandResult, ErrorCode, QueueRecoveryConsumer, RequestHandle,
    WorkspaceKey,
};
use octarium_client_ipc::recovery;
use octarium_sync::PoisonExt;
use tokio::sync::mpsc as async_mpsc;

use super::{QueuedCommand, RemoteClient, remote_failed};

enum Registration {
    Pending,
    Ready(u64),
    Failed(BackendError),
    Withdrawn,
}

enum Operation {
    Acquire(Arc<Mutex<Registration>>),
    Release(u64),
}

pub(super) struct Recoveries {
    sender: async_mpsc::UnboundedSender<Operation>,
    workspace: WorkspaceKey,
}

impl Recoveries {
    pub(super) fn start(
        client: Arc<RemoteClient>,
        workspace: WorkspaceKey,
    ) -> Result<Self, super::RemoteError> {
        let (sender, mut receiver) = async_mpsc::unbounded_channel();
        let registered_workspace = workspace.clone();
        crate::async_runtime::spawn(async move {
            while let Some(operation) = receiver.recv().await {
                match operation {
                    Operation::Acquire(registration) => {
                        if matches!(*registration.lock_or_recover(), Registration::Withdrawn) {
                            continue;
                        }
                        let result = recovery::acquire(&client.requests, &registered_workspace)
                            .await
                            .map_err(|error| remote_failed(error.into()));
                        if result.is_err() {
                            client.disconnect("recovery registration did not complete");
                        }
                        let withdrawn = {
                            let mut state = registration.lock_or_recover();
                            if matches!(*state, Registration::Withdrawn) {
                                result.ok()
                            } else {
                                *state = match result {
                                    Ok(grant) => Registration::Ready(grant),
                                    Err(error) => Registration::Failed(error),
                                };
                                None
                            }
                        };
                        if let Some(grant) = withdrawn {
                            // Drop during an in-flight acquire cannot leak custody
                            // or let a replacement overtake its withdrawal ACK.
                            release_async(&client, grant).await;
                        }
                    }
                    Operation::Release(grant) => release_async(&client, grant).await,
                }
            }
        });
        Ok(Self { sender, workspace })
    }

    pub(super) fn acquire(
        &self,
        workspace: &WorkspaceKey,
        submit: impl Fn(QueuedCommand) -> Result<RequestHandle<CommandResult>, BackendError>
        + Send
        + Sync
        + 'static,
        stop: Arc<AtomicBool>,
    ) -> Result<QueueRecoveryConsumer, BackendError> {
        if workspace != &self.workspace || stop.load(Ordering::Acquire) {
            return Err(BackendError::new(
                ErrorCode::Denied,
                "recovery workspace is not active",
            ));
        }
        let registration = Arc::new(Mutex::new(Registration::Pending));
        self.sender
            .send(Operation::Acquire(registration.clone()))
            .map_err(|_| closed())?;
        let released_registration = registration.clone();
        let sender = self.sender.clone();
        let workspace = workspace.clone();
        Ok(QueueRecoveryConsumer::new(
            move |command| {
                if stop.load(Ordering::Acquire) {
                    return Err(closed());
                }
                let key = match &command {
                    Command::ClaimQueueRecovery { key }
                    | Command::AcknowledgeQueueRecovery { key, .. } => key,
                    _ => {
                        return Err(BackendError::new(
                            ErrorCode::InvalidInput,
                            "not a queue recovery command",
                        ));
                    }
                };
                if key.lease.session.workspace != workspace {
                    return Err(BackendError::new(
                        ErrorCode::InvalidInput,
                        "queue recovery workspace mismatch",
                    ));
                }
                // Registration and release ACKs may take network time, but
                // controller admission never waits. Existing bounded retries
                // retry the same consumer after this placeholder becomes ready.
                let grant = match &*registration.lock_or_recover() {
                    Registration::Pending => {
                        return Err(BackendError::new(
                            ErrorCode::Busy,
                            "recovery registration is pending",
                        ));
                    }
                    Registration::Ready(grant) => *grant,
                    Registration::Failed(error) => return Err(error.clone()),
                    Registration::Withdrawn => return Err(closed()),
                };
                submit(QueuedCommand {
                    command,
                    permission_grant: None,
                    recovery_grant: Some(grant),
                })
            },
            move || {
                let mut state = released_registration.lock_or_recover();
                if let Registration::Ready(grant) =
                    std::mem::replace(&mut *state, Registration::Withdrawn)
                {
                    let _ = sender.send(Operation::Release(grant));
                }
            },
        ))
    }
}

async fn release_async(client: &RemoteClient, grant: u64) {
    if recovery::release(&client.requests, grant).await.is_err() {
        client.disconnect("recovery withdrawal could not be acknowledged");
    }
}
fn closed() -> BackendError {
    BackendError::new(ErrorCode::Closed, "the recovery control lane is closed")
}
