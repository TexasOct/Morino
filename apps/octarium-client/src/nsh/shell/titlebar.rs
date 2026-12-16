//! Shell titlebar chrome and platform window titlebar attributes.

use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop,
    prelude::*,
};
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space, typography, weight};

use super::ShellState;
use crate::nsh::app::{Locale, tr};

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

pub(in crate::nsh) fn titlebar(
    state: &ShellState,
    copy: Locale,
    nav_width: Memo<f32>,
    rename_status: AnyElement,
) -> View {
    let compact = state.compact;
    let navigation = state.navigation;
    let overlay = state.overlay;
    let visible = computed(move || {
        if compact.get() {
            overlay.get()
        } else {
            navigation.get()
        }
    });
    let model = state.link.model;
    let theme = use_context::<crate::nsh::preferences::ShellTheme>().expect("shell preferences");
    let appearance = state.clone();
    let inspect = state.clone();
    let toggle = state.clone();
    let label = state.clone();
    let drawer_visible = computed(move || label.read(|s| s.drawer_stage().visible));
    let back = state.clone();
    let page = computed(move || back.read(|s| s.main_page().map(|k| k.resource.kind)));
    let showing_page = computed(move || page.get().is_some());
    let vcs_state = state.clone();
    let facts = computed(move || {
        let workspace = model.with(|m| m.selected.clone())?;
        vcs_state.vcs()?.summary_for(&workspace)
    });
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
        .h(move || {
            px(if compact.get() {
                dimension::WINDOW_HEADER_COMPACT
            } else {
                dimension::WINDOW_HEADER
            })
        })
        .window_drag(true)
        .pl(move || desktop::title_bar().left)
        .pr(move || desktop::title_bar().right)
        .child(
            view()
                .flex_row()
                .flex_none()
                .items_center()
                .w(move || (px(nav_width.get()) - desktop::title_bar().left).max(Points::ZERO))
                .pl(px(dimension::BRAND_INSET_X))
                .style_when(move || compact.get() || !visible.get(), |s| s.hidden())
                .child(
                    text(move || tr(copy, T::ShellBrand))
                        .truncate()
                        .modern_type(typography::BRAND)
                        .font_weight(weight::BRAND)
                        .text_color(style::color(ColorRole::Link)),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(0.0))
                .px(px(dimension::BREADCRUMB_INSET_LEFT))
                .gap(px(dimension::BREADCRUMB_GAP))
                .child(
                    view().window_drag(false).child(
                        style::disclosure_action("panel-left-open")
                            .disabled_style(|s| s.opacity(1.0))
                            .optional_label(move || {
                                Some(
                                    tr(
                                        copy,
                                        if visible.get() {
                                            T::ShellHideSidebar
                                        } else {
                                            T::ShellShowSidebar
                                        },
                                    )
                                    .into(),
                                )
                            })
                            .on_press(move || {
                                if toggle.blocked() {
                                    return;
                                }
                                style::animate_disclosure();
                                let open = if compact.get() { overlay } else { navigation };
                                open.update(|value| *value = !*value);
                            }),
                    ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .gap(px(dimension::BREADCRUMB_GAP))
                                .style_when(
                                    move || {
                                        !compact.get()
                                            && !showing_page.get()
                                            && model.with(|m| m.selected.is_some())
                                    },
                                    |s| {
                                        s.h(px(dimension::TITLEBAR_CHIP_HEIGHT))
                                            .px(px(space::MD))
                                            .rounded_full()
                                            .bg(style::wash_surface())
                                            .border(px(dimension::BORDER))
                                            .border_color(style::line_border())
                                    },
                                )
                                .child(
                                    text(move || {
                                        model.with(|m| {
                                            m.workspaces
                                                .iter()
                                                .find(|row| Some(&row.key) == m.selected.as_ref())
                                                .map(|row| row.project.clone())
                                                .unwrap_or_default()
                                        })
                                    })
                                    .truncate()
                                    .modern_type(typography::BREADCRUMB)
                                    .text_color(style::color(ColorRole::Muted))
                                    .min_w(px(0.0))
                                    .style_when(
                                        move || {
                                            compact.get()
                                                || showing_page.get()
                                                || model.with(|m| m.selected.is_none())
                                        },
                                        |s| s.hidden(),
                                    ),
                                )
                                .child(
                                    text(move || tr(copy, T::ShellSeparator))
                                        .flex_none()
                                        .modern_type(typography::BREADCRUMB)
                                        .text_color(style::color(ColorRole::Quiet))
                                        .style_when(
                                            move || {
                                                compact.get()
                                                    || showing_page.get()
                                                    || model.with(|m| m.selected.is_none())
                                            },
                                            |s| s.hidden(),
                                        ),
                                )
                                .child(
                                    text(move || {
                                        if let Some(kind) = page.get() {
                                            return tr(
                                                copy,
                                                if kind
                                                    == octarium_ui_settings::surface::SETTINGS_KIND
                                                {
                                                    T::SettingsTitle
                                                } else {
                                                    T::WorkspaceDraftTitle
                                                },
                                            );
                                        }
                                        model.with(|m| {
                                            m.workspaces
                                                .iter()
                                                .find(|row| Some(&row.key) == m.selected.as_ref())
                                                .map(|row| row.title.clone())
                                                .unwrap_or_else(|| tr(copy, T::ShellBrand))
                                        })
                                    })
                                    .truncate()
                                    .test_id("shell-titlebar-primary-title")
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .modern_type(typography::BREADCRUMB)
                                    .font_weight(weight::SELECTED_ROW)
                                    .text_color(style::color(ColorRole::Text)),
                                )
                                .child(when(
                                    move || {
                                        branch().is_some() && !compact.get() && !showing_page.get()
                                    },
                                    move || {
                                        view()
                                            .test_id("shell-titlebar-branch-chip")
                                            .flex_row()
                                            .items_center()
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0))
                                            .gap(px(space::XXS))
                                            .px(px(space::SM))
                                            .py(px(space::XXS))
                                            .rounded_full()
                                            .bg(style::tile_surface())
                                            .border(px(dimension::BORDER))
                                            .border_color(style::line_border())
                                            .child(
                                                style::icon("git-branch")
                                                    .size(px(typography::BRANCH.size))
                                                    .text_color(style::color(ColorRole::Muted))
                                                    .flex_none(),
                                            )
                                            .child(
                                                text(move || branch().unwrap_or_default())
                                                    .truncate()
                                                    .modern_type(typography::BRANCH)
                                                    .text_color(style::color(ColorRole::Muted))
                                                    .flex_shrink(1.0)
                                                    .min_w(px(0.0)),
                                            )
                                    },
                                ))
                                .child(when(
                                    move || {
                                        worktree().is_some()
                                            && !compact.get()
                                            && !showing_page.get()
                                    },
                                    move || {
                                        view()
                                            .test_id("shell-titlebar-worktree-chip")
                                            .flex_row()
                                            .items_center()
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0))
                                            .gap(px(space::XXS))
                                            .child(
                                                style::icon("worktree")
                                                    .size(px(dimension::FILE_TREE_ICON))
                                                    .text_color(style::color(ColorRole::Link))
                                                    .flex_none(),
                                            )
                                            .child(
                                                text(move || worktree().unwrap_or_default())
                                                    .truncate()
                                                    .modern_type(typography::SECONDARY)
                                                    .text_color(style::color(ColorRole::Muted))
                                                    .flex_shrink(1.0)
                                                    .min_w(px(0.0)),
                                            )
                                    },
                                )),
                        ),
                ),
        )
        .child(
            view()
                .window_drag(false)
                .flex_row()
                .items_center()
                .style_when(
                    move || showing_page.get() || model.with(|m| m.selected.is_none()),
                    |s| s.hidden(),
                )
                .child(
                    state
                        .read(|s| s.primary_launcher())
                        .unwrap_or_else(|| view().into_element()),
                ),
        )
        .child(
            view()
                .window_drag(false)
                .flex_row()
                .items_center()
                .gap(px(dimension::TITLE_ACTION_GAP))
                .pl(px(space::MD))
                .pr(px(dimension::TITLE_ACTION_INSET))
                .child(rename_status)
                .child(
                    style::glass_icon("sun")
                        .selected(move || theme.dark.get())
                        .selected_style(|s| {
                            s.bg(style::color(ColorRole::SelectedRow))
                                .border_color(style::line_border())
                                .text_color(style::color(ColorRole::Text))
                        })
                        .accessibility_label(move || Some(tr(copy, T::SettingsTheme).into()))
                        .on_press(move || {
                            if !appearance.blocked() {
                                (theme.toggle)()
                            }
                        }),
                )
                .child(when(move || showing_page.get(), {
                    let inspect = inspect.clone();
                    move || {
                        let inspect = inspect.clone();
                        style::glass_icon("chevron-left")
                            .accessibility_label(move || Some(tr(copy, T::ShellBack).into()))
                            .on_press(move || inspect.close_page())
                    }
                }))
                .child(
                    view()
                        .style_when(move || showing_page.get(), |s| s.hidden())
                        .child(
                            style::glass_icon("panel-right-open")
                                .selected(move || drawer_visible.get())
                                .selected_style(|s| {
                                    s.bg(style::color(ColorRole::SelectedRow))
                                        .border_color(style::line_border())
                                        .text_color(style::color(ColorRole::Text))
                                })
                                .accessibility_label(move || {
                                    Some(
                                        tr(
                                            copy,
                                            if drawer_visible.get() {
                                                T::ShellHideInspector
                                            } else {
                                                T::ShellShowInspector
                                            },
                                        )
                                        .into(),
                                    )
                                })
                                .on_press(move || inspect.toggle_drawer()),
                        ),
                ),
        )
}
