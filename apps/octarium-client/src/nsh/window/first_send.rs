//! Presentation of one new-workspace send. The worker and close policy keep
//! custody of the original operation independently of what the window shows.
use octarium_api::WorkspaceKey;
#[cfg(test)]
use octarium_sync::PoisonExt;
#[cfg(test)]
use octarium_ui_sessions::first_prompt::READING_GRACE;
use octarium_ui_sessions::first_prompt::{
    CreationFollow, CreationFollowContext, LeafSelection, Observation, Poll, PollContext,
    creation_follow,
};
pub(in crate::nsh) use octarium_ui_sessions::window::FIRST_SEND_DOCK_TIME;
pub(super) use octarium_ui_sessions::window::FirstSend;

use super::FirstPromptReceipt;
use super::*;

fn leaf_selection(owner: &ViewState) -> LeafSelection {
    LeafSelection {
        leaf: owner.leaf_id(),
        primary_surface: owner.primary_surface.get_untracked(),
        selected: owner.selected.get_untracked(),
    }
}

fn observation(model: &Model) -> Observation<'_> {
    Observation {
        request: model.request,
        workspace: model.selected.as_ref(),
        service: model.service.as_ref(),
        observing: model.status == Status::Observing,
    }
}

impl ViewState {
    #[cfg(test)]
    pub(in crate::nsh) fn fixture_start_first_send_dock(
        &self,
        receipt: FirstPromptReceipt,
        animate: bool,
    ) {
        self.start_first_send(receipt, animate);
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture_first_send_observed(&self, receipt: &FirstPromptReceipt) {
        self.page.set(Page::Workspace);
        self.first_send_creating(receipt, 1);
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture_first_send_created(&self, key: SessionKey) {
        assert!(self.active().admit_session(key.clone()));
        self.first_send_followed(1, key, Some(1));
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture_complete_first_send(&self, receipt: &FirstPromptReceipt) {
        let session = self
            .model
            .with_untracked(|model| self.first_send_reading(model))
            .expect("the first session must already be admitted");
        *receipt.lock_or_recover() = Some(true);
        self.model.update(|m| {
            m.sessions
                .iter_mut()
                .find(|row| row.key == session)
                .unwrap()
                .transcript = tests::user_transcript();
            m.history.insert(session, tests::baseline());
        });
        self.poll_first_send();
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture_poll_first_send_dock(&self) {
        self.poll_first_send();
    }

    pub(super) fn start_first_send(&self, receipt: FirstPromptReceipt, animate_dock: bool) {
        self.sessions_window().first_send.set(Some(FirstSend::new(
            receipt,
            animate_dock,
            nsh_core::time::now(),
        )));
    }

    pub(in crate::nsh) fn first_send_held(&self) -> bool {
        self.sessions_window()
            .first_send
            .with(|send| send.as_ref().is_some_and(|send| send.prompt.held()))
    }

    /// Cubic ease-out in the retained draft layout; `None` is its idle position.
    pub(in crate::nsh) fn first_send_dock_progress(&self) -> Option<f32> {
        self.sessions_window().first_send.with(|send| {
            send.as_ref()
                .filter(|send| send.prompt.held())
                .map(|send| send.dock_progress)
        })
    }

    pub(super) fn first_send_pending(&self) -> bool {
        self.sessions_window()
            .first_send
            .with_untracked(|send| send.as_ref().is_some_and(|send| send.prompt.pending()))
    }

    pub(in crate::nsh) fn first_send_owns_navigation(&self, receipt: &FirstPromptReceipt) -> bool {
        self.sessions_window().first_send.with_untracked(|send| {
            send.as_ref()
                .is_some_and(|send| send.prompt.owns_navigation(receipt))
        })
    }

    pub(super) fn first_send_opening(&self, request: u64, workspace: WorkspaceKey) {
        self.sessions_window().first_send.update(|send| {
            if let Some(send) = send {
                send.prompt.opening(request, workspace);
            }
        });
    }

    pub(super) fn first_send_creating(&self, receipt: &FirstPromptReceipt, submission: u64) {
        let Some(mut send) = self.sessions_window().first_send.get_untracked() else {
            return;
        };
        if self.model.with_untracked(|model| {
            send.prompt.creating(
                receipt,
                observation(model),
                leaf_selection(self),
                submission,
            )
        }) {
            self.sessions_window().first_send.set(Some(send));
        }
    }

    pub(super) fn creation_follow<'a>(
        &self,
        submission: u64,
        model: &'a Model,
    ) -> CreationFollow<'a> {
        self.sessions_window().first_send.with_untracked(|send| {
            creation_follow(
                submission,
                model.created.as_ref(),
                model.creation_settled,
                &model.sessions,
                CreationFollowContext {
                    handoff: send.as_ref().map(|send| &send.prompt),
                    observation: observation(model),
                    active: &leaf_selection(&self.active()),
                    leaf: self.leaf_id(),
                    navigation_blocked: self.navigation_blocked(),
                },
            )
        })
    }

    pub(super) fn first_send_followed(
        &self,
        submission: u64,
        session: SessionKey,
        incarnation: Option<u64>,
    ) {
        let owner = self.active();
        self.sessions_window().first_send.update(|send| {
            if let Some(send) = send {
                send.prompt
                    .followed(owner.leaf_id(), submission, session, incarnation);
            }
        });
    }

    /// Do not let default dock selection race the correlated creation receipt.
    pub(super) fn first_send_waiting_for_session(&self, model: &Model) -> bool {
        self.sessions_window().first_send.with_untracked(|send| {
            send.as_ref()
                .is_some_and(|send| send.prompt.waits_for_creation(observation(model)))
        })
    }

    pub(in crate::nsh) fn abandon_first_send(&self) {
        let Some(mut send) = self.sessions_window().first_send.get_untracked() else {
            return;
        };
        if !send.prompt.held() {
            return;
        }
        if let Some((leaf, submission)) = send.prompt.abandon() {
            let awaiting = self.for_leaf(leaf.0).session_awaiting;
            if awaiting.get_untracked() == Some(submission) {
                awaiting.set(None);
            }
        }
        self.sessions_window().first_send.set(Some(send));
    }

    pub(in crate::nsh) fn first_send_inspector_ready(&self) -> bool {
        self.model.with(|model| {
            self.sessions_window().first_send.with(|send| {
                send.as_ref()
                    .is_some_and(|send| send.prompt.inspector_ready(observation(model)))
            })
        })
    }

    pub(in crate::nsh) fn first_send_header_leaf(&self) -> Option<LeafId> {
        self.sessions_window().first_send.with(|send| {
            let send = send.as_ref()?;
            self.model.with(|model| {
                send.prompt
                    .header_leaf(observation(model), &model.sessions, || {
                        let active = self.active();
                        LeafSelection {
                            leaf: active.leaf_id(),
                            primary_surface: active.primary_surface.get(),
                            selected: active.selected.get(),
                        }
                    })
            })
        })
    }

    pub(in crate::nsh) fn first_send_reading(&self, model: &Model) -> Option<SessionKey> {
        self.sessions_window().first_send.with(|send| {
            send.as_ref()?
                .prompt
                .reading(observation(model), &model.sessions)
                .cloned()
        })
    }

    pub(super) fn poll_first_send(&self) {
        let Some(mut send) = self.sessions_window().first_send.get_untracked() else {
            return;
        };
        let mut progress = send.dock_progress;
        let dock_started_at = send.dock_started_at;
        let poll = self.model.with_untracked(|model| {
            send.prompt.poll(
                PollContext {
                    observation: observation(model),
                    on_draft: self.page.get_untracked() == Page::LocalDraft,
                    active: &leaf_selection(&self.active()),
                    rows: &model.sessions,
                    composing: self.draft_composing.get_untracked(),
                },
                || {
                    let now = nsh_core::time::now();
                    let (next_progress, settled) =
                        FirstSend::dock_progress_for(dock_started_at, now);
                    progress = next_progress;
                    (now, settled)
                },
                |session| model.history.contains_key(session),
            )
        });
        match poll {
            Poll::Unchanged => {}
            Poll::Animate { delivered_now } => {
                if delivered_now || progress != send.dock_progress {
                    send.dock_progress = progress;
                    self.sessions_window().first_send.set(Some(send));
                }
            }
            Poll::Abandon => self.abandon_first_send(),
            Poll::Finish => self.sessions_window().first_send.set(None),
            Poll::AbandonAndFinish => {
                self.abandon_first_send();
                self.sessions_window().first_send.set(None);
            }
        }
    }
}

#[cfg(test)]
mod tests;
