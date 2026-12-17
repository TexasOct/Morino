//! Compact authoritative queue stack. Keys/receipts and commands stay worker-owned.
use nsh_core::prelude::*;
use octarium_api::commands::QueueItemAction;
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_kit::{
    design::FeedbackLevel,
    style::{self, ColorRole, ModernStyled, dimension, space, typography},
};

use super::{Translations, tr};
use crate::{
    composer::state::Composer,
    controller::{QueueCard, StopTarget},
};

#[derive(Clone, PartialEq)]
struct Capture {
    target: Option<StopTarget>,
    card: QueueCard,
    steering: bool,
    ordinal: usize,
}

fn viewport_height(available: f32) -> f32 {
    if !available.is_finite() || available <= 0.0 {
        return 0.0;
    }
    // Three natural bars on a roomy pane, internal scroll beyond that. Short
    // panes spend at most 18% on queue previews, not a fourth large card.
    (available * 0.18)
        .min(dimension::QUEUE_MAX)
        .min((dimension::CONTROL_HEIGHT + space::XS) * 3.0)
}
type Notice = (UiText, FeedbackLevel);

fn diagnostics(row: &crate::reading::row::SessionRow) -> Vec<Notice> {
    let mut result = Vec::new();
    // Pending/applied receipts are ordinary delivery progress, not feedback.
    let queue_level = match &row.queue.status {
        UiText::Message {
            id: MessageId::SessionQueueRefused,
            ..
        } => Some(FeedbackLevel::Error),
        UiText::Message {
            id:
                MessageId::SessionQueueUnknown
                | MessageId::SessionQueueMalformed
                | MessageId::SessionQueueLegacyProof,
            ..
        } => Some(FeedbackLevel::Warning),
        _ => None,
    };
    if let Some(level) = queue_level {
        result.push((row.queue.status.clone(), level));
    }
    if row.queue.paused {
        result.push((
            UiText::message(MessageId::SessionQueuePaused),
            FeedbackLevel::Warning,
        ));
    }
    if !row.recovery_status.is_empty() {
        result.push((UiText::verbatim(&row.recovery_status), FeedbackLevel::Info));
    }
    result.extend(row.stop.feedback.iter().cloned());
    if let Some(text) = &row.permission_timeout {
        result.push((UiText::verbatim(text), FeedbackLevel::Info));
    }
    result
}
pub(super) fn status(
    state: Composer,
    available_height: Signal<f32>,
    copy: Translations,
) -> impl IntoElement {
    let current = state.current();
    let rows = computed(move || {
        current
            .get()
            .map(|row| {
                row.queue
                    .cards
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(i, card)| Capture {
                        target: row.queue.target.clone(),
                        card,
                        steering: row.queue.steering,
                        ordinal: i + 1,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    let summary = computed(move || {
        let rows = rows.get();
        let steer = rows
            .iter()
            .filter(|capture| {
                matches!(
                    capture.card.mode,
                    octarium_api::commands::PromptMode::Steer
                )
            })
            .count() as u64;
        let followup = rows.len() as u64 - steer;
        (steer, followup)
    });
    let paused = computed(move || current.get().is_some_and(|row| row.queue.paused));
    let notify = use_context::<super::ComposerFeedback>();
    let last: std::cell::RefCell<Option<(octarium_api::SessionKey, Vec<Notice>)>> =
        std::cell::RefCell::new(None);
    effect(move || {
        let next = current
            .get()
            .map(|row| (row.key.clone(), diagnostics(&row)));
        if *last.borrow() == next {
            return;
        }
        if let (Some((key, notices)), Some(notify)) = (&next, &notify) {
            for notice in notices {
                let (message, level) = notice;
                if message.is_empty() {
                    continue;
                }
                let known = last
                    .borrow()
                    .as_ref()
                    .is_some_and(|(previous, old)| previous == key && old.contains(notice));
                if !known {
                    (notify.0)(message.clone(), *level);
                }
            }
        }
        *last.borrow_mut() = next;
    });
    let render = state;
    view()
        .test_id("session-queue-card")
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .flex_none()
        .gap(px(space::XS))
        .p(px(space::XS))
        .rounded(px(style::shape::SHELF_CARD))
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .bg(style::color(ColorRole::SelectedRow))
        .shadow(style::selected_row_shadows())
        .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::XS + space::XXS))
                .px(px(space::XS))
                .pt(px(space::XS))
                .min_w(px(0.0))
                .child(
                    style::icon("list")
                        .w(px(dimension::COMPACT_ICON))
                        .h(px(dimension::COMPACT_ICON))
                        .text_color(style::color(ColorRole::Accent))
                        .accessibility_elements_hidden(true),
                )
                .child(
                    text(move || tr(copy, MessageId::SessionQueueTitle, &[]))
                        .modern_type(typography::COMPOSER_HINT)
                        .font_weight(style::weight::MEDIUM)
                        .text_color(style::color(ColorRole::Text)),
                )
                .child(
                    text(move || {
                        let (steer, followup) = summary.get();
                        tr(
                            copy,
                            MessageId::SessionQueueSummary,
                            &[
                                ("steer", UiValue::Unsigned(steer)),
                                ("followup", UiValue::Unsigned(followup)),
                            ],
                        )
                    })
                    .modern_type(typography::COMPOSER_HINT)
                    .text_color(style::color(ColorRole::Muted))
                    .min_w(px(0.0))
                    .truncate(),
                ),
        )
        .child(when(
            move || paused.get(),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::XS + space::XXS))
                    .px(px(space::SM))
                    .py(px(space::XS))
                    .rounded(px(style::shape::CONTROL))
                    .bg(style::tint(ColorRole::Warning, 0.12))
                    .child(
                        style::icon("alert-circle")
                            .w(px(dimension::COMPACT_ICON))
                            .h(px(dimension::COMPACT_ICON))
                            .text_color(style::color(ColorRole::Warning))
                            .accessibility_elements_hidden(true),
                    )
                    .child(
                        text(move || tr(copy, MessageId::SessionQueuePaused, &[]))
                            .modern_type(typography::COMPOSER_HINT)
                            .text_color(style::color(ColorRole::Body))
                            .min_w(px(0.0))
                            .truncate(),
                    )
            },
        ))
        .child(
            scroll()
                // Keep the bounded native viewport and scrolling; only its
                // indicator is omitted from the compact draft/queue shelf.
                .scrollbar(false)
                .test_id("session-queue-viewport")
                .flex_none()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .max_h(move || px(viewport_height(available_height.get())))
                .child(
                    view()
                        .flex_col()
                        .w_full()
                        .min_w(px(0.0))
                        .gap(px(space::XXS))
                        .child(each(
                            move || rows.get(),
                            |capture| {
                                let item = &capture.card.item;
                                (
                                    item.lease().service.clone(),
                                    item.lease().session.clone(),
                                    item.lease().generation,
                                    item.sequence(),
                                    capture.target.as_ref().map(|t| t.incarnation),
                                )
                            },
                            move |capture, _| {
                                let initial = capture.get_untracked();
                                view()
                                    .flex_row()
                                    .items_center()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .min_h(px(dimension::CONTROL_HEIGHT + space::XXS))
                                    .gap(px(space::XXS))
                                    // Keep the last action aligned with the composer's
                                    // toolbar trailing edge.
                                    .pl(px(space::SM))
                                    .pr(px(dimension::COMPOSER_TOOLBAR_INSET_X + dimension::BORDER))
                                    .rounded(px(style::shape::CONTROL))
                                    .bg(AdaptiveColor::TRANSPARENT)
                                    .hover(|s| s.bg(style::color(ColorRole::Hover)))
                                    .test_id("session-queue-row")
                                    .child(
                                        text(move || capture.get().ordinal.to_string())
                                            .modern_type(typography::COMPOSER_HINT)
                                            .text_color(style::color(ColorRole::Quiet))
                                            .text_center()
                                            .w(px(space::LG))
                                            .mr(px(space::XS))
                                            .flex_none(),
                                    )
                                    .child(
                                        view()
                                            .flex_none()
                                            .px(px(space::XS + space::XXS))
                                            .py(px(1.0))
                                            .mr(px(space::XS))
                                            .rounded_full()
                                            .bg(move || {
                                                if matches!(
                                                    capture.get().card.mode,
                                                    octarium_api::commands::PromptMode::Steer
                                                ) {
                                                    style::tint(ColorRole::Accent, 0.14)
                                                        .into()
                                                } else {
                                                    style::wash_surface()
                                                }
                                            })
                                            .child(
                                                text(move || {
                                                    let steer = matches!(
                                                        capture.get().card.mode,
                                                        octarium_api::commands::PromptMode::Steer
                                                    );
                                                    tr(
                                                        copy,
                                                        if steer {
                                                            MessageId::SessionSteer
                                                        } else {
                                                            MessageId::SessionFollowUp
                                                        },
                                                        &[],
                                                    )
                                                })
                                                .modern_type(typography::COMPOSER_HINT)
                                                .text_color(move || {
                                                    style::color(
                                                        if matches!(
                                                            capture.get().card.mode,
                                                            octarium_api::commands::PromptMode::Steer
                                                        ) {
                                                            ColorRole::Accent
                                                        } else {
                                                            ColorRole::Muted
                                                        },
                                                    )
                                                }),
                                    )
                                    )
                                    .child(
                                        text(move || capture.get().card.text)
                                            .modern_type(typography::COMPOSER_PICKER)
                                            .text_color(style::color(ColorRole::Body))
                                            .mr(px(space::XS))
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate(),
                                    )
                                    .child(when(
                                        move || capture.get().card.image_count > 0,
                                        move || {
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .flex_none()
                                                .gap(px(space::XXS))
                                                .mr(px(space::XS))
                                                .text_color(style::color(ColorRole::Muted))
                                                .child(
                                                    style::icon("image")
                                                        .w(px(dimension::COMPOSER_PICKER_ICON))
                                                        .h(px(dimension::COMPOSER_PICKER_ICON)),
                                                )
                                                .child(
                                                    text(move || {
                                                        capture.get().card.image_count.to_string()
                                                    })
                                                    .modern_type(typography::SECONDARY),
                                                )
                                        },
                                    ))
                                    .child(
                                        action(
                                            render.clone(),
                                            initial.clone(),
                                            QueueItemAction::Edit,
                                            MessageId::SessionQueueEdit,
                                            copy,
                                        )
                                        .style_when(
                                            move || !capture.get().card.mutable,
                                            |s| s.hidden(),
                                        ),
                                    )
                                    .child(
                                        action(
                                            render.clone(),
                                            initial.clone(),
                                            QueueItemAction::Delete,
                                            MessageId::SessionQueueDelete,
                                            copy,
                                        )
                                        .style_when(
                                            move || !capture.get().card.mutable,
                                            |s| s.hidden(),
                                        ),
                                    )
                                    .child(
                                        action(
                                            render.clone(),
                                            initial.clone(),
                                            QueueItemAction::SendNow,
                                            MessageId::SessionQueueSendNow,
                                            copy,
                                        )
                                        .style_when(
                                            move || !capture.get().card.send_now,
                                            |s| s.hidden(),
                                        ),
                                    )
                                    .child(
                                        action(
                                            render.clone(),
                                            initial.clone(),
                                            QueueItemAction::Priority,
                                            if initial.steering {
                                                MessageId::SessionQueuePriority
                                            } else {
                                                MessageId::SessionQueueFollowUpPriority
                                            },
                                            copy,
                                        )
                                        .style_when(
                                            move || !capture.get().card.priority,
                                            |s| s.hidden(),
                                        ),
                                    )
                                    .child(
                                        action(
                                            render.clone(),
                                            initial,
                                            QueueItemAction::Resume,
                                            MessageId::SessionQueueResume,
                                            copy,
                                        )
                                        .style_when(
                                            move || !capture.get().card.resume,
                                            |s| s.hidden(),
                                        ),
                                    )
                                    .child(when(
                                        move || !capture.get().card.mutable,
                                        move || {
                                            style::icon("pause")
                                                .w(px(dimension::COMPOSER_PICKER_ICON))
                                                .h(px(dimension::COMPOSER_PICKER_ICON))
                                                .text_color(style::color(ColorRole::Muted))
                                        },
                                    ))
                            },
                        )),
                ),
        )
        .style_when(move || rows.with(Vec::is_empty), |s| s.hidden())
}
fn action(
    state: Composer,
    capture: Capture,
    action: QueueItemAction,
    label: MessageId,
    copy: Translations,
) -> nsh_core::element::View {
    let gate = state.clone();
    let enabled = capture.clone();
    let avail_gate = state.clone();
    let avail_capture = capture.clone();
    let tone = match action {
        QueueItemAction::SendNow => octarium_ui_kit::button::ButtonTone::AccentSoft,
        QueueItemAction::Delete => octarium_ui_kit::button::ButtonTone::DangerSoft,
        _ => octarium_ui_kit::button::ButtonTone::Ghost,
    };
    view()
        .flex_none()
        .tooltip(octarium_ui_kit::menu::tooltip(move || tr(copy, label, &[])))
        .child(
            octarium_ui_kit::button::icon_button(
                tone,
                octarium_ui_kit::button::ButtonSize::Compact,
                match action {
                    QueueItemAction::Edit => "pencil",
                    QueueItemAction::Delete => "trash",
                    QueueItemAction::Priority => "arrow-up",
                    QueueItemAction::SendNow => "arrow-right",
                    QueueItemAction::Resume => "refresh-cw",
                },
            )
            .w(px(dimension::USER_MESSAGE_METADATA_HEIGHT))
            .h(px(dimension::USER_MESSAGE_METADATA_HEIGHT))
            .accessibility_label(move || Some(tr(copy, label, &[]).into()))
            .disabled_style(move |s| {
                s.opacity(move || {
                    style::availability_opacity(
                        avail_capture.target.as_ref().is_none_or(|target| {
                            avail_gate.queue_unavailable(target, &avail_capture.card.item, action)
                        }),
                        1.0,
                    )
                })
            })
            .disabled(move || {
                enabled
                    .target
                    .as_ref()
                    .is_none_or(|target| gate.queue_disabled(target, &enabled.card.item, action))
            })
            .on_press(move || {
                if let Some(target) = &capture.target {
                    state.change_queue_item(target.clone(), capture.card.item.clone(), action);
                }
            }),
        )
}

#[cfg(test)]
mod tests {
    //! Production queue controls in the locked NSH Core; not native AppKit acceptance.
    use std::{cell::RefCell, rc::Rc};

    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, Points, Size, element::Root,
    };
    use octarium_api::{
        BackendId, ServiceId, SessionKey, WorkspaceKey,
        commands::PromptMode,
        identity::{QueueItemId, RuntimeLease},
    };
    use octarium_domain::{RuntimeState, SessionId, session::DraftMode, workspace::WorkspaceId};

    use super::*;
    use crate::{
        composer::{
            edits::EditAck,
            port::SessionPort,
            protocol::{EditorEvent, EditorSnapshot, EventKind as EditorKind, Selection},
            state::ComposerModel,
        },
        controller::{
            AgentIntent, DecisionIntent, DiscoveryIntent, QueueIntent, QueueView, RemoveAttachment,
            SendIntent, SettingsSubmission, StopIntent,
        },
        reading::row::{RowRecord, SessionRow},
    };

    #[derive(Default)]
    struct Port(
        RefCell<Vec<QueueIntent>>,
        RefCell<Vec<crate::controller::ImportAttachments>>,
        RefCell<Option<Vec<(EditAck, String)>>>,
        RefCell<Option<Vec<SendIntent>>>,
        RefCell<Option<Vec<DecisionIntent>>>,
    );
    impl SessionPort for Port {
        fn edit(
            &self,
            key: SessionKey,
            slot: DraftMode,
            binding: u64,
            restoration: u64,
            text: String,
        ) -> Result<u64, String> {
            let mut edits = self.2.borrow_mut();
            let edits = edits
                .as_mut()
                .expect("queue controls never replace native draft text");
            let version = edits.len() as u64 + 1;
            edits.push((
                EditAck {
                    key,
                    slot,
                    binding,
                    restoration,
                    version,
                },
                text,
            ));
            Ok(version)
        }
        fn take_applied_edits(&self) -> Vec<EditAck> {
            vec![]
        }
        fn acknowledge_binding(&self, _: u64, _: SessionKey, _: u64, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn change_queue_item(&self, _: u64, intent: QueueIntent) -> Result<(), String> {
            self.0.borrow_mut().push(intent);
            Ok(())
        }
        fn send(&self, _: u64, intent: SendIntent) -> Result<(), String> {
            self.3
                .borrow_mut()
                .as_mut()
                .expect("unexpected Send")
                .push(intent);
            Ok(())
        }
        fn stop_work(&self, _: u64, _: StopIntent) -> Result<(), String> {
            panic!("priority must not abort")
        }
        fn import_attachments(
            &self,
            intent: crate::controller::ImportAttachments,
        ) -> Result<(), String> {
            self.1.borrow_mut().push(intent);
            Ok(())
        }
        fn remove_attachment(&self, _: RemoveAttachment) -> Result<(), String> {
            panic!("not used")
        }
        fn discover_commands(&self, _: u64, _: DiscoveryIntent) -> Result<(), String> {
            Ok(())
        }
        fn decide(&self, _: u64, intent: DecisionIntent) -> Result<(), String> {
            self.4
                .borrow_mut()
                .as_mut()
                .expect("unexpected decision")
                .push(intent);
            Ok(())
        }
        fn new_agent_session(&self, _: u64, _: AgentIntent) -> Result<(), String> {
            panic!("not used")
        }
        fn session_settings(&self, _: SettingsSubmission) -> Result<(), String> {
            panic!("not used")
        }
    }
    mod invalidation {
        //! Count production property callbacks and assert live control behavior together.
        use std::collections::HashMap;

        use super::*;

        struct Panel {
            core: Core<ApproxTextEngine>,
            host: nsh_core::NodeId,
            native: nsh_core::NodeId,
            props: HashMap<nsh_core::NodeId, nsh_core::ViewProps>,
        }
        impl Panel {
            fn new() -> Self {
                PANEL.set(true);
                let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.), Points(600.)));
                core.set_components(nsh_base::registry());
                core.set_content_culling(false);
                core.mount_root(&Root::new::<Fixture>(|| ()));
                let mut panel = Self {
                    core,
                    host: Default::default(),
                    native: Default::default(),
                    props: HashMap::new(),
                };
                panel.collect();
                PANEL.set(false);
                panel
            }
            fn collect(&mut self) {
                if let Some(batch) = self.core.commit() {
                    for item in batch.items {
                        match item {
                            MountItem::Component { id, name }
                                if name.as_ref() == crate::composer::NATIVE_COMPONENT =>
                            {
                                self.native = id
                            }
                            MountItem::ViewProps { id, props } => {
                                if props.accessibility.label.as_deref() == Some("engine action") {
                                    self.host = id;
                                }
                                self.props.insert(id, *props);
                            }
                            MountItem::Delete { id } => {
                                self.props.remove(&id);
                            }
                            _ => {}
                        }
                    }
                }
            }
            fn action<T: 'static>(&mut self, action: impl FnOnce() -> T + 'static) -> T {
                let value = Rc::new(RefCell::new(None));
                let output = value.clone();
                ACTION.set(Some(Box::new(move || {
                    *output.borrow_mut() = Some(action())
                })));
                assert!(self.core.component_event(
                    self.host,
                    EventKind::Press,
                    &EventPayload::None
                ));
                self.collect();
                value.borrow_mut().take().unwrap()
            }
            fn editor(
                &mut self,
                c: &Composer,
                kind: EditorKind,
                text: &str,
                marked: bool,
                head: usize,
            ) {
                let c = c.clone();
                let proposal = self.action(move || c.editor_proposal().unwrap());
                assert!(
                    self.core.component_event(
                        self.native,
                        EventKind::NativeEvent,
                        &EventPayload::Native {
                            name: "editor".into(),
                            data: serde_json::to_value(EditorEvent {
                                kind,
                                request_id: Some(proposal.request.request_id),
                                source: Some(proposal.source),
                                authority_request: Some(proposal.authority_request),
                                current: EditorSnapshot {
                                    text: text.into(),
                                    selection: Selection { anchor: head, head },
                                    editable: proposal.request.editable
                                },
                                marked,
                            })
                            .unwrap(),
                        }
                    )
                );
                self.collect();
            }
            fn find_control(
                &self,
                label: MessageId,
            ) -> Option<(nsh_core::NodeId, &nsh_core::ViewProps)> {
                let label = octarium_i18n::I18n::new(Default::default()).tr(label, &[]);
                self.props
                    .iter()
                    .find(|(_, props)| props.accessibility.label.as_deref() == Some(label.as_str()))
                    .map(|(id, props)| (*id, props))
            }
            fn control(&self, label: MessageId) -> (nsh_core::NodeId, &nsh_core::ViewProps) {
                self.find_control(label)
                    .unwrap_or_else(|| panic!("missing control {label:?}"))
            }
            fn disabled(&self, label: MessageId) -> bool {
                self.control(label).1.accessibility.state.disabled
            }
        }

        #[test]
        fn send_accepts_committed_text_without_waiting_for_ack_or_disk() {
            let mut panel = Panel::new();
            let (composer, model, port) = FIXTURE.take().unwrap();
            *port.2.borrow_mut() = Some(Vec::new());
            *port.3.borrow_mut() = Some(Vec::new());
            let label = MessageId::SessionSendAccessibility;
            panel.action(move || {
                model.update(|m| {
                    let draft = &mut m.sessions[0].composer;
                    draft.mode = Some(PromptMode::Prompt);
                    draft.send_context_ready = true;
                })
            });
            panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
            panel.editor(&composer, EditorKind::Changed, "", false, 0);
            assert!(panel.disabled(label));
            panel.editor(&composer, EditorKind::Changed, " \n", false, 2);
            assert!(panel.disabled(label));
            panel.editor(&composer, EditorKind::Changed, "中文", true, 2);
            assert!(!panel.disabled(label));
            panel.editor(&composer, EditorKind::Changed, "中文", false, 2);
            assert!(!panel.disabled(label));
            let c = composer.clone();
            panel.action(move || {
                c.send();
                c.send();
                c.submit_pending();
            });
            assert!(port.3.borrow().as_ref().unwrap().is_empty());
            let (ack, text) = port.2.borrow().as_ref().unwrap().last().unwrap().clone();
            let c = composer.clone();
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.edit_version = ack.version;
                    m.sessions[0].composer.text = text;
                });
                c.retire_applied_edits(vec![ack]);
            });
            assert!(port.3.borrow().as_ref().unwrap().is_empty());
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.sendable = true;
                    m.sessions[0].composer.durable_revision = Some(7);
                });
                composer.retire_applied_edits(vec![]);
                composer.retire_applied_edits(vec![]);
            });
            let sends = port.3.borrow();
            let [sent] = sends.as_deref().unwrap() else {
                panic!("expected one Send")
            };
            assert_eq!(sent.text, "中文");
            assert_eq!(sent.durable_revision, 7);
        }

        #[test]
        fn native_candidate_and_caret_updates_do_not_recompute_unchanged_control_properties() {
            let mut panel = Panel::new();
            let (composer, model, port) = FIXTURE.take().unwrap();
            *port.2.borrow_mut() = Some(Vec::new());
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.send_context_ready = true;
                    m.sessions[0].composer.sendable = true;
                })
            });
            panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
            let send = panel.control(MessageId::SessionSendAccessibility).0;
            let add = panel.control(MessageId::ComposerAttachmentAdd).0;
            assert!(!panel.disabled(MessageId::SessionSendAccessibility));
            assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
            panel.editor(&composer, EditorKind::Changed, "unsent draft候", true, 13);
            assert!(!panel.disabled(MessageId::SessionSendAccessibility));
            assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
            super::super::super::probes::take();
            for (text, head) in [
                ("unsent draft候选", 14),
                ("unsent draft候選", 14),
                ("unsent draft候選", 13),
                ("unsent draft候選", 14),
            ] {
                panel.editor(&composer, EditorKind::Changed, text, true, head);
            }
            let counts = super::super::super::probes::take();
            assert_eq!(
                counts,
                (0, 0),
                "stable marked-input controls recomputed: {counts:?}"
            );
            assert!(!panel.disabled(MessageId::SessionSendAccessibility));
            assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
            panel.editor(&composer, EditorKind::Changed, "unsent draft", false, 12);
            assert!(
                !panel.disabled(MessageId::SessionSendAccessibility),
                "committed text can be submitted before its worker ACK"
            );
            super::super::super::probes::take();
            let c = composer.clone();
            panel.action(move || nsh_core::element::batch(|| c.submit_pending()));
            let ack = port.2.borrow().as_ref().unwrap().last().unwrap().0.clone();
            let c = composer.clone();
            panel.action(move || {
                nsh_core::element::batch(|| {
                    model.update(|m| {
                        m.sessions[0].composer.edit_version = ack.version;
                        m.sessions[0].composer.sendable = false;
                        m.sessions[0].composer.status =
                            octarium_i18n::message::UiText::message(MessageId::ComposerSavingDraft);
                    });
                    c.retire_applied_edits(vec![ack]);
                })
            });
            assert!(
                !panel.disabled(MessageId::SessionSendAccessibility),
                "edit ACK must not withdraw Send while the draft is still saving"
            );
            panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.sendable = true;
                    m.sessions[0].composer.durable_revision = Some(7);
                })
            });
            assert_eq!(
                super::super::super::probes::take().0,
                0,
                "ACK and save must not republish Send props"
            );
            assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
            assert_eq!(panel.control(MessageId::SessionSendAccessibility).0, send);
            assert_eq!(panel.control(MessageId::ComposerAttachmentAdd).0, add);
            super::super::super::probes::take();
            for head in [11, 12, 11, 12] {
                panel.editor(&composer, EditorKind::Changed, "unsent draft", false, head);
            }
            assert_eq!(
                super::super::super::probes::take(),
                (0, 0),
                "unmarked caret motion must not republish unchanged button properties"
            );

            assert!(
                panel
                    .find_control(MessageId::SessionStopAccessibility)
                    .is_none()
            );

            // The equality boundary must not freeze real admission or label changes.
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.send_context_ready = false;
                    m.sessions[0].composer.sendable = false;
                    m.sessions[0].composer.removable = false;
                    m.sessions[0].stop.visible = true;
                    m.sessions[0].stop.enabled = true;
                    m.sessions[0].composer.mode = Some(PromptMode::FollowUp);
                })
            });
            assert!(panel.disabled(MessageId::SessionQueueAdd));
            assert!(panel.disabled(MessageId::ComposerAttachmentAdd));
            assert!(!panel.disabled(MessageId::SessionStopAccessibility));
            assert_eq!(panel.control(MessageId::SessionQueueAdd).0, send);
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.sendable = true;
                    m.sessions[0].composer.removable = true;
                    m.sessions[0].stop.enabled = false;
                    m.sessions[0].composer.mode = Some(PromptMode::Prompt);
                })
            });
            assert!(!panel.disabled(MessageId::SessionSendAccessibility));
            assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
            assert!(panel.disabled(MessageId::SessionStopAccessibility));

            let selected = SELECTED.take().unwrap();
            panel.action(move || selected.set(None));
            assert!(
                panel
                    .find_control(MessageId::SessionStopAccessibility)
                    .is_none()
            );
            assert!(panel.disabled(MessageId::SessionSendAccessibility));
            assert!(panel.disabled(MessageId::ComposerAttachmentAdd));
            // Complete the real revocation before asking the native host to adopt the
            // selected source again; selection alone never acknowledges a proposal.
            panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
            panel.action(move || selected.set(Some(model.with(|m| m.sessions[0].key.clone()))));
            panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
            assert!(!panel.disabled(MessageId::SessionSendAccessibility));
            assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
        }
    }

    type FixtureState = (Composer, Signal<ComposerModel>, Rc<Port>);
    thread_local! {
        static FIXTURE: RefCell<Option<FixtureState>> = const { RefCell::new(None) };
        static ACTION: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        static PANEL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static SELECTED: std::cell::Cell<Option<Signal<Option<SessionKey>>>> = const { std::cell::Cell::new(None) };
        static TOASTS: RefCell<Vec<Notice>> = const { RefCell::new(Vec::new()) };
        static STACK_COUNT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }
    #[component]
    fn Fixture() -> impl IntoElement {
        let service = ServiceId {
            backend: BackendId::parse("queue-ui").unwrap(),
            epoch: 1,
        };
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: service.backend.clone(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new("session"),
        };
        let target = StopTarget {
            lease: RuntimeLease {
                service: service.clone(),
                session: key.clone(),
                generation: 1,
            },
            incarnation: 1,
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
            queue: QueueView::default(),
            recovery_status: String::new(),
            permissions: vec![],
            extension: None,
            permission_timeout: None,
            history_error: None,
        });
        row.composer.binding = 1;
        row.composer.editable = true;
        row.composer.removable = true;
        row.composer.text = "unsent draft".into();
        row.queue.target = Some(target.clone());
        row.queue.cards = (1..=2)
            .map(|sequence| QueueCard {
                item: QueueItemId::new(
                    target.lease.clone(),
                    std::num::NonZeroU64::new(sequence).unwrap(),
                ),
                mode: PromptMode::FollowUp,
                text: "equal caption 中文".into(),
                image_count: 2,
                mutable: true,
                resume: sequence == 1,
                priority: true,
                send_now: true,
            })
            .collect();
        if let Some(count) = STACK_COUNT.get() {
            let template = row.queue.cards[0].clone();
            row.queue.cards = (1..=count)
                .map(|i| {
                    let mut card = template.clone();
                    card.item = QueueItemId::new(
                        card.item.lease().clone(),
                        std::num::NonZeroU64::new(i as u64).unwrap(),
                    );
                    card.resume = false;
                    card.text = if i == 1 {
                        String::new()
                    } else {
                        format!("排队消息 {i}: {}", "unbroken/long/path/".repeat(40))
                    };
                    card
                })
                .collect();
        }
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
        let port = Rc::new(Port::default());
        let selected = signal(Some(key));
        SELECTED.set(Some(selected));
        let composer = Composer::new(model, selected, Some(port.clone()), Rc::new(|| {}));
        composer.start();
        let copy = signal_with(
            Rc::new(RefCell::new(octarium_i18n::I18n::new(Default::default()))),
            SignalEquals::Never,
        )
        .read_only();
        FIXTURE.set(Some((composer.clone(), model, port)));
        provide_context(super::super::ComposerFeedback(Rc::new(|message, level| {
            TOASTS.with(|toasts| toasts.borrow_mut().push((message, level)))
        })));
        let root = view().label("engine action").on_press(|| {
            if let Some(action) = ACTION.take() {
                action();
            }
        });
        if PANEL.get() {
            root.child(super::super::panel(
                composer,
                view(),
                signal(600.0),
                computed(|| false),
                copy,
                super::super::ComposerOptions {
                    ui_font_family: computed(|| None),
                    focus: None,
                },
            ))
        } else {
            root.child(status(
                composer,
                signal(if STACK_COUNT.get().is_some() {
                    300.0
                } else {
                    600.0
                }),
                copy,
            ))
        }
    }
    fn action(
        core: &mut Core<ApproxTextEngine>,
        host: nsh_core::NodeId,
        action: impl FnOnce() + 'static,
    ) {
        ACTION.set(Some(Box::new(action)));
        core.component_event(host, EventKind::Press, &EventPayload::None);
        core.commit();
    }
    #[test]
    fn mounted_permission_shows_command_and_agent_choices_without_submitting_on_disclosure() {
        use octarium_domain::session::permission::{
            PermissionDecision, PermissionOption, PermissionOptionKind, PermissionRequest,
        };

        use crate::controller::{PermissionTarget, PermissionView};

        const COMMAND: &str = "git status --short\ngit diff --stat";
        const DENY: &str = "Skip this action";
        const ALLOW: &str = "Run just this once";
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(320.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        PANEL.set(true);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let host = core
            .commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("engine action") =>
                {
                    Some(id)
                }
                _ => None,
            })
            .unwrap();
        PANEL.set(false);
        let (composer, model, port) = FIXTURE.take().unwrap();
        *port.4.borrow_mut() = Some(vec![]);
        ACTION.set(Some(Box::new(move || {
            let proposal = composer.editor_proposal().unwrap();
            composer.editor_event(&EditorEvent {
                kind: EditorKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source),
                authority_request: Some(proposal.authority_request),
                current: EditorSnapshot {
                    text: proposal.request.text,
                    selection: Selection::default(),
                    editable: proposal.request.editable,
                },
                marked: false,
            });
            assert!(composer.permission_source().is_some());
            model.update(|m| {
                let session = m.sessions[0].key.clone();
                m.sessions[0].permissions.push(PermissionView {
                    target: PermissionTarget {
                        service: m.service.clone().expect("service"),
                        session,
                        generation: 1,
                        incarnation: Some(1),
                        request: "internal-request-id".into(),
                    },
                    request: PermissionRequest::new(
                        "internal-request-id".into(),
                        "internal-tool".into(),
                        COMMAND.into(),
                        vec![
                            PermissionOption::new(
                                "deny-id".into(),
                                DENY.into(),
                                PermissionOptionKind::RejectOnce,
                            ),
                            PermissionOption::new(
                                "allow-id".into(),
                                ALLOW.into(),
                                PermissionOptionKind::AllowOnce,
                            ),
                        ],
                    ),
                    enabled: true,
                    status: String::new(),
                })
            });
        })));
        core.component_event(host, EventKind::Press, &EventPayload::None);
        let mut buttons = std::collections::HashMap::new();
        let mut texts = Vec::new();
        for item in core.commit().unwrap().items {
            match item {
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label
                        && [DENY, ALLOW, "Show full command"].contains(&label.as_ref())
                    {
                        assert!(!props.accessibility.state.disabled);
                        assert!(!props.accessibility.state.selected);
                        buttons.insert(label.to_string(), id);
                    }
                }
                MountItem::Text { text, .. } => texts.push(text.text.clone()),
                _ => {}
            }
        }
        assert!(
            texts.iter().any(|text| text == "git status --short"),
            "mounted text: {texts:?}; buttons: {buttons:?}"
        );
        assert!(
            texts.iter().any(|text| text == "internal-tool"),
            "the permission header names the requesting tool"
        );
        assert!(!texts.iter().any(|text| text.contains("internal-request-id")
            || text.contains("Choose a response")
            || text.contains("git diff --stat")));
        let deny = core.measure(buttons[DENY]).unwrap();
        let allow = core.measure(buttons[ALLOW]).unwrap();
        assert!(
            deny.page.y < allow.page.y
                || (deny.page.y == allow.page.y && deny.page.x < allow.page.x)
        );
        assert!(allow.page.x + allow.frame.size.width <= Points(320.0));
        assert!(port.4.borrow().as_ref().unwrap().is_empty());

        let toggle = buttons["Show full command"];
        core.component_event(toggle, EventKind::Press, &EventPayload::None);
        let expanded = core.commit().unwrap();
        assert!(expanded.items.into_iter().any(|item| match item {
            MountItem::Text { text, .. } => text.text == COMMAND,
            _ => false,
        }));
        assert!(port.4.borrow().as_ref().unwrap().is_empty());
        core.component_event(buttons[DENY], EventKind::Press, &EventPayload::None);
        core.commit();
        core.component_event(buttons[DENY], EventKind::Press, &EventPayload::None);
        core.commit();
        let recorded = port.4.borrow();
        let [intent] = recorded.as_ref().unwrap().as_slice() else {
            panic!("one explicit decision")
        };
        assert_eq!(
            intent.decision,
            PermissionDecision::Select("deny-id".into())
        );
        assert_eq!(intent.request.title, COMMAND);
        assert_eq!(intent.target.request, "internal-request-id");
    }

    #[test]
    fn temporary_settings_disable_is_not_a_diagnostic_but_explicit_errors_still_notify() {
        use octarium_api::snapshots::{SettingAction, SettingConnection, SettingControl};
        PANEL.set(true);
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(390.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut mount = StackMount::default();
        mount.collect(&mut core);
        PANEL.set(false);
        let (_, model, _) = FIXTURE.take().unwrap();
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        for _ in 0..2 {
            for enabled in [true, false, true] {
                action(&mut core, mount.host, move || {
                    model.update(|m| {
                        let session = m.sessions[0].key.clone();
                        let settings =
                            std::sync::Arc::make_mut(&mut m.sessions[0].session_settings);
                        settings.model = Some(SettingControl::new("model", enabled, vec![]));
                        settings.thinking = Some(SettingControl::new("thinking", enabled, vec![]));
                        settings.connect = Some(SettingConnection::new(
                            SettingAction::EnsureRuntime { session },
                            enabled,
                            false,
                            None,
                        ));
                        m.sessions[0].agent.control =
                            Some(SettingControl::new("agent", enabled, vec![]));
                    })
                });
                mount.collect(&mut core);
            }
        }
        assert!(
            TOASTS.with(|toasts| toasts.borrow().is_empty()),
            "disabled admission is normal state, not an unavailable warning"
        );
        action(&mut core, mount.host, move || {
            model.update(|m| {
                let settings = std::sync::Arc::make_mut(&mut m.sessions[0].session_settings);
                settings.model.as_mut().unwrap().error = Some("explicit model error".into());
            })
        });
        mount.collect(&mut core);
        assert!(TOASTS.with(|toasts| {
            toasts
                .borrow()
                .iter()
                .any(|(message, _)| *message == UiText::verbatim("explicit model error"))
        }));
        action(&mut core, mount.host, move || {
            model.update(|m| {
                let settings = std::sync::Arc::make_mut(&mut m.sessions[0].session_settings);
                settings.model.as_mut().unwrap().error = None;
                settings.thinking.as_mut().unwrap().loading = true;
                settings.connect.as_mut().unwrap().error = Some("explicit connection error".into());
            })
        });
        mount.collect(&mut core);
        assert!(TOASTS.with(|toasts| {
            toasts
                .borrow()
                .iter()
                .any(|(message, _)| *message == UiText::verbatim("explicit connection error"))
        }));
        action(&mut core, mount.host, move || {
            model.update(|m| {
                std::sync::Arc::make_mut(&mut m.sessions[0].session_settings).status =
                    "authored receipt".into();
            })
        });
        mount.collect(&mut core);
        assert!(TOASTS.with(|toasts| {
            toasts
                .borrow()
                .iter()
                .any(|(message, _)| *message == UiText::verbatim("authored receipt"))
        }));
    }

    #[test]
    fn mounted_queue_buttons_use_exact_occurrence_and_never_abort_or_replace_native_draft() {
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(390.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut host = None;
        let mut edit = vec![];
        let mut priority = vec![];
        for item in core.commit().unwrap().items {
            if let MountItem::ViewProps { id, props } = item {
                match props.accessibility.label.as_deref() {
                    Some("engine action") => host = Some(id),
                    Some("Edit queued message") => edit.push(id),
                    Some("Move to the front of the follow-up queue") => priority.push(id),
                    _ => {}
                }
            }
        }
        assert_eq!(edit.len(), 2);
        assert_eq!(priority.len(), 2);
        priority.sort_by(|a, b| {
            core.measure(*a)
                .unwrap()
                .page
                .y
                .0
                .total_cmp(&core.measure(*b).unwrap().page.y.0)
        });
        edit.sort_by(|a, b| {
            core.measure(*a)
                .unwrap()
                .page
                .y
                .0
                .total_cmp(&core.measure(*b).unwrap().page.y.0)
        });
        let (composer, model, port) = FIXTURE.take().unwrap();
        let adopted = composer.clone();
        action(&mut core, host.unwrap(), move || {
            let proposal = adopted.editor_proposal().unwrap();
            adopted.editor_event(&EditorEvent {
                kind: EditorKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source),
                authority_request: Some(proposal.authority_request),
                current: EditorSnapshot {
                    text: proposal.request.text,
                    selection: Selection::default(),
                    editable: proposal.request.editable,
                },
                marked: false,
            });
            assert!(adopted.permission_source().is_some());
        });
        core.component_event(priority[1], EventKind::Press, &EventPayload::None);
        core.commit();
        assert_eq!(port.0.borrow().len(), 1);
        assert_eq!(
            port.0.borrow()[0].item.sequence().get(),
            2,
            "equal captions do not alias"
        );
        assert_eq!(port.0.borrow()[0].action, QueueItemAction::Priority);
        action(&mut core, host.unwrap(), move || {
            assert_eq!(
                model.with(|m| m.sessions[0].composer.text.clone()),
                "unsent draft"
            )
        });
        core.component_event(priority[1], EventKind::Press, &EventPayload::None);
        core.commit();
        assert_eq!(
            port.0.borrow().len(),
            1,
            "pending admission latch prevents duplicate click"
        );
        let next = composer.clone();
        let observed_port = port.clone();
        action(&mut core, host.unwrap(), move || {
            let submission = port.0.borrow()[0].submission;
            next.observe_watermarks(crate::controller::mailbox::Watermarks {
                queue: submission,
                ..Default::default()
            });
            model.update(|m| {
                for c in &mut m.sessions[0].queue.cards {
                    c.mutable = false;
                }
            });
        });
        core.component_event(edit[0], EventKind::Press, &EventPayload::None);
        core.commit();
        // No extra command is observable in the already captured port; disabled state
        // is revalidated by Composer even if an old physical event was queued.
        assert_eq!(observed_port.0.borrow().len(), 1);
    }

    #[derive(Default)]
    struct StackMount {
        texts: std::collections::HashMap<nsh_core::NodeId, String>,
        edits: Vec<nsh_core::NodeId>,
        parents: std::collections::HashMap<nsh_core::NodeId, nsh_core::NodeId>,
        viewport: Option<nsh_core::NodeId>,
        host: nsh_core::NodeId,
        labels: std::collections::HashMap<nsh_core::NodeId, String>,
        indicators: std::collections::HashMap<nsh_core::NodeId, bool>,
        scrolling: std::collections::HashMap<nsh_core::NodeId, bool>,
        content: std::collections::HashMap<nsh_core::NodeId, Size<Points>>,
        keyboard_actions: std::collections::HashSet<nsh_core::NodeId>,
    }
    impl StackMount {
        fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if props.accessibility.label.as_deref() == Some("engine action") {
                                self.host = id;
                            }
                            if props.accessibility.label.as_deref() == Some("Edit queued message")
                                && !self.edits.contains(&id)
                            {
                                self.edits.push(id);
                            }
                            if props.focus_stop(true)
                                && props.accessibility.label.as_deref().is_some_and(|label| {
                                    [
                                        "Edit queued message",
                                        "Delete queued message",
                                        "Move to the front of the follow-up queue",
                                        "Continue queue",
                                    ]
                                    .contains(&label)
                                })
                            {
                                self.keyboard_actions.insert(id);
                            }
                            if props.test_id.as_deref() == Some("session-queue-viewport") {
                                self.viewport = Some(id);
                            }
                            if let Some(label) = props.accessibility.label.clone() {
                                self.labels.insert(id, label.to_string());
                            }
                        }
                        MountItem::ScrollConfig {
                            id,
                            scrollbar_visible,
                            ..
                        } => {
                            self.indicators.insert(id, scrollbar_visible);
                        }
                        MountItem::ScrollBehavior { id, behavior } => {
                            self.scrolling.insert(id, behavior.enabled);
                        }
                        MountItem::ScrollContent { id, size } => {
                            self.content.insert(id, size);
                        }
                        MountItem::Insert { parent, child, .. } => {
                            self.parents.insert(child, parent);
                        }
                        MountItem::Text { id, text, .. } => {
                            self.texts.insert(id, text.text.to_string());
                        }
                        MountItem::Remove { id } => {
                            self.labels.remove(&id);
                            self.texts.remove(&id);
                            self.edits.retain(|key| *key != id);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    #[test]
    fn queue_row_uses_composer_fill_and_retains_hover_in_both_appearances() {
        use nsh_core::{element::Environment, platform::Appearance, tailwind::state::HOVERED};
        use octarium_ui_kit::design;

        STACK_COUNT.set(Some(1));
        for dark in [false, true] {
            let size = Size::new(Points(320.0), Points(300.0));
            let mut core = Core::new(ApproxTextEngine, size);
            core.set_components(nsh_base::registry());
            core.set_environment(Environment {
                dark,
                window: size,
                ..Default::default()
            });
            core.set_appearance(if dark {
                Appearance::Dark
            } else {
                Appearance::Light
            });
            core.mount_root(&Root::new::<Fixture>(|| ()));
            let initial = core.commit().unwrap().items;
            let row = initial
                .iter()
                .find_map(|item| match item {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some("session-queue-row") =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .expect("mounted queue row");
            let card = initial
                .iter()
                .find_map(|item| match item {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some("session-queue-card") =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .expect("mounted queue card");
            let assert_fill = |items: &[MountItem], target_id: u32, role| {
                let pair = design::color(role);
                let expected =
                    nsh_core::color::rgb(if dark { pair.dark } else { pair.light }).to_packed();
                assert!(
                    items.iter().any(|item| matches!(item,
                        MountItem::ViewStyle { id, style }
                            if *id == target_id && style.background_color == expected
                    )),
                    "queue element should resolve {role:?} (dark = {dark})"
                );
            };
            assert_fill(&initial, card, ColorRole::SelectedRow);
            core.set_states(row, HOVERED);
            assert_fill(&core.commit().unwrap().items, row, ColorRole::Hover);
        }
        STACK_COUNT.set(None);
    }

    #[test]
    fn compact_queue_stack_counts_caps_and_reorders_stable_items_without_visible_action_prose() {
        for count in [0, 1, 3, 12] {
            STACK_COUNT.set(Some(count));
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(320.0), Points(300.0)));
            core.set_components(nsh_base::registry());
            core.set_content_culling(false);
            core.mount_root(&Root::new::<Fixture>(|| ()));
            let mut mount = StackMount::default();
            mount.collect(&mut core);
            let composer = FIXTURE.with(|f| f.borrow().as_ref().unwrap().0.clone());
            ACTION.set(Some(Box::new(move || {
                let proposal = composer.editor_proposal().unwrap();
                composer.editor_event(&EditorEvent {
                    kind: EditorKind::Adopted,
                    request_id: Some(proposal.request.request_id),
                    source: Some(proposal.source),
                    authority_request: Some(proposal.authority_request),
                    current: EditorSnapshot {
                        text: proposal.request.text,
                        selection: Selection::default(),
                        editable: proposal.request.editable,
                    },
                    marked: false,
                });
            })));
            core.component_event(mount.host, EventKind::Press, &EventPayload::None);
            mount.collect(&mut core);
            assert_eq!(mount.edits.len(), count);
            for text in mount.texts.values() {
                assert!(
                    ![
                        "Edit queued message",
                        "Delete queued message",
                        "Queue action acknowledged",
                        "Priority does not interrupt"
                    ]
                    .iter()
                    .any(|label| text.contains(label)),
                    "no permanent action/explanation prose: {text}"
                );
            }
            if count > 0 {
                let viewport_id = mount.viewport.unwrap();
                let viewport = core.measure(viewport_id).unwrap();
                assert!(!mount.indicators[&viewport_id], "only indicator hidden");
                assert!(mount.scrolling.get(&viewport_id).copied().unwrap_or(true));
                assert!(viewport.frame.size.height.0 <= viewport_height(300.0) + 0.1);
                let right = viewport.page.x.0 + viewport.frame.size.width.0;
                assert!(
                    mount.content[&viewport_id].width.0 <= viewport.frame.size.width.0 + 0.1,
                    "long summaries and image counts must not introduce horizontal scrolling"
                );
                assert!(
                    mount.keyboard_actions.len() >= count * 3,
                    "all queue controls remain keyboard stops"
                );
                for (id, label) in &mount.labels {
                    if label == "Move to the front of the follow-up queue" {
                        let button = core.measure(*id).unwrap();
                        let inset = right - (button.page.x.0 + button.frame.size.width.0);
                        assert!(
                            (inset - dimension::COMPOSER_TOOLBAR_INSET_X - dimension::BORDER).abs()
                                <= 1.0,
                            "the trailing action aligns with the composer toolbar: {inset}"
                        );
                    }
                }
                if count == 12 {
                    assert!(
                        mount.content[&viewport_id].height.0 > viewport.frame.size.height.0,
                        "overflow remains scroll content"
                    );
                    let last = *mount
                        .edits
                        .iter()
                        .max_by(|a, b| {
                            core.measure(**a)
                                .unwrap()
                                .page
                                .y
                                .0
                                .total_cmp(&core.measure(**b).unwrap().page.y.0)
                        })
                        .unwrap();
                    let before = core.measure(last).unwrap().page.y.0;
                    core.set_scroll_offset(
                        viewport_id,
                        nsh_core::Point::new(Points(0.0), Points(250.0)),
                        u32::MAX,
                    );
                    mount.collect(&mut core);
                    assert!(
                        core.measure(last).unwrap().page.y.0 < before,
                        "native scroll updates still reveal later actions"
                    );
                    core.set_scroll_offset(
                        viewport_id,
                        nsh_core::Point::new(Points(0.0), Points(0.0)),
                        u32::MAX,
                    );
                    mount.collect(&mut core);
                }
                let mut ordered = mount.edits.clone();
                ordered.sort_by(|a, b| {
                    core.measure(*a)
                        .unwrap()
                        .page
                        .y
                        .0
                        .total_cmp(&core.measure(*b).unwrap().page.y.0)
                });
                for (index, id) in ordered.iter().enumerate() {
                    let button = core.measure(*id).unwrap();
                    assert!(
                        button.page.x.0 >= 0.0
                            && button.page.x.0 + button.frame.size.width.0 <= 320.1,
                        "actions remain inside narrow bar"
                    );
                    let wrapper = mount.parents[id];
                    let bar = mount.parents.get(&wrapper).copied().unwrap_or(wrapper);
                    let ordinal = (index + 1).to_string();
                    assert!(
                        mount
                            .texts
                            .iter()
                            .any(|(id, text)| text == &ordinal
                                && mount.parents.get(id) == Some(&bar)),
                        "ordinal {ordinal} matches actual ordered bar"
                    );
                    if index > 0 {
                        assert!(
                            button.page.y.0 > core.measure(ordered[index - 1]).unwrap().page.y.0
                        );
                    }
                }
                let before = ordered.clone();
                let (_, model, _) = FIXTURE.take().unwrap();
                ACTION.set(Some(Box::new(move || {
                    model.update(|m| m.sessions[0].queue.cards.reverse())
                })));
                core.component_event(mount.host, EventKind::Press, &EventPayload::None);
                mount.collect(&mut core);
                ordered.sort_by(|a, b| {
                    core.measure(*a)
                        .unwrap()
                        .page
                        .y
                        .0
                        .total_cmp(&core.measure(*b).unwrap().page.y.0)
                });
                assert_eq!(
                    ordered,
                    before.into_iter().rev().collect::<Vec<_>>(),
                    "reorder moves the same native actions; no duplicate overlays"
                );
                assert_eq!(mount.edits.len(), count);
            }
            STACK_COUNT.set(None);
        }
        assert!((viewport_height(300.0) - 54.0).abs() < 0.01);
        assert!(viewport_height(900.0) <= 3.0 * (dimension::CONTROL_HEIGHT + space::XS));
        assert_eq!(viewport_height(f32::NAN), 0.0);
    }

    #[test]
    fn normal_queue_receipt_progress_is_silent_but_delivery_problems_still_notify() {
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(390.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut mount = StackMount::default();
        mount.collect(&mut core);
        let (_, model, port) = FIXTURE.take().unwrap();
        action(&mut core, mount.host, move || {
            model.update(|m| {
                m.sessions[0].queue.paused = false;
                m.sessions[0].queue.status = UiText::verbatim("");
            })
        });
        mount.collect(&mut core);
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        for _ in 0..2 {
            for id in [
                MessageId::SessionQueuePending,
                MessageId::SessionQueueApplied,
            ] {
                action(&mut core, mount.host, move || {
                    model.update(|m| {
                        m.sessions[0].queue.status = UiText::message(id);
                    })
                });
                mount.collect(&mut core);
            }
        }
        assert!(
            TOASTS.with(|toasts| toasts.borrow().is_empty()),
            "normal submission and receipt progress must not interrupt the user"
        );
        for id in [
            MessageId::SessionQueueUnknown,
            MessageId::SessionQueueMalformed,
            MessageId::SessionQueueRefused,
            MessageId::SessionQueueLegacyProof,
        ] {
            action(&mut core, mount.host, move || {
                model.update(|m| {
                    m.sessions[0].queue.status = UiText::message(id);
                })
            });
            mount.collect(&mut core);
        }
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().clone()),
            vec![
                (
                    UiText::message(MessageId::SessionQueueUnknown),
                    FeedbackLevel::Warning
                ),
                (
                    UiText::message(MessageId::SessionQueueMalformed),
                    FeedbackLevel::Warning
                ),
                (
                    UiText::message(MessageId::SessionQueueRefused),
                    FeedbackLevel::Error
                ),
                (
                    UiText::message(MessageId::SessionQueueLegacyProof),
                    FeedbackLevel::Warning
                ),
            ]
        );
        action(&mut core, mount.host, move || {
            assert_eq!(
                model.with(|m| m.sessions[0].queue.cards.len()),
                1,
                "silencing feedback must not remove queued content"
            );
        });
        mount.collect(&mut core);
        assert!(
            port.0.borrow().is_empty(),
            "notification policy never changes delivery custody"
        );
    }

    #[test]
    fn queue_diagnostics_only_publish_toast_without_a_layout_slot_or_mutation() {
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(390.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut mount = StackMount::default();
        mount.collect(&mut core);
        let (_, model, port) = FIXTURE.take().unwrap();
        ACTION.set(Some(Box::new(move || {
            model.update(|m| {
                m.sessions[0].queue.cards.clear();
                m.sessions[0].queue.paused = false;
                m.sessions[0].queue.status = UiText::message(MessageId::SessionQueueLegacyProof);
            })
        })));
        core.component_event(mount.host, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().clone()),
            vec![(
                UiText::message(MessageId::SessionQueueLegacyProof),
                FeedbackLevel::Warning
            )]
        );
        let viewport = mount.viewport.expect("queue keeps its retained viewport");
        assert_eq!(
            core.measure(viewport).unwrap().frame.size.height.0,
            0.0,
            "a diagnostic without queue cards reserves no space"
        );
        for width in [320.0, 900.0, 390.0] {
            ACTION.set(Some(Box::new(move || {
                model.update(|m| m.sessions[0].revision += 1)
            })));
            core.component_event(mount.host, EventKind::Press, &EventPayload::None);
            core.set_viewport(Size::new(Points(width), Points(300.0)));
            mount.collect(&mut core);
            assert_eq!(core.measure(viewport).unwrap().frame.size.height.0, 0.0);
        }
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().len()),
            1,
            "unrelated publications and resize must not replay feedback"
        );
        ACTION.set(Some(Box::new(move || {
            model.update(|m| {
                m.sessions[0].recovery_status = "recovery receipt".into();
                m.sessions[0].stop.feedback =
                    vec![(UiText::verbatim("Stop failed"), FeedbackLevel::Error)];
                m.sessions[0].permission_timeout = Some("permission timed out".into());
            })
        })));
        core.component_event(mount.host, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().clone()),
            vec![
                (
                    UiText::message(MessageId::SessionQueueLegacyProof),
                    FeedbackLevel::Warning
                ),
                (UiText::verbatim("recovery receipt"), FeedbackLevel::Info),
                (UiText::verbatim("Stop failed"), FeedbackLevel::Error),
                (
                    UiText::verbatim("permission timed out"),
                    FeedbackLevel::Info
                ),
            ],
            "new facts publish without replaying an unchanged warning"
        );
        assert!(
            mount.labels.values().all(|label| !label.contains("receipt")
                && !label.contains("Stop failed")
                && !label.contains("timed out")),
            "a toast owns the diagnostic: the composer must mount no icon, label or tooltip for it"
        );
        assert_eq!(core.measure(viewport).unwrap().frame.size.height.0, 0.0);
        ACTION.set(Some(Box::new(move || {
            model.update(|m| m.sessions[0].queue.status = UiText::verbatim(""))
        })));
        core.component_event(mount.host, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        ACTION.set(Some(Box::new(move || {
            model.update(|m| {
                m.sessions[0].queue.status = UiText::message(MessageId::SessionQueueLegacyProof);
            })
        })));
        core.component_event(mount.host, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().len()),
            5,
            "clearing feedback rearms a later occurrence"
        );
        assert!(
            port.0.borrow().is_empty(),
            "feedback never emits a queue mutation"
        );
    }

    #[test]
    fn native_attachment_paste_freezes_exact_adopted_source_snapshot_and_connection() {
        use crate::{
            composer::protocol::AttachmentPaste,
            controller::{AttachmentContent, AttachmentView},
        };
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let host = core
            .commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("engine action") =>
                {
                    Some(id)
                }
                _ => None,
            })
            .unwrap();
        let (composer, model, _) = FIXTURE.take().unwrap();
        action(&mut core, host, move || {
            let proposal = composer.editor_proposal().unwrap();
            let snapshot = EditorSnapshot {
                text: proposal.request.text.clone(),
                selection: Selection::default(),
                editable: true,
            };
            composer.editor_event(&EditorEvent {
                kind: EditorKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source.clone()),
                authority_request: Some(proposal.authority_request),
                current: snapshot.clone(),
                marked: false,
            });
            let mut paste = AttachmentPaste {
                proposal,
                snapshot,
                files: vec!["file:///tmp/frozen.txt".into()],
                image: None,
                failure: None,
            };
            assert!(composer.attachment_paste_current(&paste));
            paste.snapshot.selection.head = 1;
            assert!(
                !composer.attachment_paste_current(&paste),
                "never retarget a changed native selection"
            );
            paste.snapshot.selection.head = 0;
            paste.proposal.authority_request += 1;
            assert!(
                !composer.attachment_paste_current(&paste),
                "never borrow a later connection"
            );
            model.update(|m| {
                m.sessions[0].composer.attachments.push(AttachmentView {
                    occurrence: 91,
                    name: "bad.pdf".into(),
                    mime_type: String::new(),
                    encoded_bytes: 0,
                    content: AttachmentContent::Failed(UiText::message(
                        MessageId::ComposerAttachmentBinaryUnsupported,
                    )),
                    preview: None,
                    thumbnail: None,
                })
            });
        });
    }

    #[test]
    fn mounted_native_paste_enters_existing_import_once_and_attachment_failures_only_toast() {
        use crate::{
            composer::protocol::AttachmentPaste,
            controller::{AttachmentContent, AttachmentView},
        };
        PANEL.set(true);
        TOASTS.with(|t| t.borrow_mut().clear());
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut native = None;
        let mut host = 0;
        let mut labels = vec![];
        let mut text = vec![];
        for item in core.commit().unwrap().items {
            match item {
                MountItem::Component { id, name }
                    if name.as_ref() == crate::composer::NATIVE_COMPONENT =>
                {
                    native = Some(id)
                }
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label {
                        if label.as_ref() == "engine action" {
                            host = id;
                        }
                        labels.push(label.to_string());
                    }
                }
                MountItem::Text { text: value, .. } => text.push(value.text.to_string()),
                _ => {}
            }
        }
        let add =
            octarium_i18n::I18n::new(Default::default()).tr(MessageId::ComposerAttachmentAdd, &[]);
        assert_eq!(
            labels.iter().filter(|label| *label == &add).count(),
            1,
            "one paperclip button"
        );
        assert!(!text.iter().any(|text| text == &add
            || text == "Paste attachment"
            || text == "Send"
            || text == "Add message to queue"));
        let (composer, model, port) = FIXTURE.take().unwrap();
        let captured = Rc::new(RefCell::new(None));
        let slot = captured.clone();
        action(&mut core, host, move || {
            let proposal = composer.editor_proposal().unwrap();
            let snapshot = EditorSnapshot {
                text: proposal.request.text.clone(),
                selection: Selection::default(),
                editable: true,
            };
            composer.editor_event(&EditorEvent {
                kind: EditorKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source.clone()),
                authority_request: Some(proposal.authority_request),
                current: snapshot.clone(),
                marked: false,
            });
            *slot.borrow_mut() = Some(AttachmentPaste {
                proposal,
                snapshot,
                files: vec!["file:///tmp/frozen%20source.txt".into()],
                image: Some("data:image/png;base64,later-image-must-not-win".into()),
                failure: None,
            });
        });
        assert!(core.component_event(
            native.unwrap(),
            EventKind::NativeEvent,
            &EventPayload::Native {
                name: "attachmentPaste".into(),
                data: serde_json::to_value(captured.borrow().as_ref().unwrap()).unwrap()
            }
        ));
        core.commit();
        assert_eq!(port.1.borrow().len(), 1);
        assert!(
            port.1.borrow()[0].sources
                == vec![crate::controller::AttachmentSource::Path(
                    "/tmp/frozen source.txt".into()
                )]
        );
        assert!(TOASTS.with(|t| t.borrow().is_empty()));
        let updates = model;
        action(&mut core, host, move || {
            updates.update(|m| {
                m.sessions[0].composer.attachments.push(AttachmentView {
                    occurrence: 91,
                    name: "bad.pdf".into(),
                    mime_type: String::new(),
                    encoded_bytes: 0,
                    content: AttachmentContent::Failed(UiText::message(
                        MessageId::ComposerAttachmentBinaryUnsupported,
                    )),
                    preview: None,
                    thumbnail: None,
                })
            })
        });
        assert_eq!(TOASTS.with(|t| t.borrow().len()), 1);
        // A fresh model publication and resize do not replay the failed occurrence.
        action(&mut core, host, move || {
            updates.update(|m| m.sessions[0].revision += 1)
        });
        core.set_viewport(Size::new(Points(390.0), Points(300.0)));
        let mut inline_error = false;
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let MountItem::Text { text, .. } = item {
                    inline_error |= text.text.contains("Only UTF-8")
                        || text.text.contains("Attachment unavailable");
                }
            }
        }
        assert_eq!(TOASTS.with(|t| t.borrow().len()), 1);
        assert!(
            !inline_error,
            "attachment error must not own composer text height"
        );
        ACTION.set(Some(Box::new(move || {
            updates.update(|m| {
                for occurrence in 92..=94 {
                    m.sessions[0].composer.attachments.push(AttachmentView {
                        occurrence,
                        name: format!("very-long-filename-{occurrence}.txt"),
                        mime_type: "text/plain".into(),
                        encoded_bytes: 20,
                        content: AttachmentContent::Loading,
                        preview: None,
                        thumbnail: None,
                    });
                }
            })
        })));
        core.component_event(host, EventKind::Press, &EventPayload::None);
        let mut tiles = Vec::new();
        let mut new_native = false;
        for _ in 0..4 {
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props }
                            if props.test_id.as_deref() == Some("composer-attachment-tile") =>
                        {
                            tiles.push(id)
                        }
                        MountItem::Component { name, .. }
                            if name.as_ref() == crate::composer::NATIVE_COMPONENT =>
                        {
                            new_native = true
                        }
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(
            tiles.len(),
            3,
            "three additional native tiles, not filename rows"
        );
        assert!(
            !new_native,
            "adding/removing media never remounts the editor"
        );
        let native_rect = core.measure(native.unwrap()).unwrap();
        let first_y = core.measure(tiles[0]).unwrap().page.y.0;
        for tile in tiles {
            let tile = core.measure(tile).unwrap();
            assert_eq!(tile.frame.size.width.0, dimension::COMPOSER_ATTACHMENT_TILE);
            assert_eq!(
                tile.frame.size.height.0,
                dimension::COMPOSER_ATTACHMENT_TILE
            );
            assert!(
                (tile.page.y.0 - first_y).abs() < 0.2,
                "one horizontal scroll row"
            );
            assert!(
                tile.page.y.0 + tile.frame.size.height.0 <= native_rect.page.y.0,
                "media is above text input"
            );
        }
        PANEL.set(false);
    }
}
