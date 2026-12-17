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
    menu::{fit_menu_body, fit_menu_popup_style, menu_item_with_leading, menu_separator},
    occlusion::Popup,
    style::{self, ColorRole, ModernStyled, dimension, shape, space, typography, weight},
};
use octarium_ui_surface::{
    frame::FrameState,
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
    host_pill: AnyElement,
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
                        .child(host_pill),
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
                .child(
                    view().hidden().child(
                        state
                            .read(|s| s.primary_launcher())
                            .unwrap_or_else(|| view().into_element()),
                    ),
                )
                .child(
                    view()
                        .window_drag(false)
                        .flex_none()
                        .child(rename_status),
                )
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
                        .child(titlebar_add_menu(copy, state)),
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
            nsh_base::button()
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
                .disabled(move || trigger_state.blocked() || !has_entries)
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
                                    placement: PlacementHint::NewStage,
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
