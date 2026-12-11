//! Retained, Backend-scoped workspace navigation over the shared disclosure owner.
use crate::nsh::window::feature_states;
pub(crate) mod archive;
mod binding;
pub(crate) mod hosts;
mod model;
mod presentation;
pub(crate) mod project_actions;
mod reorder;
mod summary;
mod updates;

#[cfg(test)]
mod tests;

/// Drive the same row binding as the mounted sidebar with a real daemon snapshot.
#[cfg(any(test, feature = "service-tests"))]
pub(crate) fn assert_background_activity_row(
    snapshot: crate::nsh::window::model::Snapshot,
    key: &octarium_api::WorkspaceKey,
) {
    let model = snapshot.into();
    let mut binding = binding::Binding::default();
    for mode in [binding::Mode::Projects, binding::Mode::Activity] {
        let rows = binding.rows(&model, None, None, mode, &Default::default());
        let row = rows
            .iter()
            .find(|row| matches!(&row.target, binding::Target::Workspace(_, k) if k == key))
            .expect("background workspace in sidebar");
        assert!(!row.selected);
        assert!(
            row.summary
                .as_ref()
                .is_some_and(|s| s.status == octarium_ui_theme::style::StatusLight::Running),
            "a live turn keeps the running light whether it streams or waits"
        );
    }
}

use std::{cell::RefCell, rc::Rc};

use nsh_base::button;
use nsh_core::{AccessibilityState, prelude::*};
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_theme::style::{
    self, ColorRole, ModernStyled, dimension, shape, typography, weight,
};

use crate::nsh::{
    ui::shell::{
        layout::Layout,
        sidebar::binding::{Binding, Mode, Row, Target},
    },
    window::ViewState,
};

/// Retained workspace sidebar: a project tree or activity-grouped list,
/// plus connection and settings controls.
pub(crate) fn navigation(
    state: ViewState,
    layout: Layout,
    settings_open: Signal<bool>,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let model = state.model;
    let page = state.page;
    let in_draft = move || page.with(|page| *page == crate::nsh::window::Page::LocalDraft);
    let footer = footer(state.clone(), layout.compact, settings_open, copy);
    let handle = layout.navigation_handle(state.clone(), layout.navigation_edge, copy);
    let binding = Rc::new(RefCell::new(Binding::default()));
    let disclosure_revision = signal(0_u64);
    let mode = signal(Mode::Projects);
    let host_filter = signal::<Option<binding::HostSelection>>(None);
    effect(move || {
        if let Some(selected) = host_filter.get()
            && !model.with(|model| model.daemons.iter().any(|row| row.key == selected.key))
        {
            host_filter.set(None);
        }
    });
    let projection = binding.clone();
    let targets = reorder::Targets::default();
    let cleanup_targets = targets.clone();
    cleanup(move || cleanup_targets.cancel());
    let store = state.presentation.clone();
    let rows = computed(move || {
        disclosure_revision.get();
        let selection = host_filter.get();
        model.with(|model| {
            projection.borrow_mut().ordered_rows_for_host(
                model,
                feature_states().git().as_ref(),
                feature_states().sessions.as_ref(),
                mode.get(),
                &state.workspace_status.get(),
                store.get(),
                selection.as_ref(),
            )
        })
    });
    let reconcile_targets = targets.clone();
    let reconcile_state = state.clone();
    let visible = layout.navigation_visible;
    effect(move || {
        let current_mode = mode.get();
        let current_rows = rows.get();
        let blocked = reconcile_state.navigation_blocked() || !visible.get();
        reconcile_targets.reconcile_active_drag(
            &reconcile_state,
            current_mode,
            &current_rows,
            blocked,
        );
    });
    let empty = computed(move || rows.get().is_empty());
    let has_projects = computed(move || {
        model.with(|model| {
            model.projects.iter().any(|project| !project.archived) || !model.workspaces.is_empty()
        })
    });
    let connected = computed(move || model.with(|model| model.connected));
    // "No projects" is a fact only once this connection's registry arrived.
    let registry_read = computed(move || {
        model.with(|model| model.connected && model.registry_request == Some(model.request))
    });
    let composing = state.composition_blocked();
    let open_draft = state.clone();
    let tr = move |id: MessageId| copy.with(|i18n| i18n.borrow_mut().tr(id, &[]));
    let compact = layout.compact;
    let inset = move || {
        px(if compact.get() {
            style::space::LG
        } else {
            dimension::PROJECT_LIST_INSET_X
        })
    };
    let width = layout.navigation_width;
    let overlay_open = layout.navigation_overlay_open;
    let host_status_state = state.clone();
    view()
        .element_ref(&octarium_ui_theme::occlusion::region(move || {
            compact.get() && visible.get()
        }))
        .relative()
        .flex_col()
        .flex_none()
        .w(move || {
            px(if visible.get() || compact.get() {
                width.get()
            } else {
                0.0
            })
        })
        .h_full()
        .min_h(px(0.0))
        .overflow_hidden()
        .opacity(move || if visible.get() { 1.0_f32 } else { 0.0_f32 })
        .pointer_events(move || {
            if visible.get() {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .bg(nsh_core::element::AdaptiveColor::TRANSPARENT)
        .style_when(
            move || compact.get(),
            |s| {
                s.absolute()
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .left(px(0.0))
                    .z_index(3)
                    .bg(style::surface_fill(style::SurfaceRole::Shell))
                    // A compact directory is a page, not a floating drawer: it
                    // owns the whole width, so it carries no card edge of its
                    // own and leaves nothing to dim beside it.
                    .translate_x(move || px(if visible.get() { 0.0 } else { -width.get() }))
            },
        )
        .style_when(
            move || compact.get() && !reduce_motion(),
            |s| s.transition().duration(180.0).ease_out(),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .pt(px(4.0))
                .pb(px(6.0))
                .px(inset)
                .style_when(move || compact.get(), |s| s.py(px(style::space::MD)))
                .child(host_menu_pill(
                    host_status_state,
                    compact,
                    host_filter,
                    copy,
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(dimension::DETAIL_GAP))
                .px(inset)
                .pb(px(dimension::DETAIL_GAP))
                .style_when(move || compact.get(), |s| s.pb(px(style::space::MD)))
                .child(presentation::view_switcher(mode, compact, copy))
                .child(view().flex_1().min_w(px(0.0)))
                .child(
                    view().flex_shrink(1.0).min_w(px(0.0))
                    .tooltip(presentation::hint(move || tr(MessageId::WorkspaceDraftOpen)))
                    .child(
                        octarium_ui_component::button::labeled_button(
                            octarium_ui_component::button::ButtonTone::Ghost,
                            octarium_ui_component::button::ButtonSize::Compact,
                            "plus",
                        )
                        .modern_type(typography::WORKSPACE)
                        .font_weight(weight::MEDIUM)
                        .h(px(presentation::TOOLBAR_HEIGHT))
                        .min_h(px(presentation::TOOLBAR_HEIGHT))
                        .style_when(move || compact.get(), |s| {
                            s.h(px(dimension::MOBILE_TOUCH))
                                .min_h(px(dimension::MOBILE_TOUCH))
                                .bg(style::surface_fill(style::SurfaceRole::Card))
                        })
                        .min_w(px(0.0))
                        .flex_shrink(1.0)
                        .disabled_style(|s| s.opacity(1.0))
                        .accessibility_label(move || Some(tr(MessageId::WorkspaceDraftOpen).into()))
                        .disabled(move || composing.get())
                        .selected(in_draft)
                        .selected_style(|s| s.text_color(style::color(ColorRole::Accent)))
                        .on_press(move || {
                            if open_draft.open_draft(None) {
                                overlay_open.set(false);
                            }
                        })
                        .child(text(move || tr(MessageId::WorkspaceDraftOpen)).min_w(px(0.0)).truncate())),
                ),
        )
        .child(when(
            move || empty.get(),
            move || {
                dynamic(move || {
                    if connected.get() && !registry_read.get() {
                        // Still loading: keep the footer at the bottom.
                        view().flex_1().into_element()
                    } else if connected.get() && has_projects.get() {
                        // An empty activity list is not an empty project registry.
                        directory_empty(compact.get(), "list", tr(MessageId::NavigatorNoWorkspaces), String::new())
                    } else if connected.get() {
                        directory_empty(
                            compact.get(),
                            "folder",
                            tr(MessageId::NavigatorNoProjects),
                            tr(MessageId::NavigatorEmptyProjects),
                        )
                    } else {
                        directory_empty(
                            compact.get(),
                            "triangle-alert",
                            tr(MessageId::ShellNotConnected),
                            tr(MessageId::NavigatorNotConnectedHint),
                        )
                    }
                })
            },
        ))
        .child(
            octarium_ui_theme::style::quiet_scroll()
                .flex_1()
                .min_h(px(0.0))
                .px(inset)
                .style_when(move || empty.get(), |s| s.hidden())
                .child(each(
                    move || rows.get(),
                    |row| {
                        (
                            row.service.clone(),
                            row.request,
                            row.target.clone(),
                            row.occurrence,
                        )
                    },
                    move |row, index| {
                        let captured = row.get_untracked();
                        let project = matches!(captured.target, Target::Project(_));
                        let placeholder = matches!(captured.target, Target::NewWorkspace(_));
                        let select = state.clone();
                        let guarded = state.clone();
                        let workspace_layout = layout.clone();
                        let binding = binding.clone();
                        let trigger = element_ref();
                        let row_el = element_ref();
                        targets.register_row(row, row_el);
                        let offset_targets = targets.clone();
                        let offset_y = computed(move || offset_targets.row_offset_y(row));
                        let anim_targets = targets.clone();
                        let animate_transform =
                            computed(move || anim_targets.animate_transform(row));
                        let dragged_targets = targets.clone();
                        let is_dragged = computed(move || dragged_targets.is_dragged(row));
                        let handle_targets = targets.clone();
                        let is_drag_handle = computed(move || handle_targets.is_drag_handle(row));
                        let hovered = signal(false);
                        let menu_state = state.clone();
                        let has_options = computed(move || {
                            !placeholder && row.with(|row| {
                                row_has_actions(&menu_state, row)
                            })
                        });
                        let show_options = move || has_options.get() && !is_dragged.get()
                            && (compact.get() || hovered.get());
                        let row_button = button()
                            .element_ref(&trigger)
                            .w_full()
                            .min_w(px(0.0))
                            .min_h(px(if project {
                                dimension::PROJECT_ROW_MIN
                            } else {
                                dimension::WORKSPACE_ROW_MIN
                            }))
                            .style_when(move || compact.get(), |s| s.min_h(px(dimension::MOBILE_TOUCH)))
                            .style_when(move || project, |s| s.justify_center())
                            .flex_col()
                            .items_start()
                            .gap(px(3.0))
                            .py(px(dimension::SIDEBAR_ROW_INSET_Y))
                            .pr(move || {
                                px(dimension::SIDEBAR_ROW_INSET_X
                                    + if show_options() {
                                        dimension::SIDEBAR_ROW_ACTION_RESERVE
                                    } else {
                                        0.0
                                    })
                            })
                            .pl(move || {
                                px(if !project && mode.get() == Mode::Projects {
                                    10.0
                                } else {
                                    8.0
                                })
                            })
                            .rounded(px(if project || placeholder { shape::CONTROL } else { shape::WORKSPACE_ROW }))
                            .border(px(dimension::BORDER))
                            .border_color(AdaptiveColor::TRANSPARENT)
                            .modern_type(if project {
                                typography::PROJECT_TITLE
                            } else {
                                typography::WORKSPACE
                            })
                            .text_color(style::color(if project { ColorRole::SidebarGroup } else { ColorRole::Muted }))
                            .hover(|s| {
                                s.bg(style::hover_surface())
                                    .text_color(style::color(ColorRole::Text))
                                    .selected(|s| {
                                        s.bg(style::neutral(style::surface::WORKSPACE_SELECTED))
                                            .border_color(style::neutral(style::surface::WORKSPACE_SELECTED_EDGE))
                                            .text_color(style::color(ColorRole::Text))
                                    })
                            })
                            .active(|s| s.bg(style::raised_surface()))
                            // Admission remains guarded without dimming navigation facts.
                            .disabled_style(|s| s.opacity(1.0))
                            .selected(move || !in_draft() && row.get().selected)
                            .selected_style(|s| {
                                s.bg(style::neutral(style::surface::WORKSPACE_SELECTED))
                                    .border_color(style::neutral(style::surface::WORKSPACE_SELECTED_EDGE))
                                    .text_color(style::color(ColorRole::Text))
                                    .font_weight(weight::EMPHASIS)
                            })
                            .accessibility_label(move || Some(label(&row.get(), copy).into()))
                            .disabled(move || {
                                row.get().diagnostic.is_some()
                                    || !model.with(|model| model.connected)
                                    || guarded.navigation_blocked()
                            })
                            .on_press(move || {
                                // Rehydrate from CURRENT facts before interpreting a queued
                                // callback, including service epoch and exact parent/key.
                                if select.navigation_blocked()
                                    || (!select.first_send_held()
                                        && matches!(&captured.target, Target::Workspace(_, key) if select.is_current_workspace(key)))
                                {
                                    return;
                                }
                                let eligible = model.with(|model| {
                                    model.connected
                                        && model.registry_service == captured.service
                                        && model.request == captured.request
                                        && model.registry_request == Some(captured.request)
                                        && binding
                                            .borrow_mut()
                                            .rows(
                                                model,
                                                feature_states().git().as_ref(),

                                                feature_states().sessions.as_ref(),
                                                mode.get_untracked(),
                                                &state.workspace_status.get(),
                                            )
                                            .iter()
                                            .any(|current| {
                                                current.target == captured.target
                                                    && current.occurrence == captured.occurrence
                                                    && current.diagnostic.is_none()
                                            })
                                });
                                if !eligible {
                                    return;
                                }
                                match &captured.target {
                                    Target::Project(id) => {
                                        style::animate_disclosure();
                                        binding.borrow_mut().toggle(id);
                                        disclosure_revision.update(|revision| *revision += 1);
                                    }
                                    Target::NewWorkspace(project) => {
                                        if let Some(service) = captured.service.clone()
                                            && select.open_draft(Some((
                                                captured.request,
                                                service,
                                                project.clone(),
                                            )))
                                        {
                                            overlay_open.set(false);
                                        }
                                    }
                                    Target::Workspace(_, key) => {
                                        select.select_workspace(key.clone());
                                        workspace_layout.open_session(&select);
                                    }
                                }
                            })
                            .child(if placeholder {
                                presentation::new_workspace(copy).into_element()
                            } else {
                                presentation::row_content(row, project, copy).into_element()
                            })
                            .child(when(
                                move || row.get().diagnostic.is_some(),
                                move || {
                                    text(move || row.get().diagnostic.unwrap_or_default())
                                        .modern_secondary()
                                },
                            ))
                            .style_when(
                                move || is_drag_handle.get(),
                                |s| {
                                    s.bg(style::raised_surface())
                                        .border_color(style::neutral(style::surface::ACTION_EDGE))
                                        .text_color(style::color(ColorRole::Text))
                                        .shadow_md()
                                },
                            );
                        let row_button = targets.trigger(
                            reorder::TriggerContext {
                                state: state.clone(),
                                row,
                                mode,
                                rows,
                                changed: disclosure_revision,
                                visible,
                            },
                            row_button,
                        );
                        let row_button = row_menu(state.clone(), row, trigger, row_button, copy, None);
                        // The same captured actions stay reachable without a right click:
                        // quiet on hover/focus, always visible where hovering is absent.
                        let action_trigger = element_ref();
                        let action_open = signal(false);
                        let action = row_menu(
                            state.clone(),
                            row,
                            action_trigger,
                            view().element_ref(&action_trigger).child(
                                octarium_ui_component::button::toolbar_icon_button(
                                    "ellipsis",
                                    dimension::SIDEBAR_ROW_ACTION,
                                )
                                .on_press(move || action_open.update(|open| *open = !*open))
                                    .accessibility_label(move || {
                                        Some(
                                            tr(if project {
                                                MessageId::NavigatorProjectOptions
                                            } else {
                                                MessageId::NavigatorWorkspaceOptions
                                            })
                                            .into(),
                                        )
                                    }),
                            ),
                            copy,
                            Some(action_open),
                        );
                        view()
                            .element_ref(&row_el)
                            .flex_col()
                            .w_full()
                            .translate_y(move || px(offset_y.get()))
                            .z_index(move || if is_dragged.get() { 10 } else { 0 })
                            .style_when(
                                move || animate_transform.get(),
                                |s| {
                                    s.transition_transform()
                                        .ease_spring(nsh_core::element::Spring::new(220.0))
                                },
                            )
                            .style_when(move || is_dragged.get(), |s| s.cursor(Cursor::Grabbing))
                            .style_when(move || project && index.get() > 0, |s| s.pt(px(dimension::SIDEBAR_GROUP_GAP)))
                            .accessibility_state(move || AccessibilityState {
                                expanded: project.then(|| row.get().expanded),
                                ..AccessibilityState::default()
                            })
                            .child(when(
                                move || row.with(|row| row.section_start),
                                move || presentation::section_heading(row, copy),
                            ))
                            .child(
                                view()
                                    .relative()
                                    .w_full()
                                    .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                                    .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
                                    .child(row_button)
                                    .child(
                                        view()
                                            .absolute()
                                            .top(px(0.0))
                                            .bottom(px(0.0))
                                            .right(px(if project { dimension::SIDEBAR_ROW_INSET_X } else { 2.0 }))
                                            .items_center()
                                            .justify_center()
                                            .style_when(move || !has_options.get() || is_dragged.get(), |s| s.hidden())
                                            .style_when(move || !show_options(), |s| s.opacity(0.0).pointer_events(PointerEvents::None))
                                            .focus_within(|s| s.opacity(1.0))
                                            .child(action),
                                    ),
                            )
                    },
                )),
        )
        .child(footer)
        .child(handle)
}

// Context-menu handlers retain this exact row identity; opening never selects it.
fn row_menu(
    state: ViewState,
    row: ReadSignal<Row>,
    trigger: ElementRef,
    button: impl IntoElement,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
    open: Option<Signal<bool>>,
) -> impl IntoElement {
    let guarded = state.clone();
    let archive_state = state.clone();
    let open_project = state.clone();
    let remove_project = state.clone();
    let removal = use_context::<project_actions::Removal>();
    let content_height = signal(None::<f32>);
    octarium_ui_theme::occlusion::context_menu(|_| {})
        .open(move || open.map(|open| open.get()))
        .on_open_change(move |event: &nsh_base::ContextMenuEvents| {
            if let (Some(open), nsh_base::ContextMenuEvents::OpenChange(next, _)) = (open, event) {
                open.set(*next);
            }
        })
        .disabled(move || !row_has_actions(&guarded, &row.get()))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| {
            octarium_ui_window::menu::fit_menu_popup_style(
                s,
                content_height,
                dimension::MENU_MIN_WIDTH,
                360.0,
            )
        })
        .trigger(button)
        .child(when(|| true, octarium_ui_theme::occlusion::modal))
        .child(
            octarium_ui_window::menu::fit_menu_body(content_height)
                .child(when(
                    move || matches!(row.get().target, Target::Workspace(..)),
                    move || {
                        view()
                            .flex_col()
                            .gap(px(3.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .child(
                                text(move || row.get().title)
                                    .modern_type(typography::WORKSPACE_METADATA)
                                    .font_weight(weight::STRONG)
                                    .text_color(style::color(ColorRole::Quiet))
                                    .truncate(),
                            )
                            .child(when(
                                move || {
                                    row.get()
                                        .summary
                                        .as_ref()
                                        .and_then(|s| s.git.as_ref())
                                        .and_then(|g| g.branch.as_ref())
                                        .is_some()
                                },
                                move || {
                                    context_meta_row(
                                        move || {
                                            copy.with(|i| {
                                                i.borrow_mut()
                                                    .tr(MessageId::NavigatorContextBranch, &[])
                                            })
                                        },
                                        move || {
                                            row.get()
                                                .summary
                                                .and_then(|s| s.git)
                                                .and_then(|g| g.branch)
                                                .unwrap_or_default()
                                        },
                                    )
                                },
                            ))
                            .child(when(
                                move || {
                                    row.get()
                                        .summary
                                        .as_ref()
                                        .is_some_and(|s| !s.daemon.is_empty())
                                },
                                move || {
                                    context_meta_row(
                                        move || {
                                            copy.with(|i| {
                                                i.borrow_mut()
                                                    .tr(MessageId::NavigatorContextHost, &[])
                                            })
                                        },
                                        move || {
                                            row.get().summary.map(|s| s.daemon).unwrap_or_default()
                                        },
                                    )
                                },
                            ))
                            .child(when(
                                move || row.get().summary.is_some(),
                                move || {
                                    context_meta_row(
                                        move || {
                                            copy.with(|i| {
                                                i.borrow_mut()
                                                    .tr(MessageId::NavigatorContextWorktree, &[])
                                            })
                                        },
                                        move || match row.get().summary.and_then(|s| s.git) {
                                            Some(git) if git.linked_worktree => git
                                                .worktree
                                                .file_name()
                                                .and_then(|name| name.to_str())
                                                .map(str::to_owned)
                                                .unwrap_or_else(|| {
                                                    git.worktree.display().to_string()
                                                }),
                                            _ => copy.with(|i| {
                                                i.borrow_mut()
                                                    .tr(MessageId::NavigatorWorktreeMain, &[])
                                            }),
                                        },
                                    )
                                },
                            ))
                    },
                ))
                .child(when(
                    move || matches!(row.get().target, Target::Workspace(..)),
                    octarium_ui_window::menu::separator,
                ))
                .child(dynamic(move || {
                    let guarded = state.clone();
                    let select = state.clone();
                    octarium_ui_window::menu::action(
                        "pencil",
                        copy.with(|i| i.borrow_mut().tr(MessageId::NavigatorRenameOpen, &[])),
                    )
                    .disabled(move || !row_can_rename(&guarded, &row.get()))
                    .on_select(move || {
                        let captured = row.get_untracked();
                        if !row_can_rename(&select, &captured) {
                            return;
                        }
                        match captured.target {
                            Target::Project(project) => {
                                if let Some(capture) = select.project_rename_capture(
                                    captured.request,
                                    captured.service,
                                    &project,
                                    &captured.title,
                                ) {
                                    select.rename_project(capture, trigger);
                                }
                            }
                            Target::Workspace(_, key) => select.rename_workspace(
                                captured.request,
                                captured.service,
                                key,
                                trigger,
                            ),
                            Target::NewWorkspace(_) => {}
                        }
                    })
                }))
                .child(when(
                    {
                        let state = open_project.clone();
                        move || project_actions::can_open(&state, &row.get())
                    },
                    move || {
                        let state = open_project.clone();
                        octarium_ui_window::menu::action(
                            "folder-open",
                            copy.with(|i| {
                                i.borrow_mut()
                                    .tr(MessageId::NavigatorOpenProjectFolder, &[])
                            }),
                        )
                        .on_select(move || project_actions::open(&state, &row.get_untracked()))
                    },
                ))
                .child(when(
                    move || removal.is_some() && matches!(row.get().target, Target::Project(_)),
                    move || {
                        let state = remove_project.clone();
                        let enabled = state.clone();
                        octarium_ui_window::menu::action(
                            "trash",
                            copy.with(|i| {
                                i.borrow_mut().tr(MessageId::NavigatorRemoveProject, &[])
                            }),
                        )
                        .disabled(move || !project_actions::can_remove(&enabled, &row.get()))
                        .on_select(move || {
                            if let Some(removal) = removal {
                                project_actions::confirm(&state, &row.get_untracked(), removal);
                            }
                        })
                    },
                ))
                .child(when(
                    move || matches!(row.get().target, Target::Workspace(..)),
                    move || {
                        let enabled = archive_state.clone();
                        let archive_state = archive_state.clone();
                        dynamic(move || {
                            let enabled = enabled.clone();
                            let archive_state = archive_state.clone();
                            octarium_ui_window::menu::action(
                                "inbox",
                                copy.with(|i| {
                                    i.borrow_mut().tr(MessageId::NavigatorArchiveWorkspace, &[])
                                }),
                            )
                            .disabled(move || !archive::can_archive(&enabled, &row.get()))
                            .on_select(move || {
                                archive::archive(&archive_state, &row.get_untracked())
                            })
                        })
                    },
                )),
        )
}

fn context_meta_row(
    label: impl Fn() -> String + 'static,
    value: impl Fn() -> String + 'static,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            text(label)
                .w(px(58.0))
                .flex_none()
                .modern_type(typography::WORKSPACE_METADATA)
                .text_color(style::color(ColorRole::Quiet))
                .truncate(),
        )
        .child(
            text(value)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .modern_type(typography::WORKSPACE_METADATA)
                .font_family(typography::KEYBOARD_FAMILY)
                .text_color(style::color(ColorRole::Text))
                .truncate(),
        )
}

fn row_has_actions(state: &ViewState, row: &Row) -> bool {
    row_can_rename(state, row)
        || archive::can_archive(state, row)
        || project_actions::can_open(state, row)
        || project_actions::can_remove(state, row)
}

fn row_can_rename(state: &ViewState, row: &Row) -> bool {
    if row.diagnostic.is_some() || row.occurrence != 0 {
        return false;
    }
    if let Target::Project(project) = &row.target {
        return state
            .project_rename_capture(row.request, row.service.clone(), project, &row.title)
            .is_some();
    }
    let Target::Workspace(project, key) = &row.target else {
        return false;
    };
    state.can_rename_workspace(row.request, &row.service, key)
        && state.model.with(|model| {
            model
                .workspaces
                .iter()
                .any(|current| &current.key == key && &current.project_id == project)
        })
}

#[cfg(test)]
fn host_pill(
    state: ViewState,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    host_menu_pill(state, computed(|| false), signal(None), copy)
}

#[derive(Clone, PartialEq, Eq)]
struct HostMenuEntry {
    idx: usize,
    key: String,
    name: String,
    backend: Option<octarium_api::BackendId>,
    local: bool,
    online: bool,
    connecting: bool,
    verified: bool,
    observation_unavailable: bool,
    activity_stale: bool,
    action: Option<HostAction>,
    workspaces: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum HostAction {
    Connect,
    Disconnect,
    Retry,
}

fn profile_action(row: &crate::nsh::window::model::DaemonRow) -> Option<HostAction> {
    row.id.as_ref()?;
    if row.key == crate::nsh::window::model::LOCAL_DAEMON_ROW || (row.primary && !row.connected) {
        return None;
    }
    if row.connected || row.connecting {
        Some(HostAction::Disconnect)
    } else if !row.connect_supported {
        None
    } else if row.reconnect.active
        || row.reconnect.exhausted
        || (row.error.is_some() && row.verified_backend.is_some())
    {
        Some(HostAction::Retry)
    } else {
        Some(HostAction::Connect)
    }
}

fn host_menu_entries(
    m: &crate::nsh::window::model::Model,
    fallback_name: &str,
) -> Vec<HostMenuEntry> {
    if m.daemons.is_empty() {
        return vec![HostMenuEntry {
            idx: 0,
            key: ":primary".into(),
            name: m
                .server_hostname
                .clone()
                .unwrap_or_else(|| fallback_name.to_owned()),
            backend: m.registry_service.as_ref().map(|s| s.backend.clone()),
            local: true,
            online: m.connected,
            connecting: false,
            verified: false,
            observation_unavailable: false,
            activity_stale: false,
            action: None,
            workspaces: m.workspaces.len(),
        }];
    }
    m.daemons
        .iter()
        .enumerate()
        .map(|(idx, d)| {
            let local = d.key == crate::nsh::window::model::LOCAL_DAEMON_ROW;
            let workspaces = if d.primary && d.workspaces.is_empty() {
                m.workspaces.len()
            } else {
                d.workspaces.len()
            };
            HostMenuEntry {
                idx,
                key: d.key.clone(),
                name: d
                    .hostname
                    .clone()
                    .or_else(|| d.primary.then(|| m.server_hostname.clone()).flatten())
                    .unwrap_or_else(|| d.label.clone()),
                backend: d
                    .service
                    .as_ref()
                    .map(|s| s.backend.clone())
                    .or_else(|| d.verified_backend.clone()),
                local,
                online: d.connected,
                connecting: d.connecting,
                verified: d.verified_backend.is_some(),
                observation_unavailable: d.connected
                    && m.status == crate::nsh::window::model::Status::ObservationUnavailable
                    && m.selected.as_ref().is_some_and(|key| {
                        d.service
                            .as_ref()
                            .is_some_and(|service| service.backend == key.backend)
                    }),
                activity_stale: d.member_feed == crate::nsh::window::model::MemberFeedState::Stale,
                action: profile_action(d),
                workspaces,
            }
        })
        .collect()
}

fn host_menu_row(
    icon: impl IntoElement,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    count: usize,
    selected: impl Fn() -> bool + 'static,
) -> nsh_base::MenuItemElement {
    let title = title.into();
    let subtitle = subtitle.into();
    let selected = std::rc::Rc::new(selected);
    let checked_selected = selected.clone();
    style::picker_option()
        .role(Some(AccessibilityRole::MenuItemRadio))
        .checked(move || Some(checked_selected()))
        .accessibility_label(title.clone())
        .indicator(
            style::icon("check")
                .w(px(dimension::MENU_ICON))
                .h(px(dimension::MENU_ICON))
                .text_color(style::color(ColorRole::Accent))
                .opacity(move || if selected() { 1.0_f32 } else { 0.0_f32 }),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(dimension::PICKER_OPTION_GAP))
                .child(icon)
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(1.5))
                        .child(text(title).truncate())
                        .child(
                            text(subtitle)
                                .modern_type(typography::WORKSPACE_METADATA)
                                .font_weight(weight::REGULAR)
                                .text_color(style::color(ColorRole::Quiet))
                                .truncate(),
                        ),
                )
                .child(
                    text(count.to_string())
                        .modern_type(typography::WORKSPACE_METADATA)
                        .font_weight(weight::REGULAR)
                        .text_color(style::color(ColorRole::Quiet)),
                ),
        )
}

fn host_menu_pill(
    state: ViewState,
    compact: Memo<bool>,
    host_filter: Signal<Option<binding::HostSelection>>,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let tr = move |id: MessageId| copy.with(|i18n| i18n.borrow_mut().tr(id, &[]));
    let tr_args = move |id: MessageId, args: &[(&'static str, octarium_i18n::message::UiValue)]| {
        copy.with(|i18n| i18n.borrow_mut().tr(id, args))
    };
    let model = state.model;
    let composing = state.composition_blocked();
    let reconnect_unavailable = state.connection.is_none();
    let reconnect = state.clone();
    let connection = state.connection.clone();
    let notifications = use_context::<crate::nsh::ui::notifications::Notifications>();
    let report_error = move |message| {
        if let Some(notifications) = notifications {
            notifications.publish_at(
                octarium_i18n::message::UiText::Verbatim(message),
                octarium_ui_theme::design::FeedbackLevel::Error,
            );
        }
    };
    let replies = stored(RefCell::new(Vec::<(
        crate::daemon::ProfileId,
        std::sync::mpsc::Receiver<Result<(), String>>,
    )>::new()));
    if connection.is_some() {
        set_interval(std::time::Duration::from_millis(100), move || {
            replies.with(|replies| {
                replies
                    .borrow_mut()
                    .retain(|(_, reply)| match reply.try_recv() {
                        Ok(Ok(())) | Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
                        Ok(Err(error)) => {
                            if error != crate::nsh::window::DAEMON_DISCONNECTED {
                                report_error(error);
                            }
                            false
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => true,
                    });
            });
        });
    }
    let hostname = move || {
        let selected = host_filter.get();
        model.with(|m| {
            let fallback = tr(MessageId::CoreUnavailable);
            if let Some(sel) = selected {
                return host_menu_entries(m, &fallback)
                    .into_iter()
                    .find(|entry| entry.key == sel.key)
                    .map(|entry| entry.name)
                    .unwrap_or(fallback);
            }
            if m.daemons.len() > 1 {
                tr(MessageId::NavigatorHostAll)
            } else {
                m.server_hostname.clone().unwrap_or(fallback)
            }
        })
    };
    let manage = use_context::<hosts::HostManager>();
    let open = signal(false);
    effect(move || {
        if composing.get() && open.get() {
            open.set(false);
        }
    });
    let host_trigger = button()
        .test_id("sidebar-host-trigger")
        .accessibility_label(move || Some(tr(MessageId::NavigatorHostMenuTitle).into()))
        .disabled(move || composing.get())
        .flex_row()
        .items_center()
        .w_full()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .h(px(presentation::TOOLBAR_HEIGHT))
        .px(px(8.0))
        .gap(px(5.0))
        .rounded(px(shape::CONTROL))
        .bg(style::neutral(style::surface::GLASS_FILL))
        .border(px(dimension::BORDER))
        .border_color(style::neutral(style::surface::GLASS_EDGE))
        .style_when(
            move || compact.get(),
            |s| {
                s.h(px(dimension::MOBILE_TOUCH))
                    .px(px(style::space::MD))
                    .bg(style::surface_fill(style::SurfaceRole::Card))
                    .border_color(style::surface_edge(style::SurfaceRole::Card))
            },
        )
        .hover(|s| s.bg(style::neutral(style::surface::ACTION_HOVER)))
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_none()
                .child(dynamic(move || {
                    let selected = host_filter.get();
                    let fallback = tr(MessageId::CoreUnavailable);
                    let dots: Vec<(usize, bool)> = model.with(|m| {
                        let entries = host_menu_entries(m, &fallback);
                        if let Some(sel) = selected {
                            entries
                                .into_iter()
                                .find(|e| e.key == sel.key)
                                .map(|e| vec![(e.idx, e.online)])
                                .unwrap_or_else(|| vec![(0, m.connected)])
                        } else {
                            entries
                                .into_iter()
                                .take(3)
                                .map(|e| (e.idx, e.online))
                                .collect()
                        }
                    });
                    view().flex_row().items_center().gap(px(2.0)).children({
                        let show_identity = dots.len() > 1;
                        dots.into_iter().map(move |(idx, online)| {
                            let tone = if show_identity {
                                style::host_dot_color(idx)
                            } else if online {
                                style::color(ColorRole::Success).into()
                            } else {
                                style::color(ColorRole::Muted).into()
                            };
                            view()
                                .flex_none()
                                .w(px(6.5))
                                .h(px(6.5))
                                .rounded_full()
                                .border(px(1.25))
                                .border_color(tone)
                                .style_when(move || online, move |s| s.bg(tone))
                        })
                    })
                })),
        )
        .child(
            text(hostname)
                .modern_type(typography::PROJECT)
                .text_color(style::color(ColorRole::Body))
                .truncate()
                .flex_1()
                .min_w(px(0.0)),
        )
        .child(
            style::icon("chevron-down")
                .flex_none()
                .w(px(11.0))
                .h(px(11.0))
                .text_color(style::color(ColorRole::Quiet)),
        );
    let host_menu_height = signal(None::<f32>);
    let host_menu = octarium_ui_theme::occlusion::menu()
        .open(move || Some(open.get()))
        .on_open_change(move |event: &nsh_base::MenuEvent| {
            if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                open.set(*next && !composing.get_untracked());
            }
        })
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| {
            octarium_ui_window::menu::fit_menu_popup_style(s, host_menu_height, 244.0, 340.0)
        })
        .trigger(host_trigger)
        .child(
            octarium_ui_window::menu::fit_menu_body(host_menu_height)
                .child(
                    octarium_ui_component::row::section_heading(move || {
                        tr(MessageId::NavigatorHostMenuTitle)
                    })
                    .h(auto())
                    .px(px(8.0))
                    .pt(px(7.0))
                    .pb(px(5.0)),
                )
                .child(dynamic(move || {
                    let fallback = tr(MessageId::CoreUnavailable);
                    let (host_count, total_ws) = model.with(|m| {
                        let entries = host_menu_entries(m, &fallback);
                        let total: usize = entries.iter().map(|e| e.workspaces).sum();
                        (entries.len(), total)
                    });
                    let subtitle = tr_args(
                        MessageId::NavigatorHostAllSummary,
                        &[(
                            "count",
                            octarium_i18n::message::UiValue::Text(host_count.to_string()),
                        )],
                    );
                    host_menu_row(
                        style::icon("server")
                            .w(px(dimension::MENU_ICON))
                            .h(px(dimension::MENU_ICON))
                            .text_color(style::color(ColorRole::Quiet)),
                        tr(MessageId::NavigatorHostAll),
                        subtitle,
                        total_ws,
                        move || host_filter.get().is_none(),
                    )
                    .on_select(move || host_filter.set(None))
                }))
                .child(each(
                    move || {
                        let fallback = tr(MessageId::CoreUnavailable);
                        model.with(|m| host_menu_entries(m, &fallback))
                    },
                    |entry| {
                        (
                            entry.idx,
                            entry.key.clone(),
                            entry.name.clone(),
                            entry.backend.clone(),
                            entry.local,
                            entry.online,
                            entry.connecting,
                            entry.verified,
                            entry.observation_unavailable,
                            entry.activity_stale,
                            entry.action,
                            entry.workspaces,
                        )
                    },
                    move |item, _| {
                        let entry = item.get_untracked();
                        let idx = entry.idx;
                        let key = entry.key.clone();
                        let select_key = entry.key.clone();
                        let online = entry.online;
                        let role_text = tr(if entry.local {
                            MessageId::NavigatorHostLocal
                        } else {
                            MessageId::NavigatorHostRemote
                        });
                        let status_text = tr(if entry.observation_unavailable {
                            MessageId::NavigatorHostObservationUnavailable
                        } else if online {
                            MessageId::NavigatorHostOnline
                        } else if entry.connecting {
                            MessageId::NavigatorHostConnecting
                        } else if entry.action.is_none()
                            && !entry.local
                            && entry.key != crate::nsh::window::model::ATTACHED_DAEMON_ROW
                            && !entry.verified
                        {
                            MessageId::NavigatorHostUnsupported
                        } else if entry.verified {
                            MessageId::NavigatorHostVerified
                        } else if entry.action.is_some() {
                            MessageId::NavigatorHostSaved
                        } else {
                            MessageId::NavigatorHostOffline
                        });
                        let subtitle = if entry.activity_stale {
                            let stale = tr(MessageId::NavigatorHostActivityStale);
                            format!("{role_text} · {status_text} · {stale}")
                        } else {
                            format!("{role_text} · {status_text}")
                        };
                        let dot =
                            octarium_ui_component::badge::host_dot(move || idx, move || online);
                        let filter = host_menu_row(
                            dot,
                            entry.name.clone(),
                            subtitle,
                            entry.workspaces,
                            move || host_filter.get().as_ref().is_some_and(|s| s.key == key),
                        )
                        .on_select(move || {
                            let current = model.with_untracked(|m| {
                                host_menu_entries(m, "")
                                    .into_iter()
                                    .find(|host| host.key == select_key)
                            });
                            if let Some(current) = current {
                                host_filter.set(Some(binding::HostSelection {
                                    key: current.key,
                                    backend: current.backend,
                                }));
                            }
                        });
                        let mut group = view().flex_col().child(filter);
                        if let (Some(action), Some(connection)) = (entry.action, connection.clone())
                        {
                            let (icon, label) = match action {
                                HostAction::Connect => ("link", MessageId::NavigatorHostConnect),
                                HostAction::Disconnect => {
                                    ("close", MessageId::NavigatorHostDisconnect)
                                }
                                HostAction::Retry => ("refresh-cw", MessageId::NavigatorHostRetry),
                            };
                            let label = tr_args(label, &[("host", UiValue::Text(entry.name))]);
                            group = group.child(
                                octarium_ui_window::menu::action(icon, label)
                                    .disabled(move || composing.get())
                                    .on_select(move || {
                                        if composing.get() {
                                            return;
                                        }
                                        let id = model.with_untracked(|m| {
                                            let row = m
                                                .daemons
                                                .iter()
                                                .find(|row| row.key == entry.key)?;
                                            (profile_action(row) == Some(action))
                                                .then(|| row.id.clone())
                                                .flatten()
                                        });
                                        let Some(id) = id else { return };
                                        if action == HostAction::Disconnect {
                                            if let Err(error) = connection.disconnect_daemon(id) {
                                                report_error(error);
                                            }
                                            return;
                                        }
                                        replies.with(|replies| {
                                            let mut replies = replies.borrow_mut();
                                            if !replies.iter().any(|(pending, _)| pending == &id) {
                                                match connection.connect_daemon(id.clone()) {
                                                    Ok(reply) => replies.push((id, reply)),
                                                    Err(error) => report_error(error),
                                                }
                                            }
                                        });
                                    }),
                            );
                        }
                        group
                    },
                ))
                .child(octarium_ui_window::menu::separator())
                .child(dynamic(move || {
                    octarium_ui_window::menu::action(
                        "settings-2",
                        tr(MessageId::NavigatorHostManage),
                    )
                    .disabled(move || composing.get() || manage.is_none())
                    .on_select(move || {
                        if !composing.get_untracked()
                            && let Some(manage) = manage
                        {
                            manage.open();
                        }
                    })
                })),
        );
    view()
        .flex_row()
        .items_center()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .gap(px(4.0))
        .w_full()
        .text_color(style::color(ColorRole::Muted))
        .child(view().flex_1().min_w(px(0.0)).child(host_menu))
        .child(
            view()
                .flex_none()
                .tooltip(presentation::hint(move || tr(MessageId::ShellReconnect)))
                .child(octarium_ui_component::button::with_availability(
                    presentation::toolbar_icon("refresh-cw")
                        .style_when(
                            move || compact.get(),
                            |s| s.size(px(dimension::MOBILE_TOUCH)),
                        )
                        .accessibility_label(move || Some(tr(MessageId::ShellReconnect).into()))
                        .disabled(move || reconnect_unavailable || composing.get())
                        .on_press(move || reconnect.reconnect()),
                    computed(move || reconnect_unavailable),
                )),
        )
}

fn directory_empty(compact: bool, icon: &str, title: String, detail: String) -> AnyElement {
    let body = octarium_ui_component::surface::empty_state(
        icon,
        move || title.clone(),
        move || detail.clone(),
    );
    if !compact {
        return body.into_element();
    }
    view()
        .flex_1()
        .min_h(px(0.0))
        .flex_col()
        .justify_center()
        .px(px(style::space::LG))
        .child(
            octarium_ui_component::surface::item_card()
                .w_full()
                .p(px(style::space::XL))
                .bg(style::surface_fill(style::SurfaceRole::Card))
                .border_color(style::surface_edge(style::SurfaceRole::Card))
                .child(body),
        )
        .into_element()
}

/// The sidebar footer keeps connection facts and the equal-width archive/settings actions.
fn footer_action(icon: &str) -> nsh_base::ButtonElement {
    style::sidebar_footer_button(icon).w_full().flex_none()
}

fn footer(
    state: ViewState,
    compact: Memo<bool>,
    settings_open: Signal<bool>,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let tr = move |id: MessageId| copy.with(|i18n| i18n.borrow_mut().tr(id, &[]));
    let composing = state.composition_blocked();
    let settings_button = view()
        .flex_1()
        .min_w(px(0.0))
        .tooltip(presentation::hint(move || tr(MessageId::SettingsTitle)))
        .child(
            footer_action("settings-2")
                .style_when(
                    move || compact.get(),
                    |s| s.min_h(px(dimension::MOBILE_TOUCH)),
                )
                .disabled_style(|s| s.opacity(1.0))
                .accessibility_label(move || Some(tr(MessageId::SettingsTitle).into()))
                .disabled(move || composing.get())
                .on_press(move || {
                    if !composing.get() {
                        settings_open.set(true);
                    }
                })
                .child(text(move || tr(MessageId::SettingsTitle)).truncate()),
        )
        .into_element();
    let archive_manager = archive::manager(state, settings_button, copy);
    view()
        .flex_col()
        .flex_none()
        .child(updates::banner(copy))
        .child(
            view()
                .flex_col()
                .flex_none()
                .border_t(px(dimension::BORDER))
                .border_color(style::surface_border())
                .child(
                    view()
                        .flex_col()
                        .flex_none()
                        .gap(px(dimension::SIDEBAR_FOOTER_INSET_Y))
                        .px(px(dimension::SIDEBAR_FOOTER_INSET_X))
                        .py(px(dimension::SIDEBAR_FOOTER_INSET_Y))
                        .style_when(
                            move || compact.get(),
                            |s| s.px(px(style::space::LG)).py(px(style::space::SM)),
                        )
                        .child(archive_manager),
                ),
        )
}

fn label(row: &Row, copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>) -> String {
    if let Some(diagnostic) = row.diagnostic {
        return format!("{} — {diagnostic}", row.title);
    }
    let id = match row.target {
        Target::Project(_) if row.expanded => MessageId::ShellCollapseProject,
        Target::Project(_) => MessageId::ShellExpandProject,
        Target::Workspace(_, _) => MessageId::ShellSelectWorkspace,
        Target::NewWorkspace(_) => {
            return copy.with(|i18n| {
                let action = i18n.borrow_mut().tr(MessageId::WorkspaceDraftOpen, &[]);
                format!("{action} — {}", row.title)
            });
        }
    };
    copy.with(|i18n| {
        i18n.borrow_mut()
            .tr(id, &[("title", UiValue::Text(row.title.clone()))])
    })
}
