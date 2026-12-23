//! Evidence for the read-only member stream. Neither an attached process, a
//! command ACK, nor settlement alone is proof that a task succeeded.
use std::num::NonZeroU64;

use octarium_api::observe::summary::{TaskEvidence, Work};
use octarium_domain::session::{event::SessionEvent, message::MessageRole};

use super::SessionResource;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Task {
    sequence: u64,
    active: bool,
    outcome: Option<TaskEvidence>,
}

impl Task {
    pub(super) fn observe(&mut self, event: &SessionEvent) {
        use TaskEvidence::*;
        match event {
            SessionEvent::AgentStart | SessionEvent::TurnStart => {
                if !self.active {
                    self.sequence = self
                        .sequence
                        .checked_add(1)
                        .expect("task generation exhausted");
                    self.active = true;
                }
                self.outcome = None;
            }
            SessionEvent::MessageEnd { message }
                if self.active && message.role == MessageRole::Assistant =>
            {
                self.outcome = if message.was_aborted() {
                    Some(Interrupted)
                } else if message.was_failed() {
                    Some(Failed)
                } else if message.stop_reason.as_deref() == Some("stop") {
                    Some(Succeeded)
                } else {
                    None
                };
            }
            SessionEvent::RetryStart { .. } if self.active => self.outcome = None,
            SessionEvent::AgentSettled => self.active = false,
            _ => (),
        }
    }

    fn work(self, generation: u64, attached: bool) -> Work {
        match (NonZeroU64::new(generation), NonZeroU64::new(self.sequence)) {
            (Some(runtime_generation), Some(task_generation)) => Work::Task {
                runtime_generation,
                task_generation,
                evidence: if self.active {
                    if attached {
                        TaskEvidence::Running
                    } else {
                        TaskEvidence::Interrupted
                    }
                } else {
                    self.outcome.unwrap_or(TaskEvidence::Unknown)
                },
            },
            _ => Work::Unknown,
        }
    }
}

impl SessionResource {
    pub fn member_work(&self) -> Work {
        self.runtime
            .task
            .work(self.runtime.generation, self.runtime.attached)
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::session::message::NormalizedMessage;
    use serde_json::Value;

    use super::*;

    #[test]
    fn settlement_needs_final_evidence_and_exit_is_not_success() {
        let mut task = Task::default();
        let evidence = |task: Task, attached| match task.work(1, attached) {
            Work::Task {
                task_generation,
                evidence,
                ..
            } => (task_generation.get(), evidence),
            _ => panic!("expected task"),
        };
        task.observe(&SessionEvent::AgentStart);
        task.observe(&SessionEvent::TurnStart);
        assert_eq!(evidence(task, true), (1, TaskEvidence::Running));
        assert_eq!(evidence(task, false), (1, TaskEvidence::Interrupted));
        task.observe(&SessionEvent::AgentSettled);
        assert_eq!(evidence(task, true), (1, TaskEvidence::Unknown));
        for (i, (reason, expected)) in [
            ("stop", TaskEvidence::Succeeded),
            ("aborted", TaskEvidence::Interrupted),
            ("error", TaskEvidence::Failed),
        ]
        .into_iter()
        .enumerate()
        {
            task.observe(&SessionEvent::TurnStart);
            let mut message = NormalizedMessage::new(MessageRole::Assistant, vec![], Value::Null);
            message.stop_reason = Some(reason.into());
            task.observe(&SessionEvent::MessageEnd { message });
            task.observe(&SessionEvent::AgentSettled);
            assert_eq!(evidence(task, false), (i as u64 + 2, expected));
        }
    }
}
