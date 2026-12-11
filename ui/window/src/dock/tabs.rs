//! Shared Dock tab strip. The host registers tabs and answers for their
//! business state; this module owns the strip, the rows and the close target.
use std::cell::RefCell;
use std::rc::Rc;

use nsh_base::ButtonElement;
use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_theme::style::{self, ColorRole, dimension, shape, space};

use crate::menu;

pub type DockCopy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

/// One tab's presentation facts. Business identity stays with the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockTabRow {
    pub title: String,
    pub close_title: String,
    pub accessibility: String,
    pub dirty: bool,
    pub selected: bool,
    pub active: bool,
    pub disabled: bool,
    pub close_disabled: bool,
    pub unavailable: bool,
}

impl DockTabRow {
    pub fn unavailable(title: impl Into<String>) -> Self {
        let title = title.into();
        Self {
            close_title: title.clone(),
            accessibility: title.clone(),
            title,
            dirty: false,
            selected: false,
            active: false,
            disabled: true,
            close_disabled: true,
            unavailable: true,
        }
    }
}

/// What the Dock tab strip asks of the window that hosts it.
pub trait DockStripHost: Clone + 'static {
    /// A stable, copyable key for one tab row.
    type Key: Clone + Eq + std::hash::Hash + 'static;

    fn keys(&self) -> Memo<Vec<Self::Key>>;
    fn row(&self, key: Self::Key) -> Memo<DockTabRow>;

    /// The row's own leading decoration, built under the current owner.
    fn decoration(&self, key: Self::Key) -> AnyElement;

    fn register_tab(&self, key: Self::Key, element: ElementRef);
    /// Bring a newly selected row into view.
    fn reveal(&self, _key: Self::Key) {}
    fn select(&self, key: Self::Key);
    fn close(&self, key: Self::Key);

    /// Wraps the finished tab button with dragging and the row's context menu.
    fn wrap(&self, key: Self::Key, element: ElementRef, button: ButtonElement) -> AnyElement;

    fn add_menu(&self) -> Vec<AnyElement>;
    /// The retained options inventory, sharing the panel menu's popup lease.
    fn options_menu(&self, popup: octarium_ui_theme::occlusion::Popup) -> Vec<AnyElement>;

    /// Whether a menu may open right now.
    fn menu_blocked(&self) -> bool;
    fn create_unavailable(&self) -> Memo<bool>;
    fn trailing_selected(&self) -> bool {
        false
    }
}

pub struct DockTabs<H: DockStripHost> {
    pub host: H,
    pub interactive: Memo<bool>,
    /// Compact shells reveal the selected row's close target without hover.
    pub compact: Memo<bool>,
    pub copy: DockCopy,
}

pub fn tabs<H: DockStripHost>(tabs: DockTabs<H>) -> impl IntoElement {
    let host = tabs.host;
    let interactive = tabs.interactive;
    let compact = tabs.compact;
    let copy = tabs.copy;
    let keyboard = host.clone();
    let add_host = host.clone();
    let add_block = host.clone();
    let add_unavailable = host.clone();
    let options_trailing = host.clone();
    let options_host = host.clone();
    let options_block = host.clone();
    let options_popup = octarium_ui_theme::occlusion::Popup::new();
    let options_capture = options_popup.clone();
    view()
        .flex_row()
        .items_center()
        .h(px(dimension::PANE_HEADER))
        .flex_shrink_0()
        .min_w(px(0.0))
        .px(px(dimension::TAB_INSET_Y))
        .gap(px(dimension::TABS_GAP))
        .child(
            style::quiet_scroll()
                .horizontal()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(dimension::TABS_GAP))
                        .child(each(
                            move || keyboard.keys().get(),
                            |key| key.clone(),
                            move |key, _| {
                                row(
                                    host.clone(),
                                    interactive,
                                    compact,
                                    copy,
                                    key.get_untracked(),
                                )
                            },
                        )),
                ),
        )
        .child(menu::panel_menu(
            "plus",
            move || tr(copy, MessageId::ShellAddTab),
            move || !interactive.get() || add_block.menu_blocked(),
            move || add_unavailable.create_unavailable().get(),
            || false,
            move || add_host.add_menu(),
        ))
        .child(menu::panel_menu_for_popup(
            "ellipsis",
            move || tr(copy, MessageId::WorkspacePanelOptions),
            move || !interactive.get() || options_block.menu_blocked(),
            || false,
            move || options_trailing.trailing_selected(),
            move || options_host.options_menu(options_capture.clone()),
            options_popup,
        ))
}

fn row<H: DockStripHost>(
    host: H,
    interactive: Memo<bool>,
    compact: Memo<bool>,
    copy: DockCopy,
    key: H::Key,
) -> impl IntoElement {
    let state = host.row(key.clone());
    let unavailable = {
        let state = state;
        move || state.get().unavailable
    };
    let disabled = {
        let host = host.clone();
        computed(move || !interactive.get() || unavailable() || host.menu_blocked())
    };
    let close_disabled = {
        let state = state;
        let disabled = disabled;
        computed(move || disabled.get() || state.get().close_disabled)
    };
    let selected = {
        let state = state;
        computed(move || state.get().selected)
    };
    let active = {
        let state = state;
        computed(move || state.get().active)
    };
    let tab_ref = element_ref();
    host.register_tab(key.clone(), tab_ref);
    effect({
        let host = host.clone();
        let reveal = key.clone();
        move || {
            if selected.get() {
                host.reveal(reveal.clone());
            }
        }
    });
    // Sibling buttons: close is never nested inside the tab target. The close
    // overlays the label instead of reserving space; a gradient fade keeps the
    // truncated text readable underneath.
    let hovered = signal(false);
    let body = {
        let press_host = host.clone();
        let decoration_host = host.clone();
        let state = state;
        let press = key.clone();
        let decoration = key.clone();
        host.wrap(
            key.clone(),
            tab_ref,
            style::tab()
                .disabled_style(|s| {
                    s.opacity(move || style::availability_opacity(unavailable(), 1.0))
                })
                .flex_shrink(1.0)
                .selected_style(|s| {
                    s.bg(nsh_core::element::AdaptiveColor::TRANSPARENT)
                        .text_color(move || {
                            style::color(if active.get() {
                                ColorRole::TabActive
                            } else {
                                ColorRole::TabInactive
                            })
                        })
                })
                .selected(move || selected.get())
                .disabled(move || disabled.get())
                .accessibility_label(move || Some(state.get().accessibility.into()))
                .on_press(move || {
                    if !disabled.get_untracked() {
                        press_host.select(press.clone());
                    }
                })
                .child(dynamic(move || {
                    decoration_host.decoration(decoration.clone())
                }))
                .child(when(
                    move || state.get().dirty,
                    || {
                        view()
                            .flex_none()
                            .w(px(dimension::TAB_STATUS_DOT))
                            .h(px(dimension::TAB_STATUS_DOT))
                            .rounded_full()
                            .bg(style::color(ColorRole::Quiet))
                            .accessibility_elements_hidden(true)
                    },
                ))
                .child(
                    text(move || state.get().title)
                        .min_w(px(0.0))
                        .flex_shrink(1.0)
                        .truncate(),
                ),
        )
    };
    let close_host = host.clone();
    let close_key = key;
    // Compact shells keep the selected row's close reachable without hover;
    // elsewhere the close stays a hover/focus affordance.
    let close_visible = move || hovered.get() || (compact.get() && selected.get());
    view()
        .element_ref(&tab_ref)
        .relative()
        .group()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .max_w(px(dimension::TAB_MAX))
        .rounded(px(shape::TAB))
        .border(px(dimension::BORDER))
        .border_color(nsh_core::element::AdaptiveColor::TRANSPARENT)
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .style_when(
            move || selected.get(),
            |s| {
                s.bg(move || {
                    style::neutral(if active.get() {
                        style::surface::ACTIVE_TAB
                    } else {
                        style::surface::TAB_INACTIVE_FILL
                    })
                })
                .border_color(move || {
                    style::neutral(if active.get() {
                        style::surface::TAB_EDGE
                    } else {
                        style::surface::TAB_INACTIVE_EDGE
                    })
                })
            },
        )
        .style_when(
            move || hovered.get() && !selected.get(),
            |s| s.bg(style::hover_surface()),
        )
        .child(body)
        .child(
            view()
                .absolute()
                .right(px(0.0))
                .top(px(0.0))
                .bottom(px(0.0))
                .w(px(dimension::TAB_CLOSE_TARGET
                    + space::LG
                    + dimension::TAB_CLOSE_INSET))
                .flex_row()
                .items_center()
                .pl(px(space::LG))
                .pr(px(dimension::TAB_CLOSE_INSET))
                .rounded_r(px(shape::TAB))
                .bg_linear_to_r()
                // Fade the tab's own surface to zero alpha rather than an
                // unrelated transparent stop, so the veil keeps the tab tone.
                .gradient_from(move || {
                    style::color(if selected.get() {
                        ColorRole::Hover
                    } else {
                        ColorRole::Pane
                    })
                    .opacity(0.0)
                })
                // Reach full opacity before the X: the close never sits on
                // legible text.
                .gradient_to_position(percentage(0.30))
                .gradient_to(move || {
                    style::color(if selected.get() {
                        ColorRole::Hover
                    } else {
                        ColorRole::Pane
                    })
                })
                .opacity(move || if close_visible() { 1.0_f32 } else { 0.0_f32 })
                .group_focus_within(|s| s.opacity(1.0_f32))
                .pointer_events(move || {
                    if close_visible() {
                        PointerEvents::Auto
                    } else {
                        PointerEvents::None
                    }
                })
                .child({
                    let state = state;
                    style::tab_close()
                        .disabled_style(|s| {
                            s.opacity(move || {
                                style::availability_opacity(
                                    close_disabled.get(),
                                    octarium_ui_theme::design::state::TAB_CLOSE_OPACITY,
                                )
                            })
                        })
                        .disabled(move || close_disabled.get())
                        .accessibility_label(move || {
                            Some(
                                copy.with(|i18n| {
                                    i18n.borrow_mut().tr(
                                        MessageId::WorkspaceCloseTabNamed,
                                        &[("title", UiValue::Text(state.get().close_title))],
                                    )
                                })
                                .into(),
                            )
                        })
                        .on_press(move || {
                            if !close_disabled.get_untracked() {
                                close_host.close(close_key.clone());
                            }
                        })
                }),
        )
}

fn tr(copy: DockCopy, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}
