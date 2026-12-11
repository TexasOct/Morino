//! Reading surface: the selected session's transcript and input frame.
//!
//! The retained native composer is mounted once below the reading column;
//! model and layout updates change its proposal, not its native identity.
use crate::nsh::window::feature_states;

mod flight;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(in crate::nsh) use tests::projected_with_roles;

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_message::navigation::PublishedProjection;
use octarium_ui_sessions::{
    composer::view::{ComposerCardRef, panel},
    reading::{
        history::{HistoryDemand as SessionHistoryDemand, HistoryLoad as SessionHistoryLoad},
        history_feedback::history_feedback,
        transcript::{
            HistoryDirection, HistoryLoad, HistoryPaging, HistoryReadStatus, MessageNavigation,
            ReadingState, TranscriptContext, admitted_source, captured_reading, jump_latest,
            scroll_to_latest, transcript_with_handoff_autofill,
        },
    },
};

use octarium_ui_sessions::window::SessionComposerHost as SessionHost;

use crate::nsh::{ui::shell::layout::Layout, window::ViewState};

/// Presentation shared by the real retained panel and its lifecycle probes.
/// All reads must remain reactive: retained hosts can change placement owners.
pub(crate) fn conversation_transition(
    state: &ViewState,
    host: Option<&SessionHost>,
) -> Option<MessageId> {
    let Some(host) = host else {
        return state.session_transition(); // Pane fallback remains leaf-local.
    };
    let owner = state.for_leaf(state.host_leaf(&host.id)?.0);
    if owner.selected.get().as_ref() != Some(&host.id.key) || !owner.primary_surface.get() {
        return None;
    }
    owner.session_transition()
}

/// The reading pane: one scrollable column, inserted by the Modern reading measure.
pub(crate) fn conversation(
    state: ViewState,
    layout: Layout,
    reading_visible: Memo<bool>,
    host: Option<octarium_ui_sessions::window::SessionComposerHost>,
    ui_font_family: Memo<Option<String>>,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let hosts = computed(move || host.clone().into_iter().collect());
    conversation_reading(
        state,
        layout,
        reading_visible,
        hosts,
        None,
        ui_font_family,
        copy,
    )
}

/// Stable reading owner; native composer hosts remain independently keyed.
pub(crate) fn conversation_reading(
    state: ViewState,
    layout: Layout,
    reading_visible: Memo<bool>,
    hosts: Memo<Vec<SessionHost>>,
    instance: Option<octarium_api::SessionKey>,
    ui_font_family: Memo<Option<String>>,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    // Reactive reads are captured as `Memo`s: the layout itself is not `'static`.
    let inset = layout.inset;
    let short = layout.short;
    let available_height = signal(0.0_f32);
    let conversation_visible = layout.conversation_visible;
    let model = state.model;
    let stores = feature_states().sessions_store();
    let mount_hosts = instance.is_some();
    let session_key = computed(move || {
        instance
            .clone()
            .or_else(|| hosts.with(|hosts| hosts.first().map(|host| host.id.key.clone())))
    });
    let session = {
        computed(move || {
            let key = session_key.get()?;
            feature_states()
                .sessions_store()
                .and_then(|store| octarium_ui_sessions::store::row(store, &key))
        })
    };
    let rows = computed(move || {
        session
            .get()
            .map(|row| row.transcript.as_ref().clone())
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
    let live = state.connection.is_some();
    let preview_connection = state.connection.clone();
    let verified_preview = {
        let state = state.clone();
        computed(move || {
            if !reading_visible.get() {
                return None;
            }
            let key = session_key.get()?;
            feature_states()
                .sessions_store()
                .map(|signal| {
                    signal.with(|store| {
                        store
                            .viewport_previews
                            .get(&key)
                            .filter(|preview| {
                                state.model.with_untracked(|model| {
                                    model.service.as_ref() == Some(&preview.entry.source.service)
                                }) && preview_connection
                                    .as_ref()
                                    .and_then(|connection| {
                                        connection.feature::<crate::nsh::window::SessionsHandle>()
                                    })
                                    .is_some_and(|sessions| {
                                        sessions.preview_is_current(
                                            state.model.with_untracked(|model| model.request),
                                            &key,
                                            preview,
                                        )
                                    })
                            })
                            .cloned()
                    })
                })
                .flatten()
        })
    };
    let reading_active = {
        let state = state.clone();
        computed(move || {
            reading_visible.get()
                && (!live
                    || session.get().is_some_and(|row| {
                        state.model.with_untracked(|model| model.service.is_some())
                            && feature_states()
                                .sessions_store()
                                .map(|signal| {
                                    signal.with(|store| {
                                        store.history.get(&row.key).is_some_and(|history| {
                                            !history.initial_loading
                                                || (!row.transcript.is_empty()
                                                    && verified_preview.get().is_none())
                                        })
                                    })
                                })
                                .unwrap_or(false)
                    }))
        })
    };
    let admitted = admitted_source(source, reading_active);
    let waiting_for_detail = computed(move || {
        live && reading_visible.get() && session.get().is_some() && admitted.get().is_none()
    });
    let preview = computed(move || {
        waiting_for_detail
            .get()
            .then(|| verified_preview.get())
            .flatten()
    });
    let wait = stored(std::cell::RefCell::new(
        None::<(u64, octarium_api::SessionKey, std::time::Instant)>,
    ));
    let pane = state.leaf_id().0 as u64;
    let report_ready = move |kind| {
        let request = model.with_untracked(|model| model.request);
        wait.with(|wait| {
            let mut wait = wait.borrow_mut();
            if wait.as_ref().is_some_and(|(expected, key, _)| {
                *expected == request && session_key.get_untracked().as_ref() == Some(key)
            }) && let Some((_, _, since)) = wait.take()
            {
                crate::logging::session_reading_ready(request, pane, kind, since.elapsed());
            }
        });
    };
    // Only the pane that actually mounted this preview can transfer its anchor.
    let shown = signal(None);
    let preview_moved = signal(false);
    effect(move || {
        if !reading_visible.get() {
            wait.with(|wait| wait.borrow_mut().take());
            shown.set(None);
        }
    });
    let history_key = source;
    let history_status = {
        computed(move || {
            history_key.get().and_then(|source| {
                feature_states()
                    .sessions_store()
                    .map(|signal| {
                        signal.with(|store| {
                            store.history.get(&source.0).map(|view| view.status.clone())
                        })
                    })
                    .flatten()
            })
        })
    };
    let history_has_earlier = {
        computed(move || {
            history_key.get().is_some_and(|source| {
                feature_states()
                    .sessions_store()
                    .map(|signal| {
                        signal.with(|store| {
                            store
                                .history
                                .get(&source.0)
                                .is_some_and(|view| view.has_earlier)
                        })
                    })
                    .unwrap_or(false)
            })
        })
    };
    let history_has_newer = {
        computed(move || {
            history_key.get().is_some_and(|source| {
                feature_states()
                    .sessions_store()
                    .map(|signal| {
                        signal.with(|store| {
                            store
                                .history
                                .get(&source.0)
                                .is_some_and(|view| view.status.has_newer)
                        })
                    })
                    .unwrap_or(false)
            })
        })
    };
    let history_detached = {
        computed(move || {
            history_key.get().is_some_and(|source| {
                feature_states()
                    .sessions_store()
                    .map(|signal| {
                        signal.with(|store| {
                            store.history.get(&source.0).is_some_and(|view| {
                                matches!(
                                    view.join,
                                    octarium_ui_message::transcripts::HistoryJoin::Invalid
                                )
                            })
                        })
                    })
                    .unwrap_or(false)
            })
        })
    };
    let navigation_view = {
        computed(move || {
            history_key.get().and_then(|source| {
                feature_states()
                    .sessions_store()
                    .map(|signal| {
                        signal
                            .with(|store| store.history.get(&source.0).map(|view| view.navigation))
                    })
                    .flatten()
            })
        })
    };
    let projection = computed(move || {
        session.with(|session| {
            session
                .as_ref()
                .map(|row| PublishedProjection::new(&row.transcript))
        })
    });
    let navigating = state.clone();
    let message_navigation = MessageNavigation::new(navigation_view, projection, move |action| {
        if reading_active.get_untracked()
            && let Some(source) = history_key.get_untracked()
        {
            navigating.navigate_messages(&source, action);
        }
    });
    let history_request = state.clone();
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
            history_request.request_history(&source, demand, generation, trigger)
        }),
    };
    let registering = state.clone();
    effect(move || {
        let Some(key) = session_key.get() else {
            return;
        };
        let restoring = registering.clone();
        let focus_key = key.clone();
        registering.register_content_focus(
            key.workspace.clone(),
            octarium_ui_sessions::window::identity::item(&key),
            crate::nsh::window::FocusTarget::Reading,
            std::rc::Rc::new(move || {
                if hosts.with_untracked(|hosts| {
                    hosts
                        .iter()
                        .any(|host| host.id.key == focus_key && restoring.can_focus_host(host))
                }) {
                    transcript_ref.focus();
                }
            }),
        );
    });
    let observing = state.clone();
    transcript_ref.on_focus_in(move || {
        if let Some(host) = hosts.with_untracked(|hosts| {
            hosts
                .iter()
                .find(|host| observing.can_focus_host(host))
                .cloned()
        }) {
            observing.observe_content_focus(
                &host.id.key.workspace,
                &octarium_ui_sessions::window::identity::item(&host.id.key.clone()),
                crate::nsh::window::FocusTarget::Reading,
            );
        }
    });
    let creating_blocked = state.creating_blocked();
    let creating_unavailable = state.creating_unavailable();
    let opening = computed(move || {
        model.with(|model| {
            matches!(
                model.status,
                crate::nsh::window::model::Status::OpeningWorkspace
            )
        })
    });
    let transition_state = state.clone();
    let transition = computed(move || {
        let host = hosts.with(|hosts| hosts.first().cloned());
        conversation_transition(&transition_state, host.as_ref())
    });
    let empty_reason = {
        computed(move || {
            let selected = model.with(|model| model.selected.is_some());
            let empty = feature_states()
                .sessions_store()
                .is_none_or(octarium_ui_sessions::store::is_empty);
            if !selected {
                (
                    MessageId::ShellNoWorkspace,
                    MessageId::ShellNoWorkspaceDetail,
                )
            } else if empty {
                (MessageId::ShellNoSessions, MessageId::ShellNoSessionsDetail)
            } else {
                (
                    MessageId::ShellChooseSession,
                    MessageId::ShellChooseSessionDetail,
                )
            }
        })
    };
    let create = state.clone();
    let link_window = state.clone();
    let link_feedback =
        use_context::<crate::nsh::ui::notifications::Notifications>().map(|notifications| {
            std::rc::Rc::new(move |message, level| notifications.publish_at(message, level))
                as crate::nsh::window::LinkFeedback
        });
    let transcript_navigation = message_navigation.clone();
    let sessions_window = feature_states().sessions().clone();
    let flight = sessions_window.send_flight;
    // Each retained reading observes its own composer once, not per commit.
    let reading_key = session_key.get_untracked();
    if reading_key.is_some_and(|key| sessions_window.flight_observed.borrow_mut().insert(key)) {
        flight::observe(flight, hosts, session_key, reading_active);
    }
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
        .style_when(move || !conversation_visible.get(), |s| s.hidden())
        .child(
            octarium_ui_component::surface::loading_state(move || {
                copy.with(|i18n| i18n.borrow_mut().tr(MessageId::StatusOpeningWorkspace, &[]))
            })
            .style_when(move || !opening.get(), |s| s.hidden()),
        )
        .child(when(
            move || {
                !opening.get()
                    && matches!(
                        transition.get(),
                        Some(
                            MessageId::SessionPreparingComposition
                                | MessageId::SessionPreparingClose
                        )
                    )
            },
            move || {
                view()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .justify_center()
                    .child(octarium_ui_component::surface::pane_notice(
                        octarium_ui_theme::style::ColorRole::Warning,
                        move || {
                            copy.with(|i18n| {
                                transition
                                    .get()
                                    .map(|id| i18n.borrow_mut().tr(id, &[]))
                                    .unwrap_or_default()
                            })
                        },
                    ))
            },
        ))
        .child(when(
            move || !opening.get() && session.get().is_none() && transition.get().is_none(),
            move || {
                let create = create.clone();
                octarium_ui_component::surface::empty_state(
                    "message-square",
                    move || copy.with(|i18n| i18n.borrow_mut().tr(empty_reason.get().0, &[])),
                    move || copy.with(|i18n| i18n.borrow_mut().tr(empty_reason.get().1, &[])),
                )
                .child(octarium_ui_component::button::with_availability(
                    octarium_ui_component::button::labeled_button(
                        octarium_ui_component::button::ButtonTone::Secondary,
                        octarium_ui_component::button::ButtonSize::Default,
                        "plus",
                    )
                    .disabled(move || creating_blocked.get())
                    .accessibility_label(move || {
                        Some(
                            copy.with(|i18n| {
                                i18n.borrow_mut().tr(MessageId::ShellCreateSession, &[])
                            })
                            .into(),
                        )
                    })
                    .on_press(move || create.create_session())
                    .child(text(move || {
                        copy.with(|i18n| i18n.borrow_mut().tr(MessageId::ShellCreateSession, &[]))
                    })),
                    creating_unavailable,
                ))
            },
        ))
        .child(each(
            move || {
                (waiting_for_detail.get() && !opening.get() && preview.get().is_none())
                    .then_some(())
                    .into_iter()
                    .collect::<Vec<_>>()
            },
            |()| (),
            move |_, _| {
                octarium_ui_component::surface::loading_state(move || {
                    copy.with(|i18n| i18n.borrow_mut().tr(MessageId::SessionReadingLoading, &[]))
                })
                .on_layout(move |bounds: &Bounds<Points>| {
                    if bounds.size.width.0 > 0.0
                        && bounds.size.height.0 > 0.0
                        && let Some(key) = session_key.get_untracked()
                    {
                        let request = model.with_untracked(|model| model.request);
                        wait.with(|wait| {
                            let mut wait = wait.borrow_mut();
                            if wait.as_ref().is_none_or(|(expected, session, _)| {
                                *expected != request || *session != key
                            }) {
                                *wait = Some((request, key, std::time::Instant::now()));
                            }
                        });
                    }
                })
            },
        ))
        .child({
            let preview_state = state.clone();
            each(
                move || {
                    preview
                        .get()
                        .filter(|_| !opening.get())
                        .into_iter()
                        .collect::<Vec<_>>()
                },
                |preview| preview.since,
                move |preview, _| {
                    let preview = preview.get_untracked();
                    let since = preview.since;
                    let key = session_key
                        .get_untracked()
                        .expect("visible preview has a session");
                    preview_moved.set(false);
                    let mount_state = preview_state.clone();
                    captured_reading(
                        preview.entry.capture.clone(),
                        inset,
                        move || {
                            shown.set(Some((key.clone(), since)));
                            mount_state.mark_preview_mounted(&preview);
                            report_ready("preview");
                        },
                        move || preview_moved.set(true),
                    )
                },
            )
        })
        .child({
            let stores = stores.clone();
            each(
                move || {
                    admitted
                        .get()
                        .filter(|_| !opening.get())
                        .into_iter()
                        .collect::<Vec<_>>()
                },
                |source| source.clone(),
                move |captured, _| {
                    let link_source = captured.get_untracked();
                    let link_feedback = link_feedback.clone();
                    let window = link_window.clone();
                    provide_context(window.image_source_host(&link_source.0.workspace));
                    provide_context(
                        octarium_ui_sessions::reading::transcript::ReadingViewportReady(
                            std::rc::Rc::new(move || report_ready("live")),
                        ),
                    );
                    provide_context(octarium_ui_text::markdown::FileOpenHost {
                        label: "session".into(),
                        anchor: None,
                        open: std::rc::Rc::new(move |target| {
                            if admitted.get_untracked().as_ref() != Some(&link_source)
                                || opening.get_untracked()
                            {
                                return false;
                            }
                            let leaf = hosts.with_untracked(|hosts| {
                                hosts.iter().find_map(|host| {
                                    if host.id.key != link_source.0 || !window.can_focus_host(host)
                                    {
                                        return None;
                                    }
                                    let id = window.host_leaf(&host.id)?;
                                    let leaf = window.for_leaf(id.0);
                                    (leaf.primary_surface.get_untracked()
                                        && leaf
                                            .selected_host()
                                            .is_some_and(|current| current.id == host.id))
                                    .then_some(leaf)
                                })
                            });
                            let Some(leaf) = leaf else {
                                return false;
                            };
                            leaf.open_file_link(
                                &link_source.0.workspace,
                                target,
                                link_feedback.clone(),
                            )
                        }),
                    });
                    let captured = captured.get_untracked();
                    let handoff = shown
                        .get_untracked()
                        .filter(|_| !preview_moved.get_untracked())
                        .and_then(|(key, since)| {
                            let handoff = stores.and_then(|signal| {
                                signal.with_untracked(|store| {
                                    store.viewport_handoffs.get(&captured.0).cloned()
                                })
                            })?;
                            (key == captured.0
                                && handoff.since == since
                                && Some(handoff.anchor.row.namespace()) == captured.2)
                                .then_some(handoff.anchor)
                        });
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
    root.child(octarium_ui_sessions::window::retained_composers(
        move || hosts.get(),
        mount_hosts,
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
            let registration = state.clone();
            let observation = state.clone();
            let key = host.id.key.clone();
            let observed_key = key.clone();
            let registering_host = host.clone();
            let observing_host = host.clone();
            let focus = octarium_ui_sessions::composer::view::ComposerFocus {
                register: std::rc::Rc::new(move |element| {
                    let state = registration.clone();
                    let host = registering_host.clone();
                    registration.register_content_focus(
                        key.workspace.clone(),
                        octarium_ui_sessions::window::identity::item(&key.clone()),
                        crate::nsh::window::FocusTarget::Composer,
                        std::rc::Rc::new(move || {
                            if state.can_focus_host(&host) {
                                element.command("restoreFocus", serde_json::Value::Null);
                            }
                        }),
                    );
                }),
                focused: std::rc::Rc::new(move || {
                    if observation.can_focus_host(&observing_host) {
                        observation.observe_content_focus(
                            &observed_key.workspace,
                            &octarium_ui_sessions::window::identity::item(&observed_key.clone()),
                            crate::nsh::window::FocusTarget::Composer,
                        );
                    }
                }),
            };
            let visible_host = host.clone();
            let card_ref = element_ref();
            provide_context(ComposerCardRef(card_ref));
            let pane_state = state.clone();
            let pane_host = host.id.clone();
            provide_context(octarium_ui_sessions::composer::view::ComposerPaneActive(
                computed(move || {
                    pane_state.host_leaf(&pane_host)
                        == Some(pane_state.topology.with(|tree| tree.active()))
                }),
            ));
            view()
                .flex_none()
                .min_w(px(0.0))
                .style_when(
                    move || {
                        opening.get()
                            || !(visible_host.composer.composing().get()
                                || session.get().is_some_and(|row| {
                                    row.incarnation == visible_host.id.incarnation
                                }))
                    },
                    |s| s.hidden(),
                )
                .px(move || px(inset.get()))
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
                    octarium_ui_sessions::composer::view::ComposerOptions {
                        ui_font_family,
                        focus: Some(focus),
                    },
                ))
        },
    ))
}
