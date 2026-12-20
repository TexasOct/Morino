//! One retained reading. The composer is keyed separately by opening incarnation.
mod flight;

use super::worker::SessionBinding;
use crate::window::{ComposerHostContext, HostModel};
use crate::{
    composer::view::{ComposerCardRef, panel},
    reading::{
        history::{HistoryDemand as SessionHistoryDemand, HistoryLoad as SessionHistoryLoad},
        history_feedback::history_feedback,
        transcript::{
            DORMANT_GRACE, HistoryDirection, HistoryLoad, HistoryPaging, HistoryReadStatus,
            MessageNavigation, ReadingState, TranscriptContext, admitted_source_with_dormancy,
            captured_reading, jump_latest, scroll_to_latest, transcript_with_handoff_autofill,
        },
    },
};
use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::design::{breakpoint, dimension};
use octarium_ui_message::navigation::PublishedProjection;
use octarium_ui_surface::plugin::HostBridge;
use std::rc::Rc;

pub(super) struct ConversationContext {
    pub key: octarium_api::SessionKey,
    pub binding: Rc<SessionBinding>,
    pub host: HostBridge,
}

impl ConversationContext {
    pub(super) fn composers(&self) -> Memo<Vec<crate::window::SessionComposerHost>> {
        let window = self.binding.window.clone();
        let store = window.store;
        let scope = self.binding.scope;
        let connected = self.host.snapshot.connected;
        let owner = Owner::current();
        let copy = self.host.snapshot.locale;
        let key = self.key.clone();
        let published = signal(HostModel::default());
        let hosts = window.hosts;
        let host = self.host.clone();
        let visible = self.host.snapshot.visible;
        let marked_visible = std::rc::Rc::new(std::cell::Cell::new(false));
        {
            let visible_window = window.clone();
            let visible_key = key.clone();
            let marked = marked_visible.clone();
            effect(move || {
                let now_visible = visible.get();
                let was_visible = marked.get();
                if now_visible && !was_visible {
                    visible_window.mark_session_visible(&visible_key);
                    marked.set(true);
                } else if !now_visible && was_visible {
                    visible_window.unmark_session_visible(&visible_key);
                    marked.set(false);
                }
            });
        }
        {
            let cleanup_window = window.clone();
            let cleanup_key = key.clone();
            let cleanup_marked = marked_visible;
            cleanup(move || {
                if cleanup_marked.replace(false) {
                    cleanup_window.unmark_session_visible(&cleanup_key);
                }
            });
        }
        effect(move || {
            let is_visible = visible.get();
            let scope = scope.get();
            let model = store.with(|store| HostModel {
                request: scope.request,
                connected: connected.get(),
                workspace: scope.workspace,
                service: scope.service,
                permission_submission: store.watermarks.permission,
                error: None,
                sessions: store.row(&key).cloned().into_iter().collect(),
            });
            let incarnation = model.sessions.first().map(|row| row.incarnation);
            published.set(model);
            let should_ensure = is_visible
                || (!window.has_composer(&key, incarnation)
                    && window.composer_count() < crate::window::HOST_SOFT_LIMIT);
            if should_ensure {
                let required_key = key.clone();
                let required_window = window.clone();
                window.ensure_composer(
                    &key,
                    incarnation,
                    || {},
                    move |id| id.key == required_key || required_window.is_session_visible(&id.key),
                    || {
                        let feedback = host.clone();
                        ComposerHostContext {
                            owner,
                            published,
                            project: Rc::new(|model, id, retired| {
                                HostModel::project(
                                    model.request,
                                    model.connected,
                                    model.workspace.as_ref(),
                                    model.service.as_ref(),
                                    model.permission_submission,
                                    model.error.as_deref(),
                                    &model.sessions,
                                    id,
                                    retired,
                                )
                            }),
                            publish_error: Rc::new(move |message| {
                                let phase = feedback.snapshot.link_phase.get_untracked();
                                match octarium_ui_surface::plugin::evaluate_error_text(
                                    octarium_ui_surface::plugin::RequestKind::BackgroundRead,
                                    &message,
                                    phase,
                                ) {
                                    octarium_ui_surface::plugin::FailureDisposition::Silent => {}
                                    octarium_ui_surface::plugin::FailureDisposition::WakeSilently => {
                                        feedback.dispatch(
                                            octarium_ui_surface::plugin::HostCommand::RequestReconnect,
                                        );
                                    }
                                    octarium_ui_surface::plugin::FailureDisposition::WakeAndNotify(text) => {
                                        feedback.dispatch(
                                            octarium_ui_surface::plugin::HostCommand::RequestReconnect,
                                        );
                                        feedback.dispatch(
                                            octarium_ui_surface::plugin::HostCommand::ShowToast {
                                                message: text,
                                                level: octarium_ui_kit::design::FeedbackLevel::Error,
                                            },
                                        );
                                    }
                                    octarium_ui_surface::plugin::FailureDisposition::Notify(text) => {
                                        feedback.dispatch(
                                            octarium_ui_surface::plugin::HostCommand::ShowToast {
                                                message: text,
                                                level: octarium_ui_kit::design::FeedbackLevel::Error,
                                            },
                                        );
                                    }
                                }
                            }),
                            composition_ended: Rc::new(|_| {}),
                            render: Some(Rc::new(move |text| {
                                copy.with(|i| i.borrow_mut().render(text))
                            })),
                        }
                    },
                );
            }
        });
        let key = self.key.clone();
        computed(move || {
            hosts.with(|all| {
                all.iter()
                    .filter(|host| host.id.key == key)
                    .cloned()
                    .collect()
            })
        })
    }
}

pub(super) fn conversation(context: ConversationContext) -> AnyElement {
    let feedback = context.host.clone();
    provide_context(crate::composer::view::ComposerFeedback(Rc::new(
        move |message, level| {
            feedback
                .dispatch(octarium_ui_surface::plugin::HostCommand::ShowToast { message, level });
        },
    )));
    if let Some(image_host) = context
        .host
        .service::<octarium_ui_text::markdown::ImageSourceHost>()
    {
        provide_context((*image_host).clone());
    }
    if let Some(file_host) = context
        .host
        .service::<octarium_ui_kit::file_links::FileOpenHost>()
    {
        provide_context((*file_host).clone());
    }
    let ui_font_family = use_context::<crate::composer::view::ComposerFont>()
        .map(|font| font.0)
        .unwrap_or_else(|| computed(|| None));
    let hosts = context.composers();
    let copy = context.host.snapshot.locale;
    let bounds = context.host.snapshot.bounds;
    let focused = context.host.snapshot.focused;
    let window_foreground = context.host.snapshot.window_foreground;
    let pane_active = computed(move || focused.get() && window_foreground.get());
    let compact = context.host.snapshot.compact;
    let inset = computed(move || {
        if compact.get() {
            dimension::MOBILE_READING_INSET_X
        } else {
            dimension::pane_inset(bounds.get().map_or(0.0, |r| r[2]))
        }
    });
    let short = computed(move || {
        bounds
            .get()
            .is_some_and(|r| r[3] <= breakpoint::SHORT_HEIGHT)
    });
    let available_height = signal(
        bounds
            .get_untracked()
            .map_or(0.0, |r| (r[3] - dimension::PANE_HEADER).max(0.0)),
    );
    let reading_visible = context.host.snapshot.visible;
    let connected = context.host.snapshot.connected;
    let link_phase = context.host.snapshot.link_phase;
    let store = context.binding.window.store;
    let model = context.binding.scope;
    let focus_key = context.key.clone();
    let session_key = computed(move || Some(context.key.clone()));
    let session = computed(move || crate::store::row(store, &session_key.get()?));
    let rows = computed(move || {
        session
            .get()
            .map(|row| row.transcript.clone())
            .unwrap_or_default()
    });
    let transcript_ref = element_ref();
    let reading = ReadingState::new(transcript_ref);
    effect(move || {
        let Some(session) = session.get() else { return };
        reading.retire_disclosures(&session.key, session.reading_namespace, &session.transcript);
    });
    let source = computed(move || {
        session.get().map(|row| {
            // Runtime/opening epochs fence operations, not reading ownership.
            // The namespace is the window owner's published identity: it exists
            // before the first message and changes only on explicit replacement.
            (row.key.clone(), None, Some(row.reading_namespace))
        })
    });

    let handle = context.binding.handle.clone();
    let live = handle.is_some();
    type FocusStamp = (u64, octarium_api::ServiceId, Option<u64>);

    if let Some(focus_handle) = handle.clone() {
        let last_focused: std::rc::Rc<std::cell::RefCell<Option<FocusStamp>>> = Default::default();
        effect(move || {
            if !reading_visible.get() || !connected.get() {
                return;
            }
            let scope = model.get();
            let Some(service) = scope.service else {
                return;
            };
            if scope.workspace.as_ref() != Some(&focus_key.workspace) {
                return;
            }
            match session.get() {
                Some(row) => {
                    let stamp = (scope.request, service, row.incarnation);
                    if last_focused.borrow().as_ref() == Some(&stamp) {
                        return;
                    }
                    if focus_handle
                        .mailbox()
                        .focus(scope.request, focus_key.clone())
                        .is_ok()
                    {
                        *last_focused.borrow_mut() = Some(stamp);
                    }
                }
                None => {
                    let _ =
                        focus_handle
                            .mailbox()
                            .restore(scope.request, service, focus_key.clone());
                }
            }
        });
    }
    let preview_handle = handle.clone();
    let verified_preview = computed(move || {
        if !reading_visible.get() {
            return None;
        }
        let key = session_key.get()?;
        let scope = model.get();
        let handle = preview_handle.as_ref()?;
        store.with(|store| {
            store
                .viewport_previews
                .get(&key)
                .filter(|preview| {
                    scope.service.as_ref() == Some(&preview.entry.source.service)
                        && handle.preview_is_current(scope.request, &key, preview)
                })
                .cloned()
        })
    });
    let history = computed(move || {
        let key = session_key.get()?;
        store.with(|store| store.history.get(&key).cloned())
    });
    let reading_active = computed(move || {
        reading_visible.get()
            && (!live
                || session.with(|row| {
                    row.as_ref().is_some_and(|row| {
                        model.with(|scope| scope.service.is_some())
                            && history.with(|history| {
                                history.as_ref().is_some_and(|history| {
                                    !history.initial_loading
                                        || (!row.transcript.is_empty()
                                            && verified_preview.get().is_none())
                                })
                            })
                    })
                }))
    });
    let admitted = admitted_source_with_dormancy(source, reading_active, DORMANT_GRACE);
    let waiting_for_detail = computed(move || {
        live && reading_visible.get() && session.get().is_some() && admitted.get().is_none()
    });
    let preview = computed(move || {
        waiting_for_detail
            .get()
            .then(|| verified_preview.get())
            .flatten()
    });

    let shown = signal(None);
    let preview_moved = signal(false);
    effect(move || {
        if !reading_visible.get() {
            shown.set(None);
        }
    });
    let history_key = source;
    let history_status = computed(move || history.get().map(|v| v.status));
    let history_has_earlier = computed(move || history.get().is_some_and(|v| v.has_earlier));
    let history_has_newer = computed(move || history.get().is_some_and(|v| v.status.has_newer));
    let history_detached = computed(move || {
        history.get().is_some_and(|v| {
            matches!(
                v.join,
                octarium_ui_message::transcripts::HistoryJoin::Invalid
            )
        })
    });
    let navigation_view = computed(move || history.get().map(|v| v.navigation));
    let projection = computed(move || {
        session.with(|session| {
            session
                .as_ref()
                .map(|row| PublishedProjection::new(&row.transcript))
        })
    });

    let navigating = handle.clone();
    let message_navigation = MessageNavigation::new(navigation_view, projection, move |action| {
        if reading_active.get_untracked()
            && let Some(handle) = navigating.as_ref()
            && let Some(source) = history_key.get_untracked()
        {
            let _ = crate::window::navigate_messages(
                handle,
                model.get_untracked().request,
                &source,
                action,
            );
        }
    });
    let request_generation = computed(move || model.with(|model| model.request));
    let paging = HistoryPaging {
        status: computed(move || {
            history_status.get().map(|status| HistoryReadStatus {
                load: match status.load {
                    SessionHistoryLoad::NotLoaded | SessionHistoryLoad::Ready => HistoryLoad::Idle,
                    SessionHistoryLoad::LoadingTail | SessionHistoryLoad::LoadingOlder => {
                        HistoryLoad::Loading
                    }
                    SessionHistoryLoad::LoadingNewer => HistoryLoad::LoadingNewer,
                    SessionHistoryLoad::Failed(code) => HistoryLoad::Failed(code),
                },
                stale: status.stale,
                cache_revision: status.cache_revision,
                reader_revision: status.reader_revision,
                pages: status.pages as u64,
                has_newer: status.has_newer,
            })
        }),
        has_earlier: history_has_earlier,
        has_newer: history_has_newer,
        detached: history_detached,
        request_generation,
        // A history request carries its dispatch generation: the worker must
        // not enqueue a demand admitted under an older publication.
        request: std::rc::Rc::new(move |generation, trigger, direction| {
            let Some(source) = history_key
                .get_untracked()
                .filter(|_| reading_active.get_untracked())
            else {
                return Err(octarium_api::ErrorCode::StaleGeneration);
            };
            let status = history_status.get_untracked();
            // A newer demand reads history the pager already parked, so it never
            // falls back to reopening the tail.
            let demand = match direction {
                HistoryDirection::Newer => SessionHistoryDemand::Newer,
                HistoryDirection::Earlier => match status {
                    Some(status) if !status.stale && status.pages > 0 => {
                        SessionHistoryDemand::Older
                    }
                    _ => SessionHistoryDemand::Tail,
                },
            };

            crate::window::request_history(
                handle.as_ref(),
                model.get_untracked().request,
                generation,
                &source,
                demand,
                trigger,
            )
        }),
    };
    let transcript_navigation = message_navigation.clone();
    let flight = context.binding.window.send_flight;
    flight::observe(flight, hosts, session_key, reading_active);
    provide_context(flight);
    let root = view()
        .relative()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .on_layout(move |bounds: &Bounds<Points>| {
            let height = bounds.size.height.0;
            if available_height.get_untracked() != height {
                available_height.set(height);
            }
        })
        .child(when(
            move || {
                session.get().is_none() && !connected.get() && !link_phase.get().is_recovering()
            },
            move || {
                let connect =
                    use_context::<octarium_ui_surface::frame::dialog::ConnectHostTrigger>();
                let has_connect = connect.is_some();
                octarium_ui_kit::surface::empty_state(
                    "message-square",
                    move || copy.with(|i| i.borrow_mut().tr(MessageId::ShellNotConnected, &[])),
                    move || {
                        copy.with(|i| {
                            i.borrow_mut()
                                .tr(MessageId::NavigatorHostConnectionClosed, &[])
                        })
                    },
                )
                .test_id("session-disconnected-empty")
                .child(when(
                    move || has_connect,
                    move || {
                        let connect = connect.clone();
                        octarium_ui_surface::frame::dialog::action(
                            "link",
                            octarium_ui_surface::frame::dialog::Action::Primary,
                        )
                        .test_id("session-connect-host")
                        .on_press(move || {
                            if let Some(trigger) = &connect {
                                (trigger.0)();
                            }
                        })
                        .child(text(move || {
                            copy.with(|i| {
                                i.borrow_mut().tr(MessageId::NavigatorPairConnectHost, &[])
                            })
                        }))
                    },
                ))
            },
        ))
        .child(when(
            move || {
                (session.get().is_none() && (connected.get() || link_phase.get().is_recovering()))
                    || (waiting_for_detail.get() && preview.get().is_none())
            },
            move || {
                octarium_ui_kit::surface::loading_state(move || {
                    let id = if !connected.get() && link_phase.get().is_recovering() {
                        link_phase
                            .get()
                            .panel_notice_message()
                            .unwrap_or(MessageId::ShellReconnecting)
                    } else {
                        MessageId::SessionReadingLoading
                    };
                    copy.with(|i| i.borrow_mut().tr(id, &[]))
                })
            },
        ))
        .child({
            each(
                move || preview.get().into_iter().collect::<Vec<_>>(),
                |preview| preview.since,
                move |preview, _| {
                    let preview = preview.get_untracked();
                    let since = preview.since;
                    let key = session_key
                        .get_untracked()
                        .expect("visible preview has a session");
                    preview_moved.set(false);

                    captured_reading(
                        preview.entry.capture.clone(),
                        inset,
                        move || {
                            shown.set(Some((key.clone(), since)));
                        },
                        move || preview_moved.set(true),
                    )
                },
            )
        })
        .child({
            each(
                move || admitted.get().into_iter().collect::<Vec<_>>(),
                |source| source.clone(),
                move |captured, _| {
                    let captured = captured.get_untracked();
                    let preview_handoff = shown
                        .get_untracked()
                        .filter(|_| !preview_moved.get_untracked())
                        .and_then(|(key, since)| {
                            let handoff = store.with_untracked(|store| {
                                store.viewport_handoffs.get(&captured.0).cloned()
                            })?;
                            (key == captured.0
                                && handoff.since == since
                                && Some(handoff.anchor.row.namespace()) == captured.2)
                                .then_some(handoff.anchor)
                        });
                    let handoff =
                        preview_handoff.or_else(|| reading.take_dormant_anchor(&captured));
                    shown.set(None);
                    view().flex_col().flex_1().min_h(px(0.0)).child(
                        transcript_with_handoff_autofill(
                            captured,
                            TranscriptContext {
                                source,
                                rows,
                                reading,
                                active: Some(reading_active),
                                paging: Some(paging.clone()),
                                message_navigation: Some(transcript_navigation.clone()),
                                inset,
                                copy,
                            },
                            handoff,
                            history_feedback,
                        ),
                    )
                },
            )
        });
    root.child(crate::window::retained_composers(
        move || hosts.get(),
        true,
        move |host| {
            let submission = host.composer.submission_sequence();
            let last_submission = std::cell::Cell::new(submission.get_untracked());
            let sending_host = host.id.clone();
            let send_navigation = message_navigation.clone();
            effect(move || {
                let sequence = submission.get();
                if sequence == last_submission.get() || !reading_active.get() {
                    return;
                }
                if session.with(|session| {
                    session.as_ref().is_some_and(|row| {
                        row.key == sending_host.key && row.incarnation == sending_host.incarnation
                    })
                }) && let Some(source) = source.get_untracked()
                {
                    last_submission.set(sequence);
                    scroll_to_latest(
                        source,
                        reading,
                        &send_navigation,
                        history_detached.get_untracked(),
                    );
                }
            });
            let focus_incarnation = host.id.incarnation;
            let focus = crate::composer::view::ComposerFocus {
                ready: computed(move || {
                    reading_visible.get()
                        && session.with(|row| {
                            row.as_ref()
                                .is_some_and(|row| row.incarnation == focus_incarnation)
                        })
                }),
            };
            let visible_host = host.clone();
            let card_ref = element_ref();
            provide_context(ComposerCardRef(card_ref));

            provide_context(crate::composer::view::ComposerPaneActive(pane_active));
            view()
                .flex_none()
                .min_w(px(0.0))
                .style_when(
                    move || {
                        !(visible_host.composer.composing().get()
                            || session
                                .get()
                                .is_some_and(|row| row.incarnation == visible_host.id.incarnation))
                    },
                    |s| s.hidden(),
                )
                .px(move || px(if compact.get() { 0.0 } else { inset.get() }))
                .child(panel(
                    host.composer.clone(),
                    view()
                        .style_when(move || !reading_active.get(), |style| style.hidden())
                        .child(jump_latest(
                            source,
                            rows,
                            reading,
                            message_navigation.clone(),
                            history_detached,
                            copy,
                        )),
                    available_height,
                    short,
                    copy,
                    crate::composer::view::ComposerOptions {
                        ui_font_family,
                        focus: Some(focus),
                    },
                ))
        },
    ))
    .into_element()
}
