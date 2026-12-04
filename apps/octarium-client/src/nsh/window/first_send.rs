//! Presentation of one new-workspace send. The worker and close policy keep
//! custody of the original operation independently of what the window shows.
use std::{sync::Arc, time::Instant};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_sync::PoisonExt;
use octarium_ui_sessions::first_prompt::FirstPromptReading;

use super::*;
use crate::runtime::session::FirstPromptReceipt;

// Delivery can precede the listed tab or its transcript indefinitely (for
// example if an observation is lost). Give way to ordinary navigation then.
const READING_GRACE: Duration = Duration::from_secs(3);
pub(in crate::nsh) const FIRST_SEND_DOCK_TIME: Duration = Duration::from_millis(240);

#[derive(Clone)]
pub(super) struct Handoff {
    receipt: FirstPromptReceipt,
    stage: Stage,
    dock_started_at: Option<Instant>,
    dock_progress: f32,
    delivered_at: Option<Instant>,
}

#[derive(Clone)]
enum Stage {
    Registering,
    Opening {
        request: u64,
        workspace: WorkspaceKey,
    },
    Creating {
        scope: Scope,
        source: LeafSelection,
        submission: u64,
    },
    Reading {
        scope: Scope,
        leaf: LeafId,
        reading: FirstPromptReading,
    },
    Abandoned,
}

/// Compare the actual selection, not a revision updated by a deferred
/// effect after the workspace switch that started this send.
#[derive(Clone)]
struct LeafSelection {
    leaf: LeafId,
    primary_surface: bool,
    selected: Option<SessionKey>,
}

impl LeafSelection {
    fn capture(owner: &ViewState) -> Self {
        Self {
            leaf: owner.leaf_id(),
            primary_surface: owner.primary_surface.get_untracked(),
            selected: owner.selected.get_untracked(),
        }
    }

    fn matches(&self, state: &ViewState) -> bool {
        let active = state.active();
        active.leaf_id() == self.leaf
            && active.primary_surface.get_untracked() == self.primary_surface
            && active.selected.get_untracked() == self.selected
    }
}

#[derive(Clone)]
struct Scope {
    request: u64,
    service: ServiceId,
    workspace: WorkspaceKey,
}

impl Scope {
    fn matches(&self, model: &Model) -> bool {
        model.request == self.request
            && model.selected.as_ref() == Some(&self.workspace)
            && model.service.as_ref() == Some(&self.service)
            && model.status == Status::Observing
    }
}

impl ViewState {
    #[cfg(test)]
    pub(in crate::nsh) fn fixture_start_first_send_dock(&self, animate: bool) {
        self.start_first_send(FirstPromptReceipt::default(), animate);
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture_first_send_observed(&self) {
        let receipt = self
            .first_send
            .with_untracked(|send| send.as_ref().unwrap().receipt.clone());
        self.page.set(Page::Workspace);
        self.first_send_creating(&receipt, 1);
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture_first_send_created(&self, key: SessionKey) {
        assert!(self.active().admit_session(key.clone()));
        self.first_send_followed(1, key, Some(1));
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture_complete_first_send(&self) {
        let send = self.first_send.get_untracked().unwrap();
        let Stage::Reading {
            reading: FirstPromptReading { session, .. },
            ..
        } = send.stage
        else {
            panic!("the first session must already be admitted");
        };
        *send.receipt.lock_or_recover() = Some(true);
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
        self.first_send.set(Some(Handoff {
            receipt,
            stage: Stage::Registering,
            dock_started_at: animate_dock.then(nsh_core::time::now),
            dock_progress: if animate_dock { 0.0 } else { 1.0 },
            delivered_at: None,
        }));
    }

    pub(in crate::nsh) fn first_send_held(&self) -> bool {
        self.first_send.with(|send| {
            send.as_ref()
                .is_some_and(|send| !matches!(send.stage, Stage::Abandoned))
        })
    }

    /// Cubic ease-out in the retained draft layout; `None` is its idle position.
    pub(in crate::nsh) fn first_send_dock_progress(&self) -> Option<f32> {
        self.first_send.with(|send| {
            send.as_ref()
                .filter(|send| !matches!(send.stage, Stage::Abandoned))
                .map(|send| send.dock_progress)
        })
    }

    pub(super) fn first_send_pending(&self) -> bool {
        self.first_send.with_untracked(|send| {
            send.as_ref()
                .is_some_and(|send| send.receipt.lock_or_recover().is_none())
        })
    }

    pub(in crate::nsh) fn first_send_owns_navigation(&self, receipt: &FirstPromptReceipt) -> bool {
        self.first_send.with_untracked(|send| {
            send.as_ref().is_some_and(|send| {
                Arc::ptr_eq(&send.receipt, receipt) && !matches!(send.stage, Stage::Abandoned)
            })
        })
    }

    pub(super) fn first_send_opening(&self, request: u64, workspace: WorkspaceKey) {
        self.first_send.update(|send| {
            if let Some(send) = send.as_mut() {
                send.stage = Stage::Opening { request, workspace };
            }
        });
    }

    pub(super) fn first_send_creating(&self, receipt: &FirstPromptReceipt, submission: u64) {
        if !self.first_send_owns_navigation(receipt) {
            return;
        }
        let Some(scope) = self.model.with_untracked(|model| {
            Some(Scope {
                request: model.request,
                service: model.service.clone()?,
                workspace: model.selected.clone()?,
            })
        }) else {
            return;
        };
        let source = LeafSelection::capture(self);
        self.first_send.update(|send| {
            if let Some(send) = send.as_mut() {
                send.stage = Stage::Creating {
                    scope,
                    source,
                    submission,
                };
            }
        });
    }

    pub(super) fn first_send_can_follow(&self, submission: u64, model: &Model) -> bool {
        self.first_send
            .with_untracked(|send| match send.as_ref().map(|send| &send.stage) {
                Some(Stage::Creating {
                    scope,
                    source,
                    submission: expected,
                }) if *expected == submission && source.leaf == self.leaf_id() => {
                    scope.matches(model) && source.matches(self)
                }
                _ => true,
            })
    }

    pub(super) fn first_send_followed(
        &self,
        submission: u64,
        session: SessionKey,
        incarnation: Option<u64>,
    ) {
        let owner = self.active();
        self.first_send.update(|send| {
            if let Some(send) = send
                && let Stage::Creating {
                    scope,
                    submission: expected,
                    ..
                } = &send.stage
                && *expected == submission
            {
                send.stage = Stage::Reading {
                    scope: scope.clone(),
                    leaf: owner.leaf_id(),
                    reading: FirstPromptReading {
                        session,
                        incarnation,
                    },
                };
            }
        });
    }

    /// Do not let default dock selection race the correlated creation receipt.
    pub(super) fn first_send_waiting_for_session(&self, model: &Model) -> bool {
        self.first_send
            .with_untracked(|send| match send.as_ref().map(|send| &send.stage) {
                Some(Stage::Opening { request, workspace }) => {
                    model.request == *request && model.selected.as_ref() == Some(workspace)
                }
                Some(Stage::Creating { scope, .. }) => scope.matches(model),
                _ => false,
            })
    }

    /// Drop only automatic presentation/navigation, not an admitted command.
    pub(in crate::nsh) fn abandon_first_send(&self) {
        let Some(mut send) = self.first_send.get_untracked() else {
            return;
        };
        if matches!(send.stage, Stage::Abandoned) {
            return;
        }
        if let Stage::Creating {
            source, submission, ..
        } = &send.stage
        {
            let awaiting = self.for_leaf(source.leaf.0).session_awaiting;
            if awaiting.get_untracked() == Some(*submission) {
                awaiting.set(None);
            }
        }
        send.stage = Stage::Abandoned;
        self.first_send.set(Some(send));
    }

    /// The incoming Inspector may use only the newly observed workspace.
    pub(in crate::nsh) fn first_send_inspector_ready(&self) -> bool {
        self.model.with(|model| {
            self.first_send
                .with(|send| match send.as_ref().map(|send| &send.stage) {
                    Some(Stage::Creating { scope, .. } | Stage::Reading { scope, .. }) => {
                        scope.matches(model)
                    }
                    _ => false,
                })
        })
    }

    /// Reveal the retained header only for the correlated, currently selected leaf.
    pub(in crate::nsh) fn first_send_header_leaf(&self) -> Option<LeafId> {
        let leaf = self
            .first_send
            .with(|send| match send.as_ref().map(|send| &send.stage) {
                Some(Stage::Reading { leaf, .. }) => Some(*leaf),
                _ => None,
            })?;
        let session = self.model.with(|model| self.first_send_reading(model))?;
        let active = self.active();
        (active.leaf_id() == leaf
            && active.primary_surface.get()
            && active
                .selected
                .with(|selected| selected.as_ref() == Some(&session)))
        .then_some(leaf)
    }

    /// This is the only detail that may be requested solely for the handoff.
    pub(in crate::nsh) fn first_send_reading(&self, model: &Model) -> Option<SessionKey> {
        let send = self.first_send.get()?;
        let Stage::Reading { scope, reading, .. } = send.stage else {
            return None;
        };
        (scope.matches(model) && reading.observed(&model.sessions).is_some())
            .then_some(reading.session)
    }

    pub(super) fn poll_first_send(&self) {
        let Some(mut send) = self.first_send.get_untracked() else {
            return;
        };
        let outcome = *send.receipt.lock_or_recover();
        if matches!(send.stage, Stage::Abandoned) {
            if outcome.is_some() {
                self.first_send.set(None);
            }
            return;
        }
        if outcome == Some(false) {
            if !self.draft_composing.get_untracked() {
                self.abandon_first_send();
                self.first_send.set(None);
            }
            return;
        }
        let valid = self.model.with_untracked(|model| match &send.stage {
            Stage::Registering => self.page.get_untracked() == Page::LocalDraft,
            Stage::Opening { request, workspace } => {
                model.request == *request && model.selected.as_ref() == Some(workspace)
            }
            Stage::Creating { scope, source, .. } => scope.matches(model) && source.matches(self),
            Stage::Reading {
                scope,
                leaf,
                reading,
            } => {
                let owner = self.active();
                scope.matches(model)
                    && owner.leaf_id() == *leaf
                    && owner.primary_surface.get_untracked()
                    && owner.selected.get_untracked().as_ref() == Some(&reading.session)
                    && reading.observed(&model.sessions).is_some()
            }
            Stage::Abandoned => true,
        });
        if !valid {
            self.abandon_first_send();
            return;
        }
        let now = nsh_core::time::now();
        let progress = send.dock_started_at.map_or(1.0, |at| {
            let linear = now.saturating_duration_since(at).as_secs_f32()
                / FIRST_SEND_DOCK_TIME.as_secs_f32();
            1.0 - (1.0 - linear.clamp(0.0, 1.0)).powi(3)
        });
        let moved = progress != send.dock_progress;
        send.dock_progress = progress;
        if outcome != Some(true) || self.draft_composing.get_untracked() {
            if moved {
                self.first_send.set(Some(send));
            }
            return;
        }
        let ready = if let Stage::Reading { reading, .. } = &send.stage {
            self.model.with_untracked(|model| {
                reading.ready(
                    &model.sessions,
                    model.history.contains_key(&reading.session),
                )
            })
        } else {
            false
        };
        if (ready && progress == 1.0)
            || send
                .delivered_at
                .is_some_and(|at| now.saturating_duration_since(at) >= READING_GRACE)
        {
            if !ready {
                self.abandon_first_send();
            }
            self.first_send.set(None);
        } else if send.delivered_at.is_none() || moved {
            send.delivered_at.get_or_insert(now);
            self.first_send.set(Some(send));
        }
    }
}

#[cfg(test)]
mod tests;
