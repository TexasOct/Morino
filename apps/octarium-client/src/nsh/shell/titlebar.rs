//! Shell titlebar chrome and platform window titlebar attributes.

use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop,
    overlay::{Align, Placement},
    prelude::*,
};
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::{
    design::motion,
    menu::{fit_menu_body, fit_menu_popup_style},
    occlusion::Popup,
    style::{self, ColorRole, ModernStyled, dimension, shape, space, typography, weight},
};
use octarium_ui_surface::{
    frame::add_menu_rows_with_placement,
    plugin::PlacementHint,
};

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
    host_pill: impl Fn() -> AnyElement + 'static,
    rename_status: impl Fn() -> AnyElement + 'static,
) -> View {
    let host_pill = std::rc::Rc::new(host_pill);
    let rename_status = std::rc::Rc::new(rename_status);
    let compact = state.compact;
    let keyboard_visible = state.keyboard_visible;
    let height = state.height;
    let floating = state.sidebar_overlay;
    let navigation = state.navigation;
    let overlay = state.overlay;
    let visible = computed(move || {
        if floating.get() {
            overlay.get()
        } else {
            navigation.get()
        }
    });
    let model = state.link.model;
    let inspect = state.clone();
    let toggle = state.clone();
    let label = state.clone();
    let drawer_visible = computed(move || label.read(|s| s.drawer_stage().visible));
    let back = state.clone();
    let page = computed(move || back.read(|s| s.main_page().map(|k| k.resource.kind)));
    let showing_page = computed(move || page.get().is_some());
    let strip_state = state.clone();
    let has_selected_workspace = computed(move || model.with(|m| m.selected.is_some()));
    let sidebar_trigger = element_ref();
    let drawer_trigger = element_ref();
    let desktop_state = state.clone();
    let desktop_row = when(move || !compact.get(), move || {
        let toggle = toggle.clone();
        let strip_state = strip_state.clone();
        let inspect = inspect.clone();
        let desktop_state = desktop_state.clone();
        let host_pill = host_pill.clone();
        let rename_status = rename_status.clone();
        view()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .items_center()
            .pl(move || desktop::title_bar().left)
            .pr(move || desktop::title_bar().right)
            .child(
                view()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(space::XS))
                    .pr(px(space::SM))
                    .min_w(move || {
                        if !floating.get() && visible.get() {
                            (px(nav_width.get()) - desktop::title_bar().left).max(Points::ZERO)
                        } else {
                            px(0.0)
                        }
                    })
                    .child(
                        view().window_drag(false).flex_none().child(
                            style::disclosure_action("panel-left-open")
                                .element_ref(&sidebar_trigger)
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
                                    if toggle.sidebar_overlay.get_untracked()
                                        && !toggle.overlay.get_untracked()
                                    {
                                        toggle.set_return_focus_trigger(sidebar_trigger);
                                    }
                                    toggle.toggle_sidebar();
                                }),
                        ),
                    )
                    .child(
                        view()
                            .window_drag(false)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .child(host_pill()),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .child(when(
                        move || !showing_page.get() && has_selected_workspace.get(),
                        move || strip_state.tab_strip(),
                    )),
            )
            .child(
                view()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(dimension::TITLE_ACTION_GAP))
                    .pl(px(space::SM))
                    .pr(px(dimension::TITLE_ACTION_INSET))
                    .child(view().window_drag(false).flex_none().child(rename_status()))
                    .child(when(move || showing_page.get(), {
                        let inspect = inspect.clone();
                        move || {
                            let inspect = inspect.clone();
                            view().window_drag(false).flex_none().child(
                                style::glass_icon("chevron-left")
                                    .accessibility_label(move || Some(tr(copy, T::ShellBack).into()))
                                    .on_press(move || inspect.close_page()),
                            )
                        }
                    }))
                    .child(
                        view()
                            .window_drag(false)
                            .flex_none()
                            .style_when(
                                move || showing_page.get() || !has_selected_workspace.get(),
                                |s| s.hidden(),
                            )
                            .child(titlebar_add_menu(copy, &desktop_state)),
                    )
                    .child(
                        view()
                            .window_drag(false)
                            .flex_none()
                            .style_when(move || showing_page.get(), |s| s.hidden())
                            .child(
                                style::glass_icon("panel-right-open")
                                    .element_ref(&drawer_trigger)
                                    .rounded(px(shape::TAB_CLOSE))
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
                                    .on_press(move || {
                                        if inspect.read(|s| {
                                            let stage = s.drawer_stage();
                                            !stage.visible && stage.mode.is_overlay()
                                        }) {
                                            inspect.set_return_focus_trigger(drawer_trigger);
                                        }
                                        inspect.toggle_drawer();
                                    }),
                            ),
                    ),
            )
    });

    let mobile_state = state.clone();
    let mobile_row = when(move || compact.get(), move || {
        mobile_header_bar(
            &mobile_state,
            copy,
            showing_page,
            has_selected_workspace,
            drawer_visible,
        )
    });

    let launcher = state
        .read(|s| s.primary_launcher())
        .unwrap_or_else(|| view().into_element());

    view()
        .test_id("shell-titlebar")
        .flex_row()
        .flex_none()
        .items_center()
        .h(move || {
            px(if !compact.get() {
                dimension::WINDOW_HEADER
            } else if height.get() <= octarium_ui_kit::design::breakpoint::MOBILE_SHORT_HEIGHT {
                dimension::MOBILE_HEADER_SHORT
            } else if keyboard_visible.get() {
                dimension::MOBILE_HEADER_TYPING
            } else {
                dimension::MOBILE_HEADER
            })
        })
        .window_drag(move || !compact.get())
        .child(view().hidden().child(launcher))
        .child(desktop_row)
        .child(mobile_row)
}

fn mobile_header_bar(
    state: &ShellState,
    copy: Locale,
    showing_page: Memo<bool>,
    has_selected_workspace: Memo<bool>,
    drawer_visible: Memo<bool>,
) -> View {
    let overlay = state.overlay;
    let model = state.link.model;
    let vcs_state = state.clone();
    let gate_state = state.clone();
    let blocked = computed(move || gate_state.blocked());
    let workspace_info = computed(move || {
        let vcs = vcs_state.vcs();
        let summaries = vcs.map(|v| v.summaries());
        model.with(|m| {
            let connected_host = || {
                m.server_hostname.clone().or_else(|| {
                    m.daemons.iter().find(|d| d.connected).map(|d| {
                        d.hostname
                            .clone()
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| d.label.clone())
                    })
                })
            };
            let Some(key) = m.selected.as_ref() else {
                let host = connected_host().unwrap_or_else(|| tr(copy, T::ShellNotConnected));
                return ("Morino".to_owned(), host);
            };
            let row = m.all_connected_workspaces().find(|ws| &ws.key == key);
            let title = row
                .map(|ws| ws.title.clone())
                .unwrap_or_else(|| key.workspace.as_str().to_owned());
            let mut meta = Vec::new();
            if let Some(ws) = row
                && !ws.project.is_empty()
            {
                meta.push(ws.project.clone());
            }
            if let Some(branch) = summaries
                .as_ref()
                .and_then(|map| map.get(key))
                .and_then(|summary| summary.branch.as_ref())
            {
                meta.push(branch.clone());
            }
            let subtitle = if meta.is_empty() {
                connected_host().unwrap_or_default()
            } else {
                meta.join(" · ")
            };
            (title, subtitle)
        })
    });
    let switch_state = state.clone();
    let search_state = state.clone();
    let tools_state = state.clone();
    let workspace_trigger = nsh_base::button()
        .test_id("mobile-workspace-trigger")
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(dimension::MOBILE_TOUCH))
        .items_center()
        .gap(px(space::XS))
        .px(px(space::XS))
        .rounded(px(shape::CONTROL))
        .hover(|s| s.bg(style::wash_surface()))
        .active(|s| s.bg(style::line_border()))
        .focus_visible(|s| {
            s.outline(px(dimension::FOCUS_RING))
                .outline_color(style::color(ColorRole::Focus))
        })
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .accessibility_label(move || {
            Some(
                tr(
                    copy,
                    if showing_page.get() {
                        T::ShellBack
                    } else if overlay.get() {
                        T::ShellHideSidebar
                    } else {
                        T::ShellShowSidebar
                    },
                )
                .into(),
            )
        })
        .on_press(move || {
            if switch_state.blocked() {
                return;
            }
            if showing_page.get_untracked() {
                switch_state.close_page();
            } else {
                switch_state.toggle_sidebar();
            }
        })
        .child(dynamic(move || {
            let icon_name = if showing_page.get() {
                "chevron-left"
            } else if overlay.get() {
                "arrow-left"
            } else {
                "panel-left-open"
            };
            style::icon(icon_name)
                .size(px(dimension::MOBILE_HEADER_ICON))
                .flex_none()
                .text_color(style::color(ColorRole::Link))
                .accessibility_elements_hidden(true)
        }))
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .items_start()
                .child(when(
                    move || !showing_page.get() && !workspace_info.with(|(_, sub)| sub.is_empty()),
                    move || {
                        text(move || workspace_info.with(|(_, sub)| sub.clone()))
                            .w_full()
                            .min_w(px(0.0))
                            .truncate()
                            .modern_type(typography::MOBILE_BAR_SUBTITLE)
                            .text_color(style::color(ColorRole::Muted))
                    },
                ))
                .child(
                    view()
                        .flex_row()
                        .w_full()
                        .min_w(px(0.0))
                        .items_center()
                        .gap(px(3.0))
                        .child(
                            text(move || {
                                if showing_page.get() {
                                    tr(copy, T::SettingsTitle)
                                } else {
                                    workspace_info.with(|(title, _)| title.clone())
                                }
                            })
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .truncate()
                            .modern_type(typography::MOBILE_BAR_TITLE)
                            .font_weight(weight::STRONG)
                            .text_color(style::color(ColorRole::Text)),
                        )
                        .child(when(
                            move || !showing_page.get(),
                            move || {
                                style::icon("chevron-down")
                                    .size(px(14.0))
                                    .flex_none()
                                    .text_color(style::color(ColorRole::Muted))
                                    .rotate(move || deg(if overlay.get() { 180.0 } else { 0.0 }))
                                    .style_when(
                                        || !reduce_motion(),
                                        |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                                    )
                                    .accessibility_elements_hidden(true)
                            },
                        )),
                ),
        );

    let search_button = nsh_base::button()
        .test_id("mobile-search-button")
        .flex_none()
        .w(px(dimension::MOBILE_TOUCH))
        .h(px(dimension::MOBILE_TOUCH))
        .items_center()
        .justify_center()
        .rounded(px(shape::CONTROL))
        .text_color(style::color(ColorRole::Muted))
        .hover(|s| {
            s.bg(style::wash_surface())
                .text_color(style::color(ColorRole::Text))
        })
        .active(|s| s.bg(style::line_border()))
        .focus_visible(|s| {
            s.outline(px(dimension::FOCUS_RING))
                .outline_color(style::color(ColorRole::Focus))
        })
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .accessibility_label(move || Some(tr(copy, T::NavigatorSearchPlaceholder).into()))
        .style_when(move || showing_page.get(), |s| s.hidden())
        .on_press(move || {
            if search_state.blocked() {
                return;
            }
            if !search_state.overlay.get_untracked() {
                search_state.toggle_sidebar();
            }
            search_state
                .sidebar_search_focus_seq
                .update(|seq| *seq = seq.wrapping_add(1));
        })
        .child(
            style::icon("search")
                .size(px(dimension::MOBILE_HEADER_ICON))
                .accessibility_elements_hidden(true),
        );

    let tools_button = nsh_base::button()
        .test_id("mobile-tools-button")
        .flex_none()
        .w(px(dimension::MOBILE_TOUCH))
        .h(px(dimension::MOBILE_TOUCH))
        .items_center()
        .justify_center()
        .rounded(px(shape::CONTROL))
        .text_color(style::color(ColorRole::Muted))
        .hover(|s| {
            s.bg(style::wash_surface())
                .text_color(style::color(ColorRole::Text))
        })
        .active(|s| s.bg(style::line_border()))
        .focus_visible(|s| {
            s.outline(px(dimension::FOCUS_RING))
                .outline_color(style::color(ColorRole::Focus))
        })
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .selected(move || drawer_visible.get())
        .selected_style(|s| {
            s.bg(style::color(ColorRole::SelectedRow))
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
        .style_when(move || showing_page.get(), |s| s.hidden())
        .on_press(move || tools_state.toggle_drawer())
        .child(
            style::icon("panel-right-open")
                .size(px(dimension::MOBILE_HEADER_ICON))
                .accessibility_elements_hidden(true),
        );

    let add_button = view()
        .flex_none()
        .style_when(
            move || showing_page.get() || !has_selected_workspace.get(),
            |s| s.hidden(),
        )
        .child(mobile_add_menu(copy, state));

    view()
        .test_id("mobile-header-bar")
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .items_center()
        .px(px(dimension::MOBILE_INSET_X))
        .gap(px(0.0))
        .child(workspace_trigger)
        .child(search_button)
        .child(tools_button)
        .child(add_button)
}

fn titlebar_add_menu(copy: Locale, state: &ShellState) -> AnyElement {
    let has_entries =
        state.read(|s| !s.add_menu_entries().is_empty() || !s.tiling_launch_items().is_empty());
    let trigger = nsh_base::button()
        .test_id("titlebar-add-menu")
        .flex_row()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(dimension::TOP_ADD_BUTTON_HEIGHT))
        .px(px(space::SM + 2.0))
        .gap(px(space::XS))
        .rounded(px(shape::TAB))
        .bg(style::color(ColorRole::Accent))
        .text_color(style::color(ColorRole::OnAccent))
        .hover(|s| s.opacity(0.92))
        .active(|s| s.opacity(0.84))
        .focus_visible(|s| {
            s.outline(px(dimension::FOCUS_RING))
                .outline_color(style::color(ColorRole::Focus))
        })
        .disabled_style(move |s| {
            s.opacity(move || octarium_ui_kit::style::availability_opacity(!has_entries, 1.0))
        })
        .accessibility_label(move || Some(tr(copy, T::ShellAddTab).into()))
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .child(
            style::icon("plus")
                .size(px(dimension::FILE_TREE_ICON))
                .text_color(style::color(ColorRole::OnAccent))
                .flex_none(),
        )
        .child(
            text(move || tr(copy, T::WorkspaceAddTitle))
                .modern_type(typography::SECONDARY)
                .font_weight(weight::MEDIUM)
                .text_color(style::color(ColorRole::OnAccent)),
        );
    add_menu_with_trigger(copy, state, has_entries, trigger)
}

fn mobile_add_menu(copy: Locale, state: &ShellState) -> AnyElement {
    let has_entries =
        state.read(|s| !s.add_menu_entries().is_empty() || !s.tiling_launch_items().is_empty());
    let trigger = nsh_base::button()
        .test_id("mobile-add-button")
        .flex_none()
        .w(px(dimension::MOBILE_TOUCH))
        .h(px(dimension::MOBILE_TOUCH))
        .items_center()
        .justify_center()
        .rounded_full()
        .focus_visible(|s| {
            s.outline(px(dimension::FOCUS_RING))
                .outline_color(style::color(ColorRole::Focus))
        })
        .disabled_style(move |s| {
            s.opacity(move || octarium_ui_kit::style::availability_opacity(!has_entries, 1.0))
        })
        .accessibility_label(move || Some(tr(copy, T::ShellAddTab).into()))
        .active(|s| s.opacity(0.84))
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .child(
            view()
                .w(px(dimension::MOBILE_ADD_CIRCLE))
                .h(px(dimension::MOBILE_ADD_CIRCLE))
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(style::color(ColorRole::Accent))
                .shadow(style::selected_row_shadows())
                .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
                .child(
                    style::icon("plus")
                        .size(px(dimension::MOBILE_HEADER_ICON - 3.0))
                        .text_color(style::color(ColorRole::OnAccent))
                        .accessibility_elements_hidden(true),
                ),
        );
    add_menu_with_trigger(copy, state, has_entries, trigger)
}

fn add_menu_with_trigger(
    copy: Locale,
    state: &ShellState,
    has_entries: bool,
    trigger: nsh_base::ButtonElement,
) -> AnyElement {
    let add_popup = Popup::new();
    let add_open = signal(false);
    let add_opening = signal(0_u64);
    let add_height = signal(None::<f32>);
    let gate_state = state.clone();
    let blocked = computed(move || gate_state.blocked());
    let body_state = state.clone();
    effect(move || {
        if (blocked.get() || !has_entries) && add_open.get() {
            add_open.set(false);
        }
    });
    add_popup
        .menu()
        .open(move || Some(add_open.get()))
        .on_open_change(move |event: &nsh_base::MenuEvent| {
            if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                let next = *next && !blocked.get_untracked() && has_entries;
                if next && !add_open.get_untracked() {
                    add_opening.update(|n| *n = n.wrapping_add(1));
                }
                add_popup.open_change(next);
                add_open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(Points(space::XS))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| {
            fit_menu_popup_style(
                s,
                add_height,
                dimension::COMPOSER_POPUP_MAX,
                dimension::COMPOSER_POPUP_MAX,
            )
        })
        .trigger(
            trigger
                .disabled_style(move |s| {
                    s.opacity(move || octarium_ui_kit::style::availability_opacity(!has_entries, 1.0))
                })
                .disabled(move || blocked.get() || !has_entries),
        )
        .child(each(
            move || vec![add_opening.get()],
            |opening| *opening,
            move |_, _| {
                let rows = body_state.read(|s| {
                    add_menu_rows_with_placement(
                        s,
                        PlacementHint::AppendToStage,
                        copy,
                        blocked,
                        s.command_sink(),
                    )
                });
                fit_menu_body(add_height).children(rows).into_element()
            },
        ))
        .into_element()
}
