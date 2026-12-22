//! Sidebar unified search input and cross-workspace result projection.

use std::{cell::RefCell, collections::HashSet, rc::Rc};

use nsh_core::prelude::*;
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    button::toolbar_icon_button,
    input::{search_inner_input, yield_keyboard_on_focus},
    style::{
        self, ColorRole, ModernStyled, StatusLight, dimension, motion, shape, space, typography,
        weight,
    },
};
use octarium_ui_surface::plugin::{GuardKind, GuardLease, SearchEntry};

use super::{
    model::{Row, Target},
    rows::directory_empty,
    tr,
};
use crate::nsh::{app::Locale, shell::ShellState};

/// Filters workspace/project rows by query while preserving full host/project/worktree identity.
pub(super) fn filter_workspace_rows(rows: &[Row], query: &str) -> Vec<Row> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        if !seen.insert((row.service.clone(), row.target.clone())) {
            continue;
        }
        let mut haystacks = vec![row.title.as_str()];
        if let Some(summary) = &row.summary {
            haystacks.push(summary.project_title.as_str());
            if let Some(project) = summary.project.as_deref() {
                haystacks.push(project);
            }
            if !summary.daemon.is_empty() {
                haystacks.push(summary.daemon.as_str());
            }
            if let Some(vcs) = &summary.vcs {
                if let Some(branch) = vcs.branch.as_deref() {
                    haystacks.push(branch);
                }
                if let Some(name) = vcs.worktree.file_name().and_then(|n| n.to_str()) {
                    haystacks.push(name);
                }
            }
        }
        let matched = haystacks
            .into_iter()
            .any(|text| text.to_lowercase().contains(&needle));
        if matched {
            out.push(row.clone());
        }
    }
    out
}

pub(super) fn search_bar(
    query: Signal<String>,
    state: ShellState,
    copy: Locale,
) -> impl IntoElement {
    let compact = state.compact;
    let focused = signal(false);
    let composing = signal(false);
    let lease: Rc<RefCell<Option<GuardLease>>> = Rc::new(RefCell::new(None));
    let guard_owner = state.guards().clone();
    let guard_slot = Rc::downgrade(&lease);
    effect(move || {
        let Some(slot) = guard_slot.upgrade() else {
            return;
        };
        if composing.get() {
            if slot.borrow().is_none() {
                *slot.borrow_mut() = Some(guard_owner.acquire(GuardKind::ImeComposition));
            }
        } else {
            slot.borrow_mut().take();
        }
    });
    let clear_button = when(
        move || !query.get().is_empty(),
        move || {
            toolbar_icon_button("x", dimension::SIDEBAR_ROW_ACTION)
                .test_id("sidebar-search-clear")
                .accessibility_label(move || Some(tr(copy, MessageId::NavigatorSearchClear).into()))
                .on_press(move || query.set(String::new()))
        },
    );

    let input_ref = element_ref();
    let focus_seq = state.sidebar_search_focus_seq;
    let last_focus_seq = std::cell::Cell::new(focus_seq.get_untracked());
    effect(move || {
        let next = focus_seq.get();
        if next != last_focus_seq.replace(next) {
            let target = input_ref;
            spawn(async move {
                target.focus();
            });
        }
    });
    let input = yield_keyboard_on_focus(
        search_inner_input()
            .element_ref(&input_ref)
            .test_id("sidebar-search-input")
            .label(move || tr(copy, MessageId::NavigatorSearchPlaceholder))
            .placeholder(move || tr(copy, MessageId::NavigatorSearchPlaceholder))
            .value(move || query.get())
            .on_change(move |v: &str| query.set(v.to_owned()))
            .on_composition_change(move |ev: &Composition| composing.set(ev.composing))
            .on_focus(move || focused.set(true))
            .on_blur(move || {
                focused.set(false);
                composing.set(false);
            })
            .modern_type(typography::WORKSPACE)
            .style_when(
                move || compact.get(),
                |s| s.modern_type(typography::MOBILE_UI),
            ),
    );

    view()
        .test_id("sidebar-search-bar")
        .flex_row()
        .items_center()
        .gap(px(space::XS))
        .min_h(px(dimension::CONTROL_HEIGHT))
        .style_when(
            move || compact.get(),
            |s| {
                s.min_h(|| px(style::mobile_touch_target()))
                    .px(px(space::MD))
                    .gap(px(space::SM + 2.0))
            },
        )
        .px(px(space::SM))
        .adaptive_rounded(shape::PICKER_SEARCH, shape::MOBILE_INPUT)
        .bg(style::surface_tint())
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
        .style_when(
            move || focused.get(),
            |s| s.border_color(style::selection_border()),
        )
        .child(
            style::adaptive_icon("search", dimension::COMPACT_ICON, dimension::MOBILE_ICON_MD)
                .flex_none()
                .text_color(style::color(ColorRole::Muted))
                .accessibility_elements_hidden(true),
        )
        .child(input)
        .child(clear_button)
}

pub(super) fn search_results(
    query: Signal<String>,
    rows: Memo<Vec<Row>>,
    state: ShellState,
    copy: Locale,
    on_pick_project: Rc<dyn Fn(Option<octarium_api::BackendId>, ProjectId)>,
) -> AnyElement {
    let compact = state.compact;
    let workspace_matches = computed(move || {
        let q = query.get();
        rows.with(|rows| filter_workspace_rows(rows, &q))
    });
    let session_state = state.clone();
    let session_matches = computed(move || session_state.search_entries(&query.get()));
    let no_matches =
        computed(move || workspace_matches.get().is_empty() && session_matches.get().is_empty());

    let ws_state = state.clone();
    let res_state = state;

    view()
        .test_id("sidebar-search-results")
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .style_when(
            move || compact.get(),
            |s| s.gap(px(space::MOBILE_SECTION_GAP)),
        )
        .child(when(
            move || no_matches.get(),
            move || {
                directory_empty(
                    compact.get(),
                    "search",
                    tr(copy, MessageId::NavigatorSearchEmpty),
                    tr(copy, MessageId::NavigatorSearchScope),
                )
            },
        ))
        .child(when(move || !workspace_matches.get().is_empty(), {
            let ws_state = ws_state.clone();
            let on_pick_project = on_pick_project.clone();
            move || {
                let ws_state = ws_state.clone();
                let on_pick_project = on_pick_project.clone();
                view()
                    .flex_col()
                    .w_full()
                    .min_w(px(0.0))
                    .gap(px(2.0))
                    .style_when(
                        move || compact.get(),
                        |s| s.gap(px(space::MOBILE_LIST_GAP)),
                    )
                    .child(search_group_heading(move || {
                        tr(copy, MessageId::NavigatorSearchGroupWorkspaces)
                    }))
                    .child(each(
                        move || workspace_matches.get(),
                        |row| {
                            (
                                row.service.clone(),
                                row.request,
                                row.target.clone(),
                                row.occurrence,
                            )
                        },
                        move |row, _| {
                            let captured = row.get_untracked();
                            let ws_state = ws_state.clone();
                            let on_pick_project = on_pick_project.clone();
                            workspace_result_row(row, copy, compact, move || {
                                match &captured.target {
                                    Target::Project(id) => {
                                        on_pick_project(
                                            captured.service.as_ref().map(|s| s.backend.clone()),
                                            id.clone(),
                                        );
                                        query.set(String::new());
                                    }
                                    Target::Workspace(_, key) => {
                                        ws_state.select_workspace(key.clone());
                                        query.set(String::new());
                                    }
                                }
                            })
                        },
                    ))
            }
        }))
        .child(when(
            move || !session_matches.get().is_empty(),
            move || {
                let res_state = res_state.clone();
                view()
                    .flex_col()
                    .w_full()
                    .min_w(px(0.0))
                    .gap(px(2.0))
                    .style_when(
                        move || compact.get(),
                        |s| s.gap(px(space::MOBILE_LIST_GAP)),
                    )
                    .child(search_group_heading(move || {
                        tr(copy, MessageId::NavigatorSearchGroupSessions)
                    }))
                    .child(each(
                        move || session_matches.get(),
                        |entry| (entry.workspace.clone(), entry.resource.clone()),
                        move |entry, _| {
                            let captured = entry.get_untracked();
                            let open_state = res_state.clone();
                            session_result_row(entry, compact, move || {
                                open_state.open_search_resource(
                                    captured.workspace.clone(),
                                    captured.resource.clone(),
                                );
                                query.set(String::new());
                            })
                        },
                    ))
            },
        ))
        .into_element()
}

fn search_group_heading(label: impl Fn() -> String + 'static) -> impl IntoElement {
    text(label)
        .px(px(dimension::SIDEBAR_ROW_INSET_X))
        .pt(px(space::XS))
        .pb(px(space::XXS))
        .modern_type(typography::WORKSPACE_METADATA)
        .font_weight(weight::MEDIUM)
        .text_color(style::color(ColorRole::Muted))
}

fn workspace_result_row(
    row: ReadSignal<Row>,
    copy: Locale,
    compact: Memo<bool>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let subtitle = computed(move || {
        row.with(|row| {
            let summary = row.summary.as_ref()?;
            let mut parts = Vec::new();
            if let Some(project) = &summary.project {
                parts.push(project.clone());
            } else if matches!(row.target, Target::Workspace(..))
                && !summary.project_title.is_empty()
            {
                parts.push(summary.project_title.clone());
            }
            if let Some(vcs) = &summary.vcs {
                if let Some(branch) = &vcs.branch {
                    parts.push(branch.clone());
                } else {
                    parts.push(tr(copy, MessageId::NavigatorDetachedHead));
                }
                if vcs.linked_worktree
                    && let Some(wt) = vcs.worktree.file_name().and_then(|n| n.to_str())
                {
                    parts.push(wt.to_owned());
                }
            }
            if !summary.daemon.is_empty() {
                parts.push(summary.daemon.clone());
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        })
    });
    let icon_name = row.with_untracked(|r| match r.target {
        Target::Project(_) => "folder",
        Target::Workspace(_, _) => "layers",
    });

    nsh_base::button()
        .test_id("sidebar-search-workspace-row")
        .w_full()
        .min_w(px(0.0))
        .min_h(px(dimension::WORKSPACE_ROW_MIN))
        .style_when(
            move || compact.get(),
            |s| {
                s.min_h(px(dimension::MOBILE_ROW_HEIGHT))
                    .px(px(space::MOBILE_ROW_INSET_X))
                    .py(px(space::MOBILE_ROW_INSET_Y))
                    .gap(px(space::MOBILE_ROW_TEXT_GAP))
                    .modern_type(typography::MOBILE_UI)
            },
        )
        .flex_col()
        .items_start()
        .gap(px(2.0))
        .px(px(dimension::SIDEBAR_ROW_INSET_X))
        .py(px(space::XS))
        .adaptive_rounded(shape::WORKSPACE_ROW, shape::MOBILE_ROW)
        .border(px(dimension::BORDER))
        .border_color(AdaptiveColor::TRANSPARENT)
        .modern_type(typography::WORKSPACE)
        .text_color(style::color(ColorRole::Body))
        .hover(|s| {
            s.bg(style::wash_surface())
                .text_color(style::color(ColorRole::Text))
        })
        .active(|s| s.bg(style::line_border()))
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .on_press(on_press)
        .child(
            view()
                .flex_row()
                .w_full()
                .min_w(px(0.0))
                .items_center()
                .gap(px(space::XS))
                .style_when(move || compact.get(), |s| s.gap(px(space::SM)))
                .child(
                    style::adaptive_icon(
                        icon_name,
                        dimension::COMPACT_ICON,
                        dimension::MOBILE_ICON_MD,
                    )
                    .flex_none()
                    .text_color(style::color(ColorRole::Muted)),
                )
                .child(
                    text(move || row.with(|r| r.title.clone()))
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate(),
                ),
        )
        .child(when(
            move || subtitle.get().is_some(),
            move || {
                text(move || subtitle.get().unwrap_or_default())
                    .w_full()
                    .min_w(px(0.0))
                    .truncate()
                    .modern_type(typography::WORKSPACE_METADATA)
                    .style_when(
                        move || compact.get(),
                        |s| s.modern_type(typography::MOBILE_META),
                    )
                    .text_color(style::color(ColorRole::Muted))
            },
        ))
}

fn session_result_row(
    entry: ReadSignal<SearchEntry>,
    compact: Memo<bool>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let icon_name = entry.with_untracked(|e| e.icon.unwrap_or("message-square"));
    let status = computed(move || entry.get().status);
    let has_status = computed(move || status.get() != StatusLight::Normal);
    nsh_base::button()
        .test_id("sidebar-search-session-row")
        .w_full()
        .min_w(px(0.0))
        .min_h(px(dimension::WORKSPACE_ROW_MIN))
        .style_when(
            move || compact.get(),
            |s| {
                s.min_h(px(dimension::MOBILE_ROW_HEIGHT))
                    .px(px(space::MOBILE_ROW_INSET_X))
                    .py(px(space::MOBILE_ROW_INSET_Y))
                    .gap(px(space::MOBILE_ROW_TEXT_GAP))
                    .modern_type(typography::MOBILE_UI)
            },
        )
        .flex_col()
        .items_start()
        .gap(px(2.0))
        .px(px(dimension::SIDEBAR_ROW_INSET_X))
        .py(px(space::XS))
        .adaptive_rounded(shape::WORKSPACE_ROW, shape::MOBILE_ROW)
        .border(px(dimension::BORDER))
        .border_color(AdaptiveColor::TRANSPARENT)
        .modern_type(typography::WORKSPACE)
        .text_color(style::color(ColorRole::Body))
        .hover(|s| {
            s.bg(style::wash_surface())
                .text_color(style::color(ColorRole::Text))
        })
        .active(|s| s.bg(style::line_border()))
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .on_press(on_press)
        .child(
            view()
                .flex_row()
                .w_full()
                .min_w(px(0.0))
                .items_center()
                .gap(px(space::XS))
                .style_when(move || compact.get(), |s| s.gap(px(space::SM)))
                .child(when(
                    move || has_status.get(),
                    move || view().flex_none().child(style::status_light(status)),
                ))
                .child(
                    style::adaptive_icon(
                        icon_name,
                        dimension::COMPACT_ICON,
                        dimension::MOBILE_ICON_MD,
                    )
                    .flex_none()
                    .text_color(style::color(ColorRole::Muted)),
                )
                .child(
                    text(move || entry.get().title)
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate(),
                ),
        )
        .child(when(
            move || entry.get().subtitle.is_some(),
            move || {
                text(move || entry.get().subtitle.unwrap_or_default())
                    .w_full()
                    .min_w(px(0.0))
                    .truncate()
                    .modern_type(typography::WORKSPACE_METADATA)
                    .style_when(
                        move || compact.get(),
                        |s| s.modern_type(typography::MOBILE_META),
                    )
                    .text_color(style::color(ColorRole::Muted))
            },
        ))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use octarium_api::{BackendId, ServiceId, WorkspaceKey};
    use octarium_domain::workspace::{ProjectId, WorkspaceId};
    use octarium_ui_kit::style::StatusLight;
    use octarium_ui_surface::plugin::WorkspaceVcsSummary;

    use super::*;
    use crate::nsh::sidebar::model::Summary;

    fn row(
        daemon: &str,
        backend: &str,
        project_path: &str,
        project_title: &str,
        ws_id: &str,
        ws_title: &str,
        branch: &str,
        worktree_path: &str,
    ) -> Row {
        let backend_id = BackendId::parse(backend).unwrap();
        let project = ProjectId::from_persisted_path(std::path::Path::new(project_path)).unwrap();
        let key = WorkspaceKey {
            backend: backend_id.clone(),
            workspace: WorkspaceId::parse(ws_id).unwrap(),
        };
        Row {
            service: Some(ServiceId {
                backend: backend_id,
                epoch: 1,
            }),
            request: 1,
            target: Target::Workspace(project, key),
            occurrence: 0,
            title: ws_title.into(),
            diagnostic: None,
            expanded: true,
            selected: false,
            summary: Some(Summary {
                daemon: daemon.into(),
                host_index: 0,
                project: Some(project_title.into()),
                project_title: project_title.into(),
                vcs: Some(WorkspaceVcsSummary {
                    branch: Some(branch.into()),
                    worktree: PathBuf::from(worktree_path),
                    linked_worktree: true,
                }),
                status: StatusLight::Normal,
            }),
            section_start: false,
        }
    }

    #[test]
    fn filter_preserves_distinct_identities_for_same_named_projects_and_multiple_worktrees() {
        let local_main = row(
            "Local Mac",
            "local",
            "/work/app",
            "Octarium",
            "ws-1",
            "Workspace A",
            "main",
            "/work/app",
        );
        let local_wt = row(
            "Local Mac",
            "local",
            "/work/app",
            "Octarium",
            "ws-2",
            "Workspace B",
            "feat/search",
            "/work/app-wt",
        );
        let remote_main = row(
            "Studio Linux",
            "studio",
            "/work/app",
            "Octarium",
            "ws-3",
            "Remote WS",
            "main",
            "/work/app",
        );

        let all_octarium = filter_workspace_rows(
            &[local_main.clone(), local_wt.clone(), remote_main.clone()],
            "octarium",
        );
        assert_eq!(all_octarium.len(), 3);

        let only_studio = filter_workspace_rows(
            &[local_main.clone(), local_wt.clone(), remote_main],
            "studio",
        );
        assert_eq!(only_studio.len(), 1);
        assert_eq!(only_studio[0].title, "Remote WS");

        let only_wt = filter_workspace_rows(&[local_main, local_wt], "app-wt");
        assert_eq!(only_wt.len(), 1);
        assert_eq!(only_wt[0].title, "Workspace B");
    }
}
