//! Dispatch lives at window scope. A remount never initiates a send.
use std::{future::Future, pin::Pin, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::workspace::drafts::{
    WorkspaceDraftAgent, WorkspaceDraftAttachment, WorkspaceDraftId, WorkspaceDraftIntent,
    WorkspaceDraftPersistence, WorkspaceDraftProjectSelection, WorkspaceProvisioningId,
};
use octarium_ui_core::runtime::draft::DraftOrigin;
use octarium_ui_core::store::WorkspaceDraftStore;

use super::LocalDraft;

pub struct DraftSubmission {
    pub store: WorkspaceDraftStore,
    pub draft: WorkspaceDraftId,
    pub revision: u64,
    pub origin: DraftOrigin,
    pub inspect: Option<WorkspaceProvisioningId>,
}

type ResultFuture = Pin<Box<dyn Future<Output = Result<(), String>>>>;
#[derive(Clone, PartialEq)]
pub(super) struct Pending {
    operation: WorkspaceProvisioningId,
    pub(super) project: WorkspaceDraftProjectSelection,
}
impl From<WorkspaceDraftIntent> for Pending {
    fn from(i: WorkspaceDraftIntent) -> Self {
        Self {
            operation: i.operation,
            project: WorkspaceDraftProjectSelection {
                backend: i.target.backend,
                project: i.target.project,
            },
        }
    }
}

impl LocalDraft {
    pub fn install_delivery(
        self: &Rc<Self>,
        deliver: impl Fn(DraftSubmission) -> ResultFuture + 'static,
    ) {
        let local = self.clone();
        effect(move || {
            if !local.sending.get() {
                return;
            }
            let Some(submission) = local.queued.borrow_mut().take() else {
                return;
            };
            let store = submission.store.clone();
            let id = submission.draft.clone();
            let future = deliver(submission);
            let state = local.clone();
            spawn(async move {
                let result = future.await;
                // An uncertain write can still have reached disk. Always reload
                // before exposing either Send or Inspect to the editor.
                let loaded = match store.load(store.primary_window()) {
                    Ok(job) => job.await,
                    Err(e) => Err(e),
                };
                if state.sending.try_get().is_none() {
                    return;
                }
                let ok = result.is_ok();
                batch(|| {
                    match loaded {
                        Ok(Some(doc)) if doc.draft == id || (ok && doc.intent.is_none()) => {
                            *state.slot.borrow_mut() = Some((store, doc.draft, doc.revision));
                            state.pending.set(doc.intent.map(Into::into));
                            state.content.set(doc.content);
                            state.feedback.set(result.err());
                        }
                        Err(e) => state.error.set(Some(e.to_string())),
                        _ => state
                            .error
                            .set(Some("Workspace draft changed during delivery".into())),
                    }
                    state.sending.set(false);
                });
            });
        });
        self.installed.set(true);
    }
    pub(in crate::surface) fn origin(&self) -> Option<DraftOrigin> {
        let selected = self
            .pending
            .get()
            .map(|p| p.project)
            .or_else(|| self.selection.get())?;
        self.projects.with(|rows| {
            rows.iter()
                .find(|(_, row)| {
                    row.project == selected.project && row.registry.backend == selected.backend
                })
                .map(|(_, row)| row.clone())
        })
    }
    pub(in crate::surface) fn can_submit(&self) -> bool {
        if !self.installed.get()
            || self.sending.get()
            || self.error.get().is_some()
            || self.dirty.get() != self.durable.get()
        {
            return false;
        }
        let Some(origin) = self.origin() else {
            return false;
        };
        self.pending.get().is_some()
            || self.content.with(|d| {
                d.target.as_ref().is_some_and(|t| {
                    t.project == origin.project
                        && t.backend == origin.registry.backend
                        && matches!(&t.agent,WorkspaceDraftAgent::Session{agent} if agent=="pi")
                        && t.settings.model.is_some()
                }) && !d
                    .payload
                    .attachments
                    .iter()
                    .any(|a| matches!(a, WorkspaceDraftAttachment::TextFile { .. }))
            })
    }
    pub(in crate::surface::draft) fn submit(&self) {
        if !self.can_submit() {
            return;
        }
        let Some(origin) = self.origin() else { return };
        let Some((store, draft, revision)) = self.slot.borrow().clone() else {
            return;
        };
        *self.queued.borrow_mut() = Some(DraftSubmission {
            store,
            draft,
            revision,
            origin,
            inspect: self.pending.get_untracked().map(|p| p.operation),
        });
        self.feedback.set(None);
        self.sending.set(true);
    }
    pub(in crate::surface) fn inspecting(&self) -> bool {
        self.pending.get().is_some()
    }
}
