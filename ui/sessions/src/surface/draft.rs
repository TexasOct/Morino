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
use octarium_i18n::message::{MessageId, UiText};
use octarium_sync::PoisonExt;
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
pub(super) mod local;
#[cfg(test)]
mod tests;
use crate::composer::view::{ComposerPickerKind, DraftAttachment};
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

struct PendingWorkspaceSession {
    workspace: WorkspaceKey,
    select_request: u64,
    first: FirstSession,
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
    pending_workspace: RefCell<Option<PendingWorkspaceSession>>,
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
            pending_workspace: Default::default(),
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
        let receipt = crate::controller::creation::FirstPromptReceipt::default();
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

    pub fn queue_workspace_first_session(
        &self,
        workspace: WorkspaceKey,
        select_request: u64,
        first: FirstSession,
    ) {
        if let Some(previous) =
            self.pending_workspace
                .borrow_mut()
                .replace(PendingWorkspaceSession {
                    workspace,
                    select_request,
                    first,
                })
        {
            *previous.first.receipt.lock_or_recover() = Some(false);
        }
    }

    pub fn poll_workspace_creation(
        &self,
        scope: &ScopeStamp,
        mailbox: &SessionMailbox,
    ) -> Option<String> {
        let action = {
            let pending = self.pending_workspace.borrow();
            let entry = pending.as_ref()?;
            if scope.request < entry.select_request {
                None
            } else if scope.request == entry.select_request
                && scope.workspace.as_ref() == Some(&entry.workspace)
            {
                if scope
                    .service
                    .as_ref()
                    .is_some_and(|s| s.backend == entry.workspace.backend)
                {
                    Some(true)
                } else {
                    None
                }
            } else {
                Some(false)
            }
        }?;
        let pending = self.pending_workspace.borrow_mut().take()?;
        if !action {
            *pending.first.receipt.lock_or_recover() = Some(false);
            return None;
        }
        let receipt = pending.first.receipt.clone();
        if let Err(err) = self.submit_first(scope.clone(), 0, mailbox, pending.first) {
            *receipt.lock_or_recover() = Some(false);
            return Some(err);
        }
        None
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

pub(super) fn page(state: Rc<SessionBinding>, host: HostBridge, leaf: Option<u64>) -> AnyElement {
    let scope = state.scope;
    let local_page = computed(move || leaf.is_none() || scope.with(|s| s.workspace.is_none()));
    let busy = state.drafts.busy;
    let copy = host.snapshot.locale;
    let local = host.service::<local::LocalDraft>();
    let ready = local.as_ref().map(|s| s.ready);
    let sending = local.as_ref().map(|s| s.sending);
    if let Some(local) = local.as_ref() {
        let notify = host.clone();
        let error = local.error;
        let feedback = local.feedback;
        let last = std::cell::RefCell::new((None::<String>, None::<String>));
        effect(move || {
            let next = (error.get(), feedback.get());
            let (report_error, report_feedback) = {
                let mut last = last.borrow_mut();
                let changed = (*last != next).then_some((last.0 != next.0, last.1 != next.1));
                *last = next.clone();
                changed.unwrap_or((false, false))
            };
            let messages = [
                report_error.then_some(next.0).flatten(),
                report_feedback.then_some(next.1).flatten(),
            ];
            for message in messages.into_iter().flatten() {
                if message.is_empty() {
                    continue;
                }
                notify.dispatch(HostCommand::ShowToast {
                    message: UiText::verbatim(message),
                    level: FeedbackLevel::Error,
                });
            }
        });
    }
    let creating_initial = state.creating_initial;
    let busy = computed(move || {
        if local_page.get() {
            sending.is_some_and(|s| s.get())
        } else {
            busy.get()
                || creating_initial.with(|pending| {
                    pending
                        .as_ref()
                        .is_some_and(|(ws, _)| scope.with(|s| s.workspace.as_ref() == Some(ws)))
                })
        }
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
                    vec![]
                } else {
                    match leaf.and_then(|_| scope.get().workspace) {
                        Some(key) => vec![Some(key)],
                        None if ready.is_some_and(|s| s.get()) => vec![None],
                        None => vec![],
                    }
                }
            },
            |key| key.clone(),
            move |key, _| {
                editor(
                    state.clone(),
                    host.clone(),
                    leaf.unwrap_or_default(),
                    key.get_untracked(),
                )
            },
        ))
        .into_element()
}

fn editor(
    state: Rc<SessionBinding>,
    host: HostBridge,
    leaf: u64,
    key: Option<WorkspaceKey>,
) -> impl IntoElement {
    let copy = host.snapshot.locale;
    let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    let local = if key.is_none() {
        host.service::<local::LocalDraft>()
    } else {
        None
    };
    let (initial, original, settings) = match &key {
        Some(key) => {
            let (text, entries) = state
                .drafts
                .documents
                .borrow()
                .get(key)
                .map(|d| (d.text.clone(), d.entries.clone()))
                .unwrap_or_default();
            (
                text,
                entries,
                catalog::Controls::new(state.clone(), &host, key),
            )
        }
        None => {
            let doc = local.as_ref().expect("loaded local draft");
            let (text, entries) = doc.initial();
            (text, entries, doc.settings(&host))
        }
    };
    let density_host = crate::composer::view::ComposerDensityHost::new();
    provide_context(density_host);
    let agent = settings.picker(ComposerPickerKind::Agent);
    let registration = local.as_ref().map(|doc| doc.registration(&host, settings));
    let adding = registration.as_ref().map(|r| r.active);
    let checkout = local.as_ref().map(|_| settings.checkout(&host));
    let checkout_ready = checkout.as_ref().map(|(ready, _)| *ready);
    let controls = if let (Some(doc), Some(registration), Some((_, checkout))) =
        (local.clone(), registration, checkout)
    {
        view()
            .flex_col()
            .gap(px(style::space::MD))
            .child(doc.heading(&host))
            .child(
                style::quiet_scroll_x().w_full().min_w(px(0.)).child(
                    view()
                        .flex_row()
                        .flex_none()
                        .items_center()
                        .gap(px(style::space::XS))
                        .child(
                            view()
                                .flex_none()
                                .child(doc.clone().host_picker(&host, settings)),
                        )
                        .child(view().flex_none().child(doc.picker(
                            &host,
                            settings,
                            registration.add,
                        )))
                        .child(view().flex_none().child(agent))
                        .child(checkout),
                ),
            )
            .child(registration.form)
            .into_element()
    } else {
        agent.into_element()
    };
    let editor = LocalDraftEditor::new(initial.clone(), &tr(MessageId::WorkspaceDraftEditorLabel));
    let body = signal(initial);
    let attachments = attachments::actions(
        state.clone(),
        &host,
        key.clone(),
        local.clone(),
        original,
        body,
    );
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
    let busy = local
        .as_ref()
        .map(|d| d.sending)
        .unwrap_or(state.drafts.busy);
    let store = state.window.store;
    let available = state.handle.is_some();
    let draft = local.clone();
    let creator = local
        .as_ref()
        .and_then(|_| host.service::<local::DraftWorkspaceCreator>());
    let creator_for_disabled = creator.clone();
    let inspect_draft = local.clone();
    let inspect = computed(move || inspect_draft.as_ref().is_some_and(|d| d.inspecting()));
    let target = key.clone();
    let occlusion = use_context::<octarium_ui_kit::occlusion::Occlusion>();
    let disabled = computed(move || {
        if !connected.get()
            || occlusion.is_some_and(|cover| cover.blocked())
            || busy.get()
            || importing.get()
            || adding.is_some_and(|active| active.get())
            || (target.is_some() && scope.with(|s| s.workspace != target))
        {
            return true;
        }
        if let Some(doc) = &draft {
            if inspect.get() {
                return !doc.can_submit();
            }
            if creator_for_disabled.is_none()
                || doc.origin().is_none()
                || checkout_ready.is_some_and(|ready| !ready.get())
            {
                return true;
            }
        } else if !available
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
    let error = Rc::new(move |message| {
        host.dispatch(HostCommand::ShowToast {
            message: UiText::verbatim(message),
            level: FeedbackLevel::Error,
        })
    });
    let send = {
        let state = state.clone();
        let key = key.clone();
        let error = error.clone();
        let local = local.clone();
        let creator = creator.clone();
        Rc::new(move || {
            if disabled.get_untracked() || composing.get_untracked() || busy.get_untracked() {
                return;
            }
            if inspect.get_untracked() {
                if let Some(local) = &local {
                    local.submit();
                }
                return;
            }
            let text = body.get_untracked();
            if !editor.ready_for_text(&text) {
                return;
            }
            let Some(mut initial) = settings.initial(images.get_untracked()) else {
                return;
            };
            if let Some(local) = &local {
                let Some(creator) = &creator else { return };
                let Some(origin) = local.origin() else { return };
                let attachments = entries
                    .get_untracked()
                    .into_iter()
                    .map(|item| item.attachment)
                    .collect();
                let payload = WorkspaceDraftPayload { text, attachments };
                if payload.is_empty() {
                    return;
                }
                let title = draft::initial_title(&payload.text);
                initial.name = Some(title.clone());
                let (prompt_text, prompt_images) = match payload.into_first_prompt() {
                    Ok(prompt) => prompt,
                    Err(message) => {
                        error(message.to_string());
                        return;
                    }
                };
                let first = FirstSession {
                    initial,
                    text: prompt_text,
                    images: prompt_images,
                    receipt: FirstPromptReceipt::default(),
                };
                let creation = local::DraftWorkspaceCreation {
                    origin,
                    title,
                    worktree_base: settings.worktree_base(),
                };
                let drafts_state = state.clone();
                local.start_workspace_send(
                    creator.clone(),
                    creation,
                    move |workspace_key, select_request| {
                        drafts_state.drafts.queue_workspace_first_session(
                            workspace_key,
                            select_request,
                            first,
                        );
                    },
                );
                return;
            }
            let Some(handle) = &state.handle else { return };
            let current = scope.get_untracked();
            if key.is_some()
                && current.workspace == key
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
            if search_key.as_ref().is_some_and(|expected| expected != &workspace) {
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
            if let Some(key) = &key {
                state.drafts.edit(key, text.clone());
            } else if let Some(local) = &local {
                local.text(text.clone());
            }
            body.set(text)
        },
        move |value| composing.set(value),
        move |message| {
            commit.set(false);
            error(message)
        },
        move |paste| (attachments.paste)(paste),
        move || {
            if !inspect.get_untracked() {
                send()
            }
        },
    );
    let font = use_context::<ComposerFont>()
        .map(|v| v.0)
        .unwrap_or_else(|| computed(|| None));
    let draft_focus = ComposerFocus {
        ready: computed(move || !busy.get() && !adding.is_some_and(|active| active.get())),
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
        .child(when(
            move || inspect.get(),
            move || {
                octarium_ui_kit::surface::pane_notice(style::ColorRole::Warning, move || {
                    tr(MessageId::WorkspaceDraftSendUnknown)
                })
            },
        ))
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
            settings.picker(ComposerPickerKind::Model),
            settings.picker(ComposerPickerKind::Thinking),
            when(
                move || settings.has_options(),
                move || settings.picker(ComposerPickerKind::Options),
            ),
            dynamic(move || {
                let press = press.clone();
                if inspect.get() {
                    use octarium_ui_kit::button::{ButtonSize, ButtonTone, button};
                    button(ButtonTone::Secondary, ButtonSize::Compact)
                        .accessibility_label(move || {
                            Some(tr(MessageId::WorkspaceDraftCheckSend).into())
                        })
                        .disabled_style(move |s| {
                            s.opacity(move || style::availability_opacity(disabled.get(), 1.0))
                        })
                        .disabled(move || disabled.get() || composing.get())
                        .child(text(move || tr(MessageId::WorkspaceDraftCheckSend)))
                        .on_press(move || press())
                        .into_element()
                } else {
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
                }
            })
            .into_element(),
            native,
        ))
}
