//! Workspace archive actions and unified multi-host archive modal.
use octarium_api::{ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use octarium_ui_surface::dialog::{self, Action};
use octarium_ui_theme::style::space;

use super::*;
use octarium_ui_theme::viewport;

#[derive(Clone, Copy)]
pub(crate) struct ArchiveModal(pub Signal<bool>);

#[derive(Clone)]
struct ArchiveHostChip {
    idx: usize,
    key: String,
    name: String,
    online: bool,
    count: usize,
}

#[derive(Clone)]
struct ArchivedEntry {
    request: u64,
    service: ServiceId,
    version: RegistryVersion,
    key: WorkspaceKey,
    name: String,
    project: String,
    host_idx: usize,
    host_key: String,
    host_name: String,
    host_online: bool,
}

pub(super) fn can_archive(state: &ViewState, row: &Row) -> bool {
    let Target::Workspace(project, key) = &row.target else {
        return false;
    };
    row.diagnostic.is_none()
        && row.occurrence == 0
        && state.connection.is_some()
        && !state.navigation_blocked()
        && row.service.as_ref().is_some_and(|service| {
            state.model.with(|m| {
                m.matches_registry(row.request, service)
                    && m.registry_version.is_some()
                    && m.workspaces
                        .iter()
                        .any(|row| &row.key == key && &row.project_id == project)
            })
        })
}

pub(super) fn archive(state: &ViewState, row: &Row) {
    if !can_archive(state, row) {
        return;
    }
    let (Target::Workspace(_, key), Some(service), Some(version)) = (
        &row.target,
        row.service.clone(),
        state.model.with_untracked(|m| m.registry_version.clone()),
    ) else {
        return;
    };
    state.checkpoint_archive_layout(key);
    send(
        state,
        row.request,
        service,
        Some((key.clone(), version, true)),
    );
}

fn send(
    state: &ViewState,
    request: u64,
    service: ServiceId,
    change: Option<(WorkspaceKey, RegistryVersion, bool)>,
) {
    if state.navigation_blocked()
        || !state
            .model
            .with_untracked(|m| m.matches_registry(request, &service))
    {
        return;
    }
    if let Some(connection) = &state.connection
        && let Err(error) = connection.workspace_archive(request, service, change)
    {
        state.model.update(|m| m.error = Some(error));
    }
}

fn refresh_archives(state: &ViewState, scope: Option<(u64, ServiceId)>) {
    if let Some((request, service)) = scope {
        send(state, request, service, None);
    }
    // Reserved multi-host expansion: secondary daemon archive fetches hook here
    // once secondary daemons expose independent archive mailboxes.
}

fn collect_archive_state(
    m: &crate::nsh::window::model::Model,
    fallback_host: &str,
) -> (
    Vec<ArchiveHostChip>,
    Vec<ArchivedEntry>,
    bool,
    Option<String>,
) {
    let primary_host = m
        .daemons
        .iter()
        .find(|d| d.primary)
        .and_then(|d| d.hostname.clone().or_else(|| Some(d.label.clone())))
        .or_else(|| m.server_hostname.clone())
        .unwrap_or_else(|| fallback_host.to_owned());
    let primary_key = m
        .daemons
        .iter()
        .find(|d| d.primary)
        .map(|d| d.key.clone())
        .unwrap_or_else(|| "local".to_owned());
    let primary_idx = m.daemons.iter().position(|d| d.primary).unwrap_or(0);

    let scope = m
        .registry_service
        .clone()
        .filter(|s| m.matches_registry(m.request, s))
        .map(|s| (m.request, s));
    let loading =
        m.archive.scope != scope || (m.archive.version.is_none() && m.archive.error.is_none());
    let error = m.archive.error.clone();

    let mut entries = Vec::new();
    if let (Some((request, service)), Some(version)) =
        (m.archive.scope.clone(), m.archive.version.clone())
    {
        for row in &m.archive.rows {
            let project = m
                .projects
                .iter()
                .find(|p| p.id == row.project_id)
                .map(|p| p.title.clone())
                .unwrap_or_else(|| row.project_id.to_string());
            entries.push(ArchivedEntry {
                request,
                service: service.clone(),
                version: version.clone(),
                key: WorkspaceKey {
                    backend: service.backend.clone(),
                    workspace: row.id.clone(),
                },
                name: row.name.clone(),
                project,
                host_idx: primary_idx,
                host_key: primary_key.clone(),
                host_name: primary_host.clone(),
                host_online: m.connected,
            });
        }
    }

    let chips = if m.daemons.is_empty() {
        vec![ArchiveHostChip {
            idx: 0,
            key: primary_key,
            name: primary_host,
            online: m.connected,
            count: entries.len(),
        }]
    } else {
        m.daemons
            .iter()
            .enumerate()
            .map(|(idx, d)| {
                let count = entries.iter().filter(|e| e.host_key == d.key).count();
                ArchiveHostChip {
                    idx,
                    key: d.key.clone(),
                    name: d
                        .hostname
                        .clone()
                        .or_else(|| d.primary.then(|| m.server_hostname.clone()).flatten())
                        .unwrap_or_else(|| d.label.clone()),
                    online: d.connected,
                    count,
                }
            })
            .collect()
    };

    (chips, entries, loading, error)
}

pub(crate) fn modal(
    state: ViewState,
    opened: Signal<bool>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    let tr_args = move |id: MessageId, args: &[(&'static str, octarium_i18n::message::UiValue)]| {
        copy.with(|i| i.borrow_mut().tr(id, args))
    };
    let model = state.model;
    let query = signal(String::new());
    let host_filter = signal::<Option<String>>(None);
    let search_focused = signal(false);
    let search_composing = signal(false);
    let search_ref = element_ref();
    // A retained native terminal paints above the whole scene, so this panel has
    // to say what it covers. The scrim covers the window (the terminal must not
    // shine through it at full brightness) and the card covers its own box; both
    // report while `opened`, which also releases them if the subtree lingers.
    let scrim_region = octarium_ui_theme::occlusion::region(move || opened.get());
    let card_region = octarium_ui_theme::occlusion::region(move || opened.get());
    let blocked = state.composition_blocked();

    let header_height = signal(52.0_f32);
    let controls_height = signal(92.0_f32);
    let list_height = signal(240.0_f32);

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
            let blocked_dismiss = move || blocked.get() || search_composing.get();
            let dismiss = move || {
                if !blocked_dismiss() {
                    opened.set(false);
                }
            };
            search_composing.set(false);
            let first_layout = std::cell::Cell::new(true);
            dialog::overlay(40)
                .test_id("archive-dialog")
                .label(move || SharedString::from(tr(MessageId::NavigatorDaemonArchives)))
                .child(when(|| true, octarium_ui_theme::occlusion::modal))
                .child(
                    dialog::backdrop()
                        .element_ref(&scrim_region)
                        .on_press(dismiss),
                )
                .child(
                    dialog::card(620.0)
                        .test_id("archive-card")
                        .h(move || {
                            // A host that draws the app in a window of its own
                            // reports that window instead of the app's, so a
                            // report that cannot hold the dialog bounds nothing.
                            let natural = header_height.get()
                                + controls_height.get()
                                + list_height.get()
                                + 2.0 * dimension::BORDER;
                            let bounded = viewport::room(
                                viewport::size().height.0,
                                2.0 * dialog::gutter(),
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
                                .child(dialog::marker("inbox"))
                                .child(
                                    view().flex_col().flex_1().min_w(px(0.0))
                                    .child(text(move || tr(MessageId::NavigatorDaemonArchives))
                                        .modern_type(typography::HEADING)
                                        .font_weight(weight::STRONG))
                                    .child(text(move || {
                                        let fallback = tr(MessageId::CoreUnavailable);
                                        let host = match host_filter.get() {
                                            Some(key) => model.with(|m| {
                                                collect_archive_state(m, &fallback)
                                                    .0
                                                    .into_iter()
                                                    .find(|c| c.key == key)
                                                    .map(|c| c.name)
                                                    .unwrap_or_else(|| {
                                                        tr(MessageId::NavigatorHostAll)
                                                    })
                                            }),
                                            None => tr(MessageId::NavigatorHostAll),
                                        };
                                        let count = model.with(|m| {
                                            let (_, entries, _, _) =
                                                collect_archive_state(m, &fallback);
                                            entries
                                                .iter()
                                                .filter(|e| {
                                                    host_filter
                                                        .get()
                                                        .as_ref()
                                                        .is_none_or(|k| &e.host_key == k)
                                                })
                                                .count()
                                        });
                                        tr_args(
                                            MessageId::NavigatorArchiveSubtitle,
                                            &[
                                                (
                                                    "host",
                                                    octarium_i18n::message::UiValue::Text(host),
                                                ),
                                                (
                                                    "count",
                                                    octarium_i18n::message::UiValue::Text(
                                                        count.to_string(),
                                                    ),
                                                ),
                                            ],
                                        )
                                    })
                                    .modern_type(typography::WORKSPACE_METADATA)
                                    .text_color(style::color(ColorRole::Quiet))
                                    .min_w(px(0.0))
                                    .truncate()),
                                )
                                .child(
                                    dialog::close_button()
                                        .disabled(blocked_dismiss)
                                        .accessibility_label(move || {
                                            Some(tr(MessageId::SessionListClose).into())
                                        })
                                        .on_press(dismiss),
                                ),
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
                                    octarium_ui_component::input::search_field_frame(
                                        Some(move || search_focused.get()),
                                        octarium_ui_component::input::search_inner_input()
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
                                    let (chips, entries, _, _) =
                                        model.with(|m| collect_archive_state(m, &fallback));
                                    let total = entries.len();
                                    let active = host_filter.get();
                                    let mut bar = view()
                                        .flex_row()
                                        .items_center()
                                        .flex_none()
                                        .gap(px(space::XS))
                                        .child(archive_host_chip(
                                            None,
                                            tr(MessageId::NavigatorHostAll),
                                            total,
                                            active.is_none(),
                                            move || host_filter.set(None),
                                        ));
                                    for chip in chips {
                                        let key = chip.key.clone();
                                        let select_key = chip.key.clone();
                                        let is_active =
                                            active.as_ref().is_some_and(|k| k == &key);
                                        bar = bar.child(archive_host_chip(
                                            Some((chip.idx, chip.online)),
                                            chip.name,
                                            chip.count,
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
                                    let ( _, entries, loading, error) =
                                        model.with(|m| collect_archive_state(m, &fallback));
                                    let mut content = view().flex_col().gap(px(space::SM));
                                    if loading {
                                        return content
                                            .child(dialog::notice("loader-circle", move || tr(MessageId::NavigatorArchiveLoading), ColorRole::Muted))
                                            .into_element();
                                    }
                                    let failed = error.is_some();
                                    if let Some(error) = error {
                                        content = content.child(dialog::notice("alert-circle", move || error.clone(), ColorRole::Danger));
                                    }
                                    let needle = query.get().trim().to_lowercase();
                                    let selected_host = host_filter.get();
                                    let filtered: Vec<ArchivedEntry> = entries
                                        .into_iter()
                                        .filter(|entry| {
                                            selected_host
                                                .as_ref()
                                                .is_none_or(|k| &entry.host_key == k)
                                        })
                                        .filter(|entry| {
                                            needle.is_empty()
                                                || entry.name.to_lowercase().contains(&needle)
                                                || entry.project.to_lowercase().contains(&needle)
                                                || entry.host_name.to_lowercase().contains(&needle)
                                        })
                                        .collect();
                                    if filtered.is_empty() {
                                        if failed { return content.into_element(); }
                                        let (icon, message) = if !needle.is_empty() || selected_host.is_some() {
                                            ("search", MessageId::NavigatorArchiveNoMatches)
                                        } else {
                                            ("inbox", MessageId::NavigatorArchiveEmpty)
                                        };
                                        return content.child(dialog::notice(icon, move || tr(message), ColorRole::Muted)).into_element();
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
                                                                .child(
                                                                    view()
                                                                        .flex_none()
                                                                        .w(px(6.0))
                                                                        .h(px(6.0))
                                                                        .rounded_full()
                                                                        .border(px(1.2))
                                                                        .border_color(
                                                                            style::host_dot_color(
                                                                                host_idx,
                                                                            ),
                                                                        )
                                                                        .style_when(
                                                                            move || host_online,
                                                                            move |s| {
                                                                                s.bg(
                                                                                    style::host_dot_color(
                                                                                        host_idx,
                                                                                    ),
                                                                                )
                                                                            },
                                                                        ),
                                                                )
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
                                                .child(
                                                    dialog::action("undo-2", Action::Neutral)
                                                        .disabled(move || {
                                                            !host_online || blocked.get()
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
                                                ),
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
    count: usize,
    active: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    octarium_ui_component::button::button(
        octarium_ui_component::button::ButtonTone::Secondary,
        octarium_ui_component::button::ButtonSize::Default,
    )
    .rounded_full()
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
            octarium_ui_component::badge::host_dot(move || idx, move || online)
        },
    ))
    .child(
        text(label)
            .modern_type(typography::WORKSPACE_METADATA)
            .truncate(),
    )
    .child(
        text(count.to_string())
            .modern_type(typography::WORKSPACE_METADATA)
            .text_color(style::color(ColorRole::Quiet)),
    )
}

pub(super) fn manager(
    state: ViewState,
    settings_button: AnyElement,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    let model = state.model;
    let opened = use_context::<ArchiveModal>()
        .map(|ctx| ctx.0)
        .unwrap_or_else(|| signal(false));
    let available = state.connection.is_some();
    let scope = computed(move || {
        model.with(|m| {
            m.registry_service
                .clone()
                .filter(|s| m.matches_registry(m.request, s))
                .map(|s| (m.request, s))
        })
    });
    let open = state.clone();
    let blocked = state.composition_blocked();
    let unavailable = computed(move || !available || scope.get().is_none());
    effect(move || {
        scope.get();
        opened.set(false);
    });
    view()
        .flex_col()
        .min_h(px(0.0))
        .child(super::updates::banner(copy))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .child(
                    view().flex_1().min_w(px(0.0)).child(
                        octarium_ui_component::button::with_availability(
                            footer_action("inbox")
                                .disabled(move || unavailable.get() || blocked.get()),
                            unavailable,
                        )
                        .selected(move || opened.get())
                        .on_press(move || {
                            if opened.get_untracked() {
                                opened.set(false);
                            } else {
                                opened.set(true);
                                refresh_archives(&open, scope.get_untracked());
                            }
                        })
                        .child(text(move || tr(MessageId::NavigatorDaemonArchives)).truncate())
                        .child(when(
                            move || {
                                model.with(|m| {
                                    m.archive.scope == scope.get() && !m.archive.rows.is_empty()
                                })
                            },
                            move || {
                                octarium_ui_component::badge::count_badge(move || {
                                    model.with(|m| m.archive.rows.len().to_string())
                                })
                            },
                        )),
                    ),
                )
                .child(settings_button),
        )
}
