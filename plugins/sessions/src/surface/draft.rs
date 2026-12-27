//! First prompt in an already selected workspace. The worker owns delivery,
//! so leaving this page never cancels or resubmits an admitted command.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    time::Instant,
};

use morino_api::{
    SessionKey, WorkspaceKey,
    commands::SessionInitialState,
    workspace::drafts::{WorkspaceDraftAttachment, WorkspaceDraftPayload},
};
use morino_ui_core::runtime::{draft::DraftOrigin, scope::ScopeStamp};
use nsh_core::prelude::*;

use crate::{
    controller::{
        creation::{FirstPromptReceipt, FirstSession},
        mailbox::SessionMailbox,
    },
    window::store::SessionsStore,
    window::{
        draft::{self, DraftSettlement, PendingDraft},
        first_prompt::{
            CreationFollow, CreationFollowContext, Handoff, LeafSelection, Observation, Poll,
            PollContext, creation_follow,
        },
    },
};

pub(super) mod catalog;
#[cfg(test)]
mod tests;

/// Equal payloads may appear more than once. The occurrence, not the payload,
/// identifies an attachment for its entire lifetime.
#[derive(Clone, PartialEq, Eq)]
pub struct DraftAttachment {
    pub occurrence: u64,
    pub attachment: WorkspaceDraftAttachment,
}

pub struct DraftWorktreeRequest {
    pub origin: DraftOrigin,
    pub title: String,
    pub worktree_base: String,
}

type DraftWorktreeFuture = Pin<Box<dyn Future<Output = Result<(WorkspaceKey, u64), String>>>>;

pub struct DraftWorktreeProvisioner(pub Rc<dyn Fn(DraftWorktreeRequest) -> DraftWorktreeFuture>);

#[derive(Default)]
struct Document {
    entries: Vec<DraftAttachment>,
    text: String,
    revision: u64,
    pending: PendingDraft,
}

fn observation(scope: &ScopeStamp) -> Observation<'_> {
    Observation {
        request: scope.request,
        workspace: scope.workspace.as_ref(),
        service: scope.service.as_ref(),
        observing: true,
    }
}

struct Follow {
    scope: ScopeStamp,
    submission: u64,
    active: LeafSelection,
    handoff: Handoff,
}

pub(crate) struct Drafts {
    documents: RefCell<HashMap<WorkspaceKey, Document>>,
    follow: RefCell<Option<Follow>>,
    unsettled: Cell<usize>,
    reset_workspace: RefCell<Option<String>>,
    pub busy: Signal<bool>,
    pub reading: Signal<Option<SessionKey>>,
    pub preferred: Signal<Option<SessionKey>>,
    pub editing: Signal<bool>,
    pub reset_seq: Signal<u64>,
}

impl Drafts {
    pub fn new() -> Self {
        Self {
            documents: Default::default(),
            follow: Default::default(),
            unsettled: Cell::new(0),
            reset_workspace: RefCell::new(None),
            busy: signal(false),
            reading: signal(None),
            preferred: signal(None),
            editing: signal(false),
            reset_seq: signal(0),
        }
    }

    #[cfg(test)]
    fn edit(&self, key: &WorkspaceKey, text: String) {
        let mut docs = self.documents.borrow_mut();
        let doc = docs.entry(key.clone()).or_default();
        doc.text = text;
        doc.revision += 1;
        self.editing.set(true);
    }

    pub(crate) fn last_reset(&self) -> (u64, Option<String>) {
        (
            self.reset_seq.get_untracked(),
            self.reset_workspace.borrow().clone(),
        )
    }

    pub(crate) fn submit_from_bridge(
        &self,
        scope: ScopeStamp,
        mailbox: &SessionMailbox,
        text: String,
    ) -> Result<(), String> {
        self.submit(scope, 0, mailbox, text, SessionInitialState::default())
    }

    fn prepare_first_session(
        &self,
        key: &WorkspaceKey,
        text: String,
        mut initial: SessionInitialState,
    ) -> Result<Option<(String, FirstSession)>, String> {
        let attachments = self
            .documents
            .borrow()
            .get(key)
            .map(|doc| {
                doc.entries
                    .iter()
                    .map(|item| item.attachment.clone())
                    .collect()
            })
            .unwrap_or_default();
        let payload = WorkspaceDraftPayload { text, attachments };
        if payload.is_empty() {
            return Ok(None);
        }
        let title = draft::initial_title(&payload.text);
        initial.name = Some(title.clone());
        let (text, images) = payload.into_first_prompt().map_err(|e| e.to_string())?;
        Ok(Some((
            title,
            FirstSession {
                initial,
                text,
                images,
                receipt: FirstPromptReceipt::default(),
            },
        )))
    }

    fn submit(
        &self,
        scope: ScopeStamp,
        leaf: u64,
        mailbox: &SessionMailbox,
        text: String,
        initial: SessionInitialState,
    ) -> Result<(), String> {
        let Some(key) = scope.workspace.as_ref() else {
            return Ok(());
        };
        if self.busy.get_untracked()
            || !scope
                .service
                .as_ref()
                .is_some_and(|s| s.backend == key.backend)
        {
            return Ok(());
        }
        let Some((_, first)) = self.prepare_first_session(key, text, initial)? else {
            return Ok(());
        };
        self.submit_first(scope, leaf, mailbox, first)
    }

    pub(super) fn submit_first(
        &self,
        scope: ScopeStamp,
        leaf: u64,
        mailbox: &SessionMailbox,
        first: FirstSession,
    ) -> Result<(), String> {
        let Some(key) = scope.workspace.as_ref() else {
            return Ok(());
        };
        if self.busy.get_untracked()
            || !scope
                .service
                .as_ref()
                .is_some_and(|s| s.backend == key.backend)
        {
            return Ok(());
        }
        let receipt = first.receipt.clone();
        let submission = mailbox.try_create(key.clone(), Some(first))?;
        let mut docs = self.documents.borrow_mut();
        let doc = docs.entry(key.clone()).or_default();
        let active = LeafSelection {
            leaf,
            primary_surface: true,
            selected: None,
        };
        let mut handoff = Handoff::new(receipt.clone());
        handoff.creating(&receipt, observation(&scope), active.clone(), submission);
        doc.pending = Some((receipt, doc.revision));
        self.unsettled.set(self.unsettled.get() + 1);
        *self.follow.borrow_mut() = Some(Follow {
            scope,
            submission,
            active,
            handoff,
        });
        self.busy.set(true);
        self.editing.set(false);
        self.preferred.set(None);
        Ok(())
    }

    pub fn switched(&self) {
        self.follow.borrow_mut().take();
        self.reading.set(None);
        self.preferred.set(None);
        self.editing.set(false);
        self.busy.set(false);
    }

    pub fn poll(&self, scope: &ScopeStamp, store: Signal<SessionsStore>) {
        if self.unsettled.get() == 0 {
            return;
        }
        let mut follow = self.follow.borrow_mut();
        if let Some(send) = follow.as_mut() {
            let observed = observation(scope);
            let result = store.with_untracked(|s| {
                if send.active.selected.is_none()
                    && send.scope.matches(scope)
                    && let CreationFollow::Ready(row) = creation_follow(
                        send.submission,
                        s.created.as_ref(),
                        s.creation_settled,
                        &s.rows,
                        CreationFollowContext {
                            handoff: Some(&send.handoff),
                            observation: observed,
                            active: &send.active,
                            leaf: send.active.leaf,
                            navigation_blocked: false,
                        },
                    )
                    && Some(&row.key.workspace) == scope.workspace.as_ref()
                {
                    send.handoff.followed(
                        send.active.leaf,
                        send.submission,
                        row.key.clone(),
                        row.incarnation,
                    );
                    send.active.selected = Some(row.key.clone());
                    self.reading.set(Some(row.key.clone()));
                }
                send.handoff.poll(
                    PollContext {
                        observation: observed,
                        on_draft: true,
                        active: &send.active,
                        rows: &s.rows,
                        composing: false,
                    },
                    || (Instant::now(), true),
                    |key| s.history.contains_key(key),
                )
            });
            if matches!(
                result,
                Poll::Finish | Poll::Abandon | Poll::AbandonAndFinish
            ) {
                if matches!(result, Poll::Finish) {
                    self.preferred.set(send.active.selected.clone());
                }
                self.reading.set(None);
                follow.take();
            }
        }
        let mut docs = self.documents.borrow_mut();
        for (workspace, doc) in docs.iter_mut() {
            if doc.pending.is_none() {
                continue;
            }
            let outcome = draft::settle_submission(
                &mut doc.pending,
                doc.revision,
                |receipt| {
                    follow
                        .as_ref()
                        .is_some_and(|send| send.handoff.owns_navigation(receipt))
                },
                || false,
            );
            if outcome.is_some() {
                self.unsettled.set(self.unsettled.get() - 1);
            }
            match outcome {
                Some(DraftSettlement::Reset) => {
                    doc.text.clear();
                    doc.entries.clear();
                    *self.reset_workspace.borrow_mut() = serde_json::to_string(workspace).ok();
                    self.reset_seq.update(|n| *n = n.wrapping_add(1));
                }
                Some(DraftSettlement::Keep) if Some(workspace) == scope.workspace.as_ref() => {
                    self.editing.set(true)
                }
                _ => {}
            }
        }
        docs.retain(|_, doc| {
            !doc.text.is_empty() || !doc.entries.is_empty() || doc.pending.is_some()
        });
        self.busy.set(
            scope
                .workspace
                .as_ref()
                .and_then(|key| docs.get(key))
                .is_some_and(|doc| doc.pending.is_some()),
        );
    }
}
