//! Host-scoped catalog details and secondary sub-pages (paired devices & projects).

use std::rc::Rc;

use nsh_base::MenuEvent;
use nsh_core::{overlay::Align, prelude::*};
use octarium_api::{ServiceId, snapshots::RegistryVersion};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    button::{ButtonTone, with_availability},
    control::{SegmentedOption, segmented_toggle},
    menu::{fit_menu_body, fit_menu_popup_style, menu_separator, reactive_menu_item},
    occlusion::menu,
    style::{self, ColorRole, ModernStyled, dimension, motion, shape, space, typography, weight},
};
use octarium_ui_surface::frame::dialog::{self, Action};
use octarium_ui_workspace::{
    hosts::{HostConnectionPhase, host_connection_phase},
    runtime::HostReply,
    snapshot::{ATTACHED_DAEMON_ROW, DaemonRow, HostChange, LOCAL_DAEMON_ROW},
};

use super::{
    editor::{action, connection_action, localize},
    manager::{HostManager, Page, PairReturn},
    style as host_style,
};
use crate::{
    daemon::{ProfileCatalog, ProfileId, ProfileRecord},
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
        let phase_id = status(row);
        let connected = row.is_some_and(|r| r.connected);
        let connecting = row.is_some_and(|r| r.connecting);
        let warning = matches!(
            phase_id,
            MessageId::NavigatorHostConnecting
                | MessageId::NavigatorHostReconnecting
                | MessageId::NavigatorHostObservationUnavailable
        );
        let startup = row.is_some_and(|row| row.primary);
        let subtitle = match &target {
            HostTarget::Local | HostTarget::Attached => {
                localize(copy, MessageId::NavigatorHostPrivateConnection)
            }
            HostTarget::Remote(_) => row
                .and_then(|r| r.endpoint.remote_address().map(|(h, p)| format!("{h}:{p}")))
                .or_else(|| {
                    record.map(|r| super::manager::endpoint_text(&r.configuration.endpoint))
                })
                .unwrap_or_else(|| localize(copy, MessageId::NavigatorHostRemote)),
        };
        let mut hero = host_style::flat_hero().child(
            view()
                .flex_col()
                .gap(px(space::XXS + 1.0))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(space::SM - 1.0))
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
                        .child(host_style::status_pill(
                            move || connected,
                            move || warning,
                            move || localize(copy, phase_id),
                        )),
                )
                .child(
                    text(subtitle)
                        .modern_secondary()
                        .style_when(
                            {
                                let is_remote = matches!(&target, HostTarget::Remote(_));
                                move || is_remote
                            },
                            |s| s.font_family(typography::KEYBOARD_FAMILY),
                        )
                        .style_when(style::is_touch_layout, |s| {
                            s.modern_type(typography::MOBILE_META)
                        })
                        .truncate(),
                ),
        );
        match &target {
            HostTarget::Local | HostTarget::Attached => {
                let retry = state.link.connection.clone();
                let edit_target = target.clone();
                let retry_name = name.clone();
                let mut acts = dialog::actions().justify_start();
                if startup && connected {
                    let pair_state = state.clone();
                    let pair_target = target.clone();
                    acts = acts.child(with_availability(
                        host_style::pill_action("link", Action::Primary)
                            .test_id("host-pair-device-button")
                            .accessibility_label(move || {
                                Some(localize(copy, MessageId::NavigatorPairNewDevice).into())
                            })
                            .disabled(blocked)
                            .on_press(move || {
                                manager.host_pairing.begin(&pair_state, pair_target.clone());
                                manager.show(Page::PairHost {
                                    target: pair_target.clone(),
                                    return_to: PairReturn::Details,
                                });
                            })
                            .child(text(move || {
                                localize(copy, MessageId::NavigatorPairNewDevice)
                            })),
                        computed(move || manager.busy.get()),
                    ));
                } else if startup && !connected && retry.is_some() {
                    acts = acts.child(connection_action(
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
                    ));
                }
                let disabled = scope.is_none();
                acts = acts.child(action(
                    copy,
                    MessageId::NavigatorHostName,
                    move || blocked() || disabled,
                    move || manager.busy.get() || disabled,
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
                ));
                hero = hero.child(acts);
            }
            HostTarget::Remote(id) => {
                if let Some(record) = record {
                    let edit = record.clone();
                    let id = id.clone();
                    let connection = state.link.connection.clone();
                    let unsupported = record.configuration.endpoint.is_unsupported();
                    let is_paired = matches!(
                        record.configuration.endpoint,
                        crate::daemon::ProfileEndpoint::PairedTls { .. }
                    );
                    let shares_local = row.is_some_and(|row| row.key == LOCAL_DAEMON_ROW);
                    let edit_target = target.clone();
                    let host_name = row
                        .and_then(|r| r.hostname.clone())
                        .unwrap_or_else(|| name.clone());
                    let can_pair = connected && row.is_some_and(|r| r.can_manage_pairing);
                    let mut acts = dialog::actions().justify_start();
                    if can_pair {
                        let pair_state = state.clone();
                        let pair_target = target.clone();
                        acts = acts.child(with_availability(
                            host_style::pill_action("link", Action::Primary)
                                .test_id("host-pair-device-button")
                                .accessibility_label(move || {
                                    Some(localize(copy, MessageId::NavigatorPairNewDevice).into())
                                })
                                .disabled(blocked)
                                .on_press(move || {
                                    manager.host_pairing.begin(&pair_state, pair_target.clone());
                                    manager.show(Page::PairHost {
                                        target: pair_target.clone(),
                                        return_to: PairReturn::Details,
                                    });
                                })
                                .child(text(move || {
                                    localize(copy, MessageId::NavigatorPairNewDevice)
                                })),
                            computed(move || manager.busy.get()),
                        ));
                    } else if !shares_local && !connected {
                        acts = acts.child(connection_action(
                            copy,
                            if startup {
                                MessageId::NavigatorHostRetry
                            } else {
                                MessageId::NavigatorHostConnect
                            },
                            name.clone(),
                            move || blocked() || connecting || unsupported,
                            move || manager.busy.get() || connecting || unsupported,
                            move || {
                                if let Some(connection) = &connection {
                                    if startup {
                                        let _ = connection.reconnect();
                                    } else {
                                        manager.enqueue_host(
                                            connection.connect_daemon(id.clone()),
                                            None,
                                        );
                                    }
                                }
                            },
                        ));
                    } else if !shares_local && connected && !is_paired && !can_pair {
                        acts = acts.child(connection_action(
                            copy,
                            MessageId::NavigatorHostDisconnect,
                            name.clone(),
                            move || blocked() || connecting || unsupported,
                            move || manager.busy.get() || connecting || unsupported,
                            move || {
                                if let Some(connection) = &connection {
                                    if let Some(error) =
                                        connection.disconnect_daemon(id.clone()).err()
                                    {
                                        manager.fail(error);
                                    } else {
                                        manager.clear_error();
                                    }
                                }
                            },
                        ));
                    }
                    acts = acts
                        .child(action(
                            copy,
                            MessageId::NavigatorHostEdit,
                            blocked,
                            move || manager.busy.get(),
                            move || manager.show(Page::Edit(edit.clone())),
                        ))
                        .child(detail_overflow_menu(
                            manager,
                            copy,
                            record.clone(),
                            edit_target,
                            scope.clone(),
                            host_name,
                            blocked,
                        ));
                    hero = hero.child(acts);
                }
            }
        }
        let mut body = body.child(hero);
        if let Some(error) = row.and_then(|r| r.error.as_ref()).filter(|_| !connected) {
            body = body.child(dialog::notice(
                "alert-circle",
                {
                    let err = error.clone();
                    move || err.clone()
                },
                ColorRole::Warning,
            ));
        }

        let can_manage_pairing = connected
            && row.is_some_and(|r| r.can_manage_pairing)
            && (matches!(target, HostTarget::Remote(_)) || startup);
        let active_count = row
            .filter(|r| r.registry_version.is_some())
            .map(|r| r.projects.iter().filter(|p| !p.archived).count())
            .unwrap_or(0);
        let archived_count = row
            .filter(|r| r.registry_version.is_some())
            .map(|r| r.projects.iter().filter(|p| p.archived).count())
            .unwrap_or(0);
        let has_registry = row.is_some_and(|r| r.registry_version.is_some());
        let projects_meta = if has_registry {
            if active_count > 0 || archived_count == 0 {
                active_count.to_string()
            } else {
                archived_count.to_string()
            }
        } else {
            String::new()
        };

        let mut nav_card = host_style::group_surface();
        if can_manage_pairing {
            let devices_target = target.clone();
            nav_card = nav_card.child(nav_row(
                "link",
                "host-nav-devices",
                move || localize(copy, MessageId::NavigatorPairDevicesTitle),
                move || {
                    let count = manager.host_pairing.devices.with(Vec::len);
                    count.to_string()
                },
                blocked,
                computed(move || manager.busy.get()),
                move || manager.show(Page::Devices(devices_target.clone())),
            ));
        }
        let projects_target = target.clone();
        nav_card = nav_card.child(nav_row(
            "folder",
            "host-nav-projects",
            move || localize(copy, MessageId::NavigatorProjects),
            move || projects_meta.clone(),
            blocked,
            computed(move || manager.busy.get()),
            move || {
                manager.show_archived.set(false);
                manager.show(Page::Projects(projects_target.clone()));
            },
        ));
        body.child(nav_card)
    }

    pub(super) fn devices(&self, mut body: View, target: HostTarget) -> View {
        let Self {
            state,
            manager,
            copy,
            blocked,
        } = *self;
        let model = state.link.model.get();
        let row = target.row(&model.daemons);
        let connected = row.is_some_and(|r| r.connected);
        let startup = row.is_some_and(|r| r.primary);
        let can_pair = connected
            && row.is_some_and(|r| r.can_manage_pairing)
            && (matches!(target, HostTarget::Remote(_)) || startup);
        let current_device_id = row
            .and_then(|r| r.endpoint.paired_device_id())
            .map(str::to_owned);
        let device_count = computed(move || {
            let len = manager.host_pairing.devices.with(Vec::len);
            (len > 0).then_some(len)
        });
        let pair_btn = can_pair.then(|| {
            let pair_state = state.clone();
            let pair_target = target.clone();
            with_availability(
                host_style::pill_action("link", Action::Primary)
                    .h(px(host_style::DESKTOP_SMALL_ACTION_HEIGHT))
                    .px(px(10.0))
                    .style_when(style::is_touch_layout, |s| {
                        s.h(px(host_style::MOBILE_SMALL_ACTION_HEIGHT))
                            .px(px(11.0))
                            .modern_type(typography::MOBILE_META)
                    })
                    .test_id("host-pair-device-button")
                    .accessibility_label(move || {
                        Some(localize(copy, MessageId::NavigatorPairNewDevice).into())
                    })
                    .disabled(blocked)
                    .on_press(move || {
                        manager.host_pairing.begin(&pair_state, pair_target.clone());
                        manager.show(Page::PairHost {
                            target: pair_target.clone(),
                            return_to: PairReturn::Devices,
                        });
                    })
                    .child(text(move || {
                        localize(copy, MessageId::NavigatorPairNewDevice)
                    })),
                computed(move || manager.busy.get()),
            )
            .into_element()
        });
        body = body.child(host_style::subpage_head(
            move || localize(copy, MessageId::NavigatorPairDevicesTitle),
            Some(device_count),
            pair_btn,
        ));
        body.child(manager.host_pairing.paired_devices_list(
            state,
            current_device_id,
            copy,
            blocked,
        ))
    }

    pub(super) fn projects(&self, mut body: View, target: HostTarget) -> View {
        let Self {
            state,
            manager,
            copy,
            blocked,
        } = *self;
        let model = state.link.model.get();
        let row = target.row(&model.daemons);
        let scope = HostScope::capture(row);
        let connected = row.is_some_and(|r| r.connected);
        let archived = manager.show_archived.get();
        let active_count = row
            .filter(|r| r.registry_version.is_some())
            .map(|r| r.projects.iter().filter(|p| !p.archived).count())
            .unwrap_or(0);
        let archived_count = row
            .filter(|r| r.registry_version.is_some())
            .map(|r| r.projects.iter().filter(|p| p.archived).count())
            .unwrap_or(0);
        let add_project_key = row
            .filter(|r| r.connected && !archived)
            .map(|r| r.key.clone());
        let add_project_trigger = use_context::<AddProjectTrigger>();
        let busy_memo = computed(move || manager.busy.get());
        let add_btn = add_project_key.zip(add_project_trigger).map(|(host_key, trigger)| {
            with_availability(
                host_style::tinted_pill_action("plus")
                    .test_id("host-add-project-button")
                    .accessibility_label(move || {
                        Some(localize(copy, MessageId::NavigatorAddProjectFolder).into())
                    })
                    .disabled(blocked)
                    .on_press(move || {
                        manager.close();
                        (trigger.0)(Some(host_key.clone()));
                    })
                    .child(text(move || {
                        localize(copy, MessageId::NavigatorAddProjectFolder)
                    })),
                busy_memo,
            )
            .into_element()
        });
        body = body
            .child(host_style::subpage_head(
                move || localize(copy, MessageId::NavigatorProjects),
                None,
                add_btn,
            ))
            .child(segmented_toggle(
                vec![
                    SegmentedOption {
                        icon: "folder",
                        label: Rc::new(move || {
                            format!(
                                "{} {active_count}",
                                localize(copy, MessageId::NavigatorProjects)
                            )
                        }),
                        test_id: "host-projects-tab-active",
                    },
                    SegmentedOption {
                        icon: "archive",
                        label: Rc::new(move || {
                            format!(
                                "{} {archived_count}",
                                localize(copy, MessageId::NavigatorHostArchivedProjects)
                            )
                        }),
                        test_id: "host-projects-tab-archived",
                    },
                ],
                move || usize::from(manager.show_archived.get()),
                blocked,
                move || busy_memo.get(),
                move |idx| {
                    manager.clear_error();
                    manager.show_archived.set(idx == 1);
                },
                "host-projects-tabs",
            ));

        if let Some(row) = row.filter(|r| r.registry_version.is_some()) {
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
                body.child(
                    host_style::group_surface()
                        .px(px(space::MD))
                        .py(px(space::LG))
                        .items_center()
                        .child(
                            text(localize(
                                copy,
                                if archived {
                                    MessageId::NavigatorHostArchivedEmpty
                                } else {
                                    MessageId::NavigatorNoProjects
                                },
                            ))
                            .modern_secondary(),
                        ),
                )
            } else {
                let mut list = host_style::group_surface();
                for project in projects {
                    let title = project.title.clone();
                    let can_edit = scope.clone().filter(|_| project.version.is_some());
                    let mut row_view = view()
                        .flex_row()
                        .w_full()
                        .min_w(px(0.0))
                        .min_h(px(host_style::COMPACT_ROW_HEIGHT))
                        .style_when(style::is_touch_layout, |s| {
                            s.min_h(px(dimension::MOBILE_ROW_HEIGHT))
                                .px(px(space::MOBILE_ROW_INSET_X))
                        })
                        .px(px(space::MD - 2.0))
                        .py(px(space::XS + 2.0))
                        .gap(px(space::SM))
                        .items_center()
                        .child(
                            style::adaptive_icon(
                                if project.archived {
                                    "archive"
                                } else {
                                    "folder"
                                },
                                dimension::ICON - 1.0,
                                dimension::MOBILE_ICON_MD,
                            )
                            .flex_none()
                            .text_color(style::color(ColorRole::Muted))
                            .accessibility_elements_hidden(true),
                        )
                        .child(
                            text(title.clone())
                                .flex_1()
                                .min_w(px(0.0))
                                .modern_type(typography::PROJECT)
                                .style_when(style::is_touch_layout, |s| {
                                    s.modern_type(typography::MOBILE_UI)
                                })
                                .font_weight(weight::EMPHASIS)
                                .text_color(style::color(ColorRole::Text))
                                .truncate(),
                        );
                    if let Some(proj_scope) = can_edit {
                        let rename_target = target.clone();
                        let rename_id = project.id.clone();
                        let rename_scope = proj_scope.clone();
                        let rename_title = title.clone();
                        let archive_state = state.clone();
                        let archive_target = target.clone();
                        let archive_id = project.id.clone();
                        let next_archived = !project.archived;
                        let archive_icon = if project.archived {
                            "undo-2"
                        } else {
                            "archive"
                        };
                        let archive_msg = if project.archived {
                            MessageId::NavigatorHostRestoreProject
                        } else {
                            MessageId::NavigatorHostArchiveProject
                        };
                        row_view = row_view.child(
                            view()
                                .flex_row()
                                .flex_none()
                                .items_center()
                                .gap(px(2.0))
                                .style_when(style::is_touch_layout, |s| s.gap(px(space::XS + 2.0)))
                                .child(host_style::inline_row_icon_button(
                                    "pencil",
                                    move || localize(copy, MessageId::NavigatorRenameProject),
                                    "host-project-rename",
                                    blocked,
                                    busy_memo,
                                    move || {
                                        manager.edit_name(
                                            rename_target.clone(),
                                            rename_scope.clone(),
                                            Some(rename_id.clone()),
                                            rename_title.clone(),
                                        );
                                    },
                                ))
                                .child(host_style::inline_row_icon_button(
                                    archive_icon,
                                    move || localize(copy, archive_msg),
                                    "host-project-archive",
                                    blocked,
                                    busy_memo,
                                    move || {
                                        manager.enqueue_host(
                                            proj_scope.clone().send(
                                                &archive_state,
                                                &archive_target,
                                                HostChange::ProjectArchived {
                                                    project: archive_id.clone(),
                                                    archived: next_archived,
                                                },
                                            ),
                                            None,
                                        );
                                    },
                                )),
                        );
                    }
                    list = list.child(row_view);
                }
                body.child(list)
            }
        } else {
            body.child(
                text(localize(
                    copy,
                    if connected {
                        MessageId::NavigatorHostProjectsPending
                    } else {
                        MessageId::NavigatorHostProjectsUnavailable
                    },
                ))
                .modern_secondary(),
            )
        }
    }
}

fn nav_row(
    icon_name: &str,
    test_id: &'static str,
    label: impl Fn() -> String + Clone + 'static,
    meta: impl Fn() -> String + 'static,
    blocked: impl Fn() -> bool + Copy + 'static,
    unavailable: Memo<bool>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let aria = label.clone();
    style::press_feedback(
        with_availability(
            nsh_base::button()
                .test_id(test_id)
                .flex_row()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(host_style::COMPACT_ROW_HEIGHT))
                .style_when(style::is_touch_layout, |s| {
                    s.min_h(px(dimension::MOBILE_ROW_HEIGHT))
                        .px(px(space::MOBILE_ROW_INSET_X))
                })
                .px(px(space::SM + 2.0))
                .py(px(space::XS + 2.0))
                .gap(px(space::SM))
                .adaptive_rounded(shape::CONTROL, shape::MOBILE_ROW)
                .items_center()
                .hover(|s| s.bg(style::wash_surface()))
                .active(|s| s.bg(style::line_border()))
                .focus_visible(|s| {
                    s.bg(style::focus_surface())
                        .text_color(style::color(ColorRole::Text))
                })
                .accessibility_label(move || Some(aria().into()))
                .disabled(blocked)
                .on_press(on_press)
                .child(
                    style::adaptive_icon(icon_name, dimension::ICON - 1.0, dimension::MOBILE_ICON_MD)
                        .flex_none()
                        .text_color(style::color(ColorRole::Muted))
                        .accessibility_elements_hidden(true),
                )
                .child(
                    text(label)
                        .flex_1()
                        .min_w(px(0.0))
                        .modern_type(typography::PROJECT)
                        .style_when(style::is_touch_layout, |s| {
                            s.modern_type(typography::MOBILE_UI)
                        })
                        .font_weight(weight::EMPHASIS)
                        .text_color(style::color(ColorRole::Text))
                        .truncate(),
                )
                .child(
                    text(meta)
                        .modern_type(typography::SECONDARY)
                        .tabular_nums()
                        .text_color(style::color(ColorRole::Quiet)),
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
            unavailable,
        ),
        motion::ROW_PRESS_SCALE,
    )
}

fn detail_overflow_menu(
    manager: HostManager,
    copy: Locale,
    record: ProfileRecord,
    target: HostTarget,
    scope: Option<HostScope>,
    host_name: String,
    blocked: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let open = signal(false);
    let menu_height = signal(None::<f32>);
    let busy = computed(move || manager.busy.get());
    let has_scope = scope.is_some();
    let trigger_label = host_name.clone();
    menu()
        .open(move || Some(open.get()))
        .on_open_change(move |event: &MenuEvent| {
            if let MenuEvent::OpenChange(next, _) = event {
                open.set(*next && !blocked());
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(Points(space::XS))
        .popup_style(move |s| fit_menu_popup_style(s, menu_height, 168.0, 240.0))
        .trigger(
            host_style::overflow_menu_trigger(
                host_style::DESKTOP_ACTION_HEIGHT,
                ButtonTone::Secondary,
                move || trigger_label.clone(),
                blocked,
                busy,
            )
            .test_id("host-detail-more"),
        )
        .child(
            fit_menu_body(menu_height)
                .child(when(
                    move || has_scope,
                    {
                        let scope = scope.clone();
                        let target = target.clone();
                        let host_name = host_name.clone();
                        move || {
                            let scope = scope.clone();
                            let target = target.clone();
                            let host_name = host_name.clone();
                            view()
                                .flex_col()
                                .w_full()
                                .child(
                                    reactive_menu_item(Some("pencil"), move || {
                                        localize(copy, MessageId::NavigatorHostRenameAdvertised)
                                    })
                                    .on_select(move || {
                                        open.set(false);
                                        if let Some(scope) = scope.clone() {
                                            manager.edit_name(
                                                target.clone(),
                                                scope,
                                                None,
                                                host_name.clone(),
                                            );
                                        }
                                    }),
                                )
                                .child(menu_separator())
                        }
                    },
                ))
                .child(
                    reactive_menu_item(Some("trash"), move || {
                        localize(copy, MessageId::NavigatorHostDelete)
                    })
                    .on_select(move || {
                        open.set(false);
                        manager.show(Page::Remove(record.clone()));
                    }),
                ),
        )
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
