//! Workspace sidebar container: hosts filter, mode switcher, project/activity rows,
//! drag-to-reorder targets, footer actions, and resize edge grip.

pub(in crate::nsh) mod footer;
pub(in crate::nsh) mod menu;
pub(in crate::nsh) mod model;
pub(in crate::nsh) mod reorder;
pub(in crate::nsh) mod resize;
pub(in crate::nsh) mod rows;
pub(in crate::nsh) mod search;
pub(in crate::nsh) mod updates;

use std::{cell::RefCell, rc::Rc};

use nsh_base::button;
use nsh_core::{AccessibilityState, prelude::*};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::button::toolbar_icon_button;
use octarium_ui_kit::{
    occlusion::region,
    style::{
        self, ColorRole, ModernStyled, SurfaceRole, dimension, motion, shape, space, typography,
        weight,
    },
};

use self::{
    footer::{footer, view_switcher},
    menu::{row_action_menu, row_has_actions, row_menu},
    model::{Mode, Row, RowFacts, SidebarProjection, Target},
    resize::{resize_edge_grip, sessions_resize_grip},
    rows::{directory_empty, row_content, row_label, section_heading},
};
use crate::nsh::{
    app::Locale,
    projects::{naming, registration as projects},
    shell::ShellState,
};

pub(super) fn tr(copy: Locale, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}

pub(in crate::nsh) fn navigation(state: ShellState, copy: Locale, nav_width: Memo<f32>) -> View {
    let model = state.link.model;
    let compact = state.compact;
    let sidebar_mode = state.sidebar_mode;
    let floating = state.sidebar_overlay;
    let navigation = state.navigation;
    let overlay = state.overlay;
    let visible = computed(move || {
        if floating.get() {
            overlay.get()
        } else {
            navigation.get()
        }
    });

    let page_check = state.clone();
    let active_page = computed(move || {
        page_check.read(|s| {
            s.main_page()
                .filter(|k| k.resource.kind == octarium_ui_settings::surface::SETTINGS_KIND)
                .cloned()
        })
    });

    let mode = signal(Mode::Projects);
    let nav_naming = use_context::<naming::NamingState>().expect("naming state");
    let host_filter = state.host_filter;

    let projection = Rc::new(RefCell::new(SidebarProjection::default()));
    let disclosure_revision = signal(0_u64);
    let search_query = state.sidebar_search;
    let searching = computed(move || !search_query.get().trim().is_empty());
    effect(move || {
        if floating.get() && !visible.get() && !search_query.get_untracked().is_empty() {
            search_query.set(String::new());
        }
    });
    let targets = reorder::Targets::default();
    let cleanup_targets = targets.clone();
    cleanup(move || cleanup_targets.cancel());

    let provider_sections = state.sidebar_sections();
    let has_provider_sections = !provider_sections.is_empty();
    let sessions_user_height = state.sessions_user_height;
    let projects_available_height = signal(0.0_f32);
    let sessions_max_height = computed(move || {
        let available = projects_available_height.get();
        if available > 0.0 {
            (available - dimension::SIDEBAR_PROJECTS_MIN_HEIGHT).clamp(
                dimension::SIDEBAR_SESSIONS_MIN_HEIGHT,
                dimension::SIDEBAR_SESSIONS_MAX_HEIGHT,
            )
        } else {
            dimension::SIDEBAR_SESSIONS_MAX_HEIGHT
        }
    });
    let sessions_height = computed(move || {
        let max = sessions_max_height.get();
        sessions_user_height
            .get()
            .unwrap_or(dimension::SIDEBAR_SESSIONS_DEFAULT_HEIGHT)
            .clamp(dimension::SIDEBAR_SESSIONS_MIN_HEIGHT, max)
    });
    let search_state = state.clone();
    let search_proj = projection.clone();
    let on_pick_project: Rc<
        dyn Fn(Option<octarium_api::BackendId>, octarium_domain::workspace::ProjectId),
    > = Rc::new(move |backend, id| {
        let mut proj = search_proj.borrow_mut();
        proj.expand(backend.as_ref(), &id);
        disclosure_revision.update(|rev| *rev += 1);
    });

    let row_state = state.clone();
    let rows_proj = projection.clone();
    let rows = computed(move || {
        disclosure_revision.get();
        let selection = host_filter.get();
        let vcs_state = row_state.vcs();
        let vcs_summaries = vcs_state.map(|vcs| vcs.summaries());
        let workspace_statuses = row_state.workspace_statuses();
        model.with(|m| {
            let vcs_observed = vcs_state.and_then(|vcs| {
                vcs.observed_summary(
                    m.connected,
                    m.request,
                    m.registry_request,
                    m.selected.as_ref(),
                    m.registry_service.as_ref(),
                )
            });
            rows_proj.borrow_mut().rows(
                m,
                RowFacts {
                    vcs_summaries,
                    vcs_observed,
                    workspace_statuses,
                },
                mode.get(),
                row_state.presentation(),
                selection.as_deref(),
            )
        })
    });

    let reconcile_targets = targets.clone();
    let reconcile_state = state.clone();
    effect(move || {
        let current_mode = mode.get();
        let current_rows = rows.get();
        let blocked = reconcile_state.blocked() || !visible.get();
        reconcile_targets.reconcile_active_drag(
            &reconcile_state,
            current_mode,
            &current_rows,
            blocked,
        );
    });

    let empty = computed(move || rows.get().is_empty());
    let has_projects = computed(move || {
        let filter = host_filter.get();
        model.with(|m| {
            let has_in =
                |projects: &[octarium_ui_workspace::snapshot::ProjectRow],
                 workspaces: &[octarium_ui_workspace::snapshot::WorkspaceRow]| {
                    projects.iter().any(|p| !p.archived) || !workspaces.is_empty()
                };
            if m.daemons.is_empty() {
                return has_in(&m.projects, &m.workspaces);
            }
            let secondary_active = m.registry_service.is_some()
                && m.daemons
                    .iter()
                    .any(|d| !d.primary && d.service == m.registry_service);
            if let Some(key) = filter.as_deref() {
                let Some(daemon) = m.daemons.iter().find(|d| d.key == key) else {
                    return false;
                };
                if daemon.primary
                    && !secondary_active
                    && daemon.projects.is_empty()
                    && daemon.workspaces.is_empty()
                {
                    has_in(&m.projects, &m.workspaces)
                } else {
                    has_in(&daemon.projects, &daemon.workspaces)
                }
            } else {
                let primary_daemon = m.daemons.iter().find(|d| d.primary);
                let primary_has = match primary_daemon {
                    Some(daemon)
                        if !secondary_active
                            && daemon.projects.is_empty()
                            && daemon.workspaces.is_empty() =>
                    {
                        has_in(&m.projects, &m.workspaces)
                    }
                    Some(daemon) => has_in(&daemon.projects, &daemon.workspaces),
                    None if !secondary_active => has_in(&m.projects, &m.workspaces),
                    None => false,
                };
                primary_has
                    || m.daemons
                        .iter()
                        .any(|d| !d.primary && has_in(&d.projects, &d.workspaces))
            }
        })
    });
    let connected = computed(move || {
        let filter = host_filter.get();
        model.with(|m| {
            if m.daemons.is_empty() {
                return m.connected;
            }
            if let Some(key) = filter.as_deref() {
                m.daemons.iter().any(|d| d.key == key && d.connected)
            } else {
                m.connected || m.daemons.iter().any(|d| d.connected)
            }
        })
    });
    let registry_read = computed(move || {
        let filter = host_filter.get();
        model.with(|m| {
            if m.daemons.is_empty() {
                return m.connected && m.registry_request == Some(m.request);
            }
            if let Some(key) = filter.as_deref() {
                m.daemons.iter().any(|d| {
                    d.key == key
                        && d.connected
                        && (d.service.is_some()
                            || !d.projects.is_empty()
                            || !d.workspaces.is_empty()
                            || (d.primary && m.registry_request == Some(m.request)))
                })
            } else {
                (m.connected && m.registry_request == Some(m.request))
                    || m.daemons.iter().any(|d| {
                        d.connected
                            && (d.service.is_some()
                                || !d.projects.is_empty()
                                || !d.workspaces.is_empty())
                    })
            }
        })
    });

    let page_mount = state.clone();
    let inset = move || {
        px(if compact.get() {
            space::LG
        } else {
            dimension::PROJECT_LIST_INSET_X
        })
    };

    view()
        .test_id("workspace-navigation")
        .element_ref(&region(move || floating.get() && visible.get()))
        .relative()
        .flex_col()
        .flex_none()
        .w(move || {
            px(if visible.get() || floating.get() {
                nav_width.get()
            } else {
                0.0
            })
        })
        .h_full()
        .min_h(px(0.0))
        .overflow_hidden()
        .style_when(
            move || {
                if floating.get() {
                    !overlay.get()
                } else {
                    !navigation.get()
                }
            },
            |s| s.hidden(),
        )
        .style_when(
            move || {
                sidebar_mode.get() == crate::nsh::shell::SidebarPresentation::Overlay
            },
            |s| {
                s.absolute()
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .left(px(0.0))
                    .z_index(6)
                    .rounded_r(px(shape::PANE))
                    .bg(style::surface_fill(SurfaceRole::Popover))
                    .border_r(px(dimension::BORDER))
                    .border_color(style::surface_edge(SurfaceRole::Popover))
                    .shadow(style::popover_shadows())
            },
        )
        .style_when(
            move || {
                sidebar_mode.get() == crate::nsh::shell::SidebarPresentation::Overlay
                    && dark()
            },
            |s| s.shadow(style::popover_shadows_for(true)),
        )
        .style_when(
            move || {
                sidebar_mode.get() == crate::nsh::shell::SidebarPresentation::FullScreen
            },
            |s| {
                s.absolute()
                    .inset_0()
                    .z_index(6)
                    .bg(style::surface_fill(SurfaceRole::Shell))
            },
        )
        .child(when(
            move || active_page.get().is_some(),
            move || {
                page_mount.read(|s| {
                    s.main_page()
                        .and_then(|key| s.instance(key))
                        .and_then(|panel| {
                            panel
                                .instance
                                .mount_navigation(Rc::new(move || overlay.set(false)))
                        })
                        .unwrap_or_else(|| view().into_element())
                })
            },
        ))
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .style_when(move || active_page.get().is_some(), |s| s.hidden())
                .child(when(
                    move || {
                        sidebar_mode.get() == crate::nsh::shell::SidebarPresentation::FullScreen
                            && active_page.get().is_none()
                    },
                    {
                        let host_state = state.clone();
                        move || {
                            view()
                                .test_id("mobile-sidebar-host-row")
                                .flex_row()
                                .flex_none()
                                .items_center()
                                .h(px(dimension::MOBILE_PROJECT_ROW))
                                .px(inset)
                                .modern_type(typography::MOBILE_HOST)
                                .font_weight(weight::BRAND)
                                .child(crate::nsh::hosts::host_menu_pill(
                                    host_state.clone(),
                                    host_filter,
                                    copy,
                                ))
                        }
                    },
                ))
                .child(
                    view()
                        .flex_none()
                        .pt(px(4.0))
                        .px(inset)
                        .pb(px(dimension::DETAIL_GAP))
                        .style_when(move || compact.get(), |s| s.pt(px(space::XS)))
                        .child(when(
                            move || visible.get() && active_page.get().is_none(),
                            {
                                let search_state = search_state.clone();
                                move || search::search_bar(search_query, search_state.clone(), copy)
                            },
                        )),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(dimension::DETAIL_GAP))
                        .px(inset)
                        .pb(px(dimension::DETAIL_GAP))
                        .style_when(move || searching.get(), |s| s.hidden())
                        .style_when(move || compact.get(), |s| s.pb(px(space::MD)))
                        .child(view_switcher(mode, compact, copy))
                        .child(view().flex_1().min_w(px(0.0)))
                        .child(projects::add_project_button(
                            state.clone(),
                            host_filter.read_only(),
                            copy,
                            Rc::new(move || mode.set(Mode::Projects)),
                        )),
                )
                .child(
                    view()
                        .relative()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .on_layout(move |bounds: &Bounds<Points>| {
                            let height = bounds.size.height.0;
                            if height.is_finite() && height > 0.0 {
                                projects_available_height.set(height);
                            }
                        })
                        .child(when(
                    move || !searching.get() && empty.get(),
                    move || {
                        dynamic(move || {
                            if connected.get() && !registry_read.get() {
                                view().flex_1().into_element()
                            } else if connected.get() && has_projects.get() {
                                directory_empty(
                                    compact.get(),
                                    "list",
                                    tr(copy, MessageId::NavigatorNoWorkspaces),
                                    String::new(),
                                )
                            } else if connected.get() {
                                directory_empty(
                                    compact.get(),
                                    "folder",
                                    tr(copy, MessageId::NavigatorNoProjects),
                                    tr(copy, MessageId::NavigatorEmptyProjects),
                                )
                            } else {
                                let phase = model.with(|m| {
                                    octarium_ui_workspace::hosts::selected_link_phase(m)
                                });
                                let (icon, heading, detail) = match phase {
                                    octarium_ui_workspace::hosts::HostConnectionPhase::Reconnecting => (
                                        "refresh-cw",
                                        tr(copy, MessageId::ShellReconnecting),
                                        String::new(),
                                    ),
                                    octarium_ui_workspace::hosts::HostConnectionPhase::Connecting => (
                                        "loader",
                                        tr(copy, MessageId::NavigatorHostConnecting),
                                        String::new(),
                                    ),
                                    _ => (
                                        "triangle-alert",
                                        tr(copy, MessageId::ShellNotConnected),
                                        tr(copy, MessageId::NavigatorNotConnectedHint),
                                    ),
                                };
                                directory_empty(compact.get(), icon, heading, detail)
                            }
                        })
                    },
                ))
                .child(
                    style::quiet_scroll()
                        .flex_1()
                        .min_h(px(0.0))
                        .px(inset)
                        .style_when(move || !searching.get() && empty.get(), |s| s.hidden())
                        .child(when(
                            move || searching.get(),
                            {
                                let results_state = state.clone();
                                let on_pick_project = on_pick_project.clone();
                                move || {
                                    search::search_results(
                                        search_query,
                                        rows,
                                        results_state.clone(),
                                        copy,
                                        on_pick_project.clone(),
                                    )
                                }
                            },
                        ))
                        .child(
                            view()
                                .flex_col()
                                .w_full()
                                .style_when(move || searching.get(), |s| s.hidden())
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
                            {
                                let each_state = state.clone();
                                move |row: ReadSignal<Row>, index| {
                                    let captured = row.get_untracked();
                                    let add_ws = if matches!(captured.target, Target::Project(_)) {
                                        let backend =
                                            captured.service.as_ref().map(|s| s.backend.clone());
                                        if let Target::Project(project_id) = &captured.target {
                                            Some(
                                                projects::create(
                                                    each_state.clone(),
                                                    copy,
                                                    backend,
                                                    project_id.clone(),
                                                )
                                                .into_element(),
                                            )
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    };
                                    let is_project = matches!(captured.target, Target::Project(_));
                                    let select = each_state.clone();
                                    let guarded = each_state.clone();
                                    let proj_toggle = projection.clone();
                                    let trigger = element_ref();
                                    let row_el = element_ref();
                                    targets.register_row(row, row_el);

                                    let offset_targets = targets.clone();
                                    let offset_y =
                                        computed(move || offset_targets.row_offset_y(row));
                                    let anim_targets = targets.clone();
                                    let animate_transform =
                                        computed(move || anim_targets.animate_transform(row));
                                    let dragged_targets = targets.clone();
                                    let is_dragged =
                                        computed(move || dragged_targets.is_dragged(row));
                                    let handle_targets = targets.clone();
                                    let is_drag_handle =
                                        computed(move || handle_targets.is_drag_handle(row));
                                    let hovered = signal(false);

                                    let action_open = signal(false);
                                    let menu_state = each_state.clone();
                                let has_options = computed(move || {
                                    row.with(|row| row_has_actions(&menu_state, nav_naming, row))
                                });
                                let show_options = computed(move || {
                                    has_options.get()
                                        && !is_dragged.get()
                                        && (compact.get()
                                            || hovered.get()
                                            || action_open.get())
                                });

                                let row_button = button()
                                    .element_ref(&trigger)
                                    .w_full()
                                    .min_w(px(0.0))
                                    .min_h(px(if is_project {
                                        dimension::PROJECT_ROW_MIN
                                    } else {
                                        dimension::WORKSPACE_ROW_MIN
                                    }))
                                    .style_when(
                                        move || compact.get(),
                                        |s| {
                                            s.min_h(px(if is_project {
                                                dimension::MOBILE_PROJECT_ROW
                                            } else {
                                                dimension::MOBILE_WORKSPACE_ROW
                                            }))
                                        },
                                    )
                                    .style_when(move || is_project, |s| s.justify_center())
                                    .flex_col()
                                    .items_start()
                                    .gap(px(3.0))
                                    .py(px(dimension::SIDEBAR_ROW_INSET_Y))
                                    .pr(move || {
                                        px(dimension::SIDEBAR_ROW_INSET_X
                                            + if show_options.get() {
                                                dimension::SIDEBAR_ROW_ACTION + 4.0
                                            } else {
                                                0.0
                                            })
                                    })
                                    .pl(px(if is_project {
                                        dimension::SIDEBAR_ROW_INSET_X
                                    } else {
                                        dimension::WORKSPACE_INDENT
                                    }))
                                    .adaptive_rounded(shape::WORKSPACE_ROW, shape::MOBILE_ROW)
                                    .border(px(dimension::BORDER))
                                    .border_color(AdaptiveColor::TRANSPARENT)
                                    .modern_type(if is_project {
                                        typography::PROJECT_TITLE
                                    } else {
                                        typography::WORKSPACE
                                    })
                                    .text_color(style::color(if is_project {
                                        ColorRole::SidebarGroup
                                    } else {
                                        ColorRole::Body
                                    }))
                                    .hover(|s| {
                                        s.bg(style::wash_surface())
                                            .text_color(style::color(ColorRole::Text))
                                            .selected(|s| {
                                                s.bg(style::color(ColorRole::SelectedRow))
                                                    .border_color(style::line_border())
                                                    .text_color(style::color(ColorRole::Text))
                                            })
                                    })
                                    .active(|s| s.bg(style::line_border()))
                                    .style_when(
                                        move || !reduce_motion() && !is_dragged.get(),
                                        |s| {
                                            s.transition()
                                                .duration(motion::FEEDBACK_MS)
                                                .ease_bezier(0.22, 1.0, 0.36, 1.0)
                                        },
                                    )
                                    .active(move |a| {
                                        a.scale(move || {
                                            if !reduce_motion() && !is_dragged.get() {
                                                motion::ROW_PRESS_SCALE
                                            } else {
                                                1.0_f32
                                            }
                                        })
                                    })
                                    .disabled_style(|s| s.opacity(1.0))
                                    .selected(move || row.get().selected)
                                    .selected_style(|s| {
                                        s.bg(style::color(ColorRole::SelectedRow))
                                            .border_color(style::line_border())
                                            .text_color(style::color(ColorRole::Text))
                                            .font_weight(weight::SELECTED_ROW)
                                    })
                                    .style_when(
                                        move || row.get().selected,
                                        |s| s.shadow(style::selected_row_shadows()),
                                    )
                                    .style_when(
                                        move || row.get().selected && dark(),
                                        |s| s.shadow(style::selected_row_shadows_for(true)),
                                    )
                                    .accessibility_label(move || {
                                        Some(row_label(&row.get(), copy).into())
                                    })
                                    .disabled(move || {
                                        let current = row.get();
                                        if current.diagnostic.is_some() || guarded.blocked() {
                                            return true;
                                        }
                                        let row_connected = model.with(|m| {
                                            if m.daemons.is_empty() {
                                                return m.connected;
                                            }
                                            if matches!(current.target, Target::Project(_)) {
                                                return m.connected
                                                    || m.daemons.iter().any(|d| d.connected);
                                            }
                                            let backend = current
                                                .service
                                                .as_ref()
                                                .map(|s| &s.backend)
                                                .or(match &current.target {
                                                    Target::Workspace(_, key) => Some(&key.backend),
                                                    Target::Project(_) => None,
                                                });
                                            if let Some(backend) = backend
                                                && let Some(daemon) = m.daemons.iter().find(|d| {
                                                    d.service
                                                        .as_ref()
                                                        .is_some_and(|s| &s.backend == backend)
                                                        || d.verified_backend.as_ref()
                                                            == Some(backend)
                                                })
                                            {
                                                daemon.connected
                                            } else {
                                                m.connected
                                            }
                                        });
                                        !row_connected
                                    })
                                    .on_press(move || {
                                        if select.blocked() {
                                            return;
                                        }
                                        match &captured.target {
                                            Target::Project(id) => {
                                                style::animate_disclosure();
                                                proj_toggle.borrow_mut().toggle(
                                                    captured.service.as_ref().map(|s| &s.backend),
                                                    id,
                                                );
                                                disclosure_revision.update(|rev| *rev += 1);
                                            }
                                            Target::Workspace(_, key) => {
                                                select.select_workspace(key.clone());
                                            }
                                        }
                                    })
                                    .child(row_content(row, is_project, copy).into_element())
                                    .child(when(
                                        move || row.get().diagnostic.is_some(),
                                        move || {
                                            text(move || {
                                                row.get().diagnostic.unwrap_or_default()
                                            })
                                            .modern_secondary()
                                        },
                                    ))
                                    .style_when(
                                        move || is_drag_handle.get(),
                                        |s| {
                                            s.bg(style::raised_surface())
                                                .border_color(style::neutral(
                                                    style::surface::ACTION_EDGE,
                                                ))
                                                .text_color(style::color(ColorRole::Text))
                                                .shadow_md()
                                        },
                                    );

                                let trigger_cx = reorder::TriggerContext {
                                    state: each_state.clone(),
                                    row,
                                    mode,
                                    rows,
                                    changed: disclosure_revision,
                                    visible,
                                    compact,
                                };
                                let handle_cx = trigger_cx.clone();
                                let handle_targets = targets.clone();
                                let reorder_state = each_state.clone();
                                let can_reorder = computed(move || {
                                    compact.get()
                                        && mode.get() == Mode::Projects
                                        && reorder::can_reorder(
                                            &reorder_state,
                                            &row.get(),
                                            mode.get(),
                                            &rows.get(),
                                        )
                                });
                                let row_button = targets.trigger(trigger_cx, row_button);
                                let row_button = row_menu(
                                    each_state.clone(),
                                    row,
                                    trigger,
                                    row_button,
                                    copy,
                                );

                                let action_trigger = element_ref();
                                let action_menu = row_action_menu(
                                    each_state.clone(),
                                    row,
                                    action_trigger,
                                    toolbar_icon_button("ellipsis", dimension::SIDEBAR_ROW_ACTION)
                                        .element_ref(&action_trigger)
                                        .accessibility_label(move || {
                                            Some(
                                                tr(
                                                    copy,
                                                    if is_project {
                                                        MessageId::NavigatorProjectOptions
                                                    } else {
                                                        MessageId::NavigatorWorkspaceOptions
                                                    },
                                                )
                                                .into(),
                                            )
                                        }),
                                    copy,
                                    action_open,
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
                                    .style_when(
                                        move || is_dragged.get(),
                                        |s| s.cursor(Cursor::Grabbing),
                                    )
                                    .style_when(
                                        move || is_project && index.get() > 0,
                                        |s| s.pt(px(dimension::SIDEBAR_GROUP_GAP)),
                                    )
                                    .accessibility_state(move || AccessibilityState {
                                        expanded: is_project.then(|| row.get().expanded),
                                        ..AccessibilityState::default()
                                    })
                                    .child(when(
                                        move || row.with(|row| row.section_start),
                                        move || section_heading(row, copy),
                                    ))
                                    .child(
                                        view()
                                            .relative()
                                            .w_full()
                                            .flex_row()
                                            .items_center()
                                            .child(view().relative().flex_1().min_w(px(0.0)).on_mouse_enter(
                                                move |_: &MouseEvent| hovered.set(true),
                                            )
                                            .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
                                            .child(row_button)
                                            .child(
                                                view()
                                                    .absolute()
                                                    .top(px(0.0))
                                                    .bottom(px(0.0))
                                                    .right(px(if is_project {
                                                        dimension::SIDEBAR_ROW_INSET_X
                                                    } else {
                                                        2.0
                                                    }))
                                                    .items_center()
                                                    .justify_center()
                                                    .style_when(
                                                        move || !has_options.get() || is_dragged.get(),
                                                        |s| s.hidden(),
                                                    )
                                                    .style_when(
                                                        move || !show_options.get(),
                                                        |s| {
                                                            s.opacity(0.0)
                                                                .pointer_events(PointerEvents::None)
                                                        },
                                                    )
                                                    .focus_within(|s| s.opacity(1.0))
                                                    .child(action_menu),
                                            ))
                                            .children(add_ws)
                                            .child(when(
                                                move || can_reorder.get(),
                                                {
                                                    let handle_targets = handle_targets.clone();
                                                    let handle_cx = handle_cx.clone();
                                                    move || {
                                                        handle_targets.handle(
                                                            handle_cx.clone(),
                                                            view()
                                                                .test_id("sidebar-drag-handle")
                                                                .flex_none()
                                                                .w(px(32.0))
                                                                .h(px(dimension::MOBILE_TOUCH))
                                                                .items_center()
                                                                .justify_center()
                                                                .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
                                                                .hit_slop(nsh_core::EdgeInsets {
                                                                    top: px(0.0),
                                                                    right: px(6.0),
                                                                    bottom: px(0.0),
                                                                    left: px(6.0),
                                                                })
                                                                .optional_label(move || {
                                                                    Some(
                                                                        tr(
                                                                            copy,
                                                                            if is_project {
                                                                                MessageId::NavigatorReorderProject
                                                                            } else {
                                                                                MessageId::NavigatorReorderWorkspace
                                                                            },
                                                                        )
                                                                        .into(),
                                                                    )
                                                                })
                                                                .text_color(style::color(
                                                                    ColorRole::Muted,
                                                                ))
                                                                .style_when(
                                                                    move || is_drag_handle.get(),
                                                                    |s| {
                                                                        s.text_color(style::color(
                                                                            ColorRole::Text,
                                                                        ))
                                                                    },
                                                                )
                                                                .child(
                                                                    style::icon("grip-vertical")
                                                                        .size(px(14.0))
                                                                        .accessibility_elements_hidden(
                                                                            true,
                                                                        ),
                                                                ),
                                                        )
                                                    }
                                                },
                                            )),
                                    )
                                }
                            },
                        ))
                        ),
                )
                .child(
                    view()
                        .relative()
                        .flex_col()
                        .flex_none()
                        .w_full()
                        .min_w(px(0.0))
                        .h(move || px(sessions_height.get()))
                        .mt(px(space::SM))
                        .style_when(
                            move || {
                                compact.get()
                                    || !has_provider_sections
                                    || model.with(|m| m.selected.is_none())
                            },
                            |s| s.hidden(),
                        )
                        .child(style::divider())
                        .child(when(
                            move || {
                                sidebar_mode.get()
                                    != crate::nsh::shell::SidebarPresentation::FullScreen
                            },
                            {
                                let grip_state = state.clone();
                                move || {
                                    sessions_resize_grip(
                                        grip_state.clone(),
                                        sessions_height,
                                        sessions_max_height,
                                        copy,
                                    )
                                }
                            },
                        ))
                        .child(
                            style::quiet_scroll()
                                .flex_1()
                                .min_h(px(0.0))
                                .pt(px(space::XS))
                                .px(inset)
                                .pb(px(space::XS))
                                .child(
                                    view()
                                        .flex_col()
                                        .w_full()
                                        .min_w(px(0.0))
                                        .children(provider_sections),
                                ),
                        ),
                )
                )
                .child(updates::banner(copy))
                .child(footer(state.clone(), copy)),
        )
        .child(resize_edge_grip(state, floating, visible, nav_width, copy))
}
