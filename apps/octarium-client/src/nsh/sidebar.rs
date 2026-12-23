//! Workspace sidebar container: hosts filter, mode switcher, project/activity rows,
//! drag-to-reorder targets, footer actions, and resize edge grip.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use octarium_api::BackendId;
use octarium_domain::workspace::ProjectId;
use octarium_ui_settings::surface::SETTINGS_KIND;
use octarium_ui_workspace::{
    hosts::HostConnectionPhase,
    snapshot::{ProjectRow, WorkspaceRow},
};

use crate::nsh::{
    app::Locale,
    projects::{naming, registration},
    shell::{ShellState, SidebarPresentation},
};
pub(in crate::nsh) mod footer;
pub(in crate::nsh) mod menu;
pub(in crate::nsh) mod model;
pub(in crate::nsh) mod reorder;
pub(in crate::nsh) mod resize;
pub(in crate::nsh) mod rows;
pub(in crate::nsh) mod search;
pub(in crate::nsh) mod updates;

use nsh_base::button;
use nsh_core::{AccessibilityState, prelude::*};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    button::toolbar_icon_button,
    occlusion::region,
    style::{
        self, ColorRole, ModernStyled, SurfaceRole, dimension, motion, shape, space, typography,
        weight,
    },
};

use self::{
    footer::{footer, view_switcher},
    menu::{row_action_menu, row_has_actions, row_menu},
    model::{NavigatorMode, NavigatorTarget, Row, RowFacts, SidebarProjection},
    resize::{resize_edge_grip, sessions_resize_grip},
    rows::{directory_empty, row_content, row_label, section_heading},
};

pub(super) fn tr(copy: Locale, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::nsh) struct FullScreenSidebarScrim {
    pub mounted: bool,
    pub opacity: f32,
    pub entering: bool,
}

impl Default for FullScreenSidebarScrim {
    fn default() -> Self {
        Self {
            mounted: false,
            opacity: 0.0,
            entering: true,
        }
    }
}

pub(in crate::nsh) fn navigation(
    state: ShellState,
    copy: Locale,
    nav_width: Memo<f32>,
    fs_scrim: Signal<FullScreenSidebarScrim>,
) -> View {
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
    let fs_mounted = signal(false);
    let fs_closing = signal(false);
    let fs_animating = signal(false);
    let fs_offset_x = signal(0.0_f32);
    let fs_drag_x = signal(0.0_f32);
    let fs_dragging = signal(false);
    let fs_entering = signal(true);
    let fs_enter_timer: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> =
        Rc::new(RefCell::new(None));
    let fs_close_timer: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> =
        Rc::new(RefCell::new(None));
    let cleanup_enter = fs_enter_timer.clone();
    let cleanup_close = fs_close_timer.clone();
    cleanup(move || {
        if let Some(handle) = cleanup_enter.borrow_mut().take() {
            handle.cancel();
        }
        if let Some(handle) = cleanup_close.borrow_mut().take() {
            handle.cancel();
        }
    });
    effect(move || {
        let mode = sidebar_mode.get();
        let is_open = overlay.get();
        if let Some(handle) = fs_enter_timer.borrow_mut().take() {
            handle.cancel();
        }
        if let Some(handle) = fs_close_timer.borrow_mut().take() {
            handle.cancel();
        }
        if mode != SidebarPresentation::FullScreen {
            fs_mounted.set(false);
            fs_closing.set(false);
            fs_animating.set(false);
            fs_offset_x.set(0.0);
            fs_drag_x.set(0.0);
            fs_dragging.set(false);
            fs_entering.set(true);
            fs_scrim.set(FullScreenSidebarScrim::default());
            return;
        }
        fs_drag_x.set(0.0);
        fs_dragging.set(false);
        let slide_w = nav_width.get_untracked().max(window().width.0).max(320.0);
        if is_open {
            fs_entering.set(true);
            if reduce_motion() {
                fs_animating.set(false);
                fs_closing.set(false);
                fs_mounted.set(true);
                fs_offset_x.set(0.0);
                fs_scrim.set(FullScreenSidebarScrim {
                    mounted: true,
                    opacity: 1.0,
                    entering: true,
                });
            } else if fs_closing.get_untracked() {
                fs_closing.set(false);
                fs_animating.set(true);
                fs_offset_x.set(0.0);
                fs_scrim.set(FullScreenSidebarScrim {
                    mounted: true,
                    opacity: 1.0,
                    entering: true,
                });
            } else if !fs_mounted.get_untracked() {
                fs_animating.set(false);
                fs_closing.set(false);
                fs_offset_x.set(-slide_w);
                fs_mounted.set(true);
                fs_scrim.set(FullScreenSidebarScrim {
                    mounted: true,
                    opacity: 0.0,
                    entering: true,
                });
                *fs_enter_timer.borrow_mut() =
                    Some(set_timeout(Duration::from_millis(16), move || {
                        fs_animating.set(true);
                        fs_offset_x.set(0.0);
                        fs_scrim.set(FullScreenSidebarScrim {
                            mounted: true,
                            opacity: 1.0,
                            entering: true,
                        });
                    }));
            }
        } else {
            if !fs_mounted.get_untracked() {
                return;
            }
            if reduce_motion() {
                fs_animating.set(false);
                fs_closing.set(false);
                fs_mounted.set(false);
                fs_offset_x.set(0.0);
                fs_scrim.set(FullScreenSidebarScrim::default());
            } else {
                fs_entering.set(false);
                fs_closing.set(true);
                fs_animating.set(true);
                fs_offset_x.set(-slide_w);
                fs_scrim.set(FullScreenSidebarScrim {
                    mounted: true,
                    opacity: 0.0,
                    entering: false,
                });
                let finish_ms = motion::DRAWER_EXIT_MS as u64 + 16;
                *fs_close_timer.borrow_mut() =
                    Some(set_timeout(Duration::from_millis(finish_ms), move || {
                        if fs_closing.get_untracked() {
                            fs_closing.set(false);
                            fs_animating.set(false);
                            fs_mounted.set(false);
                            fs_scrim.set(FullScreenSidebarScrim::default());
                        }
                    }));
            }
        }
    });

    let page_check = state.clone();
    let active_page = computed(move || {
        page_check.read(|s| {
            s.main_page()
                .filter(|k| k.resource.kind == SETTINGS_KIND)
                .cloned()
        })
    });

    let mode = signal(NavigatorMode::Projects);
    let nav_naming = use_context::<naming::NamingState>().expect("naming state");
    let host_filter = state.host_filter;

    let projection = Rc::new(RefCell::new(SidebarProjection::default()));
    let disclosure_revision = signal(0_u64);
    let search_query = state.sidebar_search;
    let searching = computed(move || !search_query.get().trim().is_empty());
    effect(move || {
        if floating.get()
            && !visible.get()
            && !fs_mounted.get()
            && !search_query.get_untracked().is_empty()
        {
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
    let on_pick_project: Rc<dyn Fn(Option<BackendId>, ProjectId)> = Rc::new(move |backend, id| {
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
            let has_in = |registration: &[ProjectRow], workspaces: &[WorkspaceRow]| {
                registration.iter().any(|p| !p.archived) || !workspaces.is_empty()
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
        .element_ref(&region(move || floating.get() && (visible.get() || fs_mounted.get())))
        .relative()
        .flex_col()
        .flex_none()
        .w(move || {
            if sidebar_mode.get() == SidebarPresentation::FullScreen {
                Length::from(relative(1.0))
            } else if visible.get() || floating.get() {
                Length::from(px(nav_width.get()))
            } else {
                Length::from(px(0.0))
            }
        })
        .min_h(px(0.0))
        .overflow_hidden()
        .style_when(
            move || match sidebar_mode.get() {
                SidebarPresentation::FullScreen => !fs_mounted.get(),
                SidebarPresentation::Overlay => !overlay.get(),
                SidebarPresentation::Docked => !navigation.get(),
            },
            |s| s.hidden(),
        )
        .style_when(
            move || sidebar_mode.get() == SidebarPresentation::Docked,
            |s| {
                s.mt(move || px(safe_area().top.0 + dimension::WINDOW_HEADER))
                    .ml(move || safe_area().left)
                    .mb(move || {
                        let kb = keyboard_height().0;
                        if kb > 0.0 {
                            px(kb)
                        } else {
                            safe_area().bottom
                        }
                    })
            },
        )
        .style_when(
            move || {
                sidebar_mode.get() == SidebarPresentation::Overlay
            },
            |s| {
                s.absolute()
                    .top(move || px(safe_area().top.0 + dimension::WINDOW_HEADER))
                    .bottom(move || {
                        let kb = keyboard_height().0;
                        if kb > 0.0 {
                            px(kb)
                        } else {
                            safe_area().bottom
                        }
                    })
                    .left(move || safe_area().left)
                    .z_index(6)
                    .rounded_r(px(shape::PANE))
                    .bg(style::surface_fill(SurfaceRole::Popover))

                    .shadow(style::popover_shadows())
            },
        )
        .style_when(
            move || {
                sidebar_mode.get() == SidebarPresentation::Overlay
                    && dark()
            },
            |s| s.shadow(style::popover_shadows_for(true)),
        )
        .style_when(
            move || {
                sidebar_mode.get() == SidebarPresentation::FullScreen
            },
            |s| {
                s.absolute()
                    .inset_0()
                    .z_index(11)
                    .pt(move || safe_area().top)
                    .pl(move || safe_area().left)
                    .pr(move || safe_area().right)
                    .pb(move || px(keyboard_height().0))
                    .rounded(px(0.0))
                    .bg(style::surface_fill(SurfaceRole::Popover))
                    .border_t(px(0.0))
                    .border_l(px(0.0))
                    .border_b(px(0.0))
                    .shadow(style::canvas_shadows())
            },
        )
        .style_when(
            move || {
                sidebar_mode.get() == SidebarPresentation::FullScreen
                    && dark()
            },
            |s| s.shadow(style::canvas_shadows_for(true)),
        )
        .translate_x(move || {
            if sidebar_mode.get() == SidebarPresentation::FullScreen {
                px(fs_offset_x.get() + fs_drag_x.get())
            } else {
                px(0.0)
            }
        })
        .style_when(
            move || {
                sidebar_mode.get() == SidebarPresentation::FullScreen
                    && fs_closing.get()
            },
            |s| s.pointer_events(PointerEvents::None),
        )
        .style_when(
            move || {
                sidebar_mode.get() == SidebarPresentation::FullScreen
                    && !reduce_motion()
                    && !fs_dragging.get()
                    && fs_animating.get()
            },
            move |s| {
                s.transition_transform()
                    .duration(move || {
                        if fs_entering.get() {
                            motion::DRAWER_ENTER_MS
                        } else {
                            motion::DRAWER_EXIT_MS
                        }
                    })
                    .ease_bezier(0.22, 1.0, 0.36, 1.0)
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
                        sidebar_mode.get() == SidebarPresentation::FullScreen
                            && fs_mounted.get()
                            && active_page.get().is_none()
                    },
                    {
                        let host_state = state.clone();
                        move || {
                            let target = style::mobile_touch_target();
                            let header_row = attach_left_drawer_drag(
                                view()
                                    .flex_row()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .items_center()
                                    .px(inset)
                                    .gap(px(space::XS))
                                    .modern_type(typography::MOBILE_HOST)
                                    .font_weight(weight::BRAND)
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0))
                                            .ml(px(-space::SM))
                                            .child(crate::nsh::hosts::host_menu_pill(
                                                host_state.clone(),
                                                host_filter,
                                                copy,
                                            )),
                                    )
                                    .child(view().flex_1().min_w(px(0.0)))
                                    .child(
                                        style::mobile_close_button("mobile-sidebar-close")
                                            .mr(px(-4.0))
                                            .accessibility_label(move || {
                                                Some(tr(copy, MessageId::ShellHideSidebar).into())
                                            })
                                            .on_press(move || overlay.set(false)),
                                    ),
                                fs_drag_x,
                                fs_dragging,
                                overlay,
                            );
                            view()
                                .test_id("mobile-sidebar-host-row")
                                .flex_col()
                                .flex_none()
                                .h(px(target + 14.0))
                                .child(header_row)
                                .child(style::divider())
                        }
                    },
                ))
                .child(
                    view()
                        .flex_none()
                        .pt(px(4.0))
                        .px(inset)
                        .pb(px(dimension::DETAIL_GAP))
                        .style_when(
                            move || compact.get(),
                            |s| {
                                s.pt(px(space::MOBILE_SECTION_GAP))
                                    .pb(px(space::MOBILE_SECTION_GAP))
                            },
                        )
                        .child(when(
                            move || {
                                (visible.get() || fs_mounted.get()) && active_page.get().is_none()
                            },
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
                        .style_when(
                            move || compact.get(),
                            |s| {
                                s.gap(px(space::MOBILE_TOOLBAR_GAP))
                                    .pb(px(space::MOBILE_SECTION_GAP))
                            },
                        )
                        .child(view_switcher(mode, compact, copy))
                        .child(view().flex_1().min_w(px(0.0)))
                        .child(registration::add_project_button(
                            state.clone(),
                            host_filter.read_only(),
                            copy,
                            Rc::new(move || mode.set(NavigatorMode::Projects)),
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
                                    HostConnectionPhase::Reconnecting => (
                                        "refresh-cw",
                                        tr(copy, MessageId::ShellReconnecting),
                                        String::new(),
                                    ),
                                    HostConnectionPhase::Connecting => (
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
                                .style_when(
                                    move || compact.get(),
                                    |s| {
                                        s.pt(px(space::MOBILE_LIST_GAP))
                                            .pb(px(space::MOBILE_GROUP_GAP))
                                            .gap(px(space::MOBILE_LIST_GAP))
                                    },
                                )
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
                                    let add_ws = if matches!(captured.target, NavigatorTarget::Project(_)) {
                                        let backend =
                                            captured.service.as_ref().map(|s| s.backend.clone());
                                        if let NavigatorTarget::Project(project_id) = &captured.target {
                                            Some(
                                                registration::create(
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
                                    let is_project = matches!(captured.target, NavigatorTarget::Project(_));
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
                                let show_add_ws = computed(move || {
                                    is_project
                                        && !is_dragged.get()
                                        && (compact.get() || hovered.get() || action_open.get())
                                });
                                let reorder_state = each_state.clone();
                                let can_reorder = computed(move || {
                                    compact.get()
                                        && mode.get() == NavigatorMode::Projects
                                        && reorder::can_reorder(
                                            &reorder_state,
                                            &row.get(),
                                            mode.get(),
                                            &rows.get(),
                                        )
                                });

                                let row_button = button()
                                    .element_ref(&trigger)
                                    .flex_1()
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
                                        let right_inset = if compact.get() {
                                            space::XS
                                        } else if is_project {
                                            dimension::SIDEBAR_ROW_INSET_X
                                        } else {
                                            2.0
                                        };
                                        let action_w = if compact.get() {
                                            style::mobile_touch_target()
                                        } else {
                                            dimension::SIDEBAR_ROW_ACTION
                                        };
                                        let add_w = if compact.get() {
                                            style::mobile_touch_target()
                                        } else {
                                            dimension::SIDEBAR_ROW_ACTION
                                        };
                                        let handle_w = 36.0;
                                        let gap = space::XXS;
                                        let mut widths = [0.0_f32; 3];
                                        let mut count = 0usize;
                                        if show_options.get() {
                                            widths[count] = action_w;
                                            count += 1;
                                        }
                                        if is_project && show_add_ws.get() {
                                            widths[count] = add_w;
                                            count += 1;
                                        }
                                        if can_reorder.get() {
                                            widths[count] = handle_w;
                                            count += 1;
                                        }
                                        if count == 0 {
                                            px(if compact.get() {
                                                space::MOBILE_ROW_INSET_X
                                            } else {
                                                dimension::SIDEBAR_ROW_INSET_X
                                            })
                                        } else {
                                            let trailing_w: f32 =
                                                widths[..count].iter().sum::<f32>()
                                                    + gap * (count - 1) as f32;
                                            px(right_inset + trailing_w + space::XS)
                                        }
                                    })
                                    .pl(px(if is_project {
                                        dimension::SIDEBAR_ROW_INSET_X
                                    } else {
                                        dimension::WORKSPACE_INDENT
                                    }))
                                    .style_when(
                                        move || compact.get(),
                                        |s| {
                                            s.gap(px(space::MOBILE_ROW_TEXT_GAP))
                                                .py(px(if is_project {
                                                    space::SM
                                                } else {
                                                    space::MOBILE_ROW_INSET_Y
                                                }))
                                                .pl(px(if is_project {
                                                    space::SM
                                                } else {
                                                    space::MOBILE_ROW_INSET_X
                                                }))
                                        },
                                    )
                                    .style_when(
                                        move || !row.get().selected && hovered.get(),
                                        |s| {
                                            s.bg(style::wash_surface())
                                                .text_color(style::color(ColorRole::Text))
                                        },
                                    )
                                    .adaptive_rounded(shape::WORKSPACE_ROW, shape::MOBILE_ROW)

                                    .modern_type(if is_project {
                                        typography::PROJECT_TITLE
                                    } else {
                                        typography::WORKSPACE
                                    })
                                    .style_when(
                                        move || compact.get(),
                                        |s| s.modern_type(typography::MOBILE_UI),
                                    )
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
                                            if matches!(current.target, NavigatorTarget::Project(_)) {
                                                return m.connected
                                                    || m.daemons.iter().any(|d| d.connected);
                                            }
                                            let backend = current
                                                .service
                                                .as_ref()
                                                .map(|s| &s.backend)
                                                .or(match &current.target {
                                                    NavigatorTarget::Workspace(_, key) => Some(&key.backend),
                                                    NavigatorTarget::Project(_) => None,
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
                                            NavigatorTarget::Project(id) => {
                                                style::animate_disclosure();
                                                proj_toggle.borrow_mut().toggle(
                                                    captured.service.as_ref().map(|s| &s.backend),
                                                    id,
                                                );
                                                disclosure_revision.update(|rev| *rev += 1);
                                            }
                                            NavigatorTarget::Workspace(_, key) => {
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
                                        |s| {
                                            s.pt(move || {
                                                px(if compact.get() {
                                                    space::MOBILE_GROUP_GAP
                                                } else {
                                                    dimension::SIDEBAR_GROUP_GAP
                                                })
                                            })
                                        },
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
                                            .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                                            .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
                                            .child(row_button)
                                            .child(
                                                view()
                                                    .absolute()
                                                    .top(px(0.0))
                                                    .bottom(px(0.0))
                                                    .right(move || {
                                                        px(if compact.get() {
                                                            space::XS
                                                        } else if is_project {
                                                            dimension::SIDEBAR_ROW_INSET_X
                                                        } else {
                                                            2.0
                                                        })
                                                    })
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(space::XXS))
                                                    .style_when(
                                                        move || {
                                                            !show_options.get()
                                                                && !show_add_ws.get()
                                                                && !can_reorder.get()
                                                        },
                                                        |s| s.pointer_events(PointerEvents::None),
                                                    )
                                                    .child(
                                                        view()
                                                            .flex_none()
                                                            .items_center()
                                                            .justify_center()
                                                            .style_when(
                                                                move || {
                                                                    !has_options.get()
                                                                        || is_dragged.get()
                                                                },
                                                                |s| s.hidden(),
                                                            )
                                                            .style_when(
                                                                move || !show_options.get(),
                                                                |s| {
                                                                    s.opacity(0.0).pointer_events(
                                                                        PointerEvents::None,
                                                                    )
                                                                },
                                                            )
                                                            .focus_within(|s| s.opacity(1.0))
                                                            .child(action_menu),
                                                    )
                                                    .children(add_ws.map(|btn| {
                                                        view()
                                                            .flex_none()
                                                            .style_when(
                                                                move || {
                                                                    !reduce_motion()
                                                                        && !is_dragged.get()
                                                                },
                                                                |s| {
                                                                    s.transition()
                                                                        .duration(motion::FEEDBACK_MS)
                                                                        .ease_out()
                                                                },
                                                            )
                                                            .style_when(
                                                                move || !show_add_ws.get(),
                                                                |s| {
                                                                    s.opacity(0.0).pointer_events(
                                                                        PointerEvents::None,
                                                                    )
                                                                },
                                                            )
                                                            .focus_within(|s| s.opacity(1.0))
                                                            .child(btn)
                                                    }))
                                                    .child(when(
                                                        move || can_reorder.get(),
                                                        {
                                                            let handle_targets =
                                                                handle_targets.clone();
                                                            let handle_cx = handle_cx.clone();
                                                            move || {
                                                                handle_targets.handle(
                                                                    handle_cx.clone(),
                                                                    view()
                                                                        .test_id("sidebar-drag-handle")
                                                                        .flex_none()
                                                                        .w(px(36.0))
                                                                        .h(px(style::mobile_touch_target()))
                                                                        .items_center()
                                                                        .justify_center()
                                                                        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
                                                                        .hit_slop(nsh_core::EdgeInsets {
                                                                            top: px(0.0),
                                                                            right: px(4.0),
                                                                            bottom: px(0.0),
                                                                            left: px(4.0),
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
                                                                                .size(px(dimension::MOBILE_ICON_SM))
                                                                                .accessibility_elements_hidden(
                                                                                    true,
                                                                                ),
                                                                        ),
                                                                )
                                                            }
                                                        },
                                                    )),
                                            ),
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
                        .child(style::divider().bg(style::line_border()))
                        .child(when(
                            move || {
                                sidebar_mode.get()
                                    != SidebarPresentation::FullScreen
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
        .child(when(
            move || {
                sidebar_mode.get() == SidebarPresentation::FullScreen
                    && fs_mounted.get()
            },
            move || {
                attach_left_drawer_drag(
                    view()
                        .test_id("sidebar-left-edge-grip")
                        .absolute()
                        .right(px(0.0))
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .w(px(14.0))
                        .z_index(2),
                    fs_drag_x,
                    fs_dragging,
                    overlay,
                )
            },
        ))
        .child(resize_edge_grip(state, floating, visible, nav_width, copy))
}

fn attach_left_drawer_drag(
    view: View,
    drag_x: Signal<f32>,
    dragging: Signal<bool>,
    overlay: Signal<bool>,
) -> View {
    let start_x = Rc::new(Cell::new(0.0_f32));
    let grant_start = start_x.clone();
    let move_start = start_x.clone();
    view.claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
        let delta = request.event.gesture.delta;
        if delta.x.0 < -7.0 && delta.x.0.abs() > delta.y.0.abs() {
            request.claim();
        }
    }))
    .keep_touches(true)
    .on_responder_grant(move |event: &ResponderEvent| {
        grant_start.set(event.page.x.0);
        dragging.set(true);
    })
    .on_responder_move(move |event: &ResponderEvent| {
        let dx = (event.page.x.0 - move_start.get()).min(0.0);
        drag_x.set(dx);
    })
    .on_responder_release(move |event: &ResponderEvent| {
        let dx = (event.page.x.0 - start_x.get()).min(0.0);
        dragging.set(false);
        drag_x.set(0.0);
        if dx < -dimension::MOBILE_SHEET_DISMISS_THRESHOLD || event.gesture.vx < -600.0 {
            overlay.set(false);
        }
    })
    .on_responder_terminate(move |_: &ResponderEvent| {
        dragging.set(false);
        drag_x.set(0.0);
    })
}
