//! Current-workspace session list mounted inside the shell sidebar.
//!
//! Keeps open workspace panels visually grouped above closed history sessions,
//! exposing active/open/tucked/draft and runtime/permission states through
//! neutral frame facts and localized copy.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use morino_api::SessionKey;
use morino_plugin_sdk::i18n::message::MessageId;
use morino_ui_kit::{
    button::toolbar_icon_button,
    design::FeedbackLevel,
    menu::{fit_menu_body, fit_menu_popup_style, tooltip},
    occlusion::Popup,
    style::{
        self, ColorRole, ModernStyled, StatusLight, dimension, motion, shape, space, surface,
        typography, weight,
    },
};
use morino_ui_surface::{
    frame::{StageId, navigation_blocked},
    plugin::{
        AddMenuService, FailureDisposition, HostBridge, HostCommand, PlacementHint, RequestKind,
        ResourceKey, SurfaceSlot, TabMenuService,
    },
};
use nsh_base::MenuEvent;
use nsh_core::{
    overlay::{Align, Placement},
    prelude::*,
};

use crate::{style::dimension::MOBILE_SESSION_ROW, window::tab::SessionTab};

mod drag;

use self::drag::{RowDragSpec, RowPlacement, SidebarDrag};
use super::{SessionBinding, identity};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SessionPlacement {
    Active,
    Open,
    Tucked,
    History,
}

pub(super) fn section(state: Rc<SessionBinding>, host: HostBridge) -> AnyElement {
    let scope = state.scope;
    let store = state.window.store;
    let copy = host.snapshot.locale;
    let compact = host.snapshot.compact;
    let guards = host.guards().clone();
    let guard_changes = guards.snapshot();
    let blocked = computed(move || {
        guard_changes.get();
        navigation_blocked(&guards)
    });
    let root_ref = element_ref();
    let drag = SidebarDrag::new(root_ref, host.clone(), blocked);

    let snapshot_workspace = host.snapshot.workspace_id;
    let has_workspace =
        computed(move || scope.get().workspace.is_some() || snapshot_workspace.get().is_some());
    let has_service = computed(move || {
        let current = scope.get();
        host.snapshot.connected.get() && current.workspace.is_some() && current.service.is_some()
    });
    let has_handle = state.handle.is_some();
    let drafts_busy = state.drafts.busy;
    let awaiting_create = state.awaiting_create;
    let create_unavailable = computed(move || {
        !has_handle
            || !has_service.get()
            || drafts_busy.get()
            || awaiting_create.get().is_some()
            || store.with(|s| s.creating.is_some())
    });
    let create_disabled = computed(move || create_unavailable.get() || blocked.get());

    let placements = host.snapshot.placements;
    let stage_placements = host.snapshot.stage_placements;
    let tucked_resources = host.snapshot.tucked_resources;
    let visible_resources = host.snapshot.visible_resources;
    let active_resource = host.snapshot.active_resource;

    #[derive(Clone, Debug, Eq, PartialEq, Hash)]
    enum OpenSidebarItem {
        Session {
            key: SessionKey,
            stage_id: Option<StageId>,
            stage_index: Option<usize>,
            leaf: Option<u64>,
        },
        ExternalPanel {
            resource: ResourceKey,
            stage_id: Option<StageId>,
            stage_index: Option<usize>,
            leaf: Option<u64>,
        },
    }

    impl OpenSidebarItem {
        fn resource(&self) -> ResourceKey {
            match self {
                Self::Session { key, .. } => identity::resource(key),
                Self::ExternalPanel { resource, .. } => resource.clone(),
            }
        }

        fn leaf(&self) -> Option<u64> {
            match self {
                Self::Session { leaf, .. } | Self::ExternalPanel { leaf, .. } => *leaf,
            }
        }

        fn placement(&self, grouped: bool) -> Option<RowPlacement> {
            match self {
                Self::Session {
                    stage_id,
                    stage_index,
                    leaf,
                    ..
                }
                | Self::ExternalPanel {
                    stage_id,
                    stage_index,
                    leaf,
                    ..
                } => Some(RowPlacement {
                    stage_id: (*stage_id)?,
                    stage_index: (*stage_index)?,
                    leaf: (*leaf)?,
                    grouped,
                }),
            }
        }
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    enum OpenSidebarEntry {
        SplitGroup {
            stage_id: StageId,
            items: Vec<OpenSidebarItem>,
        },
        Single(OpenSidebarItem),
    }

    let open_entries = computed(move || {
        let workspace = scope.get().workspace;
        let stage_list = stage_placements.get();
        let open_set = placements.get();
        let tucked_set = tucked_resources.get();
        store.with(|s| {
            let mut entries = Vec::new();
            let mut handled = HashSet::new();

            if !stage_list.is_empty() {
                let mut visible_counts: HashMap<StageId, usize> = HashMap::new();
                for p in &stage_list {
                    if !p.tucked {
                        *visible_counts.entry(p.stage_id).or_default() += 1;
                    }
                }
                let mut ordered_stages: Vec<StageId> = Vec::new();
                let mut by_stage: HashMap<StageId, Vec<(OpenSidebarItem, bool)>> = HashMap::new();
                for p in &stage_list {
                    if !ordered_stages.contains(&p.stage_id) {
                        ordered_stages.push(p.stage_id);
                    }
                    if let Some(workspace) = workspace.as_ref()
                        && let Some(row) = s.rows.iter().find(|row| {
                            &row.key.workspace == workspace
                                && identity::resource(&row.key) == p.resource
                        })
                    {
                        handled.insert(row.key.clone());
                        by_stage.entry(p.stage_id).or_default().push((
                            OpenSidebarItem::Session {
                                key: row.key.clone(),
                                stage_id: Some(p.stage_id),
                                stage_index: Some(p.stage_index),
                                leaf: Some(p.leaf),
                            },
                            p.tucked,
                        ));
                    } else if p.listed_in_sidebar {
                        by_stage.entry(p.stage_id).or_default().push((
                            OpenSidebarItem::ExternalPanel {
                                resource: p.resource.clone(),
                                stage_id: Some(p.stage_id),
                                stage_index: Some(p.stage_index),
                                leaf: Some(p.leaf),
                            },
                            p.tucked,
                        ));
                    }
                }
                for stage_id in ordered_stages {
                    let Some(items) = by_stage.remove(&stage_id) else {
                        continue;
                    };
                    let visible_in_stage = visible_counts.get(&stage_id).copied().unwrap_or(0);
                    if visible_in_stage >= 2 {
                        let mut grouped = Vec::new();
                        let mut extras = Vec::new();
                        for (item, tucked) in items {
                            if !tucked {
                                grouped.push(item);
                            } else {
                                extras.push(item);
                            }
                        }
                        if grouped.len() >= 2 {
                            entries.push(OpenSidebarEntry::SplitGroup {
                                stage_id,
                                items: grouped,
                            });
                        } else {
                            for item in grouped {
                                entries.push(OpenSidebarEntry::Single(item));
                            }
                        }
                        for item in extras {
                            entries.push(OpenSidebarEntry::Single(item));
                        }
                    } else {
                        for (item, _) in items {
                            entries.push(OpenSidebarEntry::Single(item));
                        }
                    }
                }
            }

            for row in &s.rows {
                if workspace.as_ref() != Some(&row.key.workspace) || handled.contains(&row.key) {
                    continue;
                }
                let res = identity::resource(&row.key);
                if open_set.iter().any(|(item, _)| item == &res) || tucked_set.contains(&res) {
                    entries.push(OpenSidebarEntry::Single(OpenSidebarItem::Session {
                        key: row.key.clone(),
                        stage_id: None,
                        stage_index: None,
                        leaf: None,
                    }));
                }
            }
            entries
        })
    });

    let history_keys = computed(move || {
        let Some(workspace) = scope.get().workspace else {
            return Vec::new();
        };
        let open_set = placements.get();
        let tucked_set = tucked_resources.get();
        store.with(|s| {
            s.rows
                .iter()
                .filter(|row| row.key.workspace == workspace)
                .filter(|row| {
                    let res = identity::resource(&row.key);
                    !open_set.iter().any(|(item, _)| item == &res) && !tucked_set.contains(&res)
                })
                .map(|row| row.key.clone())
                .collect::<Vec<_>>()
        })
    });

    let total_empty =
        computed(move || open_entries.get().is_empty() && history_keys.get().is_empty());

    let create_state = state.clone();
    let create_host = host.clone();
    let header_action: AnyElement = if let Some(add_menu) = host.service::<AddMenuService>() {
        let add_menu = (*add_menu).clone();
        let check_entries = add_menu.has_entries.clone();
        let build_rows = add_menu.build_rows.clone();
        let host_connected = host.snapshot.connected;
        let has_entries = computed(move || {
            let _ = host_connected.get();
            let _ = has_workspace.get();
            (check_entries)()
        });
        let popup = Popup::new();
        let open = nsh_core::element::linked_signal(move || {
            let _ = blocked.get();
            let _ = has_entries.get();
            false
        });
        let opening = signal(0_u64);
        let height = signal(None::<f32>);
        let trigger = toolbar_icon_button("plus", dimension::SIDEBAR_ROW_ACTION)
            .rounded_full()
            .test_id("sidebar-create-session")
            .disabled_style(move |s| {
                s.opacity(move || style::availability_opacity(!has_entries.get(), 1.0))
            })
            .disabled(move || blocked.get() || !has_entries.get())
            .accessibility_label(move || {
                Some(
                    copy.with(|i| {
                        i.borrow_mut()
                            .tr_ref(crate::i18n::SessionsMessage::NavigatorAddTab, &[])
                    })
                    .into(),
                )
            });
        popup
            .menu()
            .open(move || Some(open.get()))
            .on_open_change(move |event: &MenuEvent| {
                if let MenuEvent::OpenChange(next, _) = event {
                    let next = *next && !blocked.get_untracked() && has_entries.get_untracked();
                    if next && !open.get_untracked() {
                        opening.update(|n| *n = n.wrapping_add(1));
                    }
                    popup.open_change(next);
                    open.set(next);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::End)
            .offset(Points(space::XS))
            .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
            .popup_style(move |s| {
                fit_menu_popup_style(
                    s,
                    height,
                    crate::style::dimension::COMPOSER_POPUP_MAX,
                    crate::style::dimension::COMPOSER_POPUP_MAX,
                )
            })
            .trigger(trigger)
            .child(each(
                move || vec![opening.get()],
                |opening| *opening,
                move |_, _| {
                    fit_menu_body(height)
                        .children((build_rows)(copy, blocked))
                        .into_element()
                },
            ))
            .into_element()
    } else {
        view()
            .tooltip(tooltip(move || {
                copy.with(|i| {
                    i.borrow_mut()
                        .tr_ref(crate::i18n::SessionsMessage::ShellCreateSession, &[])
                })
            }))
            .child(
                toolbar_icon_button("plus", dimension::SIDEBAR_ROW_ACTION)
                    .rounded_full()
                    .test_id("sidebar-create-session")
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(create_unavailable.get(), 1.0)
                        })
                    })
                    .disabled(move || create_disabled.get())
                    .accessibility_label(move || {
                        Some(
                            copy.with(|i| {
                                i.borrow_mut()
                                    .tr_ref(crate::i18n::SessionsMessage::ShellCreateSession, &[])
                            })
                            .into(),
                        )
                    })
                    .on_press(move || {
                        if blocked.get_untracked() {
                            return;
                        }
                        let Some(handle) = &create_state.handle else {
                            return;
                        };
                        let Some(workspace) = create_state.scope.get_untracked().workspace else {
                            return;
                        };
                        if create_state.drafts.busy.get_untracked()
                            || create_state.awaiting_create.get_untracked().is_some()
                            || create_state
                                .window
                                .store
                                .with_untracked(|s| s.creating.is_some())
                        {
                            return;
                        }
                        create_state.awaiting_placement.set(None);
                        if let Err(error) = crate::window::create_session(
                            handle,
                            workspace,
                            create_state.awaiting_create,
                            None,
                            |_, _| {},
                        ) {
                            create_state.awaiting_placement.set(None);
                            let phase = create_host.snapshot.link_phase.get_untracked();
                            match morino_ui_surface::plugin::evaluate_error_text(
                                RequestKind::Mutation,
                                &error,
                                phase,
                            ) {
                                FailureDisposition::Silent => {}
                                FailureDisposition::WakeSilently => {
                                    create_host.dispatch(HostCommand::RequestReconnect);
                                }
                                FailureDisposition::WakeAndNotify(message) => {
                                    create_host.dispatch(HostCommand::RequestReconnect);
                                    create_host.dispatch(HostCommand::ShowToast {
                                        message,
                                        level: FeedbackLevel::Error,
                                    });
                                }
                                FailureDisposition::Notify(message) => {
                                    create_host.dispatch(HostCommand::ShowToast {
                                        message,
                                        level: FeedbackLevel::Error,
                                    });
                                }
                            }
                        }
                    }),
            )
            .into_element()
    };
    let header = view()
        .test_id("sidebar-workspace-sessions")
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(space::XS))
        .pt(px(10.0))
        .pb(px(space::XS))
        .pl(px(space::MD))
        .pr(px(space::XS))
        .child(
            text(move || {
                copy.with(|i| {
                    i.borrow_mut()
                        .tr(MessageId::NavigatorCurrentWorkspaceSessions, &[])
                })
            })
            .flex_1()
            .min_w(px(0.0))
            .truncate()
            .modern_type(typography::WORKSPACE_METADATA)
            .font_weight(weight::MEDIUM)
            .text_color(style::color(ColorRole::Muted)),
        )
        .child(header_action);

    let open_state = state.clone();
    let open_host = host.clone();
    let open_drag = drag.clone();
    let open_group = view()
        .test_id("sidebar-open-sessions")
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .style_when(move || open_entries.get().is_empty(), |s| s.hidden())
        .child(each(
            move || open_entries.get(),
            |entry| match entry {
                OpenSidebarEntry::SplitGroup { stage_id, items } => {
                    (Some(*stage_id), items.clone(), None)
                }
                OpenSidebarEntry::Single(item) => (None, Vec::new(), Some(item.clone())),
            },
            move |entry, _| {
                let entry_drag = open_drag.clone();
                let render_item = |item: OpenSidebarItem, grouped: bool| {
                    let drag_spec = item
                        .placement(grouped)
                        .map(|placement| (entry_drag.clone(), placement));
                    match item {
                        OpenSidebarItem::Session { key, .. } => session_row(
                            key,
                            open_state.clone(),
                            open_host.clone(),
                            blocked,
                            compact,
                            placements,
                            tucked_resources,
                            visible_resources,
                            active_resource,
                            drag_spec,
                            grouped,
                        )
                        .into_element(),
                        OpenSidebarItem::ExternalPanel { resource, .. } => external_panel_row(
                            resource,
                            open_host.clone(),
                            blocked,
                            compact,
                            placements,
                            tucked_resources,
                            visible_resources,
                            active_resource,
                            drag_spec,
                            grouped,
                        )
                        .into_element(),
                    }
                };
                match entry.get_untracked() {
                    OpenSidebarEntry::SplitGroup { stage_id, items } => {
                        let group_drag = entry_drag.clone();
                        let group_ref = element_ref();
                        let group_items = items
                            .iter()
                            .filter_map(|item| Some((item.resource(), item.leaf()?)))
                            .collect::<Vec<_>>();
                        let stage_index = items
                            .first()
                            .and_then(|item| match item {
                                OpenSidebarItem::Session { stage_index, .. }
                                | OpenSidebarItem::ExternalPanel { stage_index, .. } => {
                                    *stage_index
                                }
                            })
                            .unwrap_or_default();
                        group_drag.register_group(stage_id, stage_index, group_ref, group_items);
                        view()
                            .test_id("sidebar-split-group")
                            .element_ref(&group_ref)
                            .flex_col()
                            .w_full()
                            .min_w(px(0.0))
                            .gap(px(2.0))
                            .p(px(3.0))
                            .rounded(px(shape::CARD))
                            .border(px(0.5))
                            .border_color(style::neutral(surface::GLASS_EDGE))
                            .bg(style::neutral(surface::GLASS_FILL))
                            .shadow(style::glass_pill_shadows())
                            .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
                            .style_when(
                                move || group_drag.is_group_target(stage_id),
                                |s| s.bg(style::tint(ColorRole::Accent, 0.08)),
                            )
                            .children(items.into_iter().map(|item| render_item(item, true)))
                            .into_element()
                    }
                    OpenSidebarEntry::Single(item) => render_item(item, false),
                }
            },
        ));

    let history_state = state.clone();
    let history_host = host;
    let history_group = view()
        .test_id("sidebar-history-sessions")
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .style_when(move || history_keys.get().is_empty(), |s| s.hidden())
        .child(each(
            move || history_keys.get(),
            |key| key.clone(),
            move |key, _| {
                session_row(
                    key.get_untracked(),
                    history_state.clone(),
                    history_host.clone(),
                    blocked,
                    compact,
                    placements,
                    tucked_resources,
                    visible_resources,
                    active_resource,
                    None,
                    false,
                )
            },
        ));

    let overlay_drag = drag;
    view()
        .test_id("sidebar-sessions-section")
        .relative()
        .element_ref(&root_ref)
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .style_when(move || !has_workspace.get(), |s| s.hidden())
        .child(header)
        .child(open_group)
        .child(history_group)
        .child(when(
            move || has_workspace.get() && total_empty.get(),
            move || {
                text(move || {
                    copy.with(|i| i.borrow_mut().tr(MessageId::ShellNoSessionsDetail, &[]))
                })
                .px(px(space::MD))
                .py(px(space::XS))
                .modern_type(typography::SECONDARY)
                .text_color(style::color(ColorRole::Quiet))
            },
        ))
        .child(overlay_drag.overlay())
        .into_element()
}

fn compute_placement(
    resource: ResourceKey,
    placements: Memo<Vec<(ResourceKey, u64)>>,
    tucked_resources: Memo<Vec<ResourceKey>>,
    visible_resources: Memo<Vec<ResourceKey>>,
    active_resource: Memo<Option<ResourceKey>>,
) -> Memo<SessionPlacement> {
    computed(move || {
        if tucked_resources.get().contains(&resource) {
            SessionPlacement::Tucked
        } else if active_resource.get().as_ref() == Some(&resource)
            || visible_resources.get().contains(&resource)
        {
            if active_resource.get().as_ref() == Some(&resource) {
                SessionPlacement::Active
            } else {
                SessionPlacement::Open
            }
        } else if placements.get().iter().any(|(r, _)| r == &resource) {
            SessionPlacement::Open
        } else {
            SessionPlacement::History
        }
    })
}

fn dispatch_row_press(host: &HostBridge, resource: &ResourceKey, placement: SessionPlacement) {
    match placement {
        SessionPlacement::Tucked => {
            host.dispatch(HostCommand::RestoreTucked(resource.clone()));
        }
        SessionPlacement::Active | SessionPlacement::Open => {
            host.dispatch(HostCommand::FocusPanel(resource.clone()));
        }
        SessionPlacement::History => {
            host.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: resource.clone(),
                placement: PlacementHint::NewStage,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn session_row(
    key: SessionKey,
    state: Rc<SessionBinding>,
    host: HostBridge,
    blocked: Memo<bool>,
    compact: Memo<bool>,
    placements: Memo<Vec<(ResourceKey, u64)>>,
    tucked_resources: Memo<Vec<ResourceKey>>,
    visible_resources: Memo<Vec<ResourceKey>>,
    active_resource: Memo<Option<ResourceKey>>,
    drag: Option<(SidebarDrag, RowPlacement)>,
    grouped: bool,
) -> impl IntoElement {
    let store = state.window.store;
    let copy = host.snapshot.locale;
    let resource = identity::resource(&key);
    let status = state.tab_status(Some(key.clone()));
    let placement = compute_placement(
        resource.clone(),
        placements,
        tucked_resources,
        visible_resources,
        active_resource,
    );

    let perm_key = key.clone();
    let awaiting_perm = computed(move || {
        store.with(|s| {
            s.row(&perm_key)
                .is_some_and(SessionBinding::awaiting_permission)
        })
    });

    let draft_key = key.clone();
    let draft_state = state.clone();
    let has_draft = computed(move || {
        store.with(|s| {
            s.row(&draft_key)
                .is_some_and(|row| draft_state.has_unsent_draft(row))
        })
    });

    let title_key = key.clone();
    let title = computed(move || {
        store.with(|s| {
            let row = s.row(&title_key);
            SessionTab {
                facts: s.tab_facts(&title_key, None),
                state: row.map(|r| r.state.clone()),
                copy: Some(copy),
            }
            .title()
        })
    });

    let icon_key = key.clone();
    let leading_icon = dynamic(move || {
        store.with(|s| {
            let row = s.row(&icon_key);
            SessionTab {
                facts: s.tab_facts(&icon_key, None),
                state: row.map(|r| r.state.clone()),
                copy: Some(copy),
            }
            .decoration()
        })
    });

    let a11y = computed(move || {
        let mut parts = vec![title.get()];
        if awaiting_perm.get() {
            parts.push(copy.with(|i| {
                i.borrow_mut().tr_ref(
                    crate::i18n::SessionsMessage::NavigatorSessionStateAwaitingPermission,
                    &[],
                )
            }));
        } else {
            let s = status.get();
            if s != StatusLight::Normal {
                parts.push(copy.with(|i| i.borrow_mut().tr(status_message(s), &[])));
            }
        }
        if has_draft.get() {
            parts.push(copy.with(|i| {
                i.borrow_mut().tr_ref(
                    crate::i18n::SessionsMessage::NavigatorSessionStateDraft,
                    &[],
                )
            }));
        }
        if let Some(place_msg) = placement_label(placement.get()) {
            parts.push(copy.with(|i| i.borrow_mut().tr_ref(place_msg, &[])));
        }
        parts.join(" · ")
    });

    let drag_spec = drag.map(|(drag, placement)| drag.row_spec(resource.clone(), placement, title));
    let light_visible =
        computed(move || awaiting_perm.get() || status.get() != StatusLight::Normal);
    let last_indicator = Cell::new((false, StatusLight::Running));
    let retained_indicator = computed(move || {
        let perm = awaiting_perm.get();
        let current = status.get();
        if perm || current != StatusLight::Normal {
            last_indicator.set((perm, current));
        }
        last_indicator.get()
    });
    let indicator_body = view()
        .flex_none()
        .items_center()
        .justify_center()
        .child(when(
            move || retained_indicator.get().0,
            || {
                style::icon("circle-dot")
                    .size(px(10.0))
                    .text_color(style::color(ColorRole::Warning))
                    .into_element()
            },
        ))
        .child(when(
            move || !retained_indicator.get().0,
            move || {
                view()
                    .flex_none()
                    .w(px(dimension::STATUS_DOT))
                    .h(px(dimension::STATUS_DOT))
                    .rounded_full()
                    .accessibility_elements_hidden(true)
                    .bg(move || style::color(style::status_role(retained_indicator.get().1)))
                    .style_when(
                        || !reduce_motion(),
                        |s| {
                            s.transition_colors()
                                .duration(motion::FEEDBACK_MS)
                                .ease_out()
                        },
                    )
                    .style_when(
                        move || {
                            !awaiting_perm.get()
                                && status.get() == StatusLight::Running
                                && style::animations_active()
                        },
                        |s| s.animate_pulse(),
                    )
            },
        ));
    let status_slot = style::animated_leading_slot(
        light_visible,
        dimension::ICON,
        dimension::ICON,
        0.0,
        space::XS,
        indicator_body,
    )
    .test_id("sidebar-row-status-slot")
    .into_element();
    sidebar_open_row_button(
        "sidebar-session-row",
        resource,
        host,
        blocked,
        compact,
        placement,
        title,
        a11y,
        status_slot,
        true,
        leading_icon.into_element(),
        drag_spec,
        grouped,
    )
}

#[allow(clippy::too_many_arguments)]
fn external_panel_row(
    resource: ResourceKey,
    host: HostBridge,
    blocked: Memo<bool>,
    compact: Memo<bool>,
    placements: Memo<Vec<(ResourceKey, u64)>>,
    tucked_resources: Memo<Vec<ResourceKey>>,
    visible_resources: Memo<Vec<ResourceKey>>,
    active_resource: Memo<Option<ResourceKey>>,
    drag: Option<(SidebarDrag, RowPlacement)>,
    grouped: bool,
) -> impl IntoElement {
    let copy = host.snapshot.locale;
    let summary = host.open_panel_summary(&resource);
    let placement = compute_placement(
        resource.clone(),
        placements,
        tucked_resources,
        visible_resources,
        active_resource,
    );

    let title_res = resource.clone();
    let title_summary = summary.as_ref().map(|s| s.title);
    let title =
        computed(move || title_summary.map_or_else(|| title_res.key.clone(), |title| title.get()));
    let drag_spec = drag.map(|(drag, placement)| drag.row_spec(resource.clone(), placement, title));

    let decoration = summary.as_ref().map(|s| s.sidebar_decoration.clone());
    let leading_icon = dynamic(move || {
        decoration
            .as_ref()
            .map_or_else(|| view().into_element(), |render| render())
    });

    let status = summary.as_ref().and_then(|s| s.status);
    let sidebar_status = summary.as_ref().and_then(|s| s.sidebar_status.clone());
    let has_sidebar_status = sidebar_status.is_some();
    let renders_status = summary.as_ref().is_some_and(|s| s.renders_status);
    let status_slot = if let Some(render) = &sidebar_status {
        let render = render.clone();
        view()
            .test_id("sidebar-row-status-slot")
            .flex_none()
            .w(px(dimension::ICON))
            .h(px(dimension::ICON))
            .items_center()
            .justify_center()
            .child(dynamic(move || render()))
            .into_element()
    } else if !renders_status && let Some(status) = status {
        style::animated_status_light(status, dimension::ICON, space::XS)
            .test_id("sidebar-row-status-slot")
            .into_element()
    } else {
        view()
            .test_id("sidebar-row-status-slot")
            .flex_none()
            .w(px(0.0))
            .h(px(dimension::ICON))
            .into_element()
    };

    let a11y_res = resource.clone();
    let base_a11y = summary.as_ref().map(|s| s.accessibility);
    let a11y = computed(move || {
        let mut parts = vec![base_a11y.map_or_else(|| a11y_res.key.clone(), |label| label.get())];
        if !renders_status && let Some(status_memo) = status {
            let s = status_memo.get();
            if s != StatusLight::Normal {
                let status_str = copy.with(|i| i.borrow_mut().tr(status_message(s), &[]));
                if !parts[0].contains(&status_str) {
                    parts.push(status_str);
                }
            }
        }
        if let Some(place_msg) = placement_label(placement.get()) {
            parts.push(copy.with(|i| i.borrow_mut().tr_ref(place_msg, &[])));
        }
        parts.join(" · ")
    });

    sidebar_open_row_button(
        "sidebar-panel-row",
        resource,
        host,
        blocked,
        compact,
        placement,
        title,
        a11y,
        status_slot,
        !has_sidebar_status,
        leading_icon.into_element(),
        drag_spec,
        grouped,
    )
}

#[allow(clippy::too_many_arguments)]
fn sidebar_open_row_button(
    test_id: &'static str,
    resource: ResourceKey,
    host: HostBridge,
    blocked: Memo<bool>,
    compact: Memo<bool>,
    placement: Memo<SessionPlacement>,
    title: Memo<String>,
    a11y: Memo<String>,
    status_slot: AnyElement,
    fixed_icon_slot: bool,
    leading_icon: AnyElement,
    drag_spec: Option<RowDragSpec>,
    grouped: bool,
) -> impl IntoElement {
    let row_ref = element_ref();
    if let Some(spec) = &drag_spec {
        spec.register(row_ref);
    }
    let icon_slot = view()
        .test_id("sidebar-row-icon-slot")
        .flex_none()
        .h(px(dimension::ICON))
        .style_when(move || fixed_icon_slot, |s| s.w(px(dimension::ICON)))
        .items_center()
        .justify_center()
        .child(leading_icon);
    let content = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .child(
            view()
                .flex_row()
                .flex_none()
                .items_center()
                .mr(px(dimension::DETAIL_GAP))
                .child(status_slot)
                .child(icon_slot),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .tooltip(tooltip(move || title.get()))
                .child(text(move || title.get()).w_full().truncate()),
        );
    let content = match drag_spec.clone() {
        Some(spec) => spec.attach(content),
        None => content,
    };
    let copy = host.snapshot.locale;
    let menu_service = host.service::<TabMenuService>();
    let row = nsh_base::button()
        .element_ref(&row_ref)
        .test_id(test_id)
        .w_full()
        .min_w(px(0.0))
        .min_h(px(34.0))
        .style_when(move || compact.get(), |s| s.min_h(px(MOBILE_SESSION_ROW)))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(space::XS))
        .px(px(if grouped { 8.0 } else { 11.5 }))
        .py(px(space::XS))
        .rounded(px(if grouped { 9.0 } else { 10.0 }))
        .border(px(0.5))
        .border_color(AdaptiveColor::TRANSPARENT)
        .modern_type(typography::WORKSPACE)
        .text_color(style::color(ColorRole::Body))
        .hover(|s| {
            s.bg(style::neutral(surface::GLASS_FILL))
                .text_color(style::color(ColorRole::Text))
                .selected(|s| {
                    s.bg(style::color(ColorRole::SelectedRow))
                        .border_color(style::neutral(surface::GLASS_EDGE))
                        .text_color(style::color(ColorRole::Text))
                })
        })
        .active(|s| s.bg(style::line_border()))
        .focus_visible(|s| {
            s.bg(style::focus_surface())
                .text_color(style::color(ColorRole::Text))
        })
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .selected(move || placement.get() == SessionPlacement::Active)
        .selected_style(|s| {
            s.bg(style::color(ColorRole::SelectedRow))
                .border_color(style::neutral(surface::GLASS_EDGE))
                .text_color(style::color(ColorRole::Text))
                .font_weight(weight::SELECTED_ROW)
        })
        .style_when(
            move || placement.get() == SessionPlacement::Active,
            |s| s.shadow(style::glass_lifted_shadows()),
        )
        .style_when(
            move || placement.get() == SessionPlacement::Active && dark(),
            |s| s.shadow(style::glass_lifted_shadows_for(true)),
        )
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .style_when(
            {
                let spec = drag_spec.clone();
                move || spec.as_ref().is_some_and(RowDragSpec::is_source)
            },
            |s| s.opacity(0.45),
        )
        .style_when(
            {
                let spec = drag_spec.clone();
                move || spec.as_ref().is_some_and(RowDragSpec::is_target)
            },
            |s| s.bg(style::tint(ColorRole::Accent, 0.10)),
        )
        .accessibility_label(move || Some(a11y.get().into()))
        .on_press({
            let host = host.clone();
            let resource = resource.clone();
            move || {
                if blocked.get_untracked() {
                    return;
                }
                dispatch_row_press(&host, &resource, placement.get_untracked());
            }
        })
        .child(content);
    let row_el = row.into_element();
    if let Some(menu) = menu_service {
        (menu.wrap_row)(resource, copy, blocked, row_ref, row_el)
    } else {
        row_el
    }
}

fn placement_label(placement: SessionPlacement) -> Option<crate::i18n::SessionsMessage> {
    match placement {
        SessionPlacement::Active => Some(crate::i18n::SessionsMessage::NavigatorSessionStateActive),
        SessionPlacement::Open => Some(crate::i18n::SessionsMessage::NavigatorSessionStateOpen),
        SessionPlacement::Tucked => Some(crate::i18n::SessionsMessage::NavigatorSessionStateTucked),
        SessionPlacement::History => None,
    }
}

fn status_message(status: StatusLight) -> MessageId {
    match status {
        StatusLight::Error => MessageId::NavigatorStatusError,
        StatusLight::Running => MessageId::NavigatorStatusRunning,
        StatusLight::Done => MessageId::NavigatorStatusDone,
        StatusLight::Normal => MessageId::NavigatorStatusNormal,
    }
}
