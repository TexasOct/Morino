//! Current-workspace session list mounted inside the shell sidebar.
//!
//! Keeps open workspace panels visually grouped above closed history sessions,
//! exposing active/open/tucked/draft and runtime/permission states through
//! neutral frame facts and localized copy.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::SessionKey;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    button::toolbar_icon_button,
    design::FeedbackLevel,
    menu::tooltip,
    style::{
        self, ColorRole, ModernStyled, StatusLight, dimension, motion, shape, space, typography,
        weight,
    },
};
use octarium_ui_surface::{
    frame::navigation_blocked,
    plugin::{HostBridge, HostCommand, PlacementHint, SurfaceSlot},
};

use super::{SessionBinding, identity};
use crate::window::tab::SessionTab;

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

    let has_workspace = computed(move || scope.get().workspace.is_some());
    let has_service = computed(move || {
        let current = scope.get();
        host.snapshot.connected.get()
            && current.workspace.is_some()
            && current.service.is_some()
    });
    let has_handle = state.handle.is_some();
    let drafts_busy = state.drafts.busy;
    let awaiting_create = state.awaiting_create;
    let create_disabled = computed(move || {
        !has_handle
            || !has_service.get()
            || blocked.get()
            || drafts_busy.get()
            || awaiting_create.get().is_some()
            || store.with(|s| s.creating.is_some())
    });

    let placements = host.snapshot.placements;
    let tucked_resources = host.snapshot.tucked_resources;
    let visible_resources = host.snapshot.visible_resources;
    let active_resource = host.snapshot.active_resource;

    let open_keys = computed(move || {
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
                    open_set.iter().any(|(item, _)| item == &res)
                        || tucked_set.contains(&res)
                })
                .map(|row| row.key.clone())
                .collect::<Vec<_>>()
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
                    !open_set.iter().any(|(item, _)| item == &res)
                        && !tucked_set.contains(&res)
                })
                .map(|row| row.key.clone())
                .collect::<Vec<_>>()
        })
    });

    let total_empty = computed(move || open_keys.get().is_empty() && history_keys.get().is_empty());

    let create_state = state.clone();
    let create_host = host.clone();
    let header = view()
        .test_id("sidebar-workspace-sessions")
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(space::XS))
        .pt(px(space::SM))
        .pb(px(space::XXS))
        .px(px(dimension::SIDEBAR_ROW_INSET_X))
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
        .child(
            view()
                .tooltip(tooltip(move || {
                    copy.with(|i| i.borrow_mut().tr(MessageId::ShellCreateSession, &[]))
                }))
                .child(
                    toolbar_icon_button("plus", dimension::SIDEBAR_ROW_ACTION)
                        .test_id("sidebar-create-session")
                        .disabled_style(move |s| {
                            s.opacity(move || {
                                style::availability_opacity(create_disabled.get(), 1.0)
                            })
                        })
                        .disabled(move || create_disabled.get())
                        .accessibility_label(move || {
                            Some(
                                copy.with(|i| i.borrow_mut().tr(MessageId::ShellCreateSession, &[]))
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
                            create_state.awaiting_leaf.set(None);
                            if let Err(error) = crate::window::create_session(
                                handle,
                                workspace,
                                create_state.awaiting_create,
                                None,
                                |_, _| {},
                            ) {
                                create_host.dispatch(HostCommand::ShowToast {
                                    message: octarium_i18n::message::UiText::verbatim(error),
                                    level: FeedbackLevel::Error,
                                });
                            }
                        }),
                ),
        );

    let open_state = state.clone();
    let open_host = host.clone();
    let open_group = view()
        .test_id("sidebar-open-sessions")
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(shape::WORKSPACE_ROW))
        .bg(style::tile_surface())
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .style_when(move || open_keys.get().is_empty(), |s| s.hidden())
        .child(each(
            move || open_keys.get(),
            |key| key.clone(),
            move |key, _| {
                session_row(
                    key.get_untracked(),
                    open_state.clone(),
                    open_host.clone(),
                    blocked,
                    compact,
                    placements,
                    tucked_resources,
                    visible_resources,
                    active_resource,
                )
            },
        ));

    let history_state = state.clone();
    let history_host = host;
    let history_group = view()
        .test_id("sidebar-history-sessions")
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(2.0))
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
                )
            },
        ));

    view()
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
                .px(px(dimension::SIDEBAR_ROW_INSET_X))
                .py(px(space::XS))
                .modern_type(typography::SECONDARY)
                .text_color(style::color(ColorRole::Quiet))
            },
        ))
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn session_row(
    key: SessionKey,
    state: Rc<SessionBinding>,
    host: HostBridge,
    blocked: Memo<bool>,
    compact: Memo<bool>,
    placements: Memo<Vec<(octarium_ui_surface::plugin::ResourceKey, u64)>>,
    tucked_resources: Memo<Vec<octarium_ui_surface::plugin::ResourceKey>>,
    visible_resources: Memo<Vec<octarium_ui_surface::plugin::ResourceKey>>,
    active_resource: Memo<Option<octarium_ui_surface::plugin::ResourceKey>>,
) -> impl IntoElement {
    let store = state.window.store;
    let copy = host.snapshot.locale;
    let resource = identity::resource(&key);
    let status = state.tab_status(Some(key.clone()));

    let placement_res = resource.clone();
    let placement = computed(move || {
        if tucked_resources.get().contains(&placement_res) {
            SessionPlacement::Tucked
        } else if active_resource.get().as_ref() == Some(&placement_res)
            || visible_resources.get().contains(&placement_res)
        {
            if active_resource.get().as_ref() == Some(&placement_res) {
                SessionPlacement::Active
            } else {
                SessionPlacement::Open
            }
        } else if placements.get().iter().any(|(r, _)| r == &placement_res) {
            SessionPlacement::Open
        } else {
            SessionPlacement::History
        }
    });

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
                i.borrow_mut()
                    .tr(MessageId::NavigatorSessionStateAwaitingPermission, &[])
            }));
        } else {
            let s = status.get();
            if s != StatusLight::Normal {
                parts.push(copy.with(|i| i.borrow_mut().tr(status_message(s), &[])));
            }
        }
        if has_draft.get() {
            parts.push(
                copy.with(|i| i.borrow_mut().tr(MessageId::NavigatorSessionStateDraft, &[])),
            );
        }
        if let Some(place_msg) = placement_label(placement.get()) {
            parts.push(copy.with(|i| i.borrow_mut().tr(place_msg, &[])));
        }
        parts.join(" · ")
    });

    let press_resource = resource;
    let press_host = host;
    let light_visible = computed(move || awaiting_perm.get() || status.get() != StatusLight::Normal);
    let badge_label = computed(move || {
        if awaiting_perm.get() {
            return Some((
                copy.with(|i| {
                    i.borrow_mut()
                        .tr(MessageId::NavigatorSessionStateAwaitingPermission, &[])
                }),
                ColorRole::Warning,
            ));
        }
        if has_draft.get() {
            return Some((
                copy.with(|i| i.borrow_mut().tr(MessageId::NavigatorSessionStateDraft, &[])),
                ColorRole::Muted,
            ));
        }
        placement_label(placement.get()).map(|msg| {
            let tone = if placement.get() == SessionPlacement::Active {
                ColorRole::Text
            } else {
                ColorRole::Quiet
            };
            (copy.with(|i| i.borrow_mut().tr(msg, &[])), tone)
        })
    });

    nsh_base::button()
        .test_id("sidebar-session-row")
        .w_full()
        .min_w(px(0.0))
        .min_h(px(dimension::WORKSPACE_ROW_MIN))
        .style_when(
            move || compact.get(),
            |s| s.min_h(px(dimension::MOBILE_TOUCH)),
        )
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(space::XS))
        .px(px(dimension::SIDEBAR_ROW_INSET_X))
        .py(px(space::XS))
        .rounded(px(shape::WORKSPACE_ROW))
        .border(px(dimension::BORDER))
        .border_color(AdaptiveColor::TRANSPARENT)
        .modern_type(typography::WORKSPACE)
        .text_color(style::color(ColorRole::Body))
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
        .focus_visible(|s| {
            s.outline(px(dimension::FOCUS_RING))
                .outline_color(style::color(ColorRole::Focus))
        })
        .disabled_style(move |s| {
            s.opacity(move || style::availability_opacity(blocked.get(), 1.0))
        })
        .disabled(move || blocked.get())
        .selected(move || placement.get() == SessionPlacement::Active)
        .selected_style(|s| {
            s.bg(style::color(ColorRole::SelectedRow))
                .border_color(style::line_border())
                .text_color(style::color(ColorRole::Text))
                .font_weight(weight::SELECTED_ROW)
        })
        .style_when(
            move || placement.get() == SessionPlacement::Active,
            |s| s.shadow(style::selected_row_shadows()),
        )
        .style_when(
            move || placement.get() == SessionPlacement::Active && dark(),
            |s| s.shadow(style::selected_row_shadows_for(true)),
        )
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .accessibility_label(move || Some(a11y.get().into()))
        .on_press(move || {
            if blocked.get_untracked() {
                return;
            }
            match placement.get_untracked() {
                SessionPlacement::Tucked => {
                    press_host.dispatch(HostCommand::RestoreTucked(press_resource.clone()));
                }
                SessionPlacement::Active | SessionPlacement::Open => {
                    press_host.dispatch(HostCommand::FocusPanel(press_resource.clone()));
                }
                SessionPlacement::History => {
                    press_host.dispatch(HostCommand::OpenPanel {
                        slot: SurfaceSlot::Tiling,
                        resource: press_resource.clone(),
                        placement: PlacementHint::Companion,
                    });
                }
            }
        })
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap(px(space::XS))
                .child(when(
                    move || light_visible.get(),
                    move || {
                        view()
                            .flex_none()
                            .child(if awaiting_perm.get() {
                                style::icon("circle-dot")
                                    .size(px(10.0))
                                    .text_color(style::color(ColorRole::Warning))
                                    .into_element()
                            } else {
                                style::status_light(status).into_element()
                            })
                    },
                ))
                .child(
                    view()
                        .flex_none()
                        .w(px(dimension::COMPACT_ICON + 2.0))
                        .h(px(dimension::COMPACT_ICON + 2.0))
                        .items_center()
                        .justify_center()
                        .child(leading_icon),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .tooltip(tooltip(move || title.get()))
                        .child(text(move || title.get()).w_full().truncate()),
                ),
        )
        .child(when(
            move || badge_label.get().is_some(),
            move || {
                text(move || badge_label.get().map(|(label, _)| label).unwrap_or_default())
                    .flex_none()
                    .modern_type(typography::WORKSPACE_METADATA)
                    .text_color(style::color(
                        badge_label
                            .get()
                            .map_or(ColorRole::Muted, |(_, tone)| tone),
                    ))
            },
        ))
}

fn placement_label(placement: SessionPlacement) -> Option<MessageId> {
    match placement {
        SessionPlacement::Active => Some(MessageId::NavigatorSessionStateActive),
        SessionPlacement::Open => Some(MessageId::NavigatorSessionStateOpen),
        SessionPlacement::Tucked => Some(MessageId::NavigatorSessionStateTucked),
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
