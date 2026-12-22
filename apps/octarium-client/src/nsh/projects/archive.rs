//! Workspace archive actions and unified multi-host archive modal.
use std::cell::RefCell;

use nsh_core::{keymap::When, prelude::*};
use octarium_api::{ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_kit::{
    badge::host_dot,
    button::{ButtonSize, ButtonTone, pill_button, with_availability},
    dialog::{backdrop, card, close_button, notice, overlay},
    input::{search_field_frame, search_inner_input},
};
use octarium_ui_kit::{
    occlusion::{modal as occlusion_modal, region},
    style::{self, ColorRole, ModernStyled, dimension, shape, space, typography, weight},
    viewport,
};
use octarium_ui_surface::{
    frame::dialog::{Action, action, gutter, marker},
    plugin::{GuardKind, GuardLease},
};
use octarium_ui_workspace::archive::{ArchiveProjection, ArchivedEntry};

use crate::{
    nsh::{app::Locale, shell::ShellState as Workspace},
    runtime::WorkspaceHandle,
};

#[derive(Clone, Copy)]
pub(in crate::nsh) struct ArchiveState {
    pub open: Signal<bool>,
    modal_guard: Stored<RefCell<Option<GuardLease>>>,
}

impl ArchiveState {
    pub(in crate::nsh) fn new() -> Self {
        Self {
            open: signal(false),
            modal_guard: stored(RefCell::new(None)),
        }
    }

    pub(in crate::nsh) fn open_modal(&self, state: &Workspace) {
        if self.open.get_untracked() || state.blocked() {
            return;
        }
        let lease = state.guards().acquire(GuardKind::ModalConfirm);
        self.modal_guard
            .with(|slot| *slot.borrow_mut() = Some(lease));
        self.open.set(true);
        refresh_archives(state);
    }

    pub(in crate::nsh) fn close(&self) {
        self.modal_guard.with(|slot| slot.borrow_mut().take());
        if untracked(|| self.open.try_get()) == Some(true) {
            self.open.try_set(false);
        }
    }
}

pub(in crate::nsh) fn can_archive(
    state: &Workspace,
    request: u64,
    service: &Option<ServiceId>,
    project: &ProjectId,
    key: &WorkspaceKey,
) -> bool {
    can_archive_with(state, state.blocked(), request, service, project, key)
}

pub(in crate::nsh) fn can_archive_ignoring_ime(
    state: &Workspace,
    request: u64,
    service: &Option<ServiceId>,
    project: &ProjectId,
    key: &WorkspaceKey,
) -> bool {
    can_archive_with(state, state.unavailable(), request, service, project, key)
}

fn can_archive_with(
    state: &Workspace,
    blocked: bool,
    request: u64,
    service: &Option<ServiceId>,
    project: &ProjectId,
    key: &WorkspaceKey,
) -> bool {
    state.link.connection.is_some()
        && !blocked
        && service.as_ref().is_some_and(|service| {
            state.link.model.with(|m| {
                m.can_archive_workspace(request, service, project, key)
                    .is_some()
            })
        })
}

pub(in crate::nsh) fn archive_workspace(
    state: &Workspace,
    request: u64,
    service: Option<ServiceId>,
    project: &ProjectId,
    key: WorkspaceKey,
) {
    if state.link.connection.is_none() || state.blocked() {
        return;
    }
    let Some(service) = service else {
        return;
    };
    let Some(version) = state
        .link
        .model
        .with_untracked(|m| m.can_archive_workspace(request, &service, project, &key))
    else {
        return;
    };
    send(state, request, service, Some((key, version, true)));
}

fn send(
    state: &Workspace,
    request: u64,
    service: ServiceId,
    change: Option<(WorkspaceKey, RegistryVersion, bool)>,
) {
    if state.close_pending()
        || !state
            .link
            .model
            .with_untracked(|m| m.can_manage_archive_for(request, &service))
    {
        return;
    }
    if let Some(connection) = &state.link.connection
        && let Some(workspace) = connection.feature::<WorkspaceHandle>()
        && let Err(error) = workspace.workspace_archive(request, service, change.clone())
    {
        let kind = if change.is_none() {
            octarium_ui_surface::plugin::RequestKind::BackgroundRead
        } else {
            octarium_ui_surface::plugin::RequestKind::Mutation
        };
        let phase = state.link.model.with_untracked(|m| {
            match octarium_ui_workspace::hosts::selected_link_phase(m) {
                octarium_ui_workspace::hosts::HostConnectionPhase::Connected => {
                    octarium_ui_surface::plugin::LinkPhase::Connected
                }
                octarium_ui_workspace::hosts::HostConnectionPhase::Syncing => {
                    octarium_ui_surface::plugin::LinkPhase::Syncing
                }
                octarium_ui_workspace::hosts::HostConnectionPhase::Connecting => {
                    octarium_ui_surface::plugin::LinkPhase::Connecting
                }
                octarium_ui_workspace::hosts::HostConnectionPhase::Reconnecting => {
                    octarium_ui_surface::plugin::LinkPhase::Reconnecting
                }
                octarium_ui_workspace::hosts::HostConnectionPhase::Disconnected
                | octarium_ui_workspace::hosts::HostConnectionPhase::Unsupported => {
                    octarium_ui_surface::plugin::LinkPhase::Disconnected
                }
            }
        });
        match octarium_ui_surface::plugin::evaluate_error_text(kind, &error, phase) {
            octarium_ui_surface::plugin::FailureDisposition::Silent => {}
            octarium_ui_surface::plugin::FailureDisposition::WakeSilently => {
                connection.probe_offline_daemons();
            }
            octarium_ui_surface::plugin::FailureDisposition::WakeAndNotify(text) => {
                connection.probe_offline_daemons();
                state
                    .notifications
                    .try_publish_at(text, FeedbackLevel::Error);
            }
            octarium_ui_surface::plugin::FailureDisposition::Notify(text) => {
                state
                    .notifications
                    .try_publish_at(text, FeedbackLevel::Error);
            }
        }
        state.link.model.update(|m| m.error = Some(error));
    }
}

pub(in crate::nsh) fn refresh_archives(state: &Workspace) {
    if let Some((request, service)) = state.link.model.with_untracked(|m| m.archive_scope()) {
        send(state, request, service, None);
    }
}

pub(in crate::nsh) fn modal(state: Workspace, copy: Locale) -> impl IntoElement {
    let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    let tr_args = move |id: MessageId, args: &[(&'static str, UiValue)]| {
        copy.with(|i| i.borrow_mut().tr(id, args))
    };
    let model = state.link.model;
    let notifications = state.notifications;
    let effect_connection = state.link.connection.clone();
    let reported = RefCell::new(None::<String>);
    effect(move || {
        let next = model
            .with(|m| m.archive.error.clone())
            .filter(|e| !e.is_empty());
        if *reported.borrow() != next {
            if let Some(error) = &next {
                let phase =
                    model.with_untracked(
                        |m| match octarium_ui_workspace::hosts::selected_link_phase(m) {
                            octarium_ui_workspace::hosts::HostConnectionPhase::Connected => {
                                octarium_ui_surface::plugin::LinkPhase::Connected
                            }
                            octarium_ui_workspace::hosts::HostConnectionPhase::Syncing => {
                                octarium_ui_surface::plugin::LinkPhase::Syncing
                            }
                            octarium_ui_workspace::hosts::HostConnectionPhase::Connecting => {
                                octarium_ui_surface::plugin::LinkPhase::Connecting
                            }
                            octarium_ui_workspace::hosts::HostConnectionPhase::Reconnecting => {
                                octarium_ui_surface::plugin::LinkPhase::Reconnecting
                            }
                            octarium_ui_workspace::hosts::HostConnectionPhase::Disconnected
                            | octarium_ui_workspace::hosts::HostConnectionPhase::Unsupported => {
                                octarium_ui_surface::plugin::LinkPhase::Disconnected
                            }
                        },
                    );
                match octarium_ui_surface::plugin::evaluate_error_text(
                    octarium_ui_surface::plugin::RequestKind::BackgroundRead,
                    error,
                    phase,
                ) {
                    octarium_ui_surface::plugin::FailureDisposition::Silent => {}
                    octarium_ui_surface::plugin::FailureDisposition::WakeSilently => {
                        if let Some(connection) = &effect_connection {
                            connection.probe_offline_daemons();
                        }
                    }
                    octarium_ui_surface::plugin::FailureDisposition::WakeAndNotify(text) => {
                        if let Some(connection) = &effect_connection {
                            connection.probe_offline_daemons();
                        }
                        notifications.try_publish_at(text, FeedbackLevel::Error);
                    }
                    octarium_ui_surface::plugin::FailureDisposition::Notify(text) => {
                        notifications.try_publish_at(text, FeedbackLevel::Error);
                    }
                }
            }
            *reported.borrow_mut() = next;
        }
    });
    let archive = use_context::<ArchiveState>().expect("archive state");
    let opened = archive.open;
    let query = signal(String::new());
    let host_filter = signal::<Option<String>>(None);
    let search_focused = signal(false);
    let search_composing = signal(false);
    let search_ref = element_ref();
    let scrim_region = region(move || opened.get());
    let card_region = region(move || opened.get());

    let header_height = signal(52.0_f32);
    let controls_height = signal(92.0_f32);
    let list_height = signal(240.0_f32);

    let scope = computed(move || model.with(|m| m.archive_scope()));
    effect(move || {
        scope.get();
        archive.close();
    });

    effect(move || {
        if !opened.get() {
            query.set(String::new());
            host_filter.set(None);
        }
    });

    when(
        move || opened.get(),
        move || {
            let state = state.clone();
            let close_state = state.clone();
            let dismiss = move || {
                if !close_state.close_pending() && !search_composing.get() {
                    archive.close();
                }
            };
            let esc = dismiss.clone();
            let dismiss_close = dismiss.clone();
            effect(move || {
                let esc = esc.clone();
                let back = esc.clone();
                on_key_with(
                    "escape",
                    KeyOptions {
                        when: When::Always,
                        repeat: false,
                        pass_through: false,
                        ..Default::default()
                    },
                    move |_| esc(),
                );
                on_back_press(move || {
                    back();
                    true
                });
            });
            search_composing.set(false);
            let first_layout = std::cell::Cell::new(true);
            let pending_close = state.clone();
            let restore_blocked = computed(move || pending_close.close_pending());
            overlay(40)
                .test_id("archive-dialog")
                .label(move || SharedString::from(tr(MessageId::NavigatorDaemonArchives)))
                .child(when(|| true, occlusion_modal))
                .child(backdrop().element_ref(&scrim_region).on_press(dismiss))
                .child(
                    card(620.0)
                        .test_id("archive-card")
                        .h(move || {
                            let natural = header_height.get()
                                + controls_height.get()
                                + list_height.get()
                                + 2.0 * dimension::BORDER;
                            let bounded = viewport::room(
                                viewport::size().height.0,
                                2.0 * gutter(),
                                dimension::VIEWPORT_BOUNDING_FLOOR,
                            );
                            px(natural.min(bounded.map_or(600.0, |room| room.min(600.0))))
                        })
                        .element_ref(&card_region)
                        .on_layout(move |_: &Bounds<Points>| {
                            if opened.get_untracked() && first_layout.replace(false) {
                                search_ref.focus();
                            }
                        })
                        .child(
                            view()
                                .flex_row()
                                .flex_none()
                                .items_center()
                                .gap(px(space::MD))
                                .p(px(dimension::DIALOG_INSET))
                                .on_layout(move |bounds: &Bounds<Points>| {
                                    header_height.set(bounds.size.height.0);
                                })
                                .child(marker("inbox"))
                                .child(
                                    view()
                                        .flex_col()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .child(
                                            text(move || tr(MessageId::NavigatorDaemonArchives))
                                                .modern_type(typography::HEADING)
                                                .font_weight(weight::STRONG),
                                        )
                                        .child(
                                            text(move || {
                                                let fallback = tr(MessageId::CoreUnavailable);
                                                let all_hosts = tr(MessageId::NavigatorHostAll);
                                                let selected_host = host_filter.get();
                                                let host = model.with(|m| {
                                                    let projection =
                                                        ArchiveProjection::from_snapshot(m, &fallback);
                                                    projection.host_label(
                                                        selected_host.as_deref(),
                                                        &all_hosts,
                                                    )
                                                });
                                                tr_args(
                                                    MessageId::NavigatorArchiveSubtitle,
                                                    &[("host", UiValue::Text(host))],
                                                )
                                            })
                                            .modern_type(typography::WORKSPACE_METADATA)
                                            .text_color(style::color(ColorRole::Quiet))
                                            .min_w(px(0.0))
                                            .truncate(),
                                        ),
                                )
                                .child(with_availability(
                                    close_button()
                                        .disabled(move || {
                                            restore_blocked.get() || search_composing.get()
                                        })
                                        .accessibility_label(move || {
                                            Some(tr(MessageId::SessionListClose).into())
                                        })
                                        .on_press(dismiss_close),
                                    restore_blocked,
                                )),
                        )
                        .child(
                            view()
                                .flex_col()
                                .flex_none()
                                .gap(px(space::SM))
                                .px(px(space::LG))
                                .py(px(space::MD))
                                .border_b(px(dimension::BORDER))
                                .border_color(style::surface_border())
                                .on_layout(move |bounds: &Bounds<Points>| {
                                    controls_height.set(bounds.size.height.0);
                                })
                                .child(
                                    search_field_frame(
                                        Some(move || search_focused.get()),
                                        search_inner_input()
                                            .element_ref(&search_ref)
                                            .label(move || {
                                                tr(MessageId::NavigatorArchiveSearchPlaceholder)
                                            })
                                            .placeholder(move || {
                                                tr(MessageId::NavigatorArchiveSearchPlaceholder)
                                            })
                                            .value(move || query.get())
                                            .on_change(move |v: &str| query.set(v.to_owned()))
                                            .on_composition_change(move |ev: &Composition| {
                                                search_composing.set(ev.composing);
                                            })
                                            .on_focus(move || search_focused.set(true))
                                            .on_blur(move || {
                                                search_focused.set(false);
                                                search_composing.set(false);
                                            })
                                            .modern_type(typography::PROJECT),
                                    )
                                    .px(px(space::MD))
                                    .min_h(px(dimension::DIALOG_FIELD))
                                    .bg(style::surface_fill(style::SurfaceRole::DialogField))
                                    .border_color(style::surface_edge(
                                        style::SurfaceRole::DialogField,
                                    )),
                                )
                                .child(dynamic(move || {
                                    let fallback = tr(MessageId::CoreUnavailable);
                                    let projection = model
                                        .with(|m| ArchiveProjection::from_snapshot(m, &fallback));
                                    let active = host_filter.get();
                                    let mut bar = view()
                                        .flex_row()
                                        .items_center()
                                        .flex_none()
                                        .gap(px(space::XS))
                                        .child(archive_host_chip(
                                            None,
                                            tr(MessageId::NavigatorHostAll),
                                            active.is_none(),
                                            move || host_filter.set(None),
                                        ));
                                    for chip in projection.chips {
                                        let key = chip.key.clone();
                                        let select_key = chip.key.clone();
                                        let is_active = active.as_ref().is_some_and(|k| k == &key);
                                        bar = bar.child(archive_host_chip(
                                            Some((chip.idx, chip.online)),
                                            chip.name,
                                            is_active,
                                            move || host_filter.set(Some(select_key.clone())),
                                        ));
                                    }
                                    style::quiet_scroll_x().w_full().min_w(px(0.0)).child(bar)
                                })),
                        )
                        .child(
                            style::quiet_scroll().flex_1().min_h(px(0.0)).child(
                                view()
                                    .flex_col()
                                    .flex_none()
                                    .w_full()
                                    .px(px(space::LG))
                                    .py(px(space::MD))
                                    .on_layout(move |bounds: &Bounds<Points>| {
                                        list_height.set(bounds.size.height.0);
                                    })
                                    .child(dynamic(move || {
                                        let fallback = tr(MessageId::CoreUnavailable);
                                        let projection = model.with(|m| {
                                            ArchiveProjection::from_snapshot(m, &fallback)
                                        });
                                        let mut content = view().flex_col().gap(px(space::SM));
                                        if projection.loading {
                                            return content
                                                .child(notice(
                                                    "loader-circle",
                                                    move || tr(MessageId::NavigatorArchiveLoading),
                                                    ColorRole::Muted,
                                                ))
                                                .into_element();
                                        }
                                        let failed = projection.error.is_some();
                                        let raw_query = query.get();
                                        let selected_host = host_filter.get();
                                        let filtered: Vec<ArchivedEntry> = projection
                                            .into_filtered_entries(
                                                selected_host.as_deref(),
                                                &raw_query,
                                            );
                                        if filtered.is_empty() {
                                            if failed {
                                                return content.into_element();
                                            }
                                            let (icon, message) = if !raw_query.trim().is_empty()
                                                || selected_host.is_some()
                                            {
                                                ("search", MessageId::NavigatorArchiveNoMatches)
                                            } else {
                                                ("inbox", MessageId::NavigatorArchiveEmpty)
                                            };
                                            return content
                                                .child(notice(
                                                    icon,
                                                    move || tr(message),
                                                    ColorRole::Muted,
                                                ))
                                                .into_element();
                                        }
                                        for entry in filtered {
                                            let restore = state.clone();
                                            let request = entry.request;
                                            let service = entry.service.clone();
                                            let version = entry.version.clone();
                                            let key = entry.key.clone();
                                            let host_idx = entry.host_idx;
                                            let host_online = entry.host_online;
                                            content = content.child(
                                                view()
                                                    .flex_row()
                                                    .items_center()
                                                    .flex_wrap()
                                                    .gap(px(space::SM))
                                                    .p(px(space::MD))
                                                    .rounded(px(shape::CARD))
                                                    .bg(style::surface_tint())
                                                    .border(px(dimension::BORDER))
                                                    .border_color(style::surface_border())
                                                    .child(
                                                        view()
                                                            .flex_col()
                                                            .flex_1()
                                                            .min_w(px(0.0))
                                                            .gap(px(2.0))
                                                            .child(
                                                                text(entry.name)
                                                                    .modern_type(typography::PROJECT)
                                                                    .font_weight(weight::STRONG)
                                                                    .text_color(style::color(
                                                                        ColorRole::Text,
                                                                    ))
                                                                    .truncate(),
                                                            )
                                                            .child(
                                                                view()
                                                                    .flex_row()
                                                                    .items_center()
                                                                    .gap(px(6.0))
                                                                    .min_w(px(0.0))
                                                                    .child(host_dot(
                                                                        move || host_idx,
                                                                        move || host_online,
                                                                    ))
                                                                    .child(
                                                                        text(entry.host_name)
                                                                            .modern_type(
                                                                                typography::WORKSPACE_METADATA,
                                                                            )
                                                                            .text_color(style::color(
                                                                                ColorRole::Muted,
                                                                            ))
                                                                            .truncate(),
                                                                    )
                                                                    .child(
                                                                        text(entry.project)
                                                                            .modern_type(
                                                                                typography::WORKSPACE_METADATA,
                                                                            )
                                                                            .text_color(style::color(
                                                                                ColorRole::Quiet,
                                                                            ))
                                                                            .truncate(),
                                                                    ),
                                                            ),
                                                    )
                                                    .child(with_availability(
                                                        action("undo-2", Action::Neutral)
                                                            .disabled(move || {
                                                                !host_online
                                                                    || restore_blocked.get()
                                                            })
                                                            .on_press(move || {
                                                                send(
                                                                    &restore,
                                                                    request,
                                                                    service.clone(),
                                                                    Some((
                                                                        key.clone(),
                                                                        version.clone(),
                                                                        false,
                                                                    )),
                                                                );
                                                            })
                                                            .child(text(move || {
                                                                if host_online {
                                                                    tr(MessageId::NavigatorRestoreWorkspace)
                                                                } else {
                                                                    tr(MessageId::NavigatorHostOffline)
                                                                }
                                                            })),
                                                        computed(move || !host_online),
                                                    )),
                                            );
                                        }
                                        content.into_element()
                                    })),
                            ),
                        ),
                )
        },
    )
}

fn archive_host_chip(
    dot: Option<(usize, bool)>,
    label: String,
    active: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    pill_button(ButtonTone::Secondary, ButtonSize::Default)
        .text_color(style::color(ColorRole::Muted))
        .selected(move || active)
        .selected_style(|s| {
            s.bg(style::selection_surface())
                .border_color(style::selection_border())
                .text_color(style::color(ColorRole::Text))
        })
        .on_press(on_press)
        .child(when(
            move || dot.is_some(),
            move || {
                let (idx, online) = dot.unwrap_or((0, true));
                host_dot(move || idx, move || online)
            },
        ))
        .child(
            text(label)
                .modern_type(typography::WORKSPACE_METADATA)
                .truncate(),
        )
}
