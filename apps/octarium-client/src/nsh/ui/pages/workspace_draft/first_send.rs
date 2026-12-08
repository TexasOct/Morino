//! Submit the existing composer into a new workspace and its first ordinary session.
use octarium_api::commands::SessionInitialState;
use octarium_i18n::message::UiText;
use octarium_ui_theme::{design::FeedbackLevel, occlusion::Occlusion};

use super::*;
use crate::nsh::{
    ui::notifications::Notifications,
    window::{FirstPromptReceipt, FirstSession, Page, model::Model},
};

#[derive(Clone, Copy)]
pub(super) struct Input {
    pub editor: LocalDraftEditor,
    pub editor_ref: nsh_core::element::ElementRef,
    pub body: Signal<String>,
    pub entries: Signal<Vec<DraftAttachment>>,
    pub target: Signal<Option<WorkspaceDraftTarget>>,
    pub save: SaveFeedback,
    pub discovery: Signal<Discovery>,
    pub confirmed_settings: Signal<Option<SettingsRequest>>,
    pub importing_attachments: Signal<bool>,
    pub project_add: Signal<crate::nsh::window::DraftProjectAdd>,
    pub worktree_base: Memo<Option<String>>,
    pub isolated: Signal<bool>,
    pub sending: Signal<bool>,
}

type Scope = (u64, ServiceId);

fn scope(model: &Model, target: &WorkspaceDraftTarget) -> Option<Scope> {
    let service = model.draft_service(&target.backend)?;
    (service.epoch != 0
        && model
            .draft_projects(service)?
            .iter()
            .any(|row| row.id == target.project))
    .then(|| (model.request, service.clone()))
}

pub(super) fn confirmed_target(
    target: &WorkspaceDraftTarget,
    scope: &Scope,
    confirmed: Option<&SettingsRequest>,
    discovery: &Discovery,
    images: bool,
) -> Option<SessionInitialState> {
    let Discovery::Ready(settings) = discovery else {
        return None;
    };
    octarium_ui_sessions::window::draft::confirmed_session_initial_state(
        target,
        (scope.0, &scope.1),
        confirmed,
        Some(settings.as_ref()),
        images,
    )
}

pub(in crate::nsh) use octarium_ui_sessions::window::draft::initial_title;

#[cfg(test)]
mod tests;

use octarium_ui_sessions::window::draft::{DraftSettlement, FirstSendReadiness, PendingDraft};

fn settle_draft(
    pending: &mut PendingDraft,
    state: &ViewState,
    draft_revision: u64,
) -> Option<DraftSettlement> {
    octarium_ui_sessions::window::draft::settle_submission(
        pending,
        draft_revision,
        |receipt| state.first_send_owns_navigation(receipt),
        || state.draft_composing.get_untracked(),
    )
}

pub(super) fn actions(
    state: ViewState,
    copy: Copy,
    input: Input,
) -> (impl IntoElement, Rc<dyn Fn()>) {
    let model = state.model;
    let page = state.page;
    let composing = state.draft_composing;
    let occlusion = use_context::<Occlusion>();
    let notifications = use_context::<Notifications>();
    let pending: Rc<RefCell<PendingDraft>> = Rc::default();
    let watching = pending.clone();
    let presentation = state.clone();
    set_interval(Duration::from_millis(16), move || {
        let settled = settle_draft(
            &mut watching.borrow_mut(),
            &presentation,
            input.save.revision.get_untracked(),
        );
        let Some(settled) = settled else { return };
        if settled == DraftSettlement::Reset
            && input.editor.restore_text(
                String::new(),
                &tr(copy, MessageId::WorkspaceDraftEditorLabel),
            )
        {
            input.body.set(String::new());
            input.entries.set(Vec::new());
        }
        input.sending.set(false);
    });

    let has_images = move || {
        input.entries.with(|entries| {
            entries
                .iter()
                .any(|entry| matches!(entry.attachment, WorkspaceDraftAttachment::Image { .. }))
        })
    };
    let ready = move || {
        let target = input.target.get()?;
        let scope = model.with(|model| self::scope(model, &target))?;
        let initial = confirmed_target(
            &target,
            &scope,
            input.confirmed_settings.get().as_ref(),
            &input.discovery.get(),
            has_images(),
        )?;
        Some((target, initial, scope))
    };

    let blocked = state.workspace_creation_blocked();
    let progress_state = state.clone();
    let docked = computed(move || {
        progress_state
            .first_send_dock_progress()
            .is_some_and(|progress| progress >= 1.0 || reduce_motion())
    });
    let can_send = computed(move || {
        FirstSendReadiness {
            draft_active: page.get() == Page::LocalDraft,
            controls_available: !occlusion.is_some_and(Occlusion::blocked),
            sending: input.sending.get(),
            importing_attachments: input.importing_attachments.get(),
            worktree_ready: !input.isolated.get() || input.worktree_base.with(Option::is_some),
            adding_project: input.project_add.get() == crate::nsh::window::DraftProjectAdd::Pending,
            creation_blocked: blocked.get(),
            save_error: input.save.error.with(Option::is_some),
        }
        .admits()
            && !(input
                .body
                .with(|body| !input.editor.has_sendable_text(body))
                && input.entries.with(Vec::is_empty))
            && ready().is_some()
            && input.body.with(|body| input.editor.ready_for_send(body))
    });
    let send: Rc<dyn Fn()> = Rc::new(move || {
        if !can_send.get_untracked() {
            return;
        }
        let Some((target, mut initial, (request, service))) = ready() else {
            return;
        };
        let payload = input.entries.with_untracked(|entries| {
            content(
                input.body.get_untracked(),
                entries,
                &Some(target.clone()),
                None,
            )
            .payload
        });
        initial.name = Some(initial_title(&payload.text));
        let (text, images) = match payload.into_first_prompt() {
            Ok(prompt) => prompt,
            Err(error) => {
                if let Some(notifications) = notifications {
                    let message = if error.code == octarium_api::ErrorCode::Oversized {
                        MessageId::WorkspaceDraftSendAttachmentsTooLarge
                    } else {
                        MessageId::WorkspaceDraftSendInvalidImage
                    };
                    notifications.publish_at(UiText::message(message), FeedbackLevel::Error);
                }
                return;
            }
        };
        let receipt = FirstPromptReceipt::default();
        if state.create_workspace_on(
            request,
            service,
            target.project,
            FirstSession {
                initial,
                text,
                images,
                receipt: receipt.clone(),
            },
            !reduce_motion(),
            input.worktree_base.get_untracked(),
        ) {
            *pending.borrow_mut() = Some((receipt.clone(), input.save.revision.get_untracked()));
            input.sending.set(true);
        }
    });
    let pending_send = signal(false);
    {
        let send = send.clone();
        effect(move || {
            if page.get() != Page::LocalDraft {
                pending_send.set(false);
                return;
            }
            if pending_send.get() && !composing.get() {
                pending_send.set(false);
                send();
            }
        });
    }
    let press = send.clone();
    let shortcuts = use_context::<octarium_ui_sessions::composer::view::ComposerShortcuts>();
    let toolbar = view()
        .flex_row()
        .items_center()
        .gap(px(space::SM))
        .child(
            text(move || {
                if input.sending.get() {
                    if docked.get() {
                        String::new()
                    } else {
                        tr(copy, MessageId::WorkspaceDraftSendPending)
                    }
                } else if has_images() && ready().is_none() {
                    tr(copy, MessageId::WorkspaceDraftSendImageModel)
                } else {
                    String::new()
                }
            })
            .modern_secondary(),
        )
        .child(
            view()
                .tooltip(octarium_ui_component::menu::tooltip(move || {
                    let label = tr(copy, MessageId::WorkspaceDraftSendAccessibility);
                    if let Some(hint) = shortcuts.and_then(|keys| keys.hint()) {
                        format!("{label} · {hint}")
                    } else {
                        label
                    }
                }))
                .child(
                    style::send_action_with_status(
                        computed(move || !can_send.get()),
                        computed(move || input.sending.get()),
                    )
                    .disabled(move || !can_send.get())
                    .accessibility_label(move || {
                        Some(tr(copy, MessageId::WorkspaceDraftSendAccessibility).into())
                    })
                    .on_press(move || {
                        if composing.get_untracked() {
                            if can_send.get_untracked() {
                                pending_send.set(true);
                                input
                                    .editor_ref
                                    .command("commitComposition", serde_json::Value::Null);
                            }
                        } else {
                            press();
                        }
                    }),
                ),
        );
    (toolbar, send)
}
