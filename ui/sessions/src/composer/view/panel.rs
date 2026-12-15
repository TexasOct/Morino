//! One retained session editor; bounded content and always-visible actions.
use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, typography};

#[cfg(test)]
use super::source_editor::native_textarea_height;
use super::{
    SourceEditor, SourceEditorEvent, composer_column, composer_surface,
    composer_textarea_height as textarea_height, composer_toolbar,
    source_editor::source_editor_with_ref,
};
use crate::composer::state::Composer;

/// The composer: its floating reading controls, bounded shelf, slash menu and
/// the retained native editor with Stop/Send and the stream’s jump-to-latest action.
pub fn panel<R: IntoElement>(
    state: Composer,
    reading_action: R,
    available_height: Signal<f32>,
    short: Memo<bool>,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
    options: super::ComposerOptions,
) -> impl IntoElement {
    let controls = super::controls::controls(state.clone(), copy);
    let settings = super::selectors::toolbar(state.clone(), copy);
    // Content-sized hit regions keep the left-aligned agent selector and the
    // centered jump action from intercepting the reading surface.
    let reading_controls = floating_anchor()
        .left(px(dimension::READING_INSET_X))
        .child(super::selectors::agent_selector(state.clone(), copy));
    let pane_active = use_context::<super::ComposerPaneActive>();
    let pane_focused = move || pane_active.is_none_or(|active| active.0.get());
    let focused = computed(pane_focused);
    let context_meter = super::context_meter::meter(state.current(), focused, copy);
    let reading_action = centered_anchor()
        .child(reading_action)
        .test_id("session-jump-latest-anchor");
    let add_attachments = super::attachments::add(state.clone(), copy);
    let attachments = state.clone();
    let measurement = state.clone();
    let shelf_height = signal(0.0_f32);
    let attachment_height = signal(0.0_f32);
    let footer_height = signal(0.0_f32);
    let toolbar_extra = signal(0.0_f32);
    let completions = super::completion::panel(state.clone(), available_height);
    let completion_policy = state.clone();
    let proposal = state.clone();
    let events = state.clone();
    let status = state.clone();
    let send_gate = state.clone();
    let send_disabled = computed(move || send_gate.send_disabled());
    let send_status = state.clone();
    let sending = computed(move || send_status.send_pending());

    let send = state.clone();
    let current = state.current();
    let queue_mode = computed(move || {
        current.with(|current| {
            current.as_ref().is_some_and(|row| {
                matches!(
                    row.composer.mode,
                    Some(
                        octarium_api::commands::PromptMode::Steer
                            | octarium_api::commands::PromptMode::FollowUp
                    )
                )
            })
        })
    });
    let send_label = computed(move || {
        if queue_mode.get() {
            MessageId::SessionQueueAdd
        } else {
            MessageId::SessionSendAccessibility
        }
    });
    let paste_notify = use_context::<super::ComposerFeedback>();
    let delivery_hint = state.clone();
    let deferred_hint = state.clone();
    let stop_gate = state.clone();
    let stop_disabled = computed(move || stop_gate.stop_disabled());
    let stop_unavailable_gate = state.clone();
    let stop_unavailable = computed(move || stop_unavailable_gate.stop_unavailable());
    let stop_visible = state.clone();
    let stop_visible = computed(move || {
        stop_visible
            .current()
            .with(|current| current.as_ref().is_some_and(|row| row.stop.visible))
    });
    let queue = state.clone();
    let stop = state;
    if let Some(notify) = use_context::<super::ComposerFeedback>() {
        let previous = std::cell::RefCell::new(None);
        effect(move || {
            let next = status.current().get().and_then(|row| {
                // Suppress transient disconnect/settings notices while automatic recovery
                // is actively reconnecting this session.
                if matches!(row.state, octarium_domain::RuntimeState::Retrying) {
                    return None;
                }
                status
                    .editor_failure()
                    .map(octarium_i18n::message::UiText::verbatim)
                    .or_else(|| row.composer.notice.clone())
                    .map(|message| (row.key.clone(), message))
            });
            if *previous.borrow() != next {
                if let Some((_, message)) = &next
                    && !message.is_empty()
                {
                    use octarium_i18n::message::{MessageId, UiText};
                    use octarium_ui_kit::design::FeedbackLevel;
                    let level = match message {
                        UiText::Message {
                            id:
                                MessageId::ComposerDeliveryUnknown
                                | MessageId::ComposerReceiptUnreadable
                                | MessageId::ComposerDraftReceiptUnreadable
                                | MessageId::ComposerReceiptUnexpected
                                | MessageId::ComposerOpeningUnexpected
                                | MessageId::ComposerForeignRequest,
                            ..
                        } => FeedbackLevel::Warning,
                        _ => FeedbackLevel::Error,
                    };
                    (notify.0)(message.clone(), level);
                }
                *previous.borrow_mut() = next;
            }
        });
    }
    // Size only this retained host; never remount it for a compact/short layout.
    // The advertised tray keeps its own viewport and the actions never shrink.
    let textarea = computed(move || {
        textarea_height(
            measurement.native_measure(),
            // This composer measures the room its own host gives it, never the
            // window report.
            Some(available_height.get()),
            short.get(),
            shelf_height.get()
                + attachment_height.get()
                + footer_height.get()
                + toolbar_extra.get(),
        )
    });
    let card_ref = use_context::<super::ComposerCardRef>()
        .map(|card| card.0)
        .unwrap_or_else(element_ref);
    let editor_ref = element_ref();
    let editor = composer_surface()
        .border_color(move || {
            style::neutral(if focused.get() {
                style::surface::COMPOSER_FOCUS_EDGE
            } else {
                style::surface::COMPOSER_IDLE_EDGE
            })
        })
        .element_ref(&card_ref)
        .child(
            view()
                .flex_col()
                .flex_none()
                .min_w(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| record_height(attachment_height, bounds))
                .child(super::attachments::tray(attachments, copy)),
        )
        .child(octarium_ui_kit::native::clip_scope(
            card_ref,
            || style::shape::COMPOSER,
            move || {
                let proposal = proposal.clone();
                let completion_policy = completion_policy.clone();
                let events = events.clone();
                let paste_notify = paste_notify.clone();
                source_editor_with_ref(
                    SourceEditor {
                        proposal: std::rc::Rc::new(move || proposal.editor_proposal()),
                        completion: std::rc::Rc::new(move || completion_policy.completion_policy()),
                        event: std::rc::Rc::new(move |event| match event {
                            SourceEditorEvent::AttachmentPaste(paste) => {
                                super::attachments::pasted(
                                    &events,
                                    copy,
                                    paste_notify.as_ref(),
                                    *paste,
                                )
                            }
                            SourceEditorEvent::Measure(measure) => events.editor_measure(measure),
                            SourceEditorEvent::Editor(event) => events.editor_event(&event),
                            SourceEditorEvent::Completion(event) => events.completion_key(&event),
                            SourceEditorEvent::Send(gesture) => events.send_from_editor(&gesture),
                        }),
                    },
                    textarea,
                    options.clone(),
                    "session-composer",
                    editor_ref,
                    super::source_editor::editor_placeholder(copy, move || queue_mode.get()),
                )
                .into_element()
            },
        ))
        .child(
            composer_toolbar()
                .on_layout(move |bounds: &Bounds<Points>| {
                    toolbar_extra.set(super::layout::toolbar_extra(bounds))
                })
                .child(add_attachments)
                .child(settings)
                .child(context_meter)
                .child(when(
                    move || stop_visible.get(),
                    move || {
                        let stop = stop.clone();
                        style::stop_action()
                            .accessibility_label(move || {
                                Some(
                                    super::tr(copy, MessageId::SessionStopAccessibility, &[])
                                        .into(),
                                )
                            })
                            .disabled_style(move |s| {
                                s.opacity(move || {
                                    style::availability_opacity(stop_unavailable.get(), 1.0)
                                })
                            })
                            .disabled(move || stop_disabled.get())
                            .on_press(move || stop.stop_active_work())
                    },
                ))
                .child(
                    style::composer_send_action(send_disabled, sending, focused)
                        .accessibility_label(move || {
                            Some(super::tr(copy, send_label.get(), &[]).into())
                        })
                        .disabled(move || {
                            #[cfg(test)]
                            super::probes::send();
                            send_disabled.get()
                        })
                        .on_press(move || {
                            editor_ref.command("commitComposition", serde_json::Value::Null);
                            send.send();
                        }),
                ),
        );
    let shortcuts = use_context::<super::ComposerShortcuts>();
    composer_column()
        .child(reading_controls)
        .child(reading_action)
        .child(
            view()
                .flex_col()
                .flex_none()
                .min_w(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| record_height(shelf_height, bounds))
                .child(controls)
                .child(super::queue::status(queue, available_height, copy))
                .child(completions),
        )
        .child(editor)
        .child(
            view()
                .flex_none()
                .min_w(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| record_height(footer_height, bounds))
                .child(
                    text(move || {
                        if deferred_hint.deferred_after_turn_pending() {
                            return super::tr(copy, MessageId::SessionDeferredSendHint, &[]);
                        }
                        let shortcut = shortcuts.and_then(super::ComposerShortcuts::hint);
                        let row = delivery_hint.current().get();
                        let mode = row.as_ref().and_then(|row| row.composer.mode);
                        let defer = row
                            .as_ref()
                            .is_some_and(|row| row.composer.defer_until_idle);
                        match mode {
                            Some(
                                octarium_api::commands::PromptMode::Steer
                                | octarium_api::commands::PromptMode::FollowUp,
                            ) => match shortcut {
                                Some(hint) => super::tr(
                                    copy,
                                    MessageId::SessionShortcutQueueHint,
                                    &[("shortcut", octarium_i18n::message::UiValue::Text(hint))],
                                ),
                                None => super::tr(copy, MessageId::SessionQueueSubmitHint, &[]),
                            },
                            Some(octarium_api::commands::PromptMode::Prompt) => match shortcut {
                                Some(hint) => super::tr(
                                    copy,
                                    MessageId::SessionShortcutSendHint,
                                    &[("shortcut", octarium_i18n::message::UiValue::Text(hint))],
                                ),
                                None => super::tr(copy, MessageId::SessionExplicitSendHint, &[]),
                            },
                            // No queued-input slot: Send captures this draft and
                            // delivers it when the turn settles. That is an
                            // ordinary send path, not a refusal.
                            None if defer => match shortcut {
                                Some(hint) => super::tr(
                                    copy,
                                    MessageId::SessionShortcutSendHint,
                                    &[("shortcut", octarium_i18n::message::UiValue::Text(hint))],
                                ),
                                None => super::tr(copy, MessageId::SessionExplicitSendHint, &[]),
                            },
                            None => super::tr(copy, MessageId::SessionWaitForTurnHint, &[]),
                        }
                    })
                    .modern_type(typography::COMPOSER_HINT)
                    .truncate()
                    .opacity(move || if pane_focused() { 1.0_f32 } else { 0.0 })
                    .accessibility_elements_hidden(move || !pane_focused())
                    .text_color(style::color(ColorRole::Quiet))
                    .mx(px(dimension::COMPOSER_HINT_INSET_X)),
                ),
        )
}

fn centered_anchor() -> nsh_core::element::View {
    view()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .top(px(
            -(dimension::COMPOSER_ACTION + dimension::COMPOSER_WRAP_INSET_TOP)
        ))
        .items_center()
        .justify_center()
        .z_index(1)
}

fn floating_anchor() -> nsh_core::element::View {
    view()
        .flex_row()
        .flex_none()
        .absolute()
        .top(px(
            -(dimension::COMPOSER_ACTION + dimension::COMPOSER_WRAP_INSET_TOP)
        ))
        .z_index(1)
}

fn record_height(target: Signal<f32>, bounds: &Bounds<Points>) {
    let height = bounds.size.height.0;
    if height.is_finite() && height >= 0.0 && target.get_untracked() != height {
        target.set(height);
    }
}

#[cfg(test)]
mod tests;
