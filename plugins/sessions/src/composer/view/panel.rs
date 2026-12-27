//! One retained session editor; bounded content and always-visible actions.
use std::{cell::RefCell, rc::Rc};

use morino_api as api;
use morino_plugin_sdk::i18n::{
    I18n,
    message::{UiText, UiValue},
};
use morino_ui_kit::style::{self, ColorRole, ModernStyled, dimension};
use nsh_core::prelude::*;
use serde_json::Value;

#[cfg(test)]
use super::source_editor::native_textarea_height;
use super::{
    ComposerCardRef, ComposerFeedback, ComposerOptions, ComposerPaneActive, ComposerShortcuts,
    SourceEditor, SourceEditorEvent, composer_column, composer_surface, composer_textarea_height,
    composer_toolbar, layout::ComposerDensityHost, source_editor::source_editor_with_ref,
};
use crate::{
    composer::state::Composer,
    style::{
        dimension::{COMPOSER_HINT_INSET_X, COMPOSER_WRAP_INSET_TOP},
        shape::{COMPOSER, MOBILE_COMPOSER},
        typography::COMPOSER_HINT,
    },
};

/// The composer: its floating reading controls, bounded shelf, slash menu and
/// the retained native editor with Stop/Send and the stream’s jump-to-latest action.
pub fn panel<R: IntoElement>(
    state: Composer,
    reading_action: R,
    available_height: Signal<f32>,
    short: Memo<bool>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    options: ComposerOptions,
) -> impl IntoElement {
    let density_host = ComposerDensityHost::new();
    provide_context(density_host);
    let controls = super::controls::controls(state.clone(), available_height, copy);
    let settings = super::selectors::toolbar(state.clone(), copy);
    // Content-sized hit regions keep the left-aligned agent selector and the
    // centered jump action from intercepting the reading surface.
    let reading_controls = floating_anchor()
        .left(px(dimension::READING_INSET_X))
        .max_w(percentage(0.42))
        .style_when(crate::style::is_mobile_composer, |s| s.hidden())
        .child(super::selectors::agent_selector(state.clone(), copy));
    let pane_active = use_context::<ComposerPaneActive>();
    let pane_focused = move || pane_active.is_none_or(|active| active.0.get());
    let focused = computed(pane_focused);
    let mobile_meter_current = state.current();
    let desktop_meter_current = state.current();
    let completion_gate = state.clone();
    let hide_non_completion_shelf = computed(move || {
        style::is_mobile_layout() && !completion_gate.completion_rows().is_empty()
    });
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
                    Some(api::commands::PromptMode::Steer | api::commands::PromptMode::FollowUp)
                )
            })
        })
    });
    let send_label = computed(move || {
        if queue_mode.get() {
            crate::i18n::SessionsMessage::SessionQueueAdd
        } else {
            crate::i18n::SessionsMessage::SessionSendAccessibility
        }
    });
    let paste_notify = use_context::<ComposerFeedback>();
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
    let show_stop = computed(move || {
        if crate::style::is_mobile_composer() {
            stop_visible.get() && send_disabled.get() && !sending.get()
        } else {
            stop_visible.get()
        }
    });
    let show_send = computed(move || {
        if crate::style::is_mobile_composer() {
            !show_stop.get()
        } else {
            true
        }
    });
    let stop_clears_queue = computed(move || {
        current.with(|current| {
            current.as_ref().is_some_and(|row| {
                row.queue.target.is_some()
                    || !row.queue.cards.is_empty()
                    || matches!(
                        row.composer.mode,
                        Some(
                            api::commands::PromptMode::Steer | api::commands::PromptMode::FollowUp
                        )
                    )
            })
        })
    });
    let queue = state.clone();
    let stop = state;
    if let Some(notify) = use_context::<ComposerFeedback>() {
        let previous = RefCell::new(None);
        effect(move || {
            let next = status.current().get().and_then(|row| {
                // Suppress transient disconnect/settings notices while automatic recovery
                // is actively reconnecting this session.
                if matches!(row.state, morino_domain::RuntimeState::Retrying) {
                    return None;
                }
                status
                    .editor_failure()
                    .map(UiText::verbatim)
                    .or_else(|| row.composer.notice.clone())
                    .map(|message| (row.key.clone(), message))
            });
            if *previous.borrow() != next {
                if let Some((_, message)) = &next
                    && !message.is_empty()
                {
                    use morino_ui_kit::design::FeedbackLevel;
                    let level =
                        match message {
                            UiText::Plugin {
                                plugin: "sessions",
                                key,
                                ..
                            } if *key == crate::i18n::SessionsMessage::ComposerDeliveryUnknown.key()
                                || *key
                                    == crate::i18n::SessionsMessage::ComposerReceiptUnreadable.key()
                                || *key
                                    == crate::i18n::SessionsMessage::ComposerDraftReceiptUnreadable
                                        .key()
                                || *key
                                    == crate::i18n::SessionsMessage::ComposerReceiptUnexpected.key()
                                || *key
                                    == crate::i18n::SessionsMessage::ComposerOpeningUnexpected.key()
                                || *key
                                    == crate::i18n::SessionsMessage::ComposerForeignRequest
                                        .key() =>
                            {
                                FeedbackLevel::Warning
                            }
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
        composer_textarea_height(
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
    let card_ref = use_context::<ComposerCardRef>()
        .map(|card| card.0)
        .unwrap_or_else(element_ref);
    let editor_ref = element_ref();
    let editor = composer_surface()
        .style_when(
            move || !focused.get(),
            |s| s.bg(style::surface_fill(style::SurfaceRole::InputInactive)),
        )
        .element_ref(&card_ref)
        .child(
            view()
                .flex_col()
                .flex_none()
                .min_w(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| record_height(attachment_height, bounds))
                .child(super::attachments::tray(attachments, copy)),
        )
        .child(morino_ui_kit::native::clip_scope(
            card_ref,
            || {
                if style::is_mobile_layout() {
                    MOBILE_COMPOSER
                } else {
                    COMPOSER
                }
            },
            move || {
                let proposal = proposal.clone();
                let completion_policy = completion_policy.clone();
                let events = events.clone();
                let paste_notify = paste_notify.clone();
                source_editor_with_ref(
                    SourceEditor {
                        proposal: Rc::new(move || proposal.editor_proposal()),
                        completion: Rc::new(move || completion_policy.completion_policy()),
                        event: Rc::new(move |event| match event {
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
                .child(when(
                    move || {
                        !crate::style::is_mobile_composer()
                            || mobile_meter_current.with(|row| {
                                row.as_ref()
                                    .and_then(|row| row.composer.context_usage)
                                    .is_some()
                            })
                    },
                    move || super::context_meter::meter(desktop_meter_current, focused, copy),
                ))
                .child(when(
                    move || show_stop.get(),
                    move || {
                        let stop = stop.clone();
                        let hint_label = move || {
                            super::tr(
                                copy,
                                if stop_clears_queue.get() {
                                    crate::i18n::SessionsMessage::SessionStopClearsQueueHint
                                } else {
                                    crate::i18n::SessionsMessage::SessionStopAccessibility
                                },
                                &[],
                            )
                        };
                        view()
                            .flex_none()
                            .hint(hint_label)
                            .tooltip(morino_ui_kit::menu::tooltip(hint_label))
                            .child(
                                crate::style::stop_action()
                                    .accessibility_label(move || {
                                        Some(
                                            super::tr(
                                                copy,
                                                crate::i18n::SessionsMessage::SessionStopAccessibility,
                                                &[],
                                            )
                                            .into(),
                                        )
                                    })
                                    .disabled_style(move |s| {
                                        s.opacity(move || {
                                            style::availability_opacity(stop_unavailable.get(), 1.0)
                                        })
                                    })
                                    .disabled(move || stop_disabled.get())
                                    .on_press(move || stop.stop_active_work()),
                            )
                    },
                ))
                .child(
                    crate::style::composer_send_action(send_disabled, sending, focused)
                        .style_when(move || !show_send.get(), |s| s.hidden())
                        .accessibility_label(move || {
                            Some(super::tr(copy, send_label.get(), &[]).into())
                        })
                        .disabled(move || {
                            #[cfg(test)]
                            super::probes::send();
                            send_disabled.get()
                        })
                        .on_press(move || {
                            editor_ref.command("commitComposition", Value::Null);
                            send.send();
                        }),
                ),
        );
    let shortcuts = use_context::<ComposerShortcuts>();
    composer_column()
        .child(reading_controls)
        .child(reading_action)
        .child(
            view()
                .flex_col()
                .flex_none()
                .min_w(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| record_height(shelf_height, bounds))
                .child(
                    view()
                        .flex_col()
                        .flex_none()
                        .min_w(px(0.0))
                        .style_when(move || hide_non_completion_shelf.get(), |s| s.hidden())
                        .child(controls)
                        .child(super::queue::status(queue, available_height, copy)),
                )
                .child(completions),
        )
        .child(editor)
        .child(
            view()
                .flex_none()
                .min_w(px(0.0))
                .style_when(style::is_mobile_layout, |s| s.hidden())
                .on_layout(move |bounds: &Bounds<Points>| record_height(footer_height, bounds))
                .child(
                    text(move || {
                        if deferred_hint.deferred_after_turn_pending() {
                            return super::tr(
                                copy,
                                crate::i18n::SessionsMessage::SessionDeferredSendHint,
                                &[],
                            );
                        }
                        let shortcut = shortcuts.and_then(ComposerShortcuts::hint);
                        let row = delivery_hint.current().get();
                        let mode = row.as_ref().and_then(|row| row.composer.mode);
                        let defer = row
                            .as_ref()
                            .is_some_and(|row| row.composer.defer_until_idle);
                        match mode {
                            Some(
                                api::commands::PromptMode::Steer
                                | api::commands::PromptMode::FollowUp,
                            ) => match shortcut {
                                Some(hint) => super::tr(
                                    copy,
                                    crate::i18n::SessionsMessage::SessionShortcutQueueHint,
                                    &[("shortcut", UiValue::Text(hint))],
                                ),
                                None => super::tr(
                                    copy,
                                    crate::i18n::SessionsMessage::SessionQueueSubmitHint,
                                    &[],
                                ),
                            },
                            Some(api::commands::PromptMode::Prompt) => match shortcut {
                                Some(hint) => super::tr(
                                    copy,
                                    crate::i18n::SessionsMessage::SessionShortcutSendHint,
                                    &[("shortcut", UiValue::Text(hint))],
                                ),
                                None => super::tr(
                                    copy,
                                    crate::i18n::SessionsMessage::SessionExplicitSendHint,
                                    &[],
                                ),
                            },
                            // No queued-input slot: Send captures this draft and
                            // delivers it when the turn settles. That is an
                            // ordinary send path, not a refusal.
                            None if defer => match shortcut {
                                Some(hint) => super::tr(
                                    copy,
                                    crate::i18n::SessionsMessage::SessionShortcutSendHint,
                                    &[("shortcut", UiValue::Text(hint))],
                                ),
                                None => super::tr(
                                    copy,
                                    crate::i18n::SessionsMessage::SessionExplicitSendHint,
                                    &[],
                                ),
                            },
                            None => super::tr(
                                copy,
                                crate::i18n::SessionsMessage::SessionWaitForTurnHint,
                                &[],
                            ),
                        }
                    })
                    .modern_type(COMPOSER_HINT)
                    .truncate()
                    .opacity(move || if pane_focused() { 1.0_f32 } else { 0.0 })
                    .accessibility_elements_hidden(move || !pane_focused())
                    .text_color(style::color(ColorRole::Quiet))
                    .mx(px(COMPOSER_HINT_INSET_X)),
                ),
        )
}

fn centered_anchor() -> nsh_core::element::View {
    view()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .top(move || {
            let action = if style::is_touch_layout() {
                dimension::MOBILE_TOUCH
            } else {
                dimension::COMPOSER_ACTION
            };
            px(-(action + COMPOSER_WRAP_INSET_TOP))
        })
        .items_center()
        .justify_center()
        .z_index(1)
}

fn floating_anchor() -> nsh_core::element::View {
    view()
        .flex_row()
        .flex_none()
        .absolute()
        .top(move || {
            let action = if style::is_touch_layout() {
                dimension::MOBILE_TOUCH
            } else {
                dimension::COMPOSER_ACTION
            };
            px(-(action + COMPOSER_WRAP_INSET_TOP))
        })
        .z_index(1)
}

fn record_height(target: Signal<f32>, bounds: &Bounds<Points>) {
    let height = bounds.size.height.0;
    if height.is_finite() && height >= 0.0 && target.get_untracked() != height {
        target.set(height);
    }
}

#[cfg(test)]
mod tests {
    //! Presentation budgets must not collapse the retained native editor.

    use morino_ui_kit::design::breakpoint::SHORT_HEIGHT;

    use super::{composer_textarea_height, native_textarea_height};
    use crate::composer::protocol::EditorMeasure;

    fn measured(height: f32) -> Option<EditorMeasure> {
        Some(EditorMeasure {
            width: 400.0,
            height,
            minimum_height: 31.0,
        })
    }

    mod agent {
        //! Mount the real Agent selector inside its floating reading chip.
        use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc, sync::Arc};

        use morino_api::{
            BackendId, ServiceId, SessionKey, WorkspaceKey,
            commands::{ModelChoice, SettingsIntent, ThinkingChoice},
            snapshots::{SettingAction, SettingChoice, SettingControl},
        };
        use morino_domain::{
            RuntimeState, SessionId,
            workspace::{ProjectId, WorkspaceId},
        };
        use morino_plugin_sdk::i18n::I18n;
        use morino_ui_kit::style::MobileSurface;
        use nsh_core::{
            ApproxTextEngine, Core, MountItem, NodeId, Points, Size, element::Root, prelude::*,
        };

        use super::super::floating_anchor;
        use crate::{
            composer::{
                state::{Composer, ComposerModel},
                view::selectors,
            },
            controller::AgentTarget,
            reading::row::{RowRecord, SessionRow},
        };

        fn chip_fixture(
            backend: &str,
            choices: Vec<SettingChoice>,
            anchor_label: &str,
        ) -> impl IntoElement {
            let service = ServiceId {
                backend: BackendId::parse(backend).unwrap(),
                epoch: 1,
            };
            let key = SessionKey {
                workspace: WorkspaceKey {
                    backend: service.backend.clone(),
                    workspace: WorkspaceId::parse("workspace").unwrap(),
                },
                session: SessionId::new("session"),
            };
            let mut row = SessionRow::from_record(RowRecord {
                reading_namespace: 0,
                key: key.clone(),
                title: "session".into(),
                state: RuntimeState::Dormant,
                revision: 1,
                generation: None,
                incarnation: Some(1),
                transcript: Default::default(),
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                recovery_status: String::new(),
                permissions: vec![],
                extension: None,
                permission_timeout: None,
                history_error: None,
            });
            let settings = Arc::make_mut(&mut row.session_settings);
            settings.target = Some(AgentTarget {
                service: service.clone(),
                session: key.clone(),
                incarnation: 1,
                generation: None,
                revision: 1,
                connection: 1,
                project: ProjectId::from_persisted_path(Path::new(&format!("/{backend}"))).unwrap(),
            });
            settings.agent = Some(SettingControl::new("Pi", true, choices));
            settings.enabled = true;
            let composer = Composer::new(
                signal(ComposerModel {
                    request: 1,
                    connected: true,
                    workspace: Some(row.key.workspace.clone()),
                    service: Some(service),
                    sessions: vec![row],
                    permission_submission: 0,
                    error: None,
                }),
                signal(Some(key)),
                None,
                Rc::new(|| {}),
            );
            let copy = signal_with(
                Rc::new(RefCell::new(I18n::new(Default::default()))),
                SignalEquals::Never,
            )
            .read_only();
            view().w(px(300.0)).h(px(150.0)).pt(px(70.0)).child(
                view().relative().child(
                    floating_anchor()
                        .child(selectors::agent_selector(composer, copy))
                        .label(anchor_label.to_owned()),
                ),
            )
        }

        thread_local! {
            static TOOLBAR_MODEL: RefCell<Option<Signal<ComposerModel>>> = const { RefCell::new(None) };
            static TOOLBAR_ACTION: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        }

        /// Model and thinking controls for one session, shared with the test so a new
        /// observation can replace them the way a snapshot publication does.
        fn toolbar_row() -> impl IntoElement {
            let service = ServiceId {
                backend: BackendId::parse("toolbar").unwrap(),
                epoch: 1,
            };
            let key = SessionKey {
                workspace: WorkspaceKey {
                    backend: service.backend.clone(),
                    workspace: WorkspaceId::parse("workspace").unwrap(),
                },
                session: SessionId::new("session"),
            };
            let mut row = SessionRow::from_record(RowRecord {
                reading_namespace: 0,
                key: key.clone(),
                title: "session".into(),
                state: RuntimeState::Dormant,
                revision: 1,
                generation: None,
                incarnation: Some(1),
                transcript: Default::default(),
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                recovery_status: String::new(),
                permissions: vec![],
                extension: None,
                permission_timeout: None,
                history_error: None,
            });
            let settings = Arc::make_mut(&mut row.session_settings);
            settings.target = Some(AgentTarget {
                service: service.clone(),
                session: key.clone(),
                incarnation: 1,
                generation: None,
                revision: 1,
                connection: 1,
                project: ProjectId::from_persisted_path(Path::new("/toolbar")).unwrap(),
            });
            settings.enabled = true;
            settings.model = Some(model_control("Model B", "model-b"));
            settings.thinking = Some(thinking_control("Quick", &["Quick"]));
            let model = signal(ComposerModel {
                request: 1,
                connected: true,
                workspace: Some(row.key.workspace.clone()),
                service: Some(service),
                sessions: vec![row],
                permission_submission: 0,
                error: None,
            });
            TOOLBAR_MODEL.with(|slot| *slot.borrow_mut() = Some(model));
            let composer = Composer::new(model, signal(Some(key)), None, Rc::new(|| {}));
            let copy = signal_with(
                Rc::new(RefCell::new(I18n::new(Default::default()))),
                SignalEquals::Never,
            )
            .read_only();
            view()
                .w(px(400.0))
                .h(px(120.0))
                // Signals belong to the engine thread; a press runs the test's update there.
                .label("toolbar engine action")
                .on_press(|| {
                    if let Some(action) = TOOLBAR_ACTION.with(|slot| slot.borrow_mut().take()) {
                        action();
                    }
                })
                .child(selectors::toolbar(composer, copy))
        }

        fn model_control(label: &str, id: &str) -> SettingControl {
            let mut choice = SettingChoice::new(
                format!("session-model-option-{id}"),
                label,
                SettingAction::Settings(SettingsIntent::Model(ModelChoice::new("codex", id))),
            );
            choice.selected = true;
            SettingControl::new(label, true, vec![choice])
        }

        fn thinking_control(selected: &str, levels: &[&str]) -> SettingControl {
            let choices = levels
                .iter()
                .map(|level| {
                    let mut choice = SettingChoice::new(
                        format!("session-thinking-option-{level}"),
                        *level,
                        SettingAction::Settings(SettingsIntent::Thinking(ThinkingChoice(
                            level.to_string(),
                        ))),
                    );
                    choice.selected = *level == selected;
                    choice
                })
                .collect();
            SettingControl::new(selected, true, choices)
        }

        #[component]
        fn ToolbarFixture() -> impl IntoElement {
            toolbar_row()
        }

        /// Settles the toolbar and reports every text it shows plus its labelled nodes.
        fn toolbar_texts(
            core: &mut Core<ApproxTextEngine>,
        ) -> (Vec<String>, HashMap<String, NodeId>) {
            let mut texts = Vec::new();
            let mut labels = HashMap::new();
            for _ in 0..4 {
                core.run_component_tasks();
                let Some(batch) = core.commit() else {
                    continue;
                };
                texts.clear();
                for item in batch.items {
                    match item {
                        MountItem::Text { text, .. } => texts.push(text.text.to_string()),
                        MountItem::ViewProps { id, props } => {
                            if let Some(label) = props.accessibility.label {
                                labels.insert(label.to_string(), id);
                            }
                        }
                        _ => {}
                    }
                }
            }
            (texts, labels)
        }

        #[test]
        fn a_model_switch_republishes_the_thinking_control_the_agent_scopes_to_it() {
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.0), Points(120.0)));
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<ToolbarFixture>(|| ()));
            let (before, labels) = toolbar_texts(&mut core);
            assert!(before.iter().any(|text| text == "Model B"), "{before:?}");
            assert!(before.iter().any(|text| text == "Quick"), "{before:?}");
            // The agent answered `set_config_option` for another model: its thinking list
            // and current level are new facts, not a stale local view.
            TOOLBAR_ACTION.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(|| {
                    let model = TOOLBAR_MODEL
                        .with(|slot| slot.borrow().as_ref().copied().expect("toolbar model"));
                    model.update(|model| {
                        let settings = Arc::make_mut(&mut model.sessions[0].session_settings);
                        settings.model = Some(model_control("Model A", "model-a"));
                        settings.thinking =
                            Some(thinking_control("Balanced", &["Balanced", "Deep"]));
                    });
                }));
            });
            let trigger = labels["toolbar engine action"];
            core.component_event(
                trigger,
                nsh_core::EventKind::Press,
                &nsh_core::EventPayload::None,
            );
            let (after, _) = toolbar_texts(&mut core);
            assert!(after.iter().any(|text| text == "Model A"), "{after:?}");
            assert!(
                after.iter().any(|text| text == "Balanced"),
                "the thinking trigger follows the new model: {after:?}"
            );
            assert!(
                !after.iter().any(|text| text == "Quick"),
                "the previous model's level is gone: {after:?}"
            );
        }

        #[component]
        fn AgentChipFixture() -> impl IntoElement {
            chip_fixture("agent-chip", vec![], "agent chip anchor")
        }

        #[test]
        fn agent_label_and_chevron_are_centered_in_the_floating_chip() {
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(300.0), Points(150.0)));
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<AgentChipFixture>(|| ()));
            let mut frames = HashMap::new();
            let mut parents = HashMap::new();
            let mut anchor = None;
            let mut label = None;
            for _ in 0..8 {
                let mut events = Vec::new();
                core.take_events(&mut events);
                for event in events {
                    match event {
                        nsh_core::element::JsEvent::LayoutListener {
                            host,
                            id,
                            listener,
                            frame,
                        } => {
                            core.component_layout(host, id, &listener, frame);
                        }
                        nsh_core::element::JsEvent::Event(id, kind, payload) => {
                            core.component_event(id, kind, &payload);
                        }
                        _ => {}
                    }
                }
                core.run_component_tasks();
                let Some(batch) = core.commit() else {
                    continue;
                };
                for item in batch.items {
                    match item {
                        MountItem::Insert { parent, child, .. } => {
                            parents.insert(child, parent);
                        }
                        MountItem::Frame { id, frame } => {
                            frames.insert(id, frame);
                        }
                        MountItem::ViewProps { id, props }
                            if props.accessibility.label.as_deref()
                                == Some("agent chip anchor") =>
                        {
                            anchor = Some(id);
                        }
                        MountItem::Text { id, text, .. } if text.text == "Pi" => {
                            label = Some(id);
                        }
                        _ => {}
                    }
                }
            }
            let anchor = anchor.expect("floating anchor");
            let chip = *parents
                .iter()
                .find(|(_, parent)| **parent == anchor)
                .unwrap()
                .0;
            let label = label.expect("real Pi label");
            let trigger = parents[&label];
            let chevron = *parents
                .iter()
                .find(|(node, parent)| **parent == trigger && **node != label)
                .unwrap()
                .0;
            let relative_y = |mut node: NodeId| {
                let mut y = 0.0;
                while node != chip {
                    y += frames[&node].origin.y.0;
                    node = parents[&node];
                }
                y
            };
            let chip_height = frames[&chip].size.height.0;
            for (name, node) in [("label", label), ("chevron", chevron)] {
                let y = relative_y(node);
                let height = frames[&node].size.height.0;
                assert!(
                    (y + height / 2.0 - chip_height / 2.0).abs() <= 0.5,
                    "{name} must be vertically centered: y={y}, height={height}, chip={chip_height}; frames={frames:?}"
                );
            }
        }

        #[component]
        fn BrandedAgentPillFixture() -> impl IntoElement {
            provide_context(MobileSurface(computed(|| false)));
            let mut pi = SettingChoice::new(
                "session-agent-option-pi",
                "Pi",
                SettingAction::Settings(SettingsIntent::SwitchDraftAgent {
                    incarnation: 1,
                    membership_epoch: 1,
                    agent: "pi".into(),
                }),
            );
            pi.selected = true;
            let codex_acp = SettingChoice::new(
                "session-agent-option-codex-acp",
                "Codex (ACP)",
                SettingAction::Settings(SettingsIntent::SwitchDraftAgent {
                    incarnation: 1,
                    membership_epoch: 1,
                    agent: "codex-acp".into(),
                }),
            );
            chip_fixture(
                "agent-pill",
                vec![pi, codex_acp],
                "branded agent chip anchor",
            )
        }

        #[test]
        fn branded_agent_pill_mounts_agent_logo_and_centers_all_parts() {
            let size = Size::new(Points(300.0), Points(150.0));
            let mut core = Core::new(ApproxTextEngine, size);
            core.set_environment(nsh_core::element::Environment {
                window: size,
                os: nsh_core::platform::Os::MacOs,
                idiom: nsh_core::platform::Idiom::Desktop,
                ..Default::default()
            });
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<BrandedAgentPillFixture>(|| ()));
            let mut frames = HashMap::new();
            let mut parents = HashMap::new();
            let mut styles = HashMap::new();
            let mut drawings = HashMap::new();
            let mut label = None;
            for _ in 0..8 {
                let mut events = Vec::new();
                core.take_events(&mut events);
                for event in events {
                    match event {
                        nsh_core::element::JsEvent::LayoutListener {
                            host,
                            id,
                            listener,
                            frame,
                        } => {
                            core.component_layout(host, id, &listener, frame);
                        }
                        nsh_core::element::JsEvent::Event(id, kind, payload) => {
                            core.component_event(id, kind, &payload);
                        }
                        _ => {}
                    }
                }
                core.run_component_tasks();
                let Some(batch) = core.commit() else {
                    continue;
                };
                for item in batch.items {
                    match item {
                        MountItem::Insert { parent, child, .. } => {
                            parents.insert(child, parent);
                        }
                        MountItem::Frame { id, frame } => {
                            frames.insert(id, frame);
                        }
                        MountItem::ViewStyle { id, style } => {
                            styles.insert(id, *style);
                        }
                        MountItem::Canvas { id, drawing } => {
                            drawings.insert(id, drawing);
                        }
                        MountItem::Text { id, text, .. } if text.text == "Pi" => {
                            label = Some(id);
                        }
                        _ => {}
                    }
                }
            }
            let label = label.expect("real Pi label");
            let trigger = parents[&label];
            let trigger_style = &styles[&trigger];
            assert!(
                trigger_style.border_radius.0 >= frames[&trigger].size.height.0 / 2.0,
                "agent trigger keeps pill shape: {trigger_style:?}"
            );
            let children: Vec<NodeId> = parents
                .iter()
                .filter_map(|(node, parent)| (*parent == trigger).then_some(*node))
                .collect();
            let logo = children
                .iter()
                .copied()
                .find(|node| {
                    drawings.contains_key(node)
                        && (frames[node].size.width.0
                            - morino_ui_kit::style::dimension::COMPOSER_AGENT_MARK)
                            .abs()
                            < 0.5
                })
                .expect("agent pill mounts brand SVG logo next to the trailing chevron");
            assert_eq!(
                frames[&logo].size.width.0,
                morino_ui_kit::style::dimension::COMPOSER_AGENT_MARK
            );
            assert!(
                frames[&logo].origin.x.0 < frames[&label].origin.x.0,
                "logo precedes label inside the pill"
            );
            let trigger_height = frames[&trigger].size.height.0;
            for (name, node) in [("logo", logo), ("label", label)] {
                let y = frames[&node].origin.y.0;
                let height = frames[&node].size.height.0;
                assert!(
                    (y + height / 2.0 - trigger_height / 2.0).abs() <= 0.5,
                    "{name} must be vertically centered in pill: y={y}, height={height}, trigger={trigger_height}"
                );
            }
        }
    }
    #[test]
    fn native_wrapper_preserves_total_budget_and_asymmetric_insets() {
        assert_eq!(
            crate::style::dimension::COMPOSER_NATIVE_TOP
                + crate::style::dimension::COMPOSER_INSET_BOTTOM,
            crate::style::dimension::COMPOSER_INSET_TOP
        );
        for height in [
            0.0,
            64.0,
            120.0,
            240.0,
            900.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            for short in [false, true] {
                for extras in [0.0, 64.0, 180.0] {
                    let total =
                        composer_textarea_height(measured(100.0), Some(height), short, extras);
                    let native = native_textarea_height(total);
                    assert!(native.is_finite() && native >= 0.0);
                    assert_eq!(native + crate::style::dimension::COMPOSER_NATIVE_TOP, total);
                    assert!(native >= 31.0);
                }
            }
        }
        assert_eq!(native_textarea_height(0.0), 0.0);
        assert_eq!(native_textarea_height(-1.0), 0.0);
        assert_eq!(
            native_textarea_height(66.0),
            66.0 - crate::style::dimension::COMPOSER_NATIVE_TOP
        );
    }
    #[test]
    fn measured_native_content_grows_shrinks_and_caps_without_fake_line_counts() {
        let measure =
            |content| composer_textarea_height(measured(content), Some(900.0), false, 15.0);
        let small = measure(38.0);
        let wrapped = measure(118.0);
        let capped = measure(800.0);
        assert!(small < wrapped && wrapped < capped);
        assert_eq!(
            wrapped,
            118.0 + crate::style::dimension::COMPOSER_NATIVE_TOP
        );
        assert_eq!(capped, crate::style::dimension::COMPOSER_TEXTAREA_MAX);
        assert_eq!(
            measure(38.0),
            small,
            "deletion/unwrapping shrinks immediately"
        );
        for invalid in [None, measured(f32::NAN), measured(-1.0)] {
            assert_eq!(
                composer_textarea_height(invalid, Some(900.0), false, 0.0),
                crate::style::dimension::COMPOSER_LINE_MIN
            );
        }
    }

    #[test]
    fn first_line_snaps_to_the_theme_line_box() {
        let size = |minimum_height| {
            composer_textarea_height(
                Some(EditorMeasure {
                    width: 400.0,
                    height: minimum_height,
                    minimum_height,
                }),
                Some(0.0),
                true,
                180.0,
            )
        };
        // AppKit observes 31 for a Latin-only face and 35 when CJK falls back to a
        // taller line fragment. Both single lines use the theme line box, so
        // typing the first glyph never changes the composer height.
        assert_eq!(size(31.0), crate::style::dimension::COMPOSER_LINE_MIN);
        assert_eq!(size(35.0), crate::style::dimension::COMPOSER_LINE_MIN);
        assert_eq!(size(31.0), size(35.0));
    }

    #[test]
    fn explicit_send_hint_has_truthful_bilingual_copy() {
        use morino_domain::settings::locale::SupportedLocale;
        use morino_plugin_sdk::i18n::{I18n, message::UiValue};
        for (locale, newline, submit) in [
            (
                SupportedLocale::EnUs,
                "Enter for a new line",
                "Send to submit",
            ),
            (SupportedLocale::ZhCn, "Enter 换行", "发送提交"),
        ] {
            let hint = I18n::new(locale)
                .tr_ref(crate::i18n::SessionsMessage::SessionExplicitSendHint, &[]);
            assert!(hint.contains(newline), "{hint}");
            assert!(hint.contains(submit), "{hint}");
            assert!(!hint.contains("Click"), "{hint}");
            assert!(!hint.contains("点击"), "{hint}");
        }
        for (locale, send_hint, queue_hint) in [
            (
                SupportedLocale::EnUs,
                "Enter for a new line · ⌘ Enter to send",
                "Enter for a new line · ⌘ Enter to queue without interrupting active work",
            ),
            (
                SupportedLocale::ZhCn,
                "Enter 换行 · ⌘ Enter 发送",
                "Enter 换行 · ⌘ Enter 加入队列，不中断当前工作",
            ),
        ] {
            let mut i18n = I18n::new(locale);
            let arg = [("shortcut", UiValue::Text("⌘ Enter".into()))];
            assert_eq!(
                i18n.tr_ref(crate::i18n::SessionsMessage::SessionShortcutSendHint, &arg),
                send_hint
            );
            assert_eq!(
                i18n.tr_ref(crate::i18n::SessionsMessage::SessionShortcutQueueHint, &arg),
                queue_hint
            );
        }
    }

    #[test]
    fn short_textarea_reserves_measured_attachments_queue_and_keeps_one_native_line() {
        for height in [0.0, 64.0, 120.0, 180.0, 240.0, 400.0, 599.0] {
            let bare = composer_textarea_height(measured(900.0), Some(height), true, 15.0);
            let attachments = composer_textarea_height(measured(900.0), Some(height), true, 79.0);
            let queue_and_attachments =
                composer_textarea_height(measured(900.0), Some(height), true, 179.0);
            assert!((32.0..=crate::style::dimension::COMPOSER_TEXTAREA_MAX).contains(&bare));
            assert!(queue_and_attachments <= attachments && attachments <= bare);
            assert!(bare <= composer_textarea_height(measured(900.0), Some(height), false, 15.0));
        }
        assert_eq!(
            composer_textarea_height(measured(900.0), Some(0.0), true, 100.0),
            32.0
        );
        assert!(
            composer_textarea_height(measured(900.0), Some(599.0), true, 15.0)
                > composer_textarea_height(measured(900.0), Some(599.0), true, 79.0)
        );
    }

    #[test]
    fn textarea_height_respects_thirty_percent_and_240_cap_across_short_panes() {
        for height in [220.0, 400.0, 600.0, 900.0] {
            let short = height <= SHORT_HEIGHT;
            let bare = composer_textarea_height(measured(900.0), Some(height), short, 0.0);
            let ceiling =
                (height * 0.30).clamp(32.0, crate::style::dimension::COMPOSER_TEXTAREA_MAX);
            assert!(
                bare <= ceiling + 0.01,
                "height {height}: bare {bare} exceeded 30%/240 ceiling {ceiling}"
            );
            assert!(bare >= 32.0);
            assert!(bare.is_finite());
        }
        assert_eq!(
            composer_textarea_height(measured(900.0), Some(500.0), true, 0.0),
            150.0,
            "500pt * 0.30 = 150pt cap"
        );
    }

    mod composer_layout_metrics {
        use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc, sync::Arc};

        use morino_api::{
            BackendId, ServiceId, SessionKey, WorkspaceKey,
            commands::{ModelChoice, PromptMode, SettingsIntent, ThinkingChoice},
            identity::RuntimeLease,
            snapshots::{SettingAction, SettingChoice, SettingControl},
        };
        use morino_domain::{
            RuntimeState, SessionId,
            session::{DraftMode, settings::SessionOptionChange},
            workspace::{ProjectId, WorkspaceId},
        };
        use morino_plugin_sdk::i18n::I18n;
        use morino_ui_kit::style::MobileSurface;
        use nsh_core::{
            ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Points, Size,
            ViewStyle, element::Root, prelude::*,
        };

        use crate::{
            composer::{
                edits::EditAck,
                port::SessionPort,
                state::{Composer, ComposerModel},
                view::ComposerOptions,
            },
            controller::{
                AgentIntent, AgentTarget, DecisionIntent, DiscoveryIntent, RemoveAttachment,
                SendIntent, SettingsInput, SettingsSlot, SettingsSubmission, StopIntent,
                StopTarget, mailbox::Watermarks,
            },
            reading::row::{RowRecord, SessionRow},
        };

        #[derive(Default)]
        struct TestPort(RefCell<Vec<SettingsSubmission>>);
        impl SessionPort for TestPort {
            fn edit(
                &self,
                _: SessionKey,
                _: DraftMode,
                _: u64,
                _: u64,
                _: String,
            ) -> Result<u64, String> {
                Err("unused".into())
            }
            fn take_applied_edits(&self) -> Vec<EditAck> {
                Vec::new()
            }
            fn acknowledge_binding(
                &self,
                _: u64,
                _: SessionKey,
                _: u64,
                _: u64,
            ) -> Result<(), String> {
                Ok(())
            }
            fn send(&self, _: u64, _: SendIntent) -> Result<(), String> {
                Err("unused".into())
            }
            fn stop_work(&self, _: u64, _: StopIntent) -> Result<(), String> {
                Err("unused".into())
            }
            fn remove_attachment(&self, _: RemoveAttachment) -> Result<(), String> {
                Err("unused".into())
            }
            fn discover_commands(&self, _: u64, _: DiscoveryIntent) -> Result<(), String> {
                Err("unused".into())
            }
            fn decide(&self, _: u64, _: DecisionIntent) -> Result<(), String> {
                Err("unused".into())
            }
            fn new_agent_session(&self, _: u64, _: AgentIntent) -> Result<(), String> {
                Err("unused".into())
            }
            fn session_settings(&self, intent: SettingsSubmission) -> Result<(), String> {
                self.0.borrow_mut().push(intent);
                Ok(())
            }
        }

        thread_local! {
            static STATE: RefCell<Option<(Signal<ComposerModel>, Rc<TestPort>)>> = const { RefCell::new(None) };
            static ACTION: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        }

        fn make_model_control(label: &str, id: &str) -> SettingControl {
            let mut choice = SettingChoice::new(
                format!("session-model-option-{id}"),
                label,
                SettingAction::Settings(SettingsIntent::Model(ModelChoice::new("codex", id))),
            );
            choice.selected = true;
            SettingControl::new(label, true, vec![choice])
        }

        fn make_thinking_control(selected: &str, levels: &[&str]) -> SettingControl {
            let choices = levels
                .iter()
                .map(|level| {
                    let mut choice = SettingChoice::new(
                        format!("session-thinking-option-{level}"),
                        *level,
                        SettingAction::Settings(SettingsIntent::Thinking(ThinkingChoice(
                            (*level).to_owned(),
                        ))),
                    );
                    choice.selected = *level == selected;
                    choice
                })
                .collect();
            SettingControl::new(selected, true, choices)
        }

        fn make_options_control(selected: &str) -> SettingControl {
            let mut choice = SettingChoice::new(
                "session-options-default",
                selected,
                SettingAction::Settings(SettingsIntent::Option(SessionOptionChange::new(
                    "mode", "default",
                ))),
            );
            choice.selected = true;
            SettingControl::new(selected, true, vec![choice])
        }

        #[component]
        fn PanelFixture() -> impl IntoElement {
            let service = ServiceId {
                backend: BackendId::parse("composer-a3").unwrap(),
                epoch: 1,
            };
            let key = SessionKey {
                workspace: WorkspaceKey {
                    backend: service.backend.clone(),
                    workspace: WorkspaceId::parse("workspace").unwrap(),
                },
                session: SessionId::new("session"),
            };
            let mut row = SessionRow::from_record(RowRecord {
                reading_namespace: 0,
                key: key.clone(),
                title: "session".into(),
                state: RuntimeState::Dormant,
                revision: 1,
                generation: Some(1),
                incarnation: Some(1),
                transcript: Default::default(),
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                recovery_status: String::new(),
                permissions: vec![],
                extension: None,
                permission_timeout: None,
                history_error: None,
            });
            row.stop.visible = true;
            row.stop.enabled = true;
            row.composer.mode = Some(PromptMode::Prompt);
            row.queue.target = Some(StopTarget {
                lease: RuntimeLease {
                    service: service.clone(),
                    session: key.clone(),
                    generation: 1,
                },
                incarnation: 1,
            });
            let settings = Arc::make_mut(&mut row.session_settings);
            settings.target = Some(AgentTarget {
                service: service.clone(),
                session: key.clone(),
                incarnation: 1,
                generation: Some(1),
                revision: 1,
                connection: 1,
                project: ProjectId::from_persisted_path(Path::new("/composer-a3")).unwrap(),
            });
            settings.enabled = true;
            settings.model = Some(make_model_control("Sonnet", "sonnet"));
            settings.thinking = Some(make_thinking_control("Balanced", &["Balanced", "Deep"]));
            settings.options = Some(make_options_control("DefaultMode"));

            let model = signal_with(
                ComposerModel {
                    request: 1,
                    connected: true,
                    workspace: Some(row.key.workspace.clone()),
                    service: Some(service),
                    sessions: vec![row],
                    permission_submission: 0,
                    error: None,
                },
                SignalEquals::Never,
            );
            let port = Rc::new(TestPort::default());
            let composer =
                Composer::new(model, signal(Some(key)), Some(port.clone()), Rc::new(|| {}));
            let copy = signal_with(
                Rc::new(RefCell::new(I18n::new(Default::default()))),
                SignalEquals::Never,
            )
            .read_only();
            STATE.with(|slot| *slot.borrow_mut() = Some((model, port)));
            view()
                .flex_col()
                .w_full()
                .h_full()
                .child(view().label("panel engine action").on_press(|| {
                    if let Some(action) = ACTION.with(|slot| slot.borrow_mut().take()) {
                        action();
                    }
                }))
                .child(super::super::panel(
                    composer,
                    view(),
                    signal(400.0),
                    computed(|| false),
                    copy,
                    ComposerOptions {
                        ui_font_family: computed(|| None),
                        focus: None,
                    },
                ))
        }

        #[derive(Default)]
        struct Mounted {
            keyboard_dismissed: bool,
            labels: HashMap<String, NodeId>,
            hints: HashMap<NodeId, String>,
            test_ids: HashMap<String, NodeId>,
            texts: HashMap<NodeId, String>,
            styles: HashMap<NodeId, ViewStyle>,
            parents: HashMap<NodeId, NodeId>,
        }

        impl Mounted {
            fn pump(&mut self, core: &mut Core<ApproxTextEngine>) {
                for _ in 0..8 {
                    let mut events = Vec::new();
                    core.take_events(&mut events);
                    let mut had_events = false;
                    for event in events {
                        had_events = true;
                        match event {
                            nsh_core::element::JsEvent::LayoutListener {
                                host,
                                id,
                                listener,
                                frame,
                            } => {
                                core.component_layout(host, id, &listener, frame);
                            }
                            nsh_core::element::JsEvent::Event(id, kind, payload) => {
                                core.component_event(id, kind, &payload);
                            }
                            _ => {}
                        }
                    }
                    core.run_component_tasks();
                    let Some(batch) = core.commit() else {
                        if !had_events {
                            break;
                        }
                        continue;
                    };
                    for item in batch.items {
                        match item {
                            MountItem::Command {
                                command: nsh_core::Command::Blur,
                                ..
                            } => self.keyboard_dismissed = true,
                            MountItem::ViewProps { id, props } => {
                                self.labels.retain(|_, v| *v != id);
                                self.test_ids.retain(|_, v| *v != id);
                                if let Some(label) = props.accessibility.label {
                                    self.labels.insert(label.to_string(), id);
                                }
                                if let Some(hint) = props.accessibility.hint {
                                    self.hints.insert(id, hint.to_string());
                                } else {
                                    self.hints.remove(&id);
                                }
                                if let Some(test_id) = props.test_id {
                                    self.test_ids.insert(test_id.to_string(), id);
                                }
                            }
                            MountItem::Text { id, text, .. } => {
                                self.texts.insert(id, text.text.to_string());
                            }
                            MountItem::ViewStyle { id, style } => {
                                self.styles.insert(id, *style);
                            }
                            MountItem::Insert { parent, child, .. } => {
                                self.parents.insert(child, parent);
                            }
                            MountItem::Remove { id } | MountItem::Delete { id } => {
                                self.labels.retain(|_, v| *v != id);
                                self.hints.remove(&id);
                                self.test_ids.retain(|_, v| *v != id);
                                self.texts.remove(&id);
                                self.styles.remove(&id);
                                self.parents.remove(&id);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        #[test]
        fn narrow_composer_adapts_pickers_into_accessible_overflow_menu_without_hiding_send_or_stop()
         {
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(520.0), Points(400.0)));
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<PanelFixture>(|| ()));
            let mut m = Mounted::default();
            m.pump(&mut core);
            let mut i18n = I18n::new(Default::default());
            let stop_label =
                i18n.tr_ref(crate::i18n::SessionsMessage::SessionStopAccessibility, &[]);
            let send_label =
                i18n.tr_ref(crate::i18n::SessionsMessage::SessionSendAccessibility, &[]);
            let more_label = i18n.tr_ref(crate::i18n::SessionsMessage::ComposerMoreOptions, &[]);

            // Standard (> 450): Model, Thinking, Options label all visible; overflow absent.
            assert!(m.labels.contains_key("Choose model: Sonnet"));
            assert!(m.labels.contains_key("Choose thinking level: Balanced"));
            assert!(m.labels.contains_key("DefaultMode"));
            assert!(m.texts.values().any(|t| t == "DefaultMode"));
            assert!(!m.test_ids.contains_key("composer-narrow-overflow"));
            assert!(m.labels.contains_key(&stop_label));
            assert!(m.labels.contains_key(&send_label));

            // Compact (<= 450, > 349): Options label hidden, Model & Thinking still visible.
            core.set_viewport(Size::new(Points(400.0), Points(400.0)));
            m.pump(&mut core);
            assert!(m.labels.contains_key("Choose model: Sonnet"));
            assert!(m.labels.contains_key("Choose thinking level: Balanced"));
            assert!(m.labels.contains_key("DefaultMode"));
            assert!(!m.test_ids.contains_key("composer-narrow-overflow"));

            // Tight (<= 349): Thinking & Options fold into overflow menu; Model, Stop, Send stay.
            core.set_viewport(Size::new(Points(320.0), Points(400.0)));
            m.pump(&mut core);
            assert!(m.labels.contains_key("Choose model: Sonnet"));
            assert!(!m.labels.contains_key("Choose thinking level: Balanced"));
            assert!(!m.labels.contains_key("DefaultMode"));
            assert!(m.labels.contains_key(&stop_label));
            assert!(m.labels.contains_key(&send_label));
            let overflow = m.test_ids["composer-narrow-overflow"];
            assert!(m.labels.get(&more_label) == Some(&overflow));

            core.component_event(overflow, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            let deep = m
                .texts
                .iter()
                .find_map(|(id, text)| (text == "Deep").then_some(*id))
                .expect("Deep option in narrow overflow menu");
            let item = m.parents[&deep];
            core.component_event(item, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);

            let (_, port) = STATE.with(|slot| slot.borrow().clone().unwrap());
            let submitted = port.0.borrow();
            assert_eq!(submitted.len(), 1);
            let SettingsInput::Choice { slot, choice } = &submitted[0].input else {
                panic!("expected settings choice submission");
            };
            assert_eq!(*slot, SettingsSlot::Thinking);
            assert_eq!(choice.id, "session-thinking-option-Deep");
        }

        #[test]
        fn stop_button_exposes_queue_clear_hint_when_session_supports_queue_without_changing_label()
        {
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(520.0), Points(400.0)));
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<PanelFixture>(|| ()));
            let mut m = Mounted::default();
            m.pump(&mut core);
            let mut i18n = I18n::new(Default::default());
            let stop_label =
                i18n.tr_ref(crate::i18n::SessionsMessage::SessionStopAccessibility, &[]);
            let clear_hint = i18n.tr_ref(
                crate::i18n::SessionsMessage::SessionStopClearsQueueHint,
                &[],
            );
            let stop_btn = m.labels[&stop_label];
            let wrapper = m.parents[&stop_btn];
            assert_eq!(
                m.hints.get(&wrapper).map(String::as_str),
                Some(clear_hint.as_str())
            );

            let trigger = m.labels["panel engine action"];
            let (model, _) = STATE.with(|slot| slot.borrow().clone().unwrap());
            ACTION.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    model.update(|m| {
                        m.sessions[0].queue.target = None;
                        m.sessions[0].queue.cards.clear();
                    });
                }));
            });
            core.component_event(trigger, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert_eq!(
                m.hints.get(&wrapper).map(String::as_str),
                Some(stop_label.as_str())
            );
        }

        #[component]
        fn MobilePanelFixture() -> impl IntoElement {
            let service = ServiceId {
                backend: BackendId::parse("mobile-composer").unwrap(),
                epoch: 1,
            };
            let key = SessionKey {
                workspace: WorkspaceKey {
                    backend: service.backend.clone(),
                    workspace: WorkspaceId::parse("workspace").unwrap(),
                },
                session: SessionId::new("session"),
            };
            let mut row = SessionRow::from_record(RowRecord {
                reading_namespace: 0,
                key: key.clone(),
                title: "session".into(),
                state: RuntimeState::Running,
                revision: 1,
                generation: Some(1),
                incarnation: Some(1),
                transcript: Default::default(),
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                recovery_status: String::new(),
                permissions: vec![],
                extension: None,
                permission_timeout: None,
                history_error: None,
            });
            row.stop.visible = true;
            row.stop.enabled = true;
            row.composer.mode = Some(PromptMode::Prompt);
            row.composer.binding = 1;
            row.composer.editable = true;
            row.composer.send_context_ready = true;
            row.composer.sendable = true;
            row.composer.durable_revision = Some(1);

            let mut pi = SettingChoice::new(
                "session-agent-option-pi",
                "Pi",
                SettingAction::Settings(SettingsIntent::SwitchDraftAgent {
                    incarnation: 1,
                    membership_epoch: 1,
                    agent: "pi".into(),
                }),
            );
            pi.selected = true;
            let mut model_a = SettingChoice::new(
                "session-model-option-a",
                "Model A",
                SettingAction::Settings(SettingsIntent::Model(ModelChoice::new(
                    "provider", "model-a",
                ))),
            );
            model_a.group = Some("Group A".into());
            model_a.selected = true;
            let mut model_b = SettingChoice::new(
                "session-model-option-b",
                "Model B",
                SettingAction::Settings(SettingsIntent::Model(ModelChoice::new(
                    "provider", "model-b",
                ))),
            );
            model_b.group = Some("Group B".into());

            let thinking_choices = ["Low", "High", "Max"]
                .into_iter()
                .map(|level| {
                    let mut c = SettingChoice::new(
                        format!("session-thinking-option-{level}"),
                        level,
                        SettingAction::Settings(SettingsIntent::Thinking(ThinkingChoice(
                            level.to_owned(),
                        ))),
                    );
                    c.selected = level == "High";
                    c
                })
                .collect();

            let mut mode_plan = SettingChoice::new(
                "session-options-plan",
                "Plan",
                SettingAction::Settings(SettingsIntent::Option(SessionOptionChange::new(
                    "mode", "plan",
                ))),
            );
            mode_plan.group = Some("Mode".into());
            let mut mode_build = SettingChoice::new(
                "session-options-build",
                "Build",
                SettingAction::Settings(SettingsIntent::Option(SessionOptionChange::new(
                    "mode", "build",
                ))),
            );
            mode_build.group = Some("Mode".into());
            mode_build.selected = true;

            let settings = Arc::make_mut(&mut row.session_settings);
            settings.target = Some(AgentTarget {
                service: service.clone(),
                session: key.clone(),
                incarnation: 1,
                generation: Some(1),
                revision: 1,
                connection: 1,
                project: ProjectId::from_persisted_path(Path::new("/mobile-composer")).unwrap(),
            });
            settings.enabled = true;
            settings.agent = Some(SettingControl::new("Pi", true, vec![pi]));
            settings.model = Some(SettingControl::new(
                "Model A · provider",
                true,
                vec![model_a, model_b],
            ));
            settings.thinking = Some(SettingControl::new("High", true, thinking_choices));
            settings.options = Some(SettingControl::new(
                "Build",
                true,
                vec![mode_plan, mode_build],
            ));

            let model = signal_with(
                ComposerModel {
                    request: 1,
                    connected: true,
                    workspace: Some(row.key.workspace.clone()),
                    service: Some(service),
                    sessions: vec![row],
                    permission_submission: 0,
                    error: None,
                },
                SignalEquals::Never,
            );
            let port = Rc::new(TestPort::default());
            let composer =
                Composer::new(model, signal(Some(key)), Some(port.clone()), Rc::new(|| {}));
            composer.start();
            let copy = signal_with(
                Rc::new(RefCell::new(I18n::new(Default::default()))),
                SignalEquals::Never,
            )
            .read_only();
            STATE.with(|slot| *slot.borrow_mut() = Some((model, port)));
            MOBILE_COMPOSER.with(|slot| *slot.borrow_mut() = Some(composer.clone()));
            provide_context(MobileSurface(computed(|| true)));
            view()
                .flex_col()
                .w_full()
                .h_full()
                .child(view().label("panel engine action").on_press(|| {
                    if let Some(action) = ACTION.with(|slot| slot.borrow_mut().take()) {
                        action();
                    }
                }))
                .child(crate::composer::view::panel(
                    composer,
                    view(),
                    signal(700.0),
                    computed(|| false),
                    copy,
                    ComposerOptions {
                        ui_font_family: computed(|| None),
                        focus: None,
                    },
                ))
        }

        #[test]
        fn mobile_composer_consolidates_settings_into_sheet_and_swaps_send_and_stop() {
            let size = Size::new(Points(402.0), Points(874.0));
            let mut core = Core::new(ApproxTextEngine, size);
            let environment = |keyboard_height| nsh_core::element::Environment {
                os: nsh_core::platform::Os::Ios,
                idiom: nsh_core::platform::Idiom::Phone,
                window: size,
                keyboard_height: Points(keyboard_height),
                ..Default::default()
            };
            core.set_environment(environment(320.0));
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<MobilePanelFixture>(|| ()));
            let mut m = Mounted::default();
            m.pump(&mut core);
            let mut i18n = I18n::new(Default::default());
            let stop_label =
                i18n.tr_ref(crate::i18n::SessionsMessage::SessionStopAccessibility, &[]);
            let send_label =
                i18n.tr_ref(crate::i18n::SessionsMessage::SessionSendAccessibility, &[]);

            // Only one unified Model trigger appears; inline thinking/options do not.
            let trigger = m.test_ids["mobile-agent-settings-trigger"];
            assert!(m.texts.values().any(|t| t == "Model A"));
            assert!(!m.labels.contains_key("Choose thinking level: High"));
            assert!(!m.test_ids.contains_key("composer-narrow-overflow"));

            // Running with empty draft: Stop visible, Send hidden (zero space).
            assert!(m.labels.contains_key(&stop_label));
            let send_id = m.labels[&send_label];
            assert_eq!(core.measure(send_id).unwrap().frame.size.width.0, 0.0);

            // Open the consolidated Agent settings bottom sheet.
            core.component_event(trigger, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert!(m.keyboard_dismissed);
            // UIKit reports the keyboard sliding out after the single tap.
            for height in [160.0, 0.0] {
                core.set_environment(environment(height));
                m.pump(&mut core);
                assert!(
                    m.test_ids.contains_key("mobile-agent-settings-sheet"),
                    "sheet closed during keyboard dismissal at {height}"
                );
            }
            let sheet_id = m.test_ids["mobile-agent-settings-sheet"];
            assert!(
                core.measure(sheet_id).unwrap().frame.size.height.0 > 0.0,
                "sheet body must have positive height"
            );
            assert!(m.test_ids.contains_key("mobile-sheet-agent-row"));
            let model_row = m.test_ids["mobile-sheet-model-row"];
            assert!(
                core.measure(model_row).unwrap().frame.size.height.0 > 0.0,
                "model card must have positive height"
            );
            assert!(m.test_ids.contains_key("mobile-sheet-thinking-card"));
            assert!(m.test_ids.contains_key("mobile-sheet-thinking-badge"));
            assert!(m.test_ids.contains_key("mobile-sheet-thinking-ticks"));
            assert!(m.test_ids.contains_key("mobile-sheet-thinking-stops"));
            assert!(m.test_ids.contains_key("mobile-sheet-thinking-slider"));
            assert!(m.test_ids.contains_key("mobile-sheet-options-card"));

            let thumb =
                |m: &Mounted| m.parents[&m.parents[&m.test_ids["mobile-thinking-thumb-content"]]];
            let high_x = core.measure(thumb(&m)).unwrap().frame.origin.x.0;
            // Tap a discrete thinking level stop directly.
            let low_text = m
                .texts
                .iter()
                .find_map(|(id, t)| (t == "Low").then_some(*id))
                .expect("Low thinking stop text");
            let low_btn = m.parents[&low_text];
            core.component_event(low_btn, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);

            let shows_level = |m: &Mounted, level: &str| {
                let badge = m.test_ids["mobile-sheet-thinking-badge"];
                m.texts
                    .iter()
                    .any(|(id, label)| m.parents.get(id) == Some(&badge) && label == level)
            };
            assert!(
                shows_level(&m, "Low"),
                "keep the requested level while pending"
            );

            let low_x = core.measure(thumb(&m)).unwrap().frame.origin.x.0;
            assert!(
                low_x < high_x,
                "thumb should move left: {low_x} vs {high_x}"
            );
            // The mailbox can acknowledge before the refreshed settings arrive.
            let composer = MOBILE_COMPOSER.with(|slot| slot.borrow().clone().unwrap());
            let engine = m.labels["panel engine action"];
            let (_, port) = STATE.with(|slot| slot.borrow().clone().unwrap());
            let settings = port.0.borrow().last().unwrap().submission;
            let ack = composer.clone();
            ACTION.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    ack.observe_watermarks(Watermarks {
                        settings,
                        ..Default::default()
                    });
                }));
            });
            core.component_event(engine, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert_eq!(core.measure(thumb(&m)).unwrap().frame.origin.x.0, low_x);
            assert!(shows_level(&m, "Low"));
            let model = composer.model();
            ACTION.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    model.update(|model| {
                        let control = Arc::make_mut(&mut model.sessions[0].session_settings)
                            .thinking
                            .as_mut()
                            .unwrap();
                        control.value = "Low".into();
                        for choice in Arc::make_mut(&mut control.choices) {
                            choice.selected = choice.label == "Low";
                        }
                    });
                }));
            });
            core.component_event(engine, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert_eq!(core.measure(thumb(&m)).unwrap().frame.origin.x.0, low_x);
            assert!(shows_level(&m, "Low"));

            // A genuine refusal must restore the confirmed position.
            let max_text = m
                .texts
                .iter()
                .find_map(|(id, text)| (text == "Max").then_some(*id))
                .unwrap();
            core.component_event(m.parents[&max_text], EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert!(core.measure(thumb(&m)).unwrap().frame.origin.x.0 > high_x);
            ACTION.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    model.update(|model| {
                        Arc::make_mut(&mut model.sessions[0].session_settings).status =
                            "Rejected".into();
                    });
                }));
            });
            core.component_event(engine, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert_eq!(core.measure(thumb(&m)).unwrap().frame.origin.x.0, low_x);
            assert!(shows_level(&m, "Low"));
            let model_row = m.test_ids["mobile-sheet-model-row"];

            // Navigate into Model sub-page, search, and pick Model B.
            core.component_event(model_row, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert!(m.test_ids.contains_key("mobile-sheet-model-search"));
            let model_b_text = m
                .texts
                .iter()
                .find_map(|(id, t)| (t == "Model B").then_some(*id))
                .expect("Model B option text");
            let model_b_btn = m.parents[&m.parents[&model_b_text]];
            core.component_event(model_b_btn, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert!(m.test_ids.contains_key("mobile-sheet-model-row"));

            // Pick Plan option inside Mode card.
            let plan_text = m
                .texts
                .iter()
                .find_map(|(id, t)| (t == "Plan").then_some(*id))
                .expect("Plan option text");
            let plan_btn = m.parents[&m.parents[&plan_text]];
            core.component_event(plan_btn, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);

            // Check the slider mounted and stop press submitted Thinking.
            {
                let submitted = port.0.borrow();
                assert!(
                    submitted.iter().any(|s| matches!(
                        &s.input,
                        SettingsInput::Choice { slot: SettingsSlot::Thinking, choice } if choice.id == "session-thinking-option-Low"
                    )),
                    "expected thinking stop submission: {submitted:?}"
                );
                assert!(
                    submitted.iter().any(|s| matches!(
                        &s.input,
                        SettingsInput::Choice { slot: SettingsSlot::Model, choice } if choice.id == "session-model-option-b"
                    )),
                    "expected model submission: {submitted:?}"
                );
                assert!(
                    submitted.iter().any(|s| matches!(
                        &s.input,
                        SettingsInput::Choice { slot: SettingsSlot::Options, choice } if choice.id == "session-options-plan"
                    )),
                    "expected option submission: {submitted:?}"
                );
            }

            // Close sheet.
            let close_btn = m.test_ids["mobile-agent-settings-close"];
            core.component_event(close_btn, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);

            // Running with non-empty text draft: Send replaces Stop.
            let (model, _) = STATE.with(|slot| slot.borrow().clone().unwrap());
            let adopt_composer = composer.clone();
            ACTION.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    use crate::composer::protocol::{
                        EditorEvent, EditorSnapshot, EventKind, Selection,
                    };
                    let proposal = adopt_composer.editor_proposal().unwrap();
                    adopt_composer.editor_event(&EditorEvent {
                        kind: EventKind::Adopted,
                        request_id: Some(proposal.request.request_id),
                        source: Some(proposal.source.clone()),
                        authority_request: Some(proposal.authority_request),
                        current: EditorSnapshot {
                            text: proposal.request.text.clone(),
                            selection: Selection { anchor: 0, head: 0 },
                            editable: proposal.request.editable,
                        },
                        marked: false,
                    });
                    adopt_composer.editor_event(&EditorEvent {
                        kind: EventKind::Changed,
                        request_id: Some(proposal.request.request_id),
                        source: Some(proposal.source),
                        authority_request: Some(proposal.authority_request),
                        current: EditorSnapshot {
                            text: "Follow up".into(),
                            selection: Selection { anchor: 9, head: 9 },
                            editable: true,
                        },
                        marked: false,
                    });
                }));
            });
            core.component_event(engine, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert!(
                !m.labels.contains_key(&stop_label),
                "Stop should yield to Send when draft is sendable"
            );
            assert!(
                core.measure(m.labels[&send_label])
                    .unwrap()
                    .frame
                    .size
                    .width
                    .0
                    > 0.0,
                "Send should be visible when draft is sendable"
            );

            // Idle session: Send visible, Stop hidden.
            ACTION.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    use crate::composer::protocol::{
                        EditorEvent, EditorSnapshot, EventKind, Selection,
                    };
                    model.update(|s| {
                        s.sessions[0].stop.visible = false;
                    });
                    let proposal = composer.editor_proposal().unwrap();
                    composer.editor_event(&EditorEvent {
                        kind: EventKind::Changed,
                        request_id: Some(proposal.request.request_id),
                        source: Some(proposal.source),
                        authority_request: Some(proposal.authority_request),
                        current: EditorSnapshot {
                            text: String::new(),
                            selection: Selection { anchor: 0, head: 0 },
                            editable: true,
                        },
                        marked: false,
                    });
                }));
            });
            core.component_event(engine, EventKind::Press, &EventPayload::None);
            m.pump(&mut core);
            assert!(!m.labels.contains_key(&stop_label));
            assert!(
                core.measure(m.labels[&send_label])
                    .unwrap()
                    .frame
                    .size
                    .width
                    .0
                    > 0.0
            );
        }
        thread_local! {
            static MOBILE_COMPOSER: RefCell<Option<Composer>> = const { RefCell::new(None) };
        }
    }
}
