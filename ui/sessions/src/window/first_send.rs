//! Window state for a first prompt that creates or opens a workspace.
use std::time::Instant;

use octarium_api::{SessionKey, WorkspaceKey};
use octarium_ui_window::dock::tiling::LeafId;

use crate::{
    controller::creation::FirstPromptReceipt,
    reading::row::SessionRow,
    window::first_prompt::{
        CreationFollow, CreationFollowContext, LeafSelection, Observation, Poll, PollContext,
        creation_follow,
    },
};

use super::{FirstSend, SessionsWindowState};

/// Clear this exact creation wait when presentation releases its navigation.
/// The admitted receipt remains owned by the prompt/close path.
pub struct ReleasedCreation {
    pub leaf: LeafId,
    pub submission: u64,
}

pub struct FollowCreation<'a, 'ctx> {
    pub submission: u64,
    pub created: Option<&'a (u64, SessionKey)>,
    pub settled: u64,
    pub rows: &'a [SessionRow],
    pub observation: Observation<'ctx>,
    pub active: &'ctx LeafSelection,
    pub leaf: LeafId,
    pub navigation_blocked: bool,
}

impl SessionsWindowState {
    pub fn start_first_send(&self, receipt: FirstPromptReceipt, animate_dock: bool, now: Instant) {
        self.first_send
            .set(Some(FirstSend::new(receipt, animate_dock, now)));
    }

    pub fn first_send_held(&self) -> bool {
        self.first_send
            .with(|send| send.as_ref().is_some_and(|send| send.prompt.held()))
    }

    pub fn first_send_dock_progress(&self) -> Option<f32> {
        self.first_send.with(|send| {
            send.as_ref()
                .filter(|send| send.prompt.held())
                .map(|send| send.dock_progress)
        })
    }

    pub fn first_send_pending(&self) -> bool {
        self.first_send
            .with_untracked(|send| send.as_ref().is_some_and(|send| send.prompt.pending()))
    }

    pub fn first_send_owns_navigation(&self, receipt: &FirstPromptReceipt) -> bool {
        self.first_send.with_untracked(|send| {
            send.as_ref()
                .is_some_and(|send| send.prompt.owns_navigation(receipt))
        })
    }

    pub fn first_send_opening(&self, request: u64, workspace: WorkspaceKey) {
        self.first_send.update(|send| {
            if let Some(send) = send {
                send.prompt.opening(request, workspace);
            }
        });
    }

    pub fn first_send_creating(
        &self,
        receipt: &FirstPromptReceipt,
        observation: Observation<'_>,
        owner: LeafSelection,
        submission: u64,
    ) {
        let Some(mut send) = self.first_send.get_untracked() else {
            return;
        };
        if send
            .prompt
            .creating(receipt, observation, owner, submission)
        {
            self.first_send.set(Some(send));
        }
    }

    pub fn follow_creation<'a>(&self, input: FollowCreation<'a, '_>) -> CreationFollow<'a> {
        self.first_send.with_untracked(|send| {
            creation_follow(
                input.submission,
                input.created,
                input.settled,
                input.rows,
                CreationFollowContext {
                    handoff: send.as_ref().map(|send| &send.prompt),
                    observation: input.observation,
                    active: input.active,
                    leaf: input.leaf,
                    navigation_blocked: input.navigation_blocked,
                },
            )
        })
    }

    pub fn first_send_followed(
        &self,
        leaf: LeafId,
        submission: u64,
        session: SessionKey,
        incarnation: Option<u64>,
    ) {
        self.first_send.update(|send| {
            if let Some(send) = send {
                send.prompt.followed(leaf, submission, session, incarnation);
            }
        });
    }

    pub fn first_send_waiting_for_session(&self, observation: Observation<'_>) -> bool {
        self.first_send.with_untracked(|send| {
            send.as_ref()
                .is_some_and(|send| send.prompt.waits_for_creation(observation))
        })
    }

    pub fn abandon_first_send(&self, release: impl FnOnce(ReleasedCreation)) {
        let Some(mut send) = self.first_send.get_untracked() else {
            return;
        };
        if !send.prompt.held() {
            return;
        }
        if let Some((leaf, submission)) = send.prompt.abandon() {
            release(ReleasedCreation { leaf, submission });
        }
        self.first_send.set(Some(send));
    }

    pub fn first_send_inspector_ready(&self, observation: Observation<'_>) -> bool {
        self.first_send.with(|send| {
            send.as_ref()
                .is_some_and(|send| send.prompt.inspector_ready(observation))
        })
    }

    pub fn first_send_header_leaf(
        &self,
        observation: Observation<'_>,
        rows: &[SessionRow],
        active: impl FnOnce() -> LeafSelection,
    ) -> Option<LeafId> {
        self.first_send
            .with(|send| send.as_ref()?.prompt.header_leaf(observation, rows, active))
    }

    pub fn first_send_reading(
        &self,
        observation: Observation<'_>,
        rows: &[SessionRow],
    ) -> Option<SessionKey> {
        self.first_send
            .with(|send| send.as_ref()?.prompt.reading(observation, rows).cloned())
    }

    pub fn poll_first_send(
        &self,
        context: PollContext<'_>,
        has_history: impl FnOnce(&SessionKey) -> bool,
        now: impl FnOnce() -> Instant,
        release: impl FnOnce(ReleasedCreation),
    ) {
        let Some(mut send) = self.first_send.get_untracked() else {
            return;
        };
        let mut progress = send.dock_progress;
        let dock_started_at = send.dock_started_at;
        let poll = send.prompt.poll(
            context,
            || {
                let now = now();
                let (next_progress, settled) = FirstSend::dock_progress_for(dock_started_at, now);
                progress = next_progress;
                (now, settled)
            },
            has_history,
        );
        match poll {
            Poll::Unchanged => {}
            Poll::Animate { delivered_now } => {
                if delivered_now || progress != send.dock_progress {
                    send.dock_progress = progress;
                    self.first_send.set(Some(send));
                }
            }
            Poll::Abandon => self.abandon_first_send(release),
            Poll::Finish => self.first_send.set(None),
            Poll::AbandonAndFinish => {
                self.abandon_first_send(release);
                self.first_send.set(None);
            }
        }
    }
}
