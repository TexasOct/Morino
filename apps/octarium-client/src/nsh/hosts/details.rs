//! Host-scoped catalog details and host-level project inspection in the host manager.

use nsh_core::prelude::*;
use octarium_api::{ServiceId, snapshots::RegistryVersion};
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::badge::{connection_dot, count_badge};
use octarium_ui_kit::button::with_availability;
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled, dimension, motion, shape, space, typography, weight,
};
use octarium_ui_kit::surface::item_card;
use octarium_ui_surface::frame::dialog::{self, Action};
use octarium_ui_workspace::{
    hosts::{HostConnectionPhase, host_connection_phase},
    runtime::HostReply,
    snapshot::{ATTACHED_DAEMON_ROW, DaemonRow, HostChange, LOCAL_DAEMON_ROW},
};

use super::{
    editor::{action, connection_action, localize},
    manager::{HostManager, Page},
};
use crate::{
    daemon::{ProfileCatalog, ProfileId},
    nsh::{
        app::{AddProjectTrigger, Locale},
        shell::ShellState,
    },
    runtime::WorkspaceHandle,
};

#[derive(Clone, PartialEq)]
pub(super) enum HostTarget {
    Local,
    Attached,
    Remote(ProfileId),
}

impl HostTarget {
    pub(super) fn row<'a>(&self, rows: &'a [DaemonRow]) -> Option<&'a DaemonRow> {
        rows.iter().find(|row| match self {
            Self::Local => row.key == LOCAL_DAEMON_ROW,
            Self::Attached => row.key == ATTACHED_DAEMON_ROW,
            Self::Remote(id) => row.id.as_ref() == Some(id),
        })
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct HostScope {
    service: ServiceId,
    version: RegistryVersion,
}

impl HostScope {
    pub(super) fn capture(row: Option<&DaemonRow>) -> Option<Self> {
        let row = row?;
        if !row.connected || !row.can_manage_host {
            return None;
        }
        Some(Self {
            service: row.service.clone()?,
            version: row.registry_version.clone()?,
        })
    }

    pub(super) fn send(
        self,
        state: &ShellState,
        target: &HostTarget,
        change: HostChange,
    ) -> Result<HostReply, String> {
        let current = state
            .link
            .model
            .with_untracked(|model| Self::capture(target.row(&model.daemons)));
        if current.as_ref() != Some(&self) {
            return Err("The host or project list changed. Open its settings again.".into());
        }
        let handle = state
            .link
            .connection
            .as_ref()
            .and_then(|conn| conn.feature::<WorkspaceHandle>())
            .ok_or("Daemon connection unavailable")?;
        handle.change_host(self.service, self.version, change)
    }
}

pub(super) struct Detail<'a, B> {
    pub(super) state: &'a ShellState,
    pub(super) manager: HostManager,
    pub(super) copy: Locale,
    pub(super) blocked: B,
}

impl<B: Fn() -> bool + Copy + 'static> Detail<'_, B> {
    pub(super) fn host(
        &self,
        body: View,
        target: HostTarget,
        catalog: Option<&ProfileCatalog>,
    ) -> View {
        let Self {
            state,
            manager,
            copy,
            blocked,
        } = *self;
        let model = state.link.model.get();
        let row = target.row(&model.daemons);
        let scope = HostScope::capture(row);
        let record = match &target {
            HostTarget::Local | HostTarget::Attached => None,
            HostTarget::Remote(id) => catalog.and_then(|c| c.get(id)),
        };
        let name = record
            .map(|r| r.configuration.label.clone())
            .or_else(|| row.and_then(|r| r.hostname.clone()))
            .unwrap_or_else(|| {
                localize(
                    copy,
                    match &target {
                        HostTarget::Local => MessageId::NavigatorHostLocal,
                        HostTarget::Attached => MessageId::NavigatorHostAttached,
                        HostTarget::Remote(_) => MessageId::NavigatorHostRemote,
                    },
                )
            });
        let connected = row.is_some_and(|r| r.connected);
        let connecting = row.is_some_and(|r| r.connecting);
        let startup = row.is_some_and(|row| row.primary);
        let mut hero = item_card()
            .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
            .border(px(dimension::BORDER))
            .border_color(style::surface_border())
            .bg(style::surface_tint())
            .gap(px(space::SM))
            .style_when(style::is_touch_layout, |s| {
                s.gap(px(space::MOBILE_SECTION_GAP))
            })
            .child(
                view()
                    .flex_col()
                    .gap(px(space::XXS))
                    .child(
                        text(name.clone())
                            .modern_type(typography::HEADING)
                            .style_when(style::is_touch_layout, |s| {
                                s.modern_type(typography::MOBILE_BAR_TITLE)
                            })
                            .font_weight(weight::STRONG)
                            .text_color(style::color(ColorRole::Text))
                            .truncate(),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(dimension::DETAIL_GAP))
                            .child(connection_dot(move || connected))
                            .child(
                                text(localize(copy, status(row)))
                                    .modern_secondary()
                                    .style_when(style::is_touch_layout, |s| {
                                        s.modern_type(typography::MOBILE_META)
                                    }),
                            ),
                    ),
            );
        match &target {
            HostTarget::Local | HostTarget::Attached => {
                let retry = state.link.connection.clone();
                let edit_target = target.clone();
                let retry_name = name.clone();
                hero = hero
                    .child(
                        text(localize(copy, MessageId::NavigatorHostPrivateConnection))
                            .modern_secondary(),
                    )
                    .child(
                        dialog::actions()
                            .child(action(
                                copy,
                                MessageId::NavigatorHostName,
                                {
                                    let disabled = scope.is_none();
                                    move || blocked() || disabled
                                },
                                {
                                    let disabled = scope.is_none();
                                    move || manager.busy.get() || disabled
                                },
                                {
                                    let scope = scope.clone();
                                    move || {
                                        if let Some(scope) = scope.clone() {
                                            manager.edit_name(
                                                edit_target.clone(),
                                                scope,
                                                None,
                                                name.clone(),
                                            );
                                        }
                                    }
                                },
                            ))
                            .child((startup && connected).then(|| {
                                let pair_state = state.clone();
                                let pair_target = target.clone();
                                with_availability(
                                    dialog::action("link", Action::Primary)
                                        .test_id("host-pair-device-button")
                                        .accessibility_label(move || {
                                            Some(
                                                localize(copy, MessageId::NavigatorPairNewDevice)
                                                    .into(),
                                            )
                                        })
                                        .disabled(blocked)
                                        .on_press(move || {
                                            manager
                                                .host_pairing
                                                .begin(&pair_state, pair_target.clone());
                                            manager.show(Page::PairHost {
                                                target: pair_target.clone(),
                                                return_to_details: true,
                                            });
                                        })
                                        .child(text(move || {
                                            localize(copy, MessageId::NavigatorPairNewDevice)
                                        })),
                                    computed(move || manager.busy.get()),
                                )
                            }))
                            .child((startup && !connected && retry.is_some()).then(|| {
                                connection_action(
                                    copy,
                                    MessageId::NavigatorHostRetry,
                                    retry_name,
                                    move || blocked() || connecting,
                                    move || manager.busy.get() || connecting,
                                    move || {
                                        if let Some(conn) = &retry {
                                            let _ = conn.reconnect();
                                        }
                                    },
                                )
                            })),
                    );
            }
            HostTarget::Remote(id) => {
                if let Some(record) = record {
                    let edit = record.clone();
                    let id = id.clone();
                    let connection = state.link.connection.clone();
                    let unsupported = record.configuration.endpoint.is_unsupported();
                    let shares_local = row.is_some_and(|row| row.key == LOCAL_DAEMON_ROW);
                    let edit_target = target.clone();
                    let host_name = row
                        .and_then(|r| r.hostname.clone())
                        .unwrap_or_else(|| name.clone());
                    let can_pair = connected && row.is_some_and(|r| r.can_manage_pairing);
                    hero = hero.child(
                        dialog::actions()
                            .child(action(
                                copy,
                                MessageId::NavigatorHostEdit,
                                blocked,
                                move || manager.busy.get(),
                                move || manager.show(Page::Edit(edit.clone())),
                            ))
                            .child(can_pair.then(|| {
                                let pair_state = state.clone();
                                let pair_target = target.clone();
                                with_availability(
                                    dialog::action("link", Action::Primary)
                                        .test_id("host-pair-device-button")
                                        .accessibility_label(move || {
                                            Some(
                                                localize(copy, MessageId::NavigatorPairNewDevice)
                                                    .into(),
                                            )
                                        })
                                        .disabled(blocked)
                                        .on_press(move || {
                                            manager
                                                .host_pairing
                                                .begin(&pair_state, pair_target.clone());
                                            manager.show(Page::PairHost {
                                                target: pair_target.clone(),
                                                return_to_details: true,
                                            });
                                        })
                                        .child(text(move || {
                                            localize(copy, MessageId::NavigatorPairNewDevice)
                                        })),
                                    computed(move || manager.busy.get()),
                                )
                            }))
                            .child(scope.clone().map(|scope| {
                                action(
                                    copy,
                                    MessageId::NavigatorHostRenameAdvertised,
                                    blocked,
                                    move || manager.busy.get(),
                                    move || {
                                        manager.edit_name(
                                            edit_target.clone(),
                                            scope.clone(),
                                            None,
                                            host_name.clone(),
                                        )
                                    },
                                )
                            }))
                            .child((!shares_local && !(connected && can_pair)).then(|| {
                                connection_action(
                                    copy,
                                    if connected {
                                        MessageId::NavigatorHostDisconnect
                                    } else if startup {
                                        MessageId::NavigatorHostRetry
                                    } else {
                                        MessageId::NavigatorHostConnect
                                    },
                                    name.clone(),
                                    move || blocked() || connecting || unsupported,
                                    move || manager.busy.get() || connecting || unsupported,
                                    move || {
                                        if let Some(connection) = &connection {
                                            if connected {
                                                if let Some(error) =
                                                    connection.disconnect_daemon(id.clone()).err()
                                                {
                                                    manager.fail(error);
                                                } else {
                                                    manager.clear_error();
                                                }
                                            } else if startup {
                                                let _ = connection.reconnect();
                                            } else {
                                                manager.enqueue_host(
                                                    connection.connect_daemon(id.clone()),
                                                    None,
                                                );
                                            }
                                        }
                                    },
                                )
                            })),
                    );
                }
            }
        }
        let mut body = body.child(hero);
        if matches!(target, HostTarget::Local) {
            body = body.child(
                manager
                    .secure_listener
                    .row(state, manager.busy, copy, blocked),
            );
        }
        let can_manage_pairing = connected
            && row.is_some_and(|r| r.can_manage_pairing)
            && (matches!(target, HostTarget::Remote(_)) || startup);
        if can_manage_pairing {
            let current_device_id = row
                .and_then(|r| r.endpoint.paired_device_id())
                .map(str::to_owned);
            body = body.child(style::divider()).child(
                manager.host_pairing.paired_devices_section(
                    state,
                    current_device_id,
                    copy,
                    blocked,
                    None,
                ),
            );
        }
        if let Some(error) = row.and_then(|r| r.error.as_ref()).filter(|_| !connected) {
            body = body.child(text(error.clone()).modern_secondary());
        }
        let archived = manager.show_archived.get();
        let project_count = row
            .filter(|r| r.registry_version.is_some())
            .map(|r| r.projects.iter().filter(|p| p.archived == archived).count());
        body = body.child(style::divider()).child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .child(
                    text(localize(
                        copy,
                        if archived {
                            MessageId::NavigatorHostArchivedProjects
                        } else {
                            MessageId::NavigatorProjects
                        },
                    ))
                    .modern_type(typography::HEADING)
                    .style_when(style::is_touch_layout, |s| {
                        s.modern_type(typography::MOBILE_UI)
                            .font_weight(weight::STRONG)
                    }),
                )
                .child(when(
                    move || project_count.is_some(),
                    move || count_badge(move || project_count.unwrap_or(0).to_string()),
                )),
        );
        if let Some(row) = row.filter(|r| r.registry_version.is_some()) {
            if !connected {
                body = body.child(
                    text(localize(copy, MessageId::NavigatorHostProjectsCached)).modern_secondary(),
                );
            }
            let mut projects: Vec<_> = row
                .projects
                .iter()
                .filter(|p| p.archived == archived)
                .collect();
            projects.sort_by(|a, b| {
                a.title
                    .cmp(&b.title)
                    .then_with(|| a.id.as_str().cmp(b.id.as_str()))
            });
            if projects.is_empty() {
                body = body.child(
                    text(localize(
                        copy,
                        if archived {
                            MessageId::NavigatorHostArchivedEmpty
                        } else {
                            MessageId::NavigatorNoProjects
                        },
                    ))
                    .modern_secondary(),
                );
            }
            if !projects.is_empty() {
                let mut list = view().flex_col().w_full().gap(px(space::XS));
                for project in projects {
                    let target = target.clone();
                    let id = project.id.clone();
                    let title = project.title.clone();
                    let label_title = title.clone();
                    let row_btn = style::press_feedback(
                        with_availability(
                            nsh_base::button()
                                .flex_row()
                                .w_full()
                                .min_w(px(0.0))
                                .min_h(px(dimension::CONTROL_HEIGHT))
                                .style_when(style::is_touch_layout, |s| {
                                    s.min_h(px(dimension::MOBILE_ROW_HEIGHT))
                                        .px(px(space::MOBILE_ROW_INSET_X))
                                })
                                .px(px(space::MD))
                                .py(px(space::SM))
                                .gap(px(space::SM))
                                .items_center()
                                .justify_between()
                                .bg(style::surface_tint())
                                .border(px(dimension::BORDER))
                                .border_color(style::surface_border())
                                .adaptive_rounded(shape::CONTROL, shape::MOBILE_ROW)
                                .hover(|s| s.bg(style::wash_surface()))
                                .active(|s| s.bg(style::line_border()))
                                .focus_visible(|s| {
                                    s.outline(px(dimension::FOCUS_RING))
                                        .outline_color(style::color(ColorRole::Focus))
                                })
                                .accessibility_label(move || Some(label_title.clone().into()))
                                .disabled(blocked)
                                .on_press(move || {
                                    manager.show(Page::Project(target.clone(), id.clone()))
                                })
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .items_center()
                                        .gap(px(space::SM))
                                        .child(
                                            style::adaptive_icon(
                                                "folder",
                                                dimension::ICON,
                                                dimension::MOBILE_ICON_MD,
                                            )
                                            .flex_none()
                                            .text_color(style::color(ColorRole::Muted))
                                            .accessibility_elements_hidden(true),
                                        )
                                        .child(
                                            text(title)
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .modern_type(typography::PROJECT)
                                                .style_when(style::is_touch_layout, |s| {
                                                    s.modern_type(typography::MOBILE_UI)
                                                })
                                                .text_color(style::color(ColorRole::Text))
                                                .truncate(),
                                        ),
                                )
                                .child(
                                    style::adaptive_icon(
                                        "chevron-right",
                                        dimension::COMPACT_ICON,
                                        dimension::MOBILE_ICON_XS,
                                    )
                                    .flex_none()
                                    .text_color(style::color(ColorRole::Quiet))
                                    .accessibility_elements_hidden(true),
                                ),
                            computed(move || manager.busy.get()),
                        ),
                        motion::ROW_PRESS_SCALE,
                    );
                    list = list.child(row_btn);
                }
                body = body.child(list);
            }
        } else {
            body = body.child(
                text(localize(
                    copy,
                    if connected {
                        MessageId::NavigatorHostProjectsPending
                    } else {
                        MessageId::NavigatorHostProjectsUnavailable
                    },
                ))
                .modern_secondary(),
            );
        }
        let add_project_key = row
            .filter(|r| r.connected && !archived)
            .map(|r| r.key.clone());
        let add_project_trigger = use_context::<AddProjectTrigger>();
        body.child(style::divider()).child(
            dialog::actions()
                .justify_between()
                .child(action(
                    copy,
                    MessageId::NavigatorHostBack,
                    blocked,
                    move || manager.busy.get(),
                    move || manager.show(Page::List),
                ))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(space::SM))
                        .style_when(style::is_touch_layout, |s| {
                            s.gap(px(space::MOBILE_TOOLBAR_GAP))
                        })
                        .child(action(
                            copy,
                            if archived {
                                MessageId::NavigatorProjects
                            } else {
                                MessageId::NavigatorHostArchivedProjects
                            },
                            blocked,
                            move || manager.busy.get(),
                            move || {
                                manager.clear_error();
                                manager.show_archived.set(!archived);
                            },
                        ))
                        .child(
                            add_project_key
                                .zip(add_project_trigger)
                                .map(|(host_key, trigger)| {
                                    action(
                                        copy,
                                        MessageId::NavigatorAddProjectFolder,
                                        blocked,
                                        move || manager.busy.get(),
                                        move || {
                                            manager.close();
                                            (trigger.0)(Some(host_key.clone()));
                                        },
                                    )
                                }),
                        ),
                ),
        )
    }

    pub(super) fn project(&self, mut body: View, target: HostTarget, id: ProjectId) -> View {
        let Self {
            state,
            manager,
            copy,
            blocked,
        } = *self;
        let model = state.link.model.get();
        let row = target.row(&model.daemons);
        let back = target.clone();
        let buttons = dialog::actions().child(action(
            copy,
            MessageId::NavigatorHostBack,
            blocked,
            move || manager.busy.get(),
            move || manager.show(Page::Details(back.clone())),
        ));
        let Some((row, project)) =
            row.and_then(|row| row.projects.iter().find(|p| p.id == id).map(|p| (row, p)))
        else {
            return body
                .child(
                    text(localize(copy, MessageId::NavigatorHostProjectsUnavailable))
                        .modern_secondary(),
                )
                .child(buttons);
        };
        body = body.child(text(project.title.clone()).modern_type(typography::HEADING));
        if project.archived || !row.connected {
            body = body.child(
                text(localize(
                    copy,
                    if !row.connected {
                        MessageId::NavigatorHostProjectsCached
                    } else {
                        MessageId::NavigatorHostProjectArchived
                    },
                ))
                .modern_secondary(),
            );
        }
        let mut workspaces: Vec<_> = row
            .workspaces
            .iter()
            .filter(|w| w.project_id == id)
            .collect();
        workspaces.sort_by(|a, b| a.title.cmp(&b.title));
        body = body.children(workspaces.iter().map(|workspace| {
            let state = state.clone();
            let key = workspace.key.clone();
            let connected = row.connected;
            with_availability(
                dialog::action("folder", Action::Neutral)
                    .disabled(move || blocked() || !connected)
                    .on_press(move || {
                        manager.close();
                        if !state.blocked()
                            && let Some(connection) = &state.link.connection
                            && connection
                                .select_with_hints(key.clone(), Vec::new())
                                .is_ok()
                        {
                            state.overlay.set(false);
                        }
                    })
                    .child(text(workspace.title.clone()).truncate()),
                computed(move || manager.busy.get() || !connected),
            )
        }));
        let mut buttons = buttons;
        if workspaces.is_empty()
            && !project.archived
            && let Some(service) = row.service.clone().filter(|_| row.connected)
        {
            let (state, id) = (state.clone(), id.clone());
            buttons = buttons.child(action(
                copy,
                MessageId::NavigatorHostOpenProject,
                blocked,
                move || manager.busy.get(),
                move || {
                    manager.close();
                    state.create_default_workspace(
                        Some(service.backend.clone()),
                        id.clone(),
                        localize(copy, MessageId::WorkspaceCreateTitle),
                        None,
                    );
                },
            ));
        }
        if let Some(scope) = HostScope::capture(Some(row)).filter(|_| project.version.is_some()) {
            let archived = !project.archived;
            let rename = (
                target.clone(),
                id.clone(),
                project.title.clone(),
                scope.clone(),
            );
            let state = state.clone();
            buttons = buttons
                .child(action(
                    copy,
                    MessageId::NavigatorRenameProject,
                    blocked,
                    move || manager.busy.get(),
                    move || {
                        manager.edit_name(
                            rename.0.clone(),
                            rename.3.clone(),
                            Some(rename.1.clone()),
                            rename.2.clone(),
                        );
                    },
                ))
                .child(action(
                    copy,
                    if archived {
                        MessageId::NavigatorHostArchiveProject
                    } else {
                        MessageId::NavigatorHostRestoreProject
                    },
                    blocked,
                    move || manager.busy.get(),
                    move || {
                        manager.enqueue_host(
                            scope.clone().send(
                                &state,
                                &target,
                                HostChange::ProjectArchived {
                                    project: id.clone(),
                                    archived,
                                },
                            ),
                            None,
                        )
                    },
                ));
            if !project.archived {
                body = body.child(
                    text(localize(copy, MessageId::NavigatorHostArchiveKeepsWork))
                        .modern_secondary(),
                );
            }
        }
        body.child(buttons)
    }
}

pub(super) fn phase_message(phase: HostConnectionPhase) -> MessageId {
    match phase {
        HostConnectionPhase::Connected => MessageId::NavigatorHostOnline,
        HostConnectionPhase::Syncing => MessageId::NavigatorHostObservationUnavailable,
        HostConnectionPhase::Connecting => MessageId::NavigatorHostConnecting,
        HostConnectionPhase::Reconnecting => MessageId::NavigatorHostReconnecting,
        HostConnectionPhase::Disconnected => MessageId::NavigatorHostOffline,
        HostConnectionPhase::Unsupported => MessageId::NavigatorHostUnsupported,
    }
}

pub(super) fn status(row: Option<&DaemonRow>) -> MessageId {
    row.map_or(MessageId::NavigatorHostOffline, |row| {
        phase_message(host_connection_phase(row, false))
    })
}
