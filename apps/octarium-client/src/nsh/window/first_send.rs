//! Presentation of one new-workspace send. The worker and close policy keep
//! custody of the original operation independently of what the window shows.
use crate::nsh::window::feature_states;
#[cfg(test)]
use octarium_sync::PoisonExt;
#[cfg(test)]
use octarium_ui_sessions::window::first_prompt::READING_GRACE;

use super::FirstPromptReceipt;
use super::*;
pub(in crate::nsh) use octarium_ui_sessions::window::FIRST_SEND_DOCK_TIME;
use octarium_ui_sessions::window::{
    FollowCreation, ReleasedCreation,
    first_prompt::{LeafSelection, Observation, PollContext},
};

fn leaf_selection(owner: &ViewState) -> LeafSelection {
    LeafSelection {
        leaf: owner.leaf_id(),
        primary_surface: owner.primary_surface.get_untracked(),
        selected: owner.selected.get_untracked(),
    }
}

fn observation(facts: &super::model::Facts) -> Observation<'_> {
    Observation {
        request: facts.request,
        workspace: facts.selected.as_ref(),
        service: facts.service.as_ref(),
        observing: facts.observing,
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
            .first_send_reading()
            .expect("the first session must already be admitted");
        *receipt.lock_or_recover() = Some(true);
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store
                    .rows
                    .iter_mut()
                    .find(|row| row.key == session)
                    .unwrap()
                    .transcript = tests::user_transcript();
                store.history.insert(session, tests::baseline());
            });
        }
        self.poll_first_send();
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture_poll_first_send_dock(&self) {
        self.poll_first_send();
    }

    #[cfg(test)]
    pub(super) fn start_first_send(&self, receipt: FirstPromptReceipt, animate_dock: bool) {
        feature_states()
            .sessions()
            .start_first_send(receipt, animate_dock, nsh_core::time::now());
    }

    pub(in crate::nsh) fn first_send_held(&self) -> bool {
        feature_states().sessions().first_send_held()
    }

    pub(in crate::nsh) fn first_send_dock_progress(&self) -> Option<f32> {
        feature_states().sessions().first_send_dock_progress()
    }

    pub(super) fn first_send_pending(&self) -> bool {
        feature_states().sessions().first_send_pending()
    }

    pub(in crate::nsh) fn first_send_owns_navigation(&self, receipt: &FirstPromptReceipt) -> bool {
        feature_states()
            .sessions()
            .first_send_owns_navigation(receipt)
    }

    pub(super) fn first_send_creating(&self, receipt: &FirstPromptReceipt, submission: u64) {
        let facts = self.model.with_untracked(super::model::Facts::of);
        feature_states().sessions().first_send_creating(
            receipt,
            observation(&facts),
            leaf_selection(self),
            submission,
        );
    }

    pub(super) fn follow_created_session(&self) {
        let Some(submission) = self.session_awaiting.get_untracked() else {
            return;
        };
        let rows = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default();
        let created = feature_states()
            .sessions_store()
            .and_then(octarium_ui_sessions::store::created);
        let settled = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::creation_settled)
            .unwrap_or_default();
        let facts = self.model.with_untracked(super::model::Facts::of);
        feature_states().sessions().follow_created_session(
            self.session_awaiting,
            FollowCreation {
                submission,
                created: created.as_ref(),
                settled,
                rows: &rows,
                observation: observation(&facts),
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
        feature_states().sessions().first_send_followed(
            self.active().leaf_id(),
            submission,
            session,
            incarnation,
        );
    }

    pub(super) fn first_send_waiting_for_session(&self) -> bool {
        let facts = self.model.with_untracked(super::model::Facts::of);
        feature_states()
            .sessions()
            .first_send_waiting_for_session(observation(&facts))
    }

    fn release_first_send_creation(&self, release: ReleasedCreation) {
        let awaiting = self.for_leaf(release.leaf.0).session_awaiting;
        if awaiting.get_untracked() == Some(release.submission) {
            awaiting.set(None);
        }
    }

    pub(in crate::nsh) fn abandon_first_send(&self) {
        feature_states()
            .sessions()
            .abandon_first_send(|release| self.release_first_send_creation(release));
    }

    pub(in crate::nsh) fn first_send_inspector_ready(&self) -> bool {
        let facts = self.model.with(super::model::Facts::of);
        feature_states()
            .sessions()
            .first_send_inspector_ready(observation(&facts))
    }

    pub(in crate::nsh) fn first_send_header_leaf(&self) -> Option<LeafId> {
        let facts = self.model.with(super::model::Facts::of);
        let rows = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default();
        feature_states()
            .sessions()
            .first_send_header_leaf(observation(&facts), &rows, || {
                let active = self.active();
                LeafSelection {
                    leaf: active.leaf_id(),
                    primary_surface: active.primary_surface.get(),
                    selected: active.selected.get(),
                }
            })
    }

    pub(in crate::nsh) fn first_send_reading(&self) -> Option<SessionKey> {
        let facts = self.model.with_untracked(super::model::Facts::of);
        let rows = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default();
        feature_states()
            .sessions()
            .first_send_reading(observation(&facts), &rows)
    }

    pub(super) fn poll_first_send(&self) {
        let facts = self.model.with_untracked(super::model::Facts::of);
        let rows = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default();
        feature_states().sessions().poll_first_send(
            PollContext {
                observation: observation(&facts),
                on_draft: self.page.get_untracked() == Page::LocalDraft,
                active: &leaf_selection(&self.active()),
                rows: &rows,
                composing: self.draft_composing.get_untracked(),
            },
            |session| {
                feature_states()
                    .sessions_store()
                    .and_then(|store| octarium_ui_sessions::store::history_view(store, session))
                    .is_some()
            },
            nsh_core::time::now,
            |release| self.release_first_send_creation(release),
        );
    }
}

#[cfg(test)]
mod tests;
