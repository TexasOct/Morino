use std::{
    fmt,
    sync::{atomic::Ordering, mpsc::TrySendError},
};

use anyhow::Result;
use octarium_domain::SessionId;
use octarium_logging::IdentityKind;
use serde_json::Value;

use super::{RuntimeStatus, RuntimeSupervisor};
use crate::{
    instrumentation::{COMMAND_ADMITTED, COMMAND_REJECTED},
    protocol::ExtensionUiResponse,
};

/// A command could not be handed to a Pi runtime.
///
/// Delivery is bounded and non-blocking, so the UI thread never stalls on a
/// saturated or dead Pi process. A failed delivery never registers a pending
/// request and never reaches the process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeCommandError {
    /// No live runtime is registered for the session.
    NotRunning { session_id: SessionId },
    /// The session's command queue is full; the command was dropped.
    Backpressure {
        session_id: SessionId,
        capacity: usize,
    },
    /// The runtime's process worker is gone; the runtime must be restarted.
    Disconnected { session_id: SessionId },
    /// Shutdown is in progress; commands must not be sent to the old process.
    Stopping { session_id: SessionId },
    /// The command was not a JSON object.
    InvalidCommand,
}

impl RuntimeCommandError {
    /// Session whose runtime rejected the command, when one is known.
    pub fn session_id(&self) -> Option<&SessionId> {
        match self {
            Self::NotRunning { session_id }
            | Self::Backpressure { session_id, .. }
            | Self::Disconnected { session_id }
            | Self::Stopping { session_id } => Some(session_id),
            Self::InvalidCommand => None,
        }
    }

    /// True when the command was dropped because the queue was full.
    pub fn is_backpressure(&self) -> bool {
        matches!(self, Self::Backpressure { .. })
    }

    /// True when the runtime can no longer accept commands and must be restarted.
    pub fn is_disconnected(&self) -> bool {
        matches!(self, Self::Disconnected { .. })
    }

    /// True when no runtime was registered for the session.
    pub fn is_not_running(&self) -> bool {
        matches!(self, Self::NotRunning { .. })
    }
}

impl fmt::Display for RuntimeCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning { session_id } => {
                write!(f, "session {session_id} has no running Pi process")
            }
            Self::Backpressure {
                session_id,
                capacity,
            } => write!(
                f,
                "Pi RPC command queue for session {session_id} is full ({capacity} pending commands); the command was not delivered"
            ),
            Self::Disconnected { session_id } => write!(
                f,
                "Pi RPC process for session {session_id} is not accepting commands"
            ),
            Self::Stopping { session_id } => write!(f, "session {session_id} is stopping"),
            Self::InvalidCommand => f.write_str("Pi RPC command must be a JSON object"),
        }
    }
}

impl std::error::Error for RuntimeCommandError {}

impl RuntimeSupervisor {
    /// Send one command through the session's bounded queue without blocking.
    ///
    /// The pending request is registered only after the command reaches the
    /// process worker, so a full or disconnected queue cannot leave a phantom
    /// request behind.
    pub fn send_command(
        &mut self,
        session_id: &SessionId,
        mut command: Value,
    ) -> std::result::Result<String, RuntimeCommandError> {
        let kind = command
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let id = format!("gui-{}", self.next_request_id);
        self.next_request_id += 1;
        let Some(object) = command.as_object_mut() else {
            let events = self.session_events(session_id);
            if let Some(logger) = &events.logger {
                logger.emit(
                    &COMMAND_REJECTED,
                    &events.producer.context(
                        logger,
                        &session_id.0,
                        match self.status(session_id) {
                            RuntimeStatus::Running { generation }
                            | RuntimeStatus::Stopping { generation } => generation,
                            RuntimeStatus::NotRunning => 0,
                        },
                    ),
                    |f| {
                        f.label("kind", "unknown");
                        f.label("reason", "invalid");
                    },
                );
            }
            return Err(RuntimeCommandError::InvalidCommand);
        };
        object
            .entry("id")
            .or_insert_with(|| Value::String(id.clone()));
        let actual_id = object
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();

        let admission = self.deliver(session_id, command);
        let events = self.session_events(session_id);
        if let Some(logger) = &events.logger {
            let generation = match self.status(session_id) {
                RuntimeStatus::Running { generation } | RuntimeStatus::Stopping { generation } => {
                    generation
                }
                RuntimeStatus::NotRunning => 0,
            };
            let mut context = events.producer.context(logger, &session_id.0, generation);
            let parent = logger
                .reference(
                    IdentityKind::RuntimeOwner,
                    None,
                    &events.producer.owner_key(),
                )
                .expect("bounded owner");
            if let Some(id) = logger.reference(IdentityKind::RpcRequest, Some(&parent), &actual_id)
            {
                context = context.with_reference(IdentityKind::RpcRequest, id);
            }
            logger.emit(
                if admission.is_ok() {
                    &COMMAND_ADMITTED
                } else {
                    &COMMAND_REJECTED
                },
                &context,
                |f| {
                    f.label("kind", crate::instrumentation::command_kind(&kind));
                    f.label(
                        "reason",
                        match &admission {
                            Ok(()) => "none",
                            Err(RuntimeCommandError::NotRunning { .. }) => "not_running",
                            Err(RuntimeCommandError::Backpressure { .. }) => "backpressure",
                            Err(RuntimeCommandError::Disconnected { .. }) => "disconnected",
                            Err(RuntimeCommandError::Stopping { .. }) => "stopping",
                            Err(RuntimeCommandError::InvalidCommand) => "invalid",
                        },
                    );
                },
            );
        }
        admission?;
        self.pending
            .insert((session_id.clone(), actual_id.clone()), kind);
        Ok(actual_id)
    }

    /// Hand one already-built command to the process worker without registering
    /// a pending request. Used by fire-and-forget responses.
    fn deliver(
        &self,
        session_id: &SessionId,
        command: Value,
    ) -> std::result::Result<(), RuntimeCommandError> {
        let runtime = self.runtimes.get(session_id).ok_or_else(|| {
            if self.stopping.contains_key(session_id) {
                RuntimeCommandError::Stopping {
                    session_id: session_id.clone(),
                }
            } else {
                RuntimeCommandError::NotRunning {
                    session_id: session_id.clone(),
                }
            }
        })?;
        if runtime.worker.reaped.load(Ordering::Acquire) {
            return Err(RuntimeCommandError::Stopping {
                session_id: session_id.clone(),
            });
        }
        match runtime.command_tx.try_send(command) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(RuntimeCommandError::Backpressure {
                session_id: session_id.clone(),
                capacity: runtime.command_capacity,
            }),
            Err(TrySendError::Disconnected(_)) => Err(RuntimeCommandError::Disconnected {
                session_id: session_id.clone(),
            }),
        }
    }

    /// Deliver an extension reply without registering an ordinary pending request.
    pub fn extension_response_typed(
        &mut self,
        session_id: &SessionId,
        response: ExtensionUiResponse,
    ) -> Result<()> {
        self.deliver(session_id, serde_json::to_value(response)?)
            .map_err(anyhow::Error::from)
    }
}
