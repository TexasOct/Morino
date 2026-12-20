//! First prompt in an already selected workspace. The worker owns delivery,
//! so leaving this page never cancels or resubmits an admitted command.
use super::SessionBinding;
use crate::{
    composer::{
        local_draft::LocalDraftEditor,
        view::{
            ComposerFocus, ComposerFont, ComposerOptions, DraftComposerPanel, composer_column,
            draft_completion_panel, draft_panel_with_ref,
        },
    },
    controller::{
        creation::{FirstPromptReceipt, FirstSession},
        mailbox::SessionMailbox,
    },
    store::SessionsStore,
    window::{
        draft::{self, DraftSettlement, PendingDraft},
        first_prompt::{
            CreationFollow, CreationFollowContext, Handoff, LeafSelection, Observation, Poll,
            PollContext, creation_follow,
        },
    },
};
use nsh_core::prelude::*;
use octarium_api::{SessionKey, WorkspaceKey};
use octarium_i18n::message::MessageId;
use octarium_ui_core::runtime::scope::ScopeStamp;
use octarium_ui_kit::{design::FeedbackLevel, style};
use octarium_ui_surface::plugin::{GuardKind, HostBridge, HostCommand};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Instant,
};

mod attachments;
pub(super) mod catalog;
#[cfg(test)]
mod tests;
use crate::composer::view::DraftAttachment;
use octarium_api::workspace::drafts::{
    WorkspaceDraftAttachment, WorkspaceDraftPayload, WorkspaceDraftTarget,
};

#[derive(Default)]
struct Document {
    entries: Vec<DraftAttachment>,
    target: Option<WorkspaceDraftTarget>,
    text: String,
    revision: u64,
    pending: PendingDraft,
}

struct Follow {
    scope: ScopeStamp,
    submission: u64,
    active: LeafSelection,
    handoff: Handoff,
}

fn observation(scope: &ScopeStamp) -> Observation<'_> {
    Observation {
        request: scope.request,
        workspace: scope.workspace.as_ref(),
        service: scope.service.as_ref(),
        observing: true,
    }
}

pub(super) struct Drafts {
    documents: RefCell<HashMap<WorkspaceKey, Document>>,
    follow: RefCell<Option<Follow>>,
    unsettled: Cell<usize>,
    pub busy: Signal<bool>,
    pub reading: Signal<Option<SessionKey>>,
    pub preferred: Signal<Option<SessionKey>>,
    pub editing: Signal<bool>,
}

impl Drafts {
    pub fn new() -> Self {
        Self {
            documents: Default::default(),
            follow: Default::default(),
            unsettled: Cell::new(0),
            busy: signal(false),
            reading: signal(None),
            preferred: signal(None),
            editing: signal(false),
        }
    }

    fn edit(&self, key: &WorkspaceKey, text: String) {
        let mut docs = self.documents.borrow_mut();
        let doc = docs.entry(key.clone()).or_default();
        doc.text = text;
        doc.revision += 1;
        self.editing.set(true);
    }

    fn submit(
        &self,
        scope: ScopeStamp,
        leaf: u64,
        mailbox: &SessionMailbox,
        text: String,
        mut initial: octarium_api::commands::SessionInitialState,
    ) -> Result<(), String> {
        let Some(key) = scope.workspace.as_ref() else {
            return Ok(());
        };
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
        if self.busy.get_untracked()
            || payload.is_empty()
            || !scope
                .service
                .as_ref()
                .is_some_and(|s| s.backend == key.backend)
        {
            return Ok(());
        }
        let receipt = FirstPromptReceipt::default();
        initial.name = Some(draft::initial_title(&payload.text));
        let (text, images) = payload.into_first_prompt().map_err(|e| e.to_string())?;
        let first = FirstSession {
            initial,
            text,
            images,
            receipt: receipt.clone(),
        };
        self.submit_first(scope, leaf, mailbox, first)
    }

    fn submit_first(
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

pub(super) fn page(state: Rc<SessionBinding>, host: HostBridge, leaf: u64) -> AnyElement {
    let scope = state.scope;
    let busy = state.drafts.busy;
    let copy = host.snapshot.locale;
    let creating_initial = state.creating_initial;
    let busy = computed(move || {
        busy.get()
            || creating_initial.with(|pending| {
                pending
                    .as_ref()
                    .is_some_and(|(ws, _)| scope.with(|s| s.workspace.as_ref() == Some(ws)))
            })
    });
    view()
        .absolute()
        .inset_0()
        .flex_col()
        .items_center()
        .justify_center()
        .child(when(
            move || busy.get(),
            move || {
                octarium_ui_kit::surface::loading_state(move || {
                    copy.with(|i| i.borrow_mut().tr(MessageId::WorkspaceDraftSendPending, &[]))
                })
            },
        ))
        .child(each(
            move || {
                if busy.get() {
                    None
                } else {
                    scope.get().workspace
                }
                .into_iter()
                .collect::<Vec<_>>()
            },
            |key| key.clone(),
            move |key, _| editor(state.clone(), host.clone(), leaf, key.get_untracked()),
        ))
        .into_element()
}

fn editor(
    state: Rc<SessionBinding>,
    host: HostBridge,
    leaf: u64,
    key: WorkspaceKey,
) -> impl IntoElement {
    let copy = host.snapshot.locale;
    let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    let (initial, original) = state
        .drafts
        .documents
        .borrow()
        .get(&key)
        .map(|d| (d.text.clone(), d.entries.clone()))
        .unwrap_or_default();
    let settings = catalog::Controls::new(state.clone(), &host, &key);
    let density_host = crate::composer::view::ComposerDensityHost::new();
    provide_context(density_host);
    let agent = settings.picker(crate::composer::view::ComposerPickerKind::Agent);
    let controls = view()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(style::space::XS))
        .child(agent);
    let editor = LocalDraftEditor::new(initial.clone(), &tr(MessageId::WorkspaceDraftEditorLabel));
    let body = signal(initial);
    let attachments = attachments::actions(state.clone(), &host, key.clone(), original, body);
    let entries = attachments.entries;
    let importing = attachments.importing;
    let images = computed(move || {
        entries.with(|items| {
            items
                .iter()
                .any(|e| matches!(e.attachment, WorkspaceDraftAttachment::Image { .. }))
        })
    });
    let composing = signal(false);
    let commit = signal(false);
    let native = element_ref();
    let guards = host.guards().clone();
    effect(move || {
        if composing.get() {
            let lease = guards.acquire(GuardKind::ImeComposition);
            cleanup(move || drop(lease));
        }
    });
    let scope = state.scope;
    let connected = host.snapshot.connected;
    let busy = state.drafts.busy;
    let store = state.window.store;
    let available = state.handle.is_some();
    let target = key.clone();
    let occlusion = use_context::<octarium_ui_kit::occlusion::Occlusion>();
    let disabled = computed(move || {
        if !connected.get()
            || occlusion.is_some_and(|cover| cover.blocked())
            || busy.get()
            || importing.get()
            || scope.with(|s| s.workspace.as_ref() != Some(&target))
            || !available
            || scope.with(|s| s.service.is_none())
            || store.with(|s| s.creating.is_some())
        {
            return true;
        }
        settings.initial(images.get()).is_none()
            || !body.with(|text| {
                (editor.has_sendable_text(text) || !entries.with(Vec::is_empty))
                    && editor.ready_for_send(text)
            })
    });
    let error = Rc::new(move |message: String| {
        let phase = host.snapshot.link_phase.get_untracked();
        match octarium_ui_surface::plugin::evaluate_error_text(
            octarium_ui_surface::plugin::RequestKind::Mutation,
            &message,
            phase,
        ) {
            octarium_ui_surface::plugin::FailureDisposition::Silent => {}
            octarium_ui_surface::plugin::FailureDisposition::WakeSilently => {
                host.dispatch(HostCommand::RequestReconnect);
            }
            octarium_ui_surface::plugin::FailureDisposition::WakeAndNotify(text) => {
                host.dispatch(HostCommand::RequestReconnect);
                host.dispatch(HostCommand::ShowToast {
                    message: text,
                    level: FeedbackLevel::Error,
                });
            }
            octarium_ui_surface::plugin::FailureDisposition::Notify(text) => {
                host.dispatch(HostCommand::ShowToast {
                    message: text,
                    level: FeedbackLevel::Error,
                });
            }
        }
    });
    let send = {
        let state = state.clone();
        let key = key.clone();
        let error = error.clone();
        Rc::new(move || {
            if disabled.get_untracked() || composing.get_untracked() || busy.get_untracked() {
                return;
            }
            let text = body.get_untracked();
            if !editor.ready_for_text(&text) {
                return;
            }
            let Some(initial) = settings.initial(images.get_untracked()) else {
                return;
            };
            let Some(handle) = &state.handle else { return };
            let current = scope.get_untracked();
            if current.workspace.as_ref() == Some(&key)
                && let Err(message) =
                    state
                        .drafts
                        .submit(current, leaf, handle.mailbox(), text, initial)
            {
                error(message)
            }
        })
    };
    let press = send.clone();
    let after = send.clone();
    effect(move || {
        if !composing.get() && commit.get() {
            commit.set(false);
            after();
        }
    });
    if let Some(handle) = state.handle.clone() {
        let search_key = key.clone();
        let search_scope = computed(move || {
            let current = scope.get();
            let workspace = current.workspace?;
            if search_key != workspace {
                return None;
            }
            current
                .service
                .as_ref()
                .is_some_and(|s| s.backend == workspace.backend)
                .then_some((current.request, workspace))
        });
        editor.connect_workspace_file_search(
            search_scope,
            Rc::new(move |request, workspace, query, limit| {
                handle.search_workspace_files(request, workspace, query, limit)
            }),
        );
    }
    let source = editor.source(
        move |text| {
            state.drafts.edit(&key, text.clone());
            body.set(text)
        },
        move |value| composing.set(value),
        move |message| {
            commit.set(false);
            error(message)
        },
        move |paste| (attachments.paste)(paste),
        move || send(),
    );
    let font = use_context::<ComposerFont>()
        .map(|v| v.0)
        .unwrap_or_else(|| computed(|| None));
    let draft_focus = ComposerFocus {
        ready: computed(move || !busy.get()),
    };
    let draft_completions = draft_completion_panel(
        Rc::new(move || editor.completion_rows()),
        Rc::new(move || editor.completion_selected_intent()),
        Rc::new(move |intent| editor.completion_selected(intent)),
        Rc::new(move |intent| editor.accept_completion(intent)),
        Rc::new(move || editor.completion_disabled()),
    );
    composer_column()
        .child(controls)
        .child(settings.hint(images))
        .child(draft_completions)
        .child(draft_panel_with_ref(
            DraftComposerPanel {
                source,
                measurement: editor.measurement(),
                options: ComposerOptions {
                    ui_font_family: font,
                    focus: Some(draft_focus),
                },
                copy,
                attachments: entries.read_only(),
                image_label: tr(MessageId::WorkspaceDraftImage),
                remove_attachment: attachments.remove,
                add_attachment: attachments.pick,
                add_attachment_disabled: attachments.disabled,
            },
            settings.picker(crate::composer::view::ComposerPickerKind::Model),
            settings.picker(crate::composer::view::ComposerPickerKind::Thinking),
            when(
                move || settings.has_options(),
                move || settings.picker(crate::composer::view::ComposerPickerKind::Options),
            ),
            dynamic(move || {
                let press = press.clone();
                style::send_action_with_status(disabled, computed(move || busy.get()))
                    .disabled(move || disabled.get())
                    .accessibility_label(move || {
                        Some(tr(MessageId::WorkspaceDraftSendAccessibility).into())
                    })
                    .on_press(move || {
                        if composing.get_untracked() {
                            commit.set(true);
                            native.command("commitComposition", serde_json::Value::Null);
                        } else {
                            press()
                        }
                    })
                    .into_element()
            })
            .into_element(),
            native,
        ))
}
