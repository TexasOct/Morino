//! Sidebar row context menu, action button menu, and availability guards.

use nsh_core::{overlay::Align, prelude::*};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::menu::{fit_menu_body, fit_menu_popup_style, menu_item, menu_separator};
use octarium_ui_kit::{
    occlusion::{Popup, context_menu, modal as occlusion_modal},
    style::{self, ColorRole, ModernStyled, dimension, space, typography, weight},
};

use super::{
    model::{Row, Target},
    tr,
};
use crate::nsh::{
    app::Locale,
    projects::{actions as project_actions, archive, naming},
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
        .child(when(|| true, occlusion_modal))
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
        .on_open_change(move |event: &nsh_base::MenuEvent| {
            if let nsh_base::MenuEvent::OpenChange(next, _) = event {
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
    let removal_state = use_context::<project_actions::Removal>().expect("removal state");
    fit_menu_body(content_height)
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
                                        .and_then(|s| s.vcs.as_ref())
                                        .and_then(|v| v.branch.as_ref())
                                        .is_some()
                                },
                                move || {
                                    context_meta_row(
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
                                        move || tr(copy, MessageId::NavigatorContextHost),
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
                                        move || tr(copy, MessageId::NavigatorContextWorktree),
                                        move || match row.get().summary.and_then(|s| s.vcs) {
                                            Some(vcs) if vcs.linked_worktree => vcs
                                                .worktree
                                                .file_name()
                                                .and_then(|name| name.to_str())
                                                .map(str::to_owned)
                                                .unwrap_or_else(|| {
                                                    vcs.worktree.display().to_string()
                                                }),
                                            _ => tr(copy, MessageId::NavigatorWorktreeMain),
                                        },
                                    )
                                },
                            ))
                    },
                ))
                .child(when(
                    move || matches!(row.get().target, Target::Workspace(..)),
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
                            Target::Project(project) => {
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
                            Target::Workspace(_, key) => naming::rename_workspace(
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
                            matches!(&r.target, Target::Project(_))
                                && r.diagnostic.is_none()
                                && r.occurrence == 0
                                && project_actions::can_open(&state, r.service.as_ref())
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
                            if let Target::Project(project) = &captured.target {
                                project_actions::open_in_finder(
                                    &state,
                                    captured.service.as_ref(),
                                    project,
                                );
                            }
                        })
                    },
                ))
                .child(when(
                    move || matches!(row.get().target, Target::Project(_)),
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
                            if let Target::Project(project) = &captured.target
                                && let Some(target) = project_actions::capture(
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
                    move || matches!(row.get().target, Target::Workspace(..)),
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
                                if let Target::Workspace(project, key) = captured.target {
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

pub(super) fn row_has_actions(
    state: &ShellState,
    naming_state: naming::NamingState,
    row: &Row,
) -> bool {
    row_can_rename(state, naming_state, row)
        || match &row.target {
            Target::Workspace(project, key) if row.diagnostic.is_none() && row.occurrence == 0 => {
                archive::can_archive(state, row.request, &row.service, project, key)
            }
            Target::Project(project) if row.diagnostic.is_none() && row.occurrence == 0 => {
                project_actions::can_open(state, row.service.as_ref())
                    || project_actions::can_remove(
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
        Target::Project(project) if row.diagnostic.is_none() && row.occurrence == 0 => {
            if include_ime {
                project_actions::can_remove(
                    state,
                    row.request,
                    row.service.as_ref(),
                    project,
                    &row.title,
                )
            } else {
                project_actions::can_remove_ignoring_ime(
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
        Target::Workspace(project, key) if row.diagnostic.is_none() && row.occurrence == 0 => {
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
        Target::Project(project) => {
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
        Target::Workspace(project, key) => {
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
                    .workspaces
                    .iter()
                    .any(|current| &current.key == key && &current.project_id == project)
            })
        }
    }
}
