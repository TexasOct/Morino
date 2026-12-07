//! Standalone pre-workspace draft page composition. Native editing custody is
//! provided by ui-sessions; document and receipt policy remain client-owned.

use super::*;

mod attachment_import;

pub(crate) fn page(
    state: ViewState,
    copy: Copy,
    native_ui_family: Memo<Option<String>>,
    session_inset: Memo<f32>,
) -> impl IntoElement {
    let model = state.model;
    let page_state = state.clone();
    let dirty = signal(false);
    // Only user-originated body/attachment edits raise this barrier. A project
    // choice marks the draft dirty but must still adopt the saved body.
    let touched = signal(false);
    let body = signal(String::new());
    let entries = signal_with(Vec::<DraftAttachment>::new(), SignalEquals::Never);
    let target = signal_with(None::<WorkspaceDraftTarget>, SignalEquals::Never);
    let selected_project = signal(None::<(BackendId, ProjectId)>);
    let selected_host = signal(None::<BackendId>);
    let project_add = signal(crate::nsh::window::DraftProjectAdd::Idle);
    let discovery = signal_with(Discovery::Idle, SignalEquals::Never);
    let confirmed_settings = signal(None::<SettingsRequest>);
    let save_error = SaveFeedback {
        revision: signal(0),
        error: signal_with(None::<String>, SignalEquals::Never),
    };
    let next_occurrence = signal(0_u64);
    let editor = LocalDraftEditor::new(
        body.get_untracked(),
        &tr(copy, MessageId::WorkspaceDraftEditorLabel),
    );

    // A project-scoped sidebar action is a one-shot choice, not a pin on the picker.
    {
        let state = state.clone();
        effect(move || {
            let Some((request, service, project)) = state.draft_project.get() else {
                return;
            };
            state.draft_project.set(None);
            let row = model.with_untracked(|model| {
                if model.request != request {
                    return None;
                }
                model
                    .draft_projects(&service)?
                    .iter()
                    .find(|row| row.id == project)
                    .cloned()
            });
            if let Some(row) = row {
                batch(|| {
                    if choose_project(&state, selected_project, target, dirty, row, &service) {
                        selected_host.set(Some(service.backend.clone()));
                        edited(save_error);
                    }
                });
            }
        });
    }

    // Default to the current workspace's project, else the first one. A later
    // explicit choice always wins.
    {
        let state = state.clone();
        effect(move || {
            if selected_project.get().is_some() || selected_host.get().is_some() {
                return;
            }
            let row = model.with(|model| {
                let service = model.registry_service.as_ref()?;
                let rows = model.draft_projects(service)?;
                let row = model
                    .selected
                    .as_ref()
                    .and_then(|key| model.workspaces.iter().find(|row| &row.key == key))
                    .and_then(|workspace| rows.iter().find(|row| row.id == workspace.project_id))
                    .or_else(|| rows.first())?;
                Some((service.clone(), row.clone()))
            });
            if let Some((service, row)) = row {
                choose_project(&state, selected_project, target, dirty, row, &service);
            }
        });
    }

    // Use the same worker that owns the registry observation.
    let connection = state.connection.clone();
    let has_connection = connection.is_some();
    let poll_settings = super::discovery::install(
        model,
        selected_project,
        target,
        discovery,
        confirmed_settings,
        save_error,
        move |(request, service, project, agent)| {
            connection
                .as_ref()
                .and_then(|c| c.feature::<crate::nsh::window::WorkspaceHandle>())
                .ok_or_else(|| "The connection worker is unavailable".to_owned())?
                .discover_draft_settings(
                    service.backend.clone(),
                    service,
                    request,
                    project.as_path().to_path_buf(),
                    agent,
                )
        },
    );
    if has_connection {
        set_interval(Duration::from_millis(16), poll_settings);
    }

    let save_from_editor = move |text| {
        body.set(text);
        dirty.set(true);
        touched.set(true);
        edited(save_error);
    };
    let page = state.page;
    let composing = state.draft_composing;
    let image_label = tr(copy, MessageId::WorkspaceDraftImage);
    let append_attachments = move |added: Vec<WorkspaceDraftAttachment>| {
        if added.is_empty() {
            return;
        }
        let mut next = next_occurrence.get_untracked();
        entries.update(|entries| {
            for attachment in added {
                next = next.saturating_add(1);
                entries.push(DraftAttachment {
                    occurrence: next,
                    attachment,
                });
            }
        });
        next_occurrence.set(next);
        save_from_editor(body.get_untracked());
    };
    let importing_attachments = signal(false);
    let sending = signal(false);
    let (folder_picker, branch_picker, checkout_error, worktree_base, isolated) =
        worktree::controls(state.clone(), selected_project, project_add, sending, copy);
    let editor_ref = nsh_core::element::element_ref();
    let attachment_import::Actions {
        pick: add_attachment,
        disabled: add_attachment_disabled,
        paste: paste_attachments,
    } = attachment_import::actions(
        attachment_import::Input {
            page,
            importing_attachments,
            sending,
            body,
            entries,
        },
        copy,
        append_attachments,
    );
    let (first_send, send) = first_send::actions(
        state.clone(),
        copy,
        first_send::Input {
            editor,
            editor_ref,
            body,
            entries,
            target,
            save: save_error,
            discovery,
            confirmed_settings,
            importing_attachments,
            project_add,
            worktree_base,
            isolated,
            sending,
        },
    );
    let source = editor.source(
        save_from_editor,
        move |marked| composing.set(marked),
        move |error| save_error.error.set(Some(error)),
        move |paste| paste_attachments(paste),
        move || send(),
    );

    let target_view = target;
    let options = ComposerOptions {
        ui_font_family: native_ui_family,
        focus: None,
    };

    let pickers = super::pickers::Pickers {
        owner: nsh_core::element::reactive::Owner::current(),
        selected_host,
        selected_project,
        target,
        dirty,
        save: save_error,
        status: project_add,
        sending,
    };
    let host_label = move || pickers.host_label(model);
    let project_label = move || pickers.project_label(model, copy);
    let remote_path = signal(None::<ServiceId>);
    let project_registration = pickers.registration(state.clone(), copy, remote_path);
    let choice_state = move || ChoiceState {
        target: target_view,
        save_error,
        dirty,
    };
    let agent_label_text = move || {
        target_view
            .get()
            .map(|target| agent_label(&target.agent))
            .unwrap_or_else(|| tr(copy, MessageId::WorkspaceDraftAgent))
    };
    let model_label = move || {
        discovery
            .with(|discovery| target_view.with(|target| model_value(discovery, target.as_ref())))
            .unwrap_or_else(|| tr(copy, MessageId::WorkspaceDraftModel))
    };
    let thinking_label = move || {
        target_view
            .get()
            .and_then(|target| target.settings.thinking)
            .map(|value| {
                octarium_api::commands::ThinkingChoice(value)
                    .display_label()
                    .to_owned()
            })
            .unwrap_or_else(|| tr(copy, MessageId::WorkspaceDraftThinking))
    };

    let shortcuts = use_context::<octarium_ui_sessions::composer::view::ComposerShortcuts>();

    let agent_kind = computed(move || {
        target_view
            .get()
            .and_then(|target| draft_agent_mark(&target.agent))
    });

    let agent_picker = composer_pill_picker(
        || ComposerPickerKind::Agent,
        copy,
        ComposerPickerSearch::new(),
        move || {
            !discovery.with(
                |value| matches!(value, Discovery::Ready(settings) if !settings.agents.is_empty()),
            )
        },
        agent_label_text,
        agent_label_text,
        move || agent_choices(discovery, &choice_state(), copy),
        move || agent_kind.get().is_some(),
        move || {
            dynamic(move || {
                let Some(mark) = agent_kind.get() else {
                    return view().into_element();
                };
                octarium_ui_theme::brand::composer_mark(mark).into_element()
            })
            .into_element()
        },
    );

    let motion = state.clone();
    let docking = computed(move || {
        motion
            .first_send_dock_progress()
            .map(|progress| if reduce_motion() { 1.0 } else { progress })
    });
    let progress = move || docking.get().unwrap_or(0.0);
    let horizontal_inset = move || space::LG + (session_inset.get() - space::LG) * progress();
    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .items_center()
        .pl(move || px(horizontal_inset()))
        .pr(move || px(horizontal_inset()))
        .pt(px(space::XL))
        .pb(move || px(space::XL * (1.0 - progress())))
        .style_when(
            move || page_state.page.get() != crate::nsh::window::Page::LocalDraft
                && !page_state.first_send_held(),
            |style| style.hidden(),
        )
        // Live flex layout moves the already-mounted card, including its native
        // hitbox. Never snapshot, reparent or transform the editor itself.
        .child(
            view()
                .relative()
                .w_full()
                .flex_grow(move || 1.0 + progress())
                .min_h(px(0.0))
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .justify_center()
                        .items_center()
                        .pointer_events(PointerEvents::None)
                        .style_when(move || progress() < 1.0, |s| s.hidden())
                        .child(
                            text(move || tr(copy, MessageId::WorkspaceDraftSendPending))
                                .modern_type(typography::SECONDARY)
                                .text_color(style::color(style::ColorRole::Quiet)),
                        ),
                ),
        )
        .child(
            composer_column()
                .gap(move || {
                    px(space::SM
                        + (style::dimension::COMPOSER_HINT_INSET_TOP - space::SM) * progress())
                })
                .child(
                    view()
                        .flex_col()
                        .gap(px(space::XS))
                        .pb(px(space::XS))
                        .opacity(move || 1.0 - progress())
                        .style_when(move || progress() == 1.0, |s| s.hidden())
                        .child(
                            text(move || {
                                if selected_project.get().is_none() {
                                    return tr(copy, MessageId::WorkspaceDraftTitle);
                                }
                                let project = project_label();
                                match host_label() {
                                    Some(host) => copy.with(|i18n| {
                                        i18n.borrow_mut().tr(
                                            MessageId::WorkspaceDraftHero,
                                            &[
                                                (
                                                    "host",
                                                    octarium_i18n::message::UiValue::Text(host),
                                                ),
                                                (
                                                    "project",
                                                    octarium_i18n::message::UiValue::Text(project),
                                                ),
                                            ],
                                        )
                                    }),
                                    None => copy.with(|i18n| {
                                        i18n.borrow_mut().tr(
                                            MessageId::WorkspaceDraftHeroProjectOnly,
                                            &[(
                                                "project",
                                                octarium_i18n::message::UiValue::Text(project),
                                            )],
                                        )
                                    }),
                                }
                            })
                            .modern_type(typography::HEADING)
                            .font_weight(style::weight::STRONG)
                            .text_color(style::color(style::ColorRole::Text))
                            .truncate(),
                        )
                        .child(
                            text(move || tr(copy, MessageId::WorkspaceDraftSubtitle))
                                .modern_type(typography::SECONDARY)
                                .text_color(style::color(style::ColorRole::Quiet)),
                        ),
                )
                .child(
                    view()
                        .min_w(px(0.0))
                        .opacity(move || 1.0 - progress())
                        .style_when(move || progress() == 1.0, |s| s.hidden())
                        .pointer_events(move || if docking.get().is_some() {
                            PointerEvents::None
                        } else {
                            PointerEvents::Auto
                        })
                        .child(
                            style::quiet_scroll_x().w_full().min_w(px(0.0)).child(
                                view()
                                    .flex_row()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(space::XS))
                                    .child(view().flex_none().child(pickers.host(state.clone(), copy)))
                                    .child(
                                        view().flex_none().child(pickers.project(
                                            state.clone(),
                                            copy,
                                            remote_path,
                                        )),
                                    )
                                    .child(view().flex_none().child(agent_picker))
                                    .child(folder_picker)
                                    .child(branch_picker),
                            ),
                        ),
                )
                .child(checkout_error)
                .child(project_registration)
                .child(
                    draft_panel_with_ref(
                        DraftComposerPanel {
                            source,
                            measurement: editor.measurement(),
                            options,
                            copy,
                            attachments: entries.read_only(),
                            image_label,
                            add_attachment,
                            add_attachment_disabled,
                            remove_attachment: Rc::new(move |occurrence| {
                                entries.update(|entries| entries.retain(|entry| entry.occurrence != occurrence));
                                touched.set(true);
                                edited(save_error);
                            }),
                        },
                        settings_picker(
                            ComposerPickerKind::Model, copy, ComposerPickerSearch::new(),
                            move || discovery.with(|value| matches!(value, Discovery::Loading)),
                            move || !discovery.with(|value| matches!(value, Discovery::Ready(project) if !project.settings.models.is_empty())),
                            model_label, move || model_choices(discovery, &choice_state()),
                        ),
                        settings_picker(
                            ComposerPickerKind::Thinking, copy, ComposerPickerSearch::new(),
                            move || discovery.with(|value| matches!(value, Discovery::Loading)),
                            move || !discovery.with(|value| matches!(value, Discovery::Ready(project)
                                if target_view.with(|target| !thinking_levels(&project.settings, target.as_ref()).is_empty()))),
                            thinking_label, move || thinking_choices(discovery, &choice_state()),
                        ),
                        first_send,
                        editor_ref,
                    ),
                )
                // The hint belongs under the surface: the row between the pills and
                // the composer stays reserved for controls and field errors.
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(style::space::MD))
                        .px(px(style::dimension::COMPOSER_HINT_INSET_X))
                        .child(
                            text(move || {
                                let discovery_note = match discovery.get() {
                                    Discovery::Unavailable(reason) => format!(
                                        "{}: {reason}",
                                        tr(copy, MessageId::WorkspaceDraftDiscoveryUnavailable)
                                    ),
                                    _ => String::new(),
                                };
                                match save_error.error.get() {
                                    Some(error) => {
                                        if discovery_note.is_empty() {
                                            error
                                        } else {
                                            format!("{error} · {discovery_note}")
                                        }
                                    }
                                    None if !discovery_note.is_empty() => discovery_note,
                                    None => tr(copy, MessageId::WorkspaceDraftHint),
                                }
                            })
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .modern_type(typography::SECONDARY)
                            .text_color(move || {
                                style::color(if save_error.error.get().is_some() {
                                    style::ColorRole::Danger
                                } else {
                                    style::ColorRole::Quiet
                                })
                            }),
                        )
                        .child(
                            text(move || {
                                match shortcuts.and_then(|keys| keys.hint()) {
                                    Some(hint) => copy.with(|i18n| {
                                        i18n.borrow_mut().tr(
                                            MessageId::SessionShortcutSendHint,
                                            &[(
                                                "shortcut",
                                                octarium_i18n::message::UiValue::Text(hint),
                                            )],
                                        )
                                    }),
                                    None => tr(copy, MessageId::SessionExplicitSendHint),
                                }
                            })
                            .flex_none()
                            .modern_type(typography::COMPOSER_HINT)
                            .text_color(style::color(style::ColorRole::Quiet)),
                        ),
                ),
        )
        .child(view().flex_grow(move || 1.0 - progress()).min_h(px(0.0)))
}

fn draft_agent_mark(
    agent: &octarium_api::workspace::drafts::WorkspaceDraftAgent,
) -> Option<&'static octarium_ui_theme::brand::AgentMark> {
    use octarium_api::workspace::drafts::WorkspaceDraftAgent;
    match agent {
        WorkspaceDraftAgent::Terminal { product } => {
            Some(octarium_ui_theme::brand::adapted_mark(*product))
        }
        WorkspaceDraftAgent::Session { agent } => octarium_ui_theme::brand::agent_mark(agent),
    }
}
