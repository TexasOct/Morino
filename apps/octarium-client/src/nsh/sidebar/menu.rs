//! Sidebar row context menu, action button menu, and availability guards.

use std::rc::Rc;

use nsh_base::MenuEvent;
use nsh_core::{overlay::Align, prelude::*};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    menu::{fit_menu_body, fit_menu_popup_style, menu_item, menu_separator},
    occlusion::{Popup, context_menu, modal},
    style::{self, ColorRole, ModernStyled, dimension, space, typography, weight},
};

use super::{
    model::{NavigatorTarget, Row},
    tr,
};
use crate::nsh::{
    app::Locale,
    projects::{actions, archive, naming},
    shell::ShellState,
};

pub(super) fn row_menu(
    state: ShellState,
    row: ReadSignal<Row>,
    trigger: ElementRef,
    button_el: impl IntoElement,
    copy: Locale,
) -> impl IntoElement {
    let guarded = state.clone();
    let naming_state = use_context::<naming::NamingState>().expect("naming state");
    let content_height = signal(None::<f32>);
    context_menu(|_| {})
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || !row_has_actions(&guarded, naming_state, &row.get()))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| {
            fit_menu_popup_style(s, content_height, dimension::MENU_MIN_WIDTH, 360.0)
        })
        .trigger(button_el)
        .child(when(|| true, modal))
        .child(row_menu_body(state, row, trigger, copy, content_height))
}

pub(super) fn row_action_menu(
    state: ShellState,
    row: ReadSignal<Row>,
    trigger: ElementRef,
    button_el: impl IntoElement,
    copy: Locale,
    open: Signal<bool>,
) -> impl IntoElement {
    let guarded = state.clone();
    let naming_state = use_context::<naming::NamingState>().expect("naming state");
    let content_height = signal(None::<f32>);
    let popup = Popup::new();
    let popup_change = popup.clone();
    popup
        .menu()
        .open(move || Some(open.get()))
        .on_open_change(move |event: &MenuEvent| {
            if let MenuEvent::OpenChange(next, _) = event {
                let allowed = row.with_untracked(|r| row_has_actions(&guarded, naming_state, r));
                let next = *next && allowed;
                popup_change.open_change(next);
                open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(Points(space::XS))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| {
            fit_menu_popup_style(s, content_height, dimension::MENU_MIN_WIDTH, 360.0)
        })
        .trigger(button_el)
        .child(row_menu_body(state, row, trigger, copy, content_height))
}

fn row_menu_body(
    state: ShellState,
    row: ReadSignal<Row>,
    trigger: ElementRef,
    copy: Locale,
    content_height: Signal<Option<f32>>,
) -> View {
    let archive_state = state.clone();
    let open_project = state.clone();
    let remove_project = state.clone();
    let rename_state = state;
    let naming_state = use_context::<naming::NamingState>().expect("naming state");
    let removal_state = use_context::<actions::Removal>().expect("removal state");
    fit_menu_body(content_height)
        .child(when(
            move || matches!(row.get().target, NavigatorTarget::Workspace(..)),
            move || {
                view()
                    .flex_col()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .child(
                        text(move || row.get().title)
                            .modern_type(typography::PROJECT_TITLE)
                            .font_weight(weight::STRONG)
                            .text_color(style::color(ColorRole::Text))
                            .pb(px(space::XXS))
                            .truncate(),
                    )
                    .child(when(
                        move || {
                            row.get()
                                .summary
                                .as_ref()
                                .and_then(|s| s.vcs.as_ref())
                                .and_then(|v| v.branch.as_ref())
                                .is_some()
                        },
                        move || {
                            context_meta_row(
                                "git-branch",
                                move || tr(copy, MessageId::NavigatorContextBranch),
                                move || {
                                    row.get()
                                        .summary
                                        .and_then(|s| s.vcs)
                                        .and_then(|v| v.branch)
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
                                "server",
                                move || tr(copy, MessageId::NavigatorContextHost),
                                move || row.get().summary.map(|s| s.daemon).unwrap_or_default(),
                            )
                        },
                    ))
                    .child(when(
                        move || row.get().summary.is_some(),
                        move || {
                            context_meta_row(
                                "worktree",
                                move || tr(copy, MessageId::NavigatorContextWorktree),
                                move || match row.get().summary.and_then(|s| s.vcs) {
                                    Some(vcs) if vcs.linked_worktree => vcs
                                        .worktree
                                        .file_name()
                                        .and_then(|name| name.to_str())
                                        .map(str::to_owned)
                                        .unwrap_or_else(|| vcs.worktree.display().to_string()),
                                    _ => tr(copy, MessageId::NavigatorWorktreeMain),
                                },
                            )
                        },
                    ))
            },
        ))
        .child(when(
            move || matches!(row.get().target, NavigatorTarget::Workspace(..)),
            menu_separator,
        ))
        .child(dynamic(move || {
            let guarded = rename_state.clone();
            let styled = rename_state.clone();
            let select = rename_state.clone();
            menu_item(
                Some("pencil"),
                tr(copy, MessageId::NavigatorRenameOpen),
                None,
            )
            .disabled(move || !row_can_rename(&guarded, naming_state, &row.get()))
            .disabled_style(move |s| {
                s.opacity(move || {
                    style::availability_opacity(
                        !row_can_rename_with(&styled, naming_state, &row.get(), false),
                        1.0,
                    )
                })
            })
            .on_select(move || {
                let captured = row.get_untracked();
                if !row_can_rename(&select, naming_state, &captured) {
                    return;
                }
                match captured.target {
                    NavigatorTarget::Project(project) => {
                        if let Some(capture) = naming::project_rename_capture(
                            &select,
                            naming_state,
                            captured.request,
                            captured.service,
                            &project,
                            &captured.title,
                        ) {
                            naming::rename_project(&select, naming_state, capture, trigger);
                        }
                    }
                    NavigatorTarget::Workspace(_, key) => naming::rename_workspace(
                        &select,
                        naming_state,
                        captured.request,
                        captured.service,
                        key,
                        trigger,
                    ),
                }
            })
        }))
        .child(when(
            {
                let state = open_project.clone();
                move || {
                    let r = row.get();
                    matches!(&r.target, NavigatorTarget::Project(_))
                        && r.diagnostic.is_none()
                        && r.occurrence == 0
                        && actions::can_open(&state, r.service.as_ref())
                }
            },
            move || {
                let state = open_project.clone();
                menu_item(
                    Some("folder-open"),
                    tr(copy, MessageId::NavigatorOpenProjectFolder),
                    None,
                )
                .on_select(move || {
                    let captured = row.get_untracked();
                    if let NavigatorTarget::Project(project) = &captured.target {
                        actions::open_in_finder(&state, captured.service.as_ref(), project);
                    }
                })
            },
        ))
        .child(when(
            move || matches!(row.get().target, NavigatorTarget::Project(_)),
            move || {
                let state = remove_project.clone();
                let enabled = state.clone();
                let styled = state.clone();
                menu_item(
                    Some("trash"),
                    tr(copy, MessageId::NavigatorRemoveProject),
                    None,
                )
                .disabled(move || !row_can_remove(&enabled, &row.get(), true))
                .disabled_style(move |s| {
                    s.opacity(move || {
                        style::availability_opacity(
                            !row_can_remove(&styled, &row.get(), false),
                            1.0,
                        )
                    })
                })
                .on_select(move || {
                    let captured = row.get_untracked();
                    if let NavigatorTarget::Project(project) = &captured.target
                        && let Some(target) = actions::capture(
                            &state,
                            captured.request,
                            captured.service.as_ref(),
                            project,
                            &captured.title,
                        )
                    {
                        removal_state.confirm(&state, target);
                    }
                })
            },
        ))
        .child(when(
            move || matches!(row.get().target, NavigatorTarget::Workspace(..)),
            move || {
                let enabled = archive_state.clone();
                let archive_state = archive_state.clone();
                dynamic(move || {
                    let styled = enabled.clone();
                    let enabled = enabled.clone();
                    let archive_state = archive_state.clone();
                    menu_item(
                        Some("inbox"),
                        tr(copy, MessageId::NavigatorArchiveWorkspace),
                        None,
                    )
                    .disabled(move || !row_can_archive(&enabled, &row.get(), true))
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(
                                !row_can_archive(&styled, &row.get(), false),
                                1.0,
                            )
                        })
                    })
                    .on_select(move || {
                        let captured = row.get_untracked();
                        if let NavigatorTarget::Workspace(project, key) = captured.target {
                            archive::archive_workspace(
                                &archive_state,
                                captured.request,
                                captured.service,
                                &project,
                                key,
                            );
                        }
                    })
                })
            },
        ))
}

/// One workspace fact: an icon stands in for the field name, which stays the
/// row's accessibility label so VoiceOver still reads "Branch: main".
fn context_meta_row(
    icon: &'static str,
    label: impl Fn() -> String + 'static,
    value: impl Fn() -> String + 'static,
) -> impl IntoElement {
    let value = Rc::new(value);
    let spoken = value.clone();
    view()
        .flex_row()
        .items_center()
        .gap(px(space::SM))
        .accessible(true)
        .label(move || format!("{}: {}", label(), spoken()))
        .child(
            style::icon(icon)
                .w(px(dimension::COMPACT_ICON))
                .h(px(dimension::COMPACT_ICON))
                .text_color(style::color(ColorRole::Quiet))
                .accessibility_elements_hidden(true),
        )
        .child(
            text(move || value())
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .modern_type(typography::WORKSPACE_METADATA)
                .font_family(typography::KEYBOARD_FAMILY)
                .text_color(style::color(ColorRole::Text))
                .truncate(),
        )
}

pub(super) fn row_has_actions(
    state: &ShellState,
    naming_state: naming::NamingState,
    row: &Row,
) -> bool {
    row_can_rename(state, naming_state, row)
        || match &row.target {
            NavigatorTarget::Workspace(project, key)
                if row.diagnostic.is_none() && row.occurrence == 0 =>
            {
                archive::can_archive(state, row.request, &row.service, project, key)
            }
            NavigatorTarget::Project(project)
                if row.diagnostic.is_none() && row.occurrence == 0 =>
            {
                actions::can_open(state, row.service.as_ref())
                    || actions::can_remove(
                        state,
                        row.request,
                        row.service.as_ref(),
                        project,
                        &row.title,
                    )
            }
            _ => false,
        }
}

fn row_can_remove(state: &ShellState, row: &Row, include_ime: bool) -> bool {
    match &row.target {
        NavigatorTarget::Project(project) if row.diagnostic.is_none() && row.occurrence == 0 => {
            if include_ime {
                actions::can_remove(
                    state,
                    row.request,
                    row.service.as_ref(),
                    project,
                    &row.title,
                )
            } else {
                actions::can_remove_ignoring_ime(
                    state,
                    row.request,
                    row.service.as_ref(),
                    project,
                    &row.title,
                )
            }
        }
        _ => false,
    }
}

fn row_can_archive(state: &ShellState, row: &Row, include_ime: bool) -> bool {
    match &row.target {
        NavigatorTarget::Workspace(project, key)
            if row.diagnostic.is_none() && row.occurrence == 0 =>
        {
            if include_ime {
                archive::can_archive(state, row.request, &row.service, project, key)
            } else {
                archive::can_archive_ignoring_ime(state, row.request, &row.service, project, key)
            }
        }
        _ => false,
    }
}

fn row_can_rename(state: &ShellState, naming_state: naming::NamingState, row: &Row) -> bool {
    row_can_rename_with(state, naming_state, row, true)
}

fn row_can_rename_with(
    state: &ShellState,
    naming_state: naming::NamingState,
    row: &Row,
    include_ime: bool,
) -> bool {
    if row.diagnostic.is_some() || row.occurrence != 0 {
        return false;
    }
    match &row.target {
        NavigatorTarget::Project(project) => {
            let capture = if include_ime {
                naming::project_rename_capture(
                    state,
                    naming_state,
                    row.request,
                    row.service.clone(),
                    project,
                    &row.title,
                )
            } else {
                naming::project_rename_capture_ignoring_ime(
                    state,
                    naming_state,
                    row.request,
                    row.service.clone(),
                    project,
                    &row.title,
                )
            };
            capture.is_some()
        }
        NavigatorTarget::Workspace(project, key) => {
            let can = if include_ime {
                naming::can_rename_workspace(state, naming_state, row.request, &row.service, key)
            } else {
                naming::can_rename_workspace_ignoring_ime(
                    state,
                    naming_state,
                    row.request,
                    &row.service,
                    key,
                )
            };
            can && state.link.model.with(|model| {
                model
                    .workspaces_for_backend(&key.backend)
                    .iter()
                    .any(|current| &current.key == key && &current.project_id == project)
            })
        }
    }
}
