//! Close custody: aggregate what is closing, ask once, poll jobs to rest.

use crate::{
    frame::close::{CloseDecision, CloseJob, CloseProgress, ClosePrompt},
    plugin::InstanceKey,
};

/// Where one target's close is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClosePhase {
    AwaitingConfirmation,
    Running,
    Closed,
    Cancelled,
    Failed(String),
}

impl ClosePhase {
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::AwaitingConfirmation | Self::Running)
    }
}

/// One admitted close.
pub struct CloseEntry {
    pub id: u64,
    pub target: InstanceKey,
    /// Smaller closes first in the aggregate dialog.
    pub weight: i32,
    pub prompt: Option<ClosePrompt>,
    pub job: Option<Box<dyn CloseJob>>,
    pub phase: ClosePhase,
}

impl CloseEntry {
    pub fn is_pending(&self) -> bool {
        self.phase.is_pending()
    }
}

/// What one poll settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseOutcome {
    Closed(InstanceKey),
    Cancelled(InstanceKey),
    Failed(InstanceKey, String),
}

/// The frame's close queue. It never learns what a job does.
#[derive(Default)]
pub struct CloseQueue {
    next: u64,
    entries: Vec<CloseEntry>,
}

impl CloseQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(
        &mut self,
        target: InstanceKey,
        weight: i32,
        prompt: Option<ClosePrompt>,
        job: Option<Box<dyn CloseJob>>,
    ) -> u64 {
        self.next += 1;
        let id = self.next;
        let phase = if prompt.is_some() {
            ClosePhase::AwaitingConfirmation
        } else {
            ClosePhase::Running
        };
        self.entries.push(CloseEntry {
            id,
            target,
            weight,
            prompt,
            job,
            phase,
        });
        id
    }

    pub fn entries(&self) -> &[CloseEntry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn pending(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.is_pending())
            .count()
    }

    /// One dialog for everything awaiting an answer, heaviest consequence
    /// last (the smallest weight's copy is the frame).
    pub fn summary(&self) -> Option<ClosePrompt> {
        let mut awaiting: Vec<&CloseEntry> = self
            .entries
            .iter()
            .filter(|entry| entry.phase == ClosePhase::AwaitingConfirmation)
            .collect();
        awaiting.sort_by_key(|entry| entry.weight);
        let base = awaiting.first()?.prompt.clone()?;
        let mut items: Vec<_> = awaiting
            .iter()
            .filter_map(|entry| entry.prompt.as_ref())
            .flat_map(|prompt| prompt.items.clone())
            .collect();
        items.sort_by_key(|item| item.weight);
        Some(ClosePrompt { items, ..base })
    }

    /// Run every confirmed mutation.
    pub fn confirm(&mut self) {
        for entry in &mut self.entries {
            if entry.phase != ClosePhase::AwaitingConfirmation {
                continue;
            }
            match &entry.job {
                // A decision prompt waits for `decide`.
                Some(job) if job.needs_decision() => {}
                Some(job) => {
                    entry.phase = match job.confirm() {
                        Ok(()) => ClosePhase::Running,
                        Err(reason) => ClosePhase::Failed(reason),
                    };
                }
                None => entry.phase = ClosePhase::Closed,
            }
        }
    }

    /// Answer a save/discard/keep prompt.
    pub fn decide(&mut self, decision: CloseDecision) {
        for entry in &mut self.entries {
            if entry.phase != ClosePhase::AwaitingConfirmation {
                continue;
            }
            let Some(job) = &entry.job else {
                entry.phase = if decision == CloseDecision::KeepOpen {
                    ClosePhase::Cancelled
                } else {
                    ClosePhase::Closed
                };
                continue;
            };
            if job.needs_decision() {
                match job.decide(decision) {
                    Ok(()) => {
                        entry.phase = if decision == CloseDecision::KeepOpen {
                            ClosePhase::Cancelled
                        } else {
                            ClosePhase::Running
                        };
                    }
                    Err(error) => entry.phase = ClosePhase::Failed(error),
                }
            } else {
                match decision {
                    CloseDecision::KeepOpen => {
                        let _ = job.cancel();
                        entry.phase = ClosePhase::Cancelled;
                    }
                    _ => {
                        entry.phase = match job.confirm() {
                            Ok(()) => ClosePhase::Running,
                            Err(reason) => ClosePhase::Failed(reason),
                        };
                    }
                }
            }
        }
    }

    /// Leave every target as it was.
    pub fn cancel(&mut self) {
        for entry in &mut self.entries {
            if !entry.is_pending() {
                continue;
            }
            if let Some(job) = &entry.job
                && job.cancel().is_err()
            {
                continue;
            }
            entry.phase = ClosePhase::Cancelled;
        }
    }

    /// Poll running jobs and settle finished ones.
    pub fn poll(&mut self) -> Vec<CloseOutcome> {
        for entry in &mut self.entries {
            if entry.phase != ClosePhase::Running {
                continue;
            }
            let Some(job) = &entry.job else {
                entry.phase = ClosePhase::Closed;
                continue;
            };
            match job.poll() {
                CloseProgress::Pending => {}
                CloseProgress::Closed => entry.phase = ClosePhase::Closed,
                CloseProgress::Cancelled => entry.phase = ClosePhase::Cancelled,
                CloseProgress::Failed(error) => entry.phase = ClosePhase::Failed(error),
            }
        }

        let mut settled = Vec::new();
        self.entries.retain(|entry| match &entry.phase {
            ClosePhase::Closed => {
                settled.push(CloseOutcome::Closed(entry.target.clone()));
                false
            }
            ClosePhase::Cancelled => {
                settled.push(CloseOutcome::Cancelled(entry.target.clone()));
                false
            }
            ClosePhase::Failed(error) => {
                settled.push(CloseOutcome::Failed(entry.target.clone(), error.clone()));
                false
            }
            ClosePhase::AwaitingConfirmation | ClosePhase::Running => true,
        });
        settled
    }

    /// Drop a failed entry after its message was shown.
    pub fn dismiss(&mut self, id: u64) {
        self.entries.retain(|entry| entry.id != id);
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::{ClosePhase, CloseQueue};
    use crate::{
        frame::close::{CloseDecision, CloseJob, CloseProgress, ClosePrompt},
        plugin::InstanceKey,
        plugin::ResourceKey,
    };
    use octarium_i18n::message::UiText;

    struct DecisionJob {
        decisions: Rc<RefCell<Vec<CloseDecision>>>,
        progress: Rc<RefCell<CloseProgress>>,
    }

    impl CloseJob for DecisionJob {
        fn poll(&self) -> CloseProgress {
            self.progress.borrow().clone()
        }

        fn confirm(&self) -> Result<(), String> {
            Err("decision required".to_owned())
        }

        fn cancel(&self) -> Result<(), String> {
            Ok(())
        }

        fn needs_decision(&self) -> bool {
            true
        }

        fn decide(&self, decision: CloseDecision) -> Result<(), String> {
            self.decisions.borrow_mut().push(decision);
            Ok(())
        }
    }

    fn prompt() -> ClosePrompt {
        ClosePrompt::new(
            UiText::verbatim("Close"),
            UiText::verbatim("Save"),
            UiText::verbatim("Keep"),
        )
    }

    fn target() -> InstanceKey {
        InstanceKey::new(Some("workspace".to_owned()), ResourceKey::new("mock", "a"))
    }

    #[test]
    fn a_decision_prompt_saves_then_runs_and_keep_open_cancels() {
        let decisions = Rc::new(RefCell::new(Vec::new()));
        let progress = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut queue = CloseQueue::new();
        queue.push(
            target(),
            10,
            Some(prompt()),
            Some(Box::new(DecisionJob {
                decisions: decisions.clone(),
                progress: progress.clone(),
            })),
        );

        // A plain confirm never starts a job that still needs a decision.
        queue.confirm();
        assert_eq!(queue.entries()[0].phase, ClosePhase::AwaitingConfirmation);

        queue.decide(CloseDecision::Save);
        assert_eq!(*decisions.borrow(), [CloseDecision::Save]);
        assert_eq!(queue.entries()[0].phase, ClosePhase::Running);
        *progress.borrow_mut() = CloseProgress::Closed;
        assert_eq!(queue.poll().len(), 1);

        let decisions = Rc::new(RefCell::new(Vec::new()));
        let mut queue = CloseQueue::new();
        queue.push(
            target(),
            10,
            Some(prompt()),
            Some(Box::new(DecisionJob {
                decisions: decisions.clone(),
                progress: Rc::new(RefCell::new(CloseProgress::Pending)),
            })),
        );
        queue.decide(CloseDecision::KeepOpen);
        assert_eq!(*decisions.borrow(), [CloseDecision::KeepOpen]);
        assert_eq!(queue.entries()[0].phase, ClosePhase::Cancelled);
    }
}
