//! One native drag region, quiet breadcrumb and single-Pane inspector action.
use nsh_core::{
    AccessibilityState,
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop as window,
    prelude::*,
};
use octarium_i18n::message::MessageId;
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, typography, weight};

use crate::nsh::{ui::shell::layout::Layout, window::ViewState};

#[cfg(test)]
mod tests;

// The brand glyphs sit slightly above their line box's center. Correct the
// wordmark only; the smaller breadcrumb already centers on the toolbar axis.
const BRAND_OPTICAL_OFFSET_Y: f32 = 0.5;

fn title_label(label: impl Fn() -> String + 'static) -> Text {
    text(label).truncate()
}

/// Reopen a hidden rename without selecting a different workspace.
fn naming_status(
    state: ViewState,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let naming = state.naming;
    let resume = state.clone();
    let unavailable = {
        let state = state.clone();
        computed(move || state.resume_name_unavailable())
    };
    let resume_guard = state;
    view().flex_row().flex_none().child(
        octarium_ui_component::button::with_availability(
            octarium_ui_component::button::icon_button(
                octarium_ui_component::button::ButtonTone::Ghost,
                octarium_ui_component::button::ButtonSize::Default,
                "clock",
            ),
            unavailable,
        )
        .accessibility_label(move || {
            Some(
                copy.with(|i| i.borrow_mut().tr(MessageId::NavigatorRenameStatus, &[]))
                    .into(),
            )
        })
        .style_when(
            move || naming.with(|n| n.as_ref().is_none_or(|n| n.visible.get())),
            |s| s.hidden(),
        )
        .disabled(move || !resume_guard.can_resume_name())
        .on_press(move || {
            resume.resume_name();
        }),
    )
}

pub(crate) fn titlebar_attributes(height: f32) -> WindowAttributes {
    let mut title_bar = TitleBarOptions::default();
    title_bar.style = TitleBarStyle::Hidden;
    title_bar.height = Some(px(height));
    // The GPUI explicit window path does not center traffic lights from the
    // bar height alone. Keep their original leading inset and put their center
    // on the same axis as the brand line box and both groups of toolbar items.
    #[cfg(target_os = "macos")]
    {
        const TRAFFIC_LIGHT_LEFT: f32 = 9.0;
        title_bar.controls_offset = Some(nsh_core::geometry::point(
            px(TRAFFIC_LIGHT_LEFT),
            px(dimension::window_control_inset(height)),
        ));
    }
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(title_bar);
    attributes
}

#[cfg(test)]
#[test]
fn custom_titlebar_centers_native_controls_at_both_shell_heights() {
    for (height, mac_y) in [
        (dimension::WINDOW_HEADER, 17.0),
        (dimension::WINDOW_HEADER_COMPACT, 17.0),
    ] {
        let attributes = titlebar_attributes(height);
        assert_eq!(attributes.names(), ["titleBar"]);
        let title_bar = attributes.title_bar.unwrap();
        assert_eq!(title_bar.style, TitleBarStyle::Hidden);
        assert_eq!(title_bar.height, Some(px(height)));
        if cfg!(target_os = "macos") {
            assert_eq!(
                title_bar.controls_offset,
                Some(nsh_core::geometry::point(px(9.0), px(mac_y))),
            );
        } else {
            assert_eq!(title_bar.controls_offset, None);
        }
    }
}

pub(crate) fn titlebar(
    state: ViewState,
    layout: Layout,
    settings: octarium_ui_settings::view::panel::SettingsPanel,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let settings_open = settings.is_open();
    let settings_title = settings.title();
    let page = state.page;
    let keys = settings.shortcuts();
    let key_hint = move |action, label: String| {
        use octarium_domain::settings::shortcuts::Platform;
        keys.get()
            .hint(action, Platform::current())
            .map_or_else(|| label.clone(), |key| format!("{label} · {key}"))
    };
    let dark = settings.is_dark();
    let workspace = state.workspace();
    let selected_session = state.selected;
    // Compact has no dock header, so the selected session names itself under
    // the workspace instead.
    let session_title = {
        let stores = state.stores.clone();
        computed(move || {
            let key = selected_session.get()?;
            octarium_ui_sessions::store::with_store(&stores, |store| {
                store.row(&key).map(|row| row.title.clone())
            })
            .flatten()
            .filter(|title| !title.trim().is_empty())
        })
    };
    let compact = layout.compact;
    let navigation_visible = layout.navigation_visible;
    let navigation_width = layout.navigation_width;
    let height = layout.header_height;
    let inspector_open = layout.inspector_open();
    let compact_detail = layout.compact_detail();
    let compact_editor = layout.compact_editor();
    let compact_file = layout.compact_file;
    let editor_from_inspector = layout.editor_from_inspector;
    let in_detail = computed(move || compact_detail.get() && !settings_open.get());
    let in_editor = computed(move || compact_editor.get() && !settings_open.get());
    let compact_subscreen = computed(move || in_detail.get() || in_editor.get());
    let guarded = state.clone();
    let blocked = computed(move || guarded.navigation_blocked());
    let tr = move |id: MessageId| copy.with(|i18n| i18n.borrow_mut().tr(id, &[]));
    let native_window = window::current_window();
    effect(move || native_window.set(titlebar_attributes(height.get())));
    let navigation = layout.clone();
    let navigate = state.clone();
    let navigation_trigger = layout.navigation_trigger;
    let inspector_trigger = layout.inspector_trigger;
    let back_layout = layout.clone();
    let back_state = state.clone();
    let subscreen_back_label = move || {
        tr(if in_editor.get() && editor_from_inspector.get() {
            MessageId::ShellBackToFiles
        } else {
            MessageId::ShellBackToSession
        })
    };
    // The repository fact lives with the workspace it belongs to, not in each
    // session's header: one title bar, one branch.
    let facts = {
        let stores = state.stores.clone();
        let selected = workspace;
        computed(move || {
            let workspace = selected.get()?.key.clone();
            octarium_ui_git::store::with_store(&stores, |git| {
                let live = (matches!(
                    git.view.presence,
                    octarium_ui_git::reader::GitPresence::Repository
                ) && git
                    .view
                    .scope
                    .as_ref()
                    .is_some_and(|scope| scope.workspace == workspace))
                .then(|| {
                    git.view.overview.as_ref().and_then(|overview| {
                        let repository = overview.repository()?;
                        let status = overview.status()?;
                        Some(crate::nsh::window::model::WorkspaceGitSummary {
                            branch: status.head.branch.clone(),
                            worktree: repository.worktree_root.clone(),
                            linked_worktree: repository.git_directory
                                != repository.common_directory,
                        })
                    })
                })
                .flatten();
                live.or_else(|| {
                    git.summaries
                        .get(&workspace)
                        .cloned()
                        .map(crate::nsh::window::model::WorkspaceGitSummary::from)
                })
            })
            .flatten()
        })
    };
    let branch = move || facts.get().and_then(|facts| facts.branch);
    let worktree = move || {
        facts.get().and_then(|facts| {
            facts.linked_worktree.then(|| {
                facts
                    .worktree
                    .file_name()
                    .unwrap_or(facts.worktree.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
        })
    };
    view()
        .test_id("shell-titlebar")
        .flex_row()
        .flex_none()
        .items_center()
        .min_w(px(0.0))
        .h(move || px(height.get()))
        .window_drag(true)
        .pl(move || window::title_bar().left)
        .pr(move || window::title_bar().right)
        .child(
            view()
                .flex_row()
                .flex_none()
                .items_center()
                // The drawer width starts at the window content edge and includes the grip.
                .w(move || {
                    (px(navigation_width.get()) - window::title_bar().left).max(Points::ZERO)
                })
                .pl(px(dimension::BRAND_INSET_X))
                .pr(px(dimension::DRAWER_RESIZE_TARGET))
                .style_when(
                    move || compact.get() || !navigation_visible.get(),
                    |s| s.hidden(),
                )
                .child(
                    title_label(move || tr(MessageId::ShellBrand))
                        .min_w(px(0.0))
                        .translate_y(px(BRAND_OPTICAL_OFFSET_Y))
                        .modern_type(typography::BRAND)
                        .font_weight(weight::BRAND)
                        .text_color(style::color(ColorRole::Text)),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(0.0))
                .pl(px(dimension::BREADCRUMB_INSET_LEFT))
                .gap(px(dimension::BREADCRUMB_GAP))
                .child(
                    view()
                        // A compact detail or file buffer is a screen: its Back
                        // replaces the drawer toggle and returns to Files or
                        // the conversation.
                        .style_when(move || !compact_subscreen.get(), |s| s.hidden())
                        .tooltip(octarium_ui_component::menu::tooltip(subscreen_back_label))
                        .child(
                            style::disclosure_action("chevron-left")
                                .disabled_style(|s| s.opacity(1.0))
                                .disabled(move || blocked.get())
                                .optional_label(move || Some(subscreen_back_label().into()))
                                .on_press(move || {
                                    if in_detail.get_untracked() {
                                        back_layout.dismiss_inspector(&back_state);
                                    } else if in_editor.get_untracked() {
                                        back_layout.back_from_editor(&back_state);
                                    }
                                }),
                        ),
                )
                .child(
                    view()
                        .style_when(move || compact_subscreen.get(), |s| s.hidden())
                        .tooltip(octarium_ui_component::menu::tooltip(move || {
                            key_hint(
                                octarium_domain::settings::shortcuts::Shortcut::ToggleSidebar,
                                tr(if navigation_visible.get() {
                                    MessageId::ShellHideSidebar
                                } else {
                                    MessageId::ShellShowSidebar
                                }),
                            )
                        }))
                        .child(
                            style::disclosure_action("panel-left-open")
                                .disabled_style(|s| s.opacity(1.0))
                                .element_ref(&navigation_trigger)
                                .disabled(move || blocked.get())
                                .accessibility_state(move || AccessibilityState {
                                    expanded: Some(navigation_visible.get()),
                                    ..AccessibilityState::default()
                                })
                                .optional_label(move || {
                                    Some(
                                        tr(if navigation_visible.get() {
                                            MessageId::ShellHideSidebar
                                        } else {
                                            MessageId::ShellShowSidebar
                                        })
                                        .into(),
                                    )
                                })
                                .on_press(move || navigation.toggle_navigation(&navigate)),
                        ),
                )
                .child(
                    title_label(move || {
                        workspace
                            .get()
                            .map_or_else(String::new, |workspace| workspace.project)
                    })
                    .modern_type(typography::BREADCRUMB)
                    .text_color(style::color(ColorRole::Quiet))
                    .min_w(px(0.0))
                    .style_when(move || compact.get() || settings_open.get(), |s| s.hidden()),
                )
                .child(
                    title_label(move || tr(MessageId::ShellSeparator))
                        .flex_none()
                        .modern_type(typography::BREADCRUMB)
                        .text_color(style::color(ColorRole::Quiet))
                        .style_when(
                            move || {
                                compact.get() || settings_open.get() || workspace.get().is_none()
                            },
                            |s| s.hidden(),
                        ),
                )
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .min_w(px(0.0))
                                .gap(px(dimension::BREADCRUMB_GAP))
                                .child(
                                    title_label(move || {
                                        if settings_open.get() {
                                            tr(if compact.get() && navigation_visible.get() {
                                                MessageId::SettingsTitle
                                            } else {
                                                settings_title.get()
                                            })
                                        } else if in_detail.get() {
                                            tr(MessageId::ShellWorkspaceDetails)
                                        } else if in_editor.get() {
                                            compact_file
                                                .get()
                                                .map(|file| {
                                                    let path = file.as_path();
                                                    let name = path
                                                        .file_name()
                                                        .map(|n| n.to_string_lossy().into_owned())
                                                        .unwrap_or_default();
                                                    if name.is_empty() {
                                                        path.display().to_string()
                                                    } else {
                                                        name
                                                    }
                                                })
                                                .filter(|name| !name.is_empty())
                                                .unwrap_or_else(|| tr(MessageId::FilePanelHeading))
                                        } else if compact.get() && navigation_visible.get() {
                                            tr(MessageId::NavigatorWorkspaces)
                                        } else if compact.get()
                                            && page.get() == crate::nsh::window::Page::LocalDraft
                                        {
                                            tr(MessageId::WorkspaceDraftTitle)
                                        } else {
                                            let workspace_title = workspace.get().map_or_else(
                                                || tr(MessageId::NavigatorWorkspaces),
                                                |workspace| workspace.title,
                                            );
                                            if compact.get() && !navigation_visible.get() {
                                                session_title.get().unwrap_or(workspace_title)
                                            } else {
                                                workspace_title
                                            }
                                        }
                                    })
                                    .test_id("shell-titlebar-primary-title")
                                    .modern_type(typography::BREADCRUMB)
                                    .font_weight(weight::EMPHASIS)
                                    .max_w(px(dimension::TITLEBAR_LABEL_MAX))
                                    .flex_shrink(1.0)
                                    .style_when(
                                        move || compact.get(),
                                        |s| {
                                            s.flex_1()
                                                .modern_type(typography::HEADING)
                                                .font_weight(weight::STRONG)
                                        },
                                    )
                                    .min_w(px(0.0)),
                                )
                                // Repository facts stay next to the workspace
                                // title instead of drifting toward the actions.
                                .child(when(
                                    move || {
                                        branch().is_some() && !compact.get() && !settings_open.get()
                                    },
                                    {
                                        move || {
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .flex_shrink(1.0)
                                                .min_w(px(0.0))
                                                .gap(px(style::space::XXS))
                                                .px(px(dimension::BRANCH_INSET_X))
                                                .py(px(style::space::XXS))
                                                .rounded(px(style::shape::BRANCH))
                                                .bg(style::neutral(style::surface::BADGE_FILL))
                                                .border(px(dimension::BORDER))
                                                .border_color(style::neutral(
                                                    style::surface::BADGE_EDGE,
                                                ))
                                                .child(
                                                    style::icon("git-branch")
                                                        .size(px(typography::BRANCH.size))
                                                        .text_color(style::color(ColorRole::Muted))
                                                        .flex_none(),
                                                )
                                                .child(
                                                    title_label(move || {
                                                        branch().unwrap_or_default()
                                                    })
                                                    .modern_type(typography::BRANCH)
                                                    .text_color(style::color(ColorRole::Muted))
                                                    .flex_shrink(1.0)
                                                    .min_w(px(0.0)),
                                                )
                                        }
                                    },
                                ))
                                .child(when(
                                    move || {
                                        worktree().is_some()
                                            && !compact.get()
                                            && !settings_open.get()
                                    },
                                    {
                                        move || {
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .flex_shrink(1.0)
                                                .min_w(px(0.0))
                                                .gap(px(style::space::XXS))
                                                .child(
                                                    style::icon("worktree")
                                                        .size(px(dimension::FILE_TREE_ICON))
                                                        .text_color(style::color(ColorRole::Accent))
                                                        .flex_none(),
                                                )
                                                .child(
                                                    title_label(move || {
                                                        worktree().unwrap_or_default()
                                                    })
                                                    .modern_type(typography::SECONDARY)
                                                    .text_color(style::color(ColorRole::Quiet))
                                                    .flex_shrink(1.0)
                                                    .min_w(px(0.0)),
                                                )
                                        }
                                    },
                                )),
                        )
                        .child(
                            title_label(move || {
                                if in_detail.get() {
                                    workspace
                                        .get()
                                        .map_or_else(String::new, |workspace| workspace.title)
                                } else if in_editor.get() {
                                    compact_file
                                        .get()
                                        .and_then(|file| {
                                            file.as_path()
                                                .parent()
                                                .filter(|parent| !parent.as_os_str().is_empty())
                                                .map(|parent| parent.display().to_string())
                                        })
                                        .filter(|dir| !dir.is_empty())
                                        .or_else(|| workspace.get().map(|w| w.title))
                                        .unwrap_or_default()
                                } else {
                                    workspace.get().map_or_else(String::new, |w| {
                                        branch().map_or_else(
                                            || w.title.clone(),
                                            |branch| format!("{} · {branch}", w.title),
                                        )
                                    })
                                }
                            })
                            .modern_type(typography::SECONDARY)
                            .text_color(style::color(ColorRole::Quiet))
                            .flex_none()
                            .min_w(px(0.0))
                            .max_w(px(dimension::TITLEBAR_LABEL_MAX))
                            .style_when(
                                move || {
                                    !compact.get()
                                        || settings_open.get()
                                        || (!compact_subscreen.get()
                                            && (navigation_visible.get()
                                                || session_title.get().is_none()))
                                },
                                |s| s.hidden(),
                            ),
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_none()
                .gap(px(dimension::TITLE_ACTION_GAP))
                .pl(px(style::space::MD))
                .pr(px(dimension::TITLE_ACTION_INSET))
                .style_when(move || compact_subscreen.get(), |s| s.hidden())
                .child(naming_status(state.clone(), copy))
                .child(
                    style::glass_icon("sun")
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .accessibility_label(move || Some(tr(MessageId::SettingsTheme).into()))
                        .selected(move || dark.get())
                        .on_press(move || {
                            if !blocked.get() {
                                settings.toggle_dark();
                            }
                        }),
                )
                .child(
                    view()
                        .style_when(move || settings_open.get(), |s| s.hidden())
                        .tooltip(octarium_ui_component::menu::tooltip(move || {
                            key_hint(
                                octarium_domain::settings::shortcuts::Shortcut::ToggleInspector,
                                tr(if inspector_open.get() {
                                    MessageId::ShellHideInspector
                                } else {
                                    MessageId::ShellShowInspector
                                }),
                            )
                        }))
                        .child(
                            style::glass_icon("panel-right-open")
                                .selected(move || inspector_open.get())
                                .disabled_style(|s| s.opacity(1.0))
                                .element_ref(&inspector_trigger)
                                .style_when(move || settings_open.get(), |s| s.hidden())
                                .disabled(move || blocked.get())
                                .accessibility_label(move || {
                                    Some(
                                        tr(if inspector_open.get() {
                                            MessageId::ShellHideInspector
                                        } else {
                                            MessageId::ShellShowInspector
                                        })
                                        .into(),
                                    )
                                })
                                .on_press(move || layout.toggle_auxiliary(&state)),
                        ),
                ),
        )
}
