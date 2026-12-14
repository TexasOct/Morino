//! Deferred history admission owns its lease/deadline independently of settings.
use std::time::{Duration, Instant};

use octarium_agent_protocol::SessionIntent;
use octarium_api::{BackendError, ErrorCode};

use super::source::HistoryReadSource;
use crate::LocalBackendWorker;
use crate::domain::SessionId;
use crate::sessions::service::CommandAttemptError;
use crate::sessions::service::ExecutionFeedback;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

fn should_recover_head_from_refusal(command: &SessionIntent, feedback: &ExecutionFeedback) -> bool {
    matches!(
        command,
        SessionIntent::ReadHistory {
            anchor: octarium_agent_protocol::HistoryAnchor::After(_),
        }
    ) && matches!(
        feedback,
        ExecutionFeedback::Rejected(message) if message == "invalid runtime command"
    )
}

pub(in crate::backend) struct DeferredHistoryRead {
    source: HistoryReadSource,
    context: u64,
    deadline: Instant,
    command: SessionIntent,
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn send_history_read(
        &mut self,
        id: &SessionId,
        command: SessionIntent,
    ) -> Result<Option<String>, BackendError> {
        debug_assert!(matches!(command, SessionIntent::ReadHistory { .. }));
        let source = self.capture_history_read_source(id)?;
        if !self.history_read_source_is_current(id, &source) {
            return Err(BackendError::new(
                ErrorCode::NotRunning,
                "Agent history source changed before read",
            ));
        }
        let context = self
            .state
            .sessions
            .sessions
            .get(id)
            .ok_or_else(|| {
                BackendError::new(ErrorCode::NotOpen, "Session ended before history read")
            })?
            .settings
            .context;
        match self
            .state
            .services
            .runtime
            .try_send_command(id, command.clone())
        {
            Ok(receipt) => {
                self.record_accepted_history_read(id, &receipt, source);
                self.note_prompt_bootstrap_history(id, context, &receipt, &command);
                Ok(Some(receipt))
            }
            Err(CommandAttemptError::MutexWouldBlock) => {
                // Repeated contention must not renew the original admission deadline.
                self.state
                    .history
                    .deferred_history_reads
                    .entry(id.clone())
                    .or_insert(DeferredHistoryRead {
                        source,
                        context,
                        deadline: Instant::now() + Duration::from_secs(30),
                        command,
                    });
                Ok(None)
            }
            Err(CommandAttemptError::Refused(feedback)) => {
                if should_recover_head_from_refusal(&command, &feedback)
                    && self.state.history.history_recovery.insert(id.clone())
                {
                    return self.send_history_read(
                        id,
                        SessionIntent::ReadHistory {
                            anchor: octarium_agent_protocol::HistoryAnchor::Head,
                        },
                    );
                }
                self.refuse_history_read(id, context, feedback)
                    .map(|()| None)
            }
        }
    }

    fn refuse_history_read(
        &mut self,
        id: &SessionId,
        context: u64,
        feedback: ExecutionFeedback,
    ) -> Result<(), BackendError> {
        let detail = format!("Could not read agent history: {feedback:?}");
        let current = self
            .state
            .sessions
            .sessions
            .get(id)
            .is_some_and(|r| r.settings.context == context);
        self.fail_history_projection(id, current, &detail);
        self.finish_failed_history_read(id);
        Err(BackendError::new(
            if feedback == ExecutionFeedback::Busy {
                ErrorCode::Busy
            } else {
                ErrorCode::ReadFailed
            },
            detail,
        ))
    }

    fn finish_failed_history_read(&mut self, id: &SessionId) {
        self.state.history.history_recovery.remove(id);
        // A newer attachment/explicit refresh may be waiting behind this read.
        // End the failed owner first, then admit that independent obligation.
        if self.state.history.history_refresh.remove(id) {
            self.refresh_settings_history(id);
        }
    }

    pub(in crate::backend) fn advance_history_reads(
        &mut self,
        now: Instant,
        changed: &mut Vec<SessionId>,
    ) {
        for (id, read) in std::mem::take(&mut self.state.history.deferred_history_reads) {
            let current = self.history_read_source_is_current(&id, &read.source);
            if !current {
                self.state.history.history_refresh.remove(&id);
                self.state.history.history_recovery.remove(&id);
                continue;
            }
            if now >= read.deadline {
                let current_context =
                    self.state.sessions.sessions[&id].settings.context == read.context;
                self.fail_history_projection(&id, current_context, "Agent history timed out");
                self.finish_failed_history_read(&id);
                if !changed.contains(&id) {
                    changed.push(id);
                }
                continue;
            }
            match self
                .state
                .services
                .runtime
                .try_send_command(&id, read.command.clone())
            {
                Ok(receipt) => {
                    let context = self.state.sessions.sessions[&id].settings.context;
                    self.record_accepted_history_read(&id, &receipt, read.source);
                    self.note_prompt_bootstrap_history(&id, context, &receipt, &read.command);
                }
                Err(CommandAttemptError::MutexWouldBlock) => {
                    self.state.history.deferred_history_reads.insert(id, read);
                }
                Err(CommandAttemptError::Refused(feedback)) => {
                    if should_recover_head_from_refusal(&read.command, &feedback)
                        && self.state.history.history_recovery.insert(id.clone())
                    {
                        let _ = self.send_history_read(
                            &id,
                            SessionIntent::ReadHistory {
                                anchor: octarium_agent_protocol::HistoryAnchor::Head,
                            },
                        );
                    } else {
                        let _ = self.refuse_history_read(&id, read.context, feedback);
                        if !changed.contains(&id) {
                            changed.push(id);
                        }
                    }
                }
            }
        }
    }
}
