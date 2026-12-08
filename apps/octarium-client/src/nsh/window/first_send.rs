//! Presentation of one new-workspace send. The worker and close policy keep
//! custody of the original operation independently of what the window shows.
#[cfg(test)]
use octarium_sync::PoisonExt;
pub(in crate::nsh) use octarium_ui_sessions::window::FIRST_SEND_DOCK_TIME;
#[cfg(test)]
use octarium_ui_sessions::window::first_prompt::READING_GRACE;
use octarium_ui_sessions::window::{
    FollowCreation, ReleasedCreation,
    first_prompt::{LeafSelection, Observation, PollContext},
};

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

    #[cfg(test)]
    pub(super) fn start_first_send(&self, receipt: FirstPromptReceipt, animate_dock: bool) {
        self.sessions_window()
            .start_first_send(receipt, animate_dock, nsh_core::time::now());
    }

    pub(in crate::nsh) fn first_send_held(&self) -> bool {
        self.sessions_window().first_send_held()
    }

    pub(in crate::nsh) fn first_send_dock_progress(&self) -> Option<f32> {
        self.sessions_window().first_send_dock_progress()
    }

    pub(super) fn first_send_pending(&self) -> bool {
        self.sessions_window().first_send_pending()
    }

    pub(in crate::nsh) fn first_send_owns_navigation(&self, receipt: &FirstPromptReceipt) -> bool {
        self.sessions_window().first_send_owns_navigation(receipt)
    }

    pub(super) fn first_send_creating(&self, receipt: &FirstPromptReceipt, submission: u64) {
        self.model.with_untracked(|model| {
            self.sessions_window().first_send_creating(
                receipt,
                observation(model),
                leaf_selection(self),
                submission,
            );
        });
    }

    pub(super) fn follow_created_session(&self, model: &Model) {
        let Some(submission) = self.session_awaiting.get_untracked() else {
            return;
        };
        self.sessions_window().follow_created_session(
            self.session_awaiting,
            FollowCreation {
                submission,
                created: model.created.as_ref(),
                settled: model.creation_settled,
                rows: &model.sessions,
                observation: observation(model),
                active: &leaf_selection(&self.active()),
                leaf: self.leaf_id(),
                navigation_blocked: self.navigation_blocked(),
            },
            |key| self.admit_session(key.clone()),
            |submission, row| {
                self.first_send_followed(submission, row.key.clone(), row.incarnation)
            },
            || self.abandon_first_send(),
        );
    }

    pub(super) fn first_send_followed(
        &self,
        submission: u64,
        session: SessionKey,
        incarnation: Option<u64>,
    ) {
        self.sessions_window().first_send_followed(
            self.active().leaf_id(),
            submission,
            session,
            incarnation,
        );
    }

    pub(super) fn first_send_waiting_for_session(&self, model: &Model) -> bool {
        self.sessions_window()
            .first_send_waiting_for_session(observation(model))
    }

    fn release_first_send_creation(&self, release: ReleasedCreation) {
        let awaiting = self.for_leaf(release.leaf.0).session_awaiting;
        if awaiting.get_untracked() == Some(release.submission) {
            awaiting.set(None);
        }
    }

    pub(in crate::nsh) fn abandon_first_send(&self) {
        self.sessions_window()
            .abandon_first_send(|release| self.release_first_send_creation(release));
    }

    pub(in crate::nsh) fn first_send_inspector_ready(&self) -> bool {
        self.model.with(|model| {
            self.sessions_window()
                .first_send_inspector_ready(observation(model))
        })
    }

    pub(in crate::nsh) fn first_send_header_leaf(&self) -> Option<LeafId> {
        self.model.with(|model| {
            self.sessions_window().first_send_header_leaf(
                observation(model),
                &model.sessions,
                || {
                    let active = self.active();
                    LeafSelection {
                        leaf: active.leaf_id(),
                        primary_surface: active.primary_surface.get(),
                        selected: active.selected.get(),
                    }
                },
            )
        })
    }

    pub(in crate::nsh) fn first_send_reading(&self, model: &Model) -> Option<SessionKey> {
        self.sessions_window()
            .first_send_reading(observation(model), &model.sessions)
    }

    pub(super) fn poll_first_send(&self) {
        self.model.with_untracked(|model| {
            self.sessions_window().poll_first_send(
                PollContext {
                    observation: observation(model),
                    on_draft: self.page.get_untracked() == Page::LocalDraft,
                    active: &leaf_selection(&self.active()),
                    rows: &model.sessions,
                    composing: self.draft_composing.get_untracked(),
                },
                |session| model.history.contains_key(session),
                nsh_core::time::now,
                |release| self.release_first_send_creation(release),
            );
        });
    }
}

#[cfg(test)]
mod tests;
