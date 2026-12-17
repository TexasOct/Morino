//! Shell titlebar chrome and platform window titlebar attributes.

use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop,
    overlay::Align,
    prelude::*,
};
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::{
    design::{motion, state as ui_state},
    menu::{fit_menu_body, fit_menu_popup_style, menu_item_with_leading, menu_separator},
    occlusion::Popup,
    style::{
        self, ColorRole, ModernStyled, StatusLight, dimension, shape, space, typography, weight,
    },
};
use octarium_ui_surface::{
    frame::{FrameState, TuckedTab},
    plugin::{AddMenuIcon, HostCommand, PlacementHint, SurfaceSlot},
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
    rename_status: AnyElement,
) -> View {
    let compact = state.compact;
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
    let theme = use_context::<crate::nsh::preferences::ShellTheme>().expect("shell preferences");
    let tucked_state = state.clone();
    let tucked_tabs = computed(move || tucked_state.read(FrameState::tucked_tabs));
    let has_tucked = computed(move || !tucked_tabs.get().is_empty());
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
    let sidebar_trigger = element_ref();
    let drawer_trigger = element_ref();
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
                .style_when(move || floating.get() || !visible.get(), |s| s.hidden())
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
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(space::XS))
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
                                            .rounded(px(shape::TAB))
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
                                            .py(px(2.0))
                                            .rounded(px(shape::TAB_CLOSE))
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
                        )
                        .child(when(
                            move || {
                                has_tucked.get()
                                    && !showing_page.get()
                                    && model.with(|m| m.selected.is_some())
                            },
                            {
                                let restore_state = state.clone();
                                move || tucked_strip(copy, &restore_state, tucked_tabs, compact)
                            },
                        )),
                ),
        )
        .child(
            view()
                .window_drag(false)
                .flex_row()
                .items_center()
                .gap(px(space::XS))
                .style_when(
                    move || showing_page.get() || model.with(|m| m.selected.is_none()),
                    |s| s.hidden(),
                )
                .child(
                    state
                        .read(|s| s.primary_launcher())
                        .unwrap_or_else(|| view().into_element()),
                )
                .child(titlebar_add_menu(copy, state)),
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
                                .element_ref(&drawer_trigger)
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
}

fn titlebar_add_menu(copy: Locale, state: &ShellState) -> AnyElement {
    let add_popup = Popup::new();
    let add_open = signal(false);
    let add_opening = signal(0_u64);
    let add_height = signal(None::<f32>);
    let has_entries = state.read(|s| {
        !s.add_menu_entries().is_empty() || !s.tiling_launch_items().is_empty()
    });
    let gate_state = state.clone();
    let trigger_state = state.clone();
    let body_state = state.clone();
    add_popup
        .menu()
        .open(move || Some(add_open.get()))
        .on_open_change(move |event: &nsh_base::MenuEvent| {
            if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                let next = *next && !gate_state.blocked() && has_entries;
                if next && !add_open.get_untracked() {
                    add_opening.update(|n| *n = n.wrapping_add(1));
                }
                add_popup.open_change(next);
                add_open.set(next);
            }
        })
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
            .min_h(move || {
                px(add_height.get().unwrap_or_default()
                    + 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER))
            })
        })
        .trigger(
            titlebar_chip_button()
                .test_id("titlebar-add-menu")
                .flex_none()
                .accessibility_label(move || Some(tr(copy, T::ShellAddTab).into()))
                .disabled_style(move |s| {
                    s.opacity(move || octarium_ui_kit::style::availability_opacity(!has_entries, 1.0))
                })
                .disabled(move || trigger_state.blocked() || !has_entries)
                .child(
                    style::icon("plus")
                        .size(px(dimension::FILE_TREE_ICON))
                        .text_color(style::color(ColorRole::Text))
                        .flex_none(),
                ),
        )
        .child(each(
            move || vec![add_opening.get()],
            |opening| *opening,
            move |_, _| {
                let entries = body_state.read(FrameState::add_menu_entries);
                let leaf = body_state.read(FrameState::active_leaf);
                let sink = body_state.read(FrameState::command_sink);
                let mut rows: Vec<AnyElement> = Vec::new();
                if !entries.is_empty() {
                    let mut seen_sections = Vec::new();
                    for (kind, entry) in entries {
                        if entry.section.starts_group()
                            && !seen_sections.contains(&entry.section)
                            && !rows.is_empty()
                        {
                            rows.push(menu_separator().into_element());
                        }
                        if !seen_sections.contains(&entry.section) {
                            seen_sections.push(entry.section);
                        }
                        let label = copy.with(|i| i.borrow_mut().render(&entry.label));
                        let leading = match entry.icon {
                            AddMenuIcon::Named(icon) => style::icon(icon)
                                .w(px(dimension::MENU_ICON))
                                .h(px(dimension::MENU_ICON))
                                .text_color(style::color(ColorRole::Quiet))
                                .into_element(),
                            AddMenuIcon::Element(el) => *el,
                        };
                        let id = entry.id;
                        let entry_disabled = entry.disabled;
                        let item_state = body_state.clone();
                        let item_sink = sink.clone();
                        rows.push(
                            menu_item_with_leading(leading, label)
                                .disabled_style(move |s| {
                                    s.opacity(style::availability_opacity(entry_disabled, 1.0))
                                })
                                .disabled(entry_disabled || body_state.blocked())
                                .on_select(move || {
                                    if !item_state.blocked() {
                                        item_sink(HostCommand::InvokeAddMenu { kind, id, leaf });
                                    }
                                })
                                .into_element(),
                        );
                    }
                } else {
                    for (descriptor, resource) in body_state.read(FrameState::tiling_launch_items) {
                        let label_text = copy.with(|i| match descriptor.label {
                            Some(id) => i.borrow_mut().tr(id, &[]),
                            None => descriptor.kind.to_owned(),
                        });
                        let icon = descriptor.icon.unwrap_or("plus");
                        let item_state = body_state.clone();
                        let item_sink = sink.clone();
                        rows.push(
                            menu_item_with_leading(
                                style::icon(icon)
                                    .w(px(dimension::MENU_ICON))
                                    .h(px(dimension::MENU_ICON))
                                    .text_color(style::color(ColorRole::Quiet)),
                                label_text,
                            )
                            .disabled_style(|s| s.opacity(1.0))
                            .disabled(move || item_state.blocked())
                            .on_select(move || {
                                item_sink(HostCommand::OpenPanel {
                                    slot: SurfaceSlot::Tiling,
                                    resource: resource.clone(),
                                    placement: PlacementHint::Companion,
                                });
                            })
                            .into_element(),
                        );
                    }
                }
                fit_menu_body(add_height).children(rows).into_element()
            },
        ))
        .into_element()
}

fn titlebar_chip_button() -> nsh_base::ButtonElement {
    nsh_base::button()
        .flex_row()
        .items_center()
        .justify_center()
        .h(px(dimension::TITLEBAR_CHIP_HEIGHT))
        .px(px(space::SM))
        .gap(px(space::XS))
        .rounded(px(shape::TAB))
        .bg(style::wash_surface())
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .text_color(style::color(ColorRole::Text))
        .modern_type(typography::SECONDARY)
        .hover(|s| {
            s.bg(style::color(ColorRole::SelectedRow))
                .border_color(style::line_border())
                .shadow(style::selected_row_shadows())
        })
        .active(|s| s.bg(style::raised_surface()))
        .focus_visible(|s| {
            s.outline(px(dimension::FOCUS_RING))
                .outline_color(style::color(ColorRole::Focus))
        })
        .disabled_style(|s| s.opacity(ui_state::DISABLED_OPACITY))
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
}

fn tucked_chip(copy: Locale, state: &ShellState, tab: ReadSignal<TuckedTab>) -> AnyElement {
    let tab = tab.get_untracked();
    let press_state = state.clone();
    let disabled_state = state.clone();
    let resource = tab.resource.clone();
    let title = tab.title.clone();
    let a11y_title = tab.title.clone();
    let icon = tab.icon.unwrap_or("panel-right-open");
    titlebar_chip_button()
        .test_id("titlebar-tucked-item")
        .accessibility_label(move || {
            Some(format!("{}: {}", tr(copy, T::WorkspaceRestoreCollapsed), a11y_title).into())
        })
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .max_w(px(175.0))
        .disabled(move || disabled_state.blocked())
        .on_press(move || {
            if !press_state.blocked() {
                press_state.read(|s| s.command_sink())(HostCommand::RestoreTucked(resource.clone()));
            }
        })
        .children(
            tab.status
                .filter(|status| *status != StatusLight::Normal)
                .map(|status| {
                    view()
                        .flex_none()
                        .child(style::status_light(computed(move || status)))
                }),
        )
        .child(
            style::icon(icon)
                .size(px(dimension::FILE_TREE_ICON))
                .text_color(style::color(ColorRole::Muted))
                .flex_none(),
        )
        .child(
            text(move || title.clone())
                .truncate()
                .modern_type(typography::SECONDARY)
                .text_color(style::color(ColorRole::Text))
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .into_element()
}

fn tucked_strip(
    copy: Locale,
    state: &ShellState,
    tucked_tabs: Memo<Vec<TuckedTab>>,
    compact: Memo<bool>,
) -> AnyElement {
    let visible_limit = move || if compact.get() { 1 } else { 2 };
    let chip_state = state.clone();
    let overflow_state = state.clone();
    view()
        .test_id("titlebar-tucked-strip")
        .window_drag(false)
        .flex_row()
        .items_center()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .gap(px(space::XXS))
        .child(each(
            move || {
                tucked_tabs
                    .get()
                    .into_iter()
                    .take(visible_limit())
                    .collect::<Vec<_>>()
            },
            |tab| tab.resource.clone(),
            move |tab, _| tucked_chip(copy, &chip_state, tab),
        ))
        .child(when(
            move || tucked_tabs.get().len() > visible_limit(),
            move || {
                let overflow_popup = Popup::new();
                let overflow_open = signal(false);
                let overflow_height = signal(None::<f32>);
                let blocked_state = overflow_state.clone();
                let menu_state = overflow_state.clone();
                let count = move || tucked_tabs.get().len().saturating_sub(visible_limit());
                overflow_popup
                    .menu()
                    .open(move || Some(overflow_open.get()))
                    .on_open_change(move |event: &nsh_base::MenuEvent| {
                        if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                            let next = *next && !blocked_state.blocked();
                            overflow_popup.open_change(next);
                            overflow_open.set(next);
                        }
                    })
                    .align(Align::Start)
                    .offset(Points(space::XS))
                    .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
                    .popup_style(move |s| {
                        fit_menu_popup_style(
                            s,
                            overflow_height,
                            dimension::COMPOSER_POPUP_MAX,
                            dimension::COMPOSER_POPUP_MAX,
                        )
                        .min_h(move || {
                            px(overflow_height.get().unwrap_or_default()
                                + 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER))
                        })
                    })
                    .trigger(
                        titlebar_chip_button()
                            .test_id("titlebar-tucked-menu")
                            .flex_none()
                            .accessibility_label(move || {
                                Some(tr(copy, T::WorkspaceRestoreCollapsed).into())
                            })
                            .child(
                                text(move || format!("+{}", count()))
                                    .modern_type(typography::SECONDARY)
                                    .text_color(style::color(ColorRole::Muted)),
                            ),
                    )
                    .child(
                        fit_menu_body(overflow_height).child(each(
                            move || {
                                tucked_tabs
                                    .get()
                                    .into_iter()
                                    .skip(visible_limit())
                                    .collect::<Vec<_>>()
                            },
                            |tab| tab.resource.clone(),
                            move |tab, _| {
                                let tab = tab.get_untracked();
                                let resource = tab.resource.clone();
                                let menu_state = menu_state.clone();
                                let icon = tab.icon.unwrap_or("panel-right-open");
                                let leading = style::icon(icon)
                                    .w(px(dimension::MENU_ICON))
                                    .h(px(dimension::MENU_ICON))
                                    .text_color(style::color(ColorRole::Quiet));
                                menu_item_with_leading(leading, tab.title)
                                    .on_select(move || {
                                        if !menu_state.blocked() {
                                            menu_state.read(|s| s.command_sink())(
                                                HostCommand::RestoreTucked(resource.clone()),
                                            );
                                        }
                                    })
                                    .into_element()
                            },
                        )),
                    )
            },
        ))
        .into_element()
}
