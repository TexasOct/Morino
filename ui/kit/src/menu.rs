//! Unified menu items, separators, tooltips, popup sizing, and overlay cards.

use nsh_base::MenuItemElement;
use nsh_core::prelude::*;

use crate::{
    occlusion::TooltipContent,
    style::{self, ColorRole, ModernStyled, dimension, shape, space, state, typography, weight},
    viewport,
};

fn menu_item_shell() -> MenuItemElement {
    let touch_item = style::is_touch_layout;
    style::state_transition(
        nsh_base::menu_item()
            .flex_row_reverse()
            .items_center()
            .flex_none()
            .w_full()
            .min_w(px(0.0))
            .gap(px(dimension::PICKER_OPTION_GAP))
            .px(px(10.0))
            .py(px(6.0))
            .adaptive_rounded(7.0, shape::MOBILE_ROW)
            .modern_type(typography::PICKER_OPTION)
            .style_when(touch_item, |s| {
                s.min_h(px(dimension::MOBILE_ROW_HEIGHT))
                    .px(px(space::MOBILE_ROW_INSET_X))
                    .py(px(space::MOBILE_ROW_INSET_Y))
                    .modern_type(typography::MOBILE_UI)
            })
            .text_color(style::color(ColorRole::Body))
            .outline(px(0.0))
            .indicator_style(|s| {
                s.flex_none()
                    .w(px(dimension::MENU_ICON))
                    .h(px(dimension::MENU_ICON))
                    .style_when(touch_item, |s| {
                        s.w(px(dimension::MOBILE_ICON_SM))
                            .h(px(dimension::MOBILE_ICON_SM))
                    })
            })
            .hover(|s| s.bg(style::wash_surface()))
            .active(|s| s.bg(style::color(ColorRole::Raised)))
            .focus(|s| {
                s.bg(style::color(ColorRole::Raised))
                    .text_color(style::color(ColorRole::Text))
            })
            .checked_style(|s| {
                s.bg(style::color(ColorRole::SelectedRow))
                    .text_color(style::color(ColorRole::Text))
                    .font_weight(weight::STRONG)
            })
            .disabled_style(|s| {
                s.opacity(state::DISABLED_OPACITY)
                    .bg(AdaptiveColor::TRANSPARENT)
                    .outline(px(0.0))
            }),
    )
}

fn menu_item_leading_content(leading: Option<AnyElement>, label_el: impl IntoElement) -> View {
    let mut content = view()
        .flex_row()
        .items_center()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(dimension::PICKER_OPTION_GAP))
        .style_when(style::is_touch_layout, |s| s.gap(px(space::SM + 2.0)));
    if let Some(leading) = leading {
        content = content.child(leading);
    }
    content.child(label_el)
}

fn menu_item_content(icon_name: Option<&str>, label_el: impl IntoElement) -> View {
    let leading = icon_name.map(|icon_name| {
        style::adaptive_icon(icon_name, dimension::MENU_ICON, dimension::MOBILE_ICON_MD)
            .text_color(style::color(ColorRole::Muted))
            .accessibility_elements_hidden(true)
            .into_element()
    });
    menu_item_leading_content(leading, label_el)
}

/// Reactive menu item whose leading artwork follows the same state as its label.
pub fn reactive_menu_item_with_leading(
    leading: impl Fn() -> AnyElement + 'static,
    label: impl Fn() -> String + Copy + 'static,
) -> MenuItemElement {
    menu_item_shell()
        .accessibility_label(move || Some(label().into()))
        .child(menu_item_leading_content(
            Some(dynamic(leading)),
            text(label).flex_1().min_w(px(0.0)).truncate(),
        ))
}

/// Menu item accepting arbitrary leading artwork/icon element while preserving uniform check alignment.
pub fn menu_item_with_leading(
    leading: impl IntoElement,
    label: impl Into<SharedString>,
) -> MenuItemElement {
    let label = label.into();
    menu_item_shell()
        .accessibility_label(label.clone())
        .indicator(
            style::adaptive_icon("check", dimension::MENU_ICON, dimension::MOBILE_ICON_SM)
                .text_color(style::color(ColorRole::Accent))
                .opacity(0.0)
                .accessibility_elements_hidden(true),
        )
        .child(menu_item_leading_content(
            Some(leading.into_element()),
            text(label).flex_1().min_w(px(0.0)).truncate(),
        ))
}

/// Standard menu item with optional leading icon, label, and optional trailing checkmark.
/// Preserves the native MenuItemElement as the single press/focus/accessibility host.
pub fn menu_item(
    icon_name: Option<&str>,
    label: impl Into<SharedString>,
    checked: Option<bool>,
) -> MenuItemElement {
    let label = label.into();
    let item = menu_item_shell().accessibility_label(label.clone());
    let item = match checked {
        Some(selected) => item
            .role(Some(AccessibilityRole::MenuItemRadio))
            .checked(Some(selected))
            .indicator(
                style::adaptive_icon("check", dimension::MENU_ICON, dimension::MOBILE_ICON_SM)
                    .text_color(style::color(ColorRole::Accent))
                    .opacity(if selected { 1.0 } else { 0.0 })
                    .accessibility_elements_hidden(true),
            ),
        None => item,
    };
    item.child(menu_item_content(
        icon_name,
        text(label).flex_1().min_w(px(0.0)).truncate(),
    ))
}

/// Menu item with a reactive label closure (supports live locale changes).
pub fn reactive_menu_item(
    icon_name: Option<&str>,
    label: impl Fn() -> String + Copy + 'static,
) -> MenuItemElement {
    menu_item_shell()
        .accessibility_label(move || Some(label().into()))
        .child(menu_item_content(
            icon_name,
            text(label).flex_1().min_w(px(0.0)).truncate(),
        ))
}

/// Radio menu item with reactive label and reactive checked indicator.
pub fn reactive_menu_radio_item(
    icon_name: Option<&str>,
    label: impl Fn() -> String + Copy + 'static,
    checked: impl Fn() -> bool + Copy + 'static,
) -> MenuItemElement {
    menu_item_shell()
        .role(Some(AccessibilityRole::MenuItemRadio))
        .checked(move || Some(checked()))
        .accessibility_label(move || Some(label().into()))
        .indicator(
            style::adaptive_icon("check", dimension::MENU_ICON, dimension::MOBILE_ICON_SM)
                .text_color(style::color(ColorRole::Accent))
                .opacity(move || if checked() { 1.0_f32 } else { 0.0_f32 })
                .accessibility_elements_hidden(true),
        )
        .child(menu_item_content(
            icon_name,
            text(label).flex_1().min_w(px(0.0)).truncate(),
        ))
}

/// Hairline menu separator shared across context menus and popups.
pub fn menu_separator() -> impl IntoElement {
    nsh_base::menu_separator()
        .h(px(dimension::BORDER))
        .my(px(space::XS))
        .mx(px(space::XXS))
        .bg(nsh_core::element::AdaptiveColor::TRANSPARENT)
}

/// Consistent secondary-typography tooltip content wrapper.
pub fn tooltip(label: impl Fn() -> String + 'static) -> TooltipContent {
    TooltipContent(text(label).modern_secondary().into_element())
}

/// Non-shrinking menu inventory wrapper that records natural height for popup sizing.
pub fn fit_menu_body(content_height: Signal<Option<f32>>) -> View {
    view()
        .flex_col()
        .flex_none()
        .overflow_hidden()
        .on_layout(move |bounds: &Bounds<Points>| {
            content_height.set(Some(bounds.size.height.0));
        })
}

/// The room the reported viewport leaves for a popup on one axis.
///
/// See [`viewport::room`]: a host that draws the app in a window of its own
/// reports that window instead, so a report that cannot hold a menu must not
/// shrink one.
fn popup_room(axis: f32, floor: f32) -> Option<f32> {
    viewport::room(axis, dimension::COMPOSER_POPUP_VIEWPORT_INSET, floor)
}

/// `limit`, unless the viewport is narrower and still wide enough for a menu.
fn popup_width(limit: f32) -> f32 {
    popup_room(window().width.0, dimension::MENU_MIN_WIDTH).map_or(limit, |room| limit.min(room))
}

/// Unified menu surface clamped to the active window viewport on desktop,
/// and full-width bottom sheet chrome on phones and compact tablets.
pub fn fit_menu_popup_style(
    style: nsh_core::element::StyleRefinement,
    content_height: Signal<Option<f32>>,
    min_width: f32,
    max_width: f32,
) -> nsh_core::element::StyleRefinement {
    if style::is_sheet_menu() {
        return style
            .modern_menu_card()
            .w_full()
            .rounded_t(px(shape::MOBILE_SHEET))
            .rounded_b(px(0.0))
            .border_curve(style::mobile_border_curve())
            .pt(px(space::MOBILE_SECTION_GAP))
            .px(px(space::MOBILE_PAGE_X))
            .pb_safe_area_plus(px(space::MOBILE_SECTION_GAP));
    }
    let chrome = 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER);
    let vibrant = style::vibrancy_active();
    let solid = {
        let vibrant = vibrant.clone();
        move || !vibrant()
    };
    style
        .modern_menu_card()
        .rounded(px(14.0))
        .border_curve(BorderCurve::Continuous)
        .border(px(0.0))
        .style_when(
            move || nsh_core::prelude::os() == nsh_core::platform::Os::MacOs && vibrant(),
            |s| s.border(px(0.5)).border_color(style::glass_edge_border()),
        )
        .style_when(solid, |s| {
            s.border(px(0.5)).border_color(style::surface_border())
        })
        .p(px(6.0))
        .min_w(move || px(popup_width(min_width)))
        .max_w(move || px(popup_width(max_width)))
        .min_h(move || {
            px(content_height.get().map_or(0.0, |height| {
                let natural = height + chrome;
                popup_room(window().height.0, dimension::VIEWPORT_BOUNDING_FLOOR)
                    .map_or(natural, |room| natural.min(room))
            }))
        })
}

/// Elevated overlay card used by completion popups and floating previews.
pub fn overlay_card() -> View {
    view()
        .min_w(px(0.0))
        .bg(style::color(ColorRole::Overlay))
        .adaptive_rounded(shape::COMPLETION, shape::MOBILE_CARD)
        .shadow(style::popover_shadows())
        .style_when(dark, |s| s.shadow(style::popover_shadows_for(true)))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use nsh_core::{
        ApproxTextEngine, Core, MountItem, Size,
        element::{Environment, Root, component},
        platform::{Idiom, Os},
    };

    use super::*;

    fn popup_probe(
        os: Os,
        idiom: Idiom,
        width: f32,
        height: f32,
    ) -> (nsh_core::ViewStyle, nsh_core::Bounds<Points>) {
        #[component]
        fn Probe() -> impl IntoElement {
            let content_height = signal(Some(120.0));
            view().w_full().items_start().child(
                view()
                    .test_id("popup-probe")
                    .style_with(move |s| fit_menu_popup_style(s, content_height, 225.0, 244.0)),
            )
        }
        let size = Size::new(Points(width), Points(height));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(Environment {
            window: size,
            os,
            idiom,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Probe>(|| ()));
        core.run_component_tasks();
        let mut target = None;
        let mut styles = HashMap::new();
        let mut frames = HashMap::new();
        for _ in 0..8 {
            core.run_component_tasks();
            let Some(batch) = core.commit() else { continue };
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some("popup-probe") =>
                    {
                        target = Some(id);
                    }
                    MountItem::ViewStyle { id, style: s } => {
                        styles.insert(id, *s);
                    }
                    MountItem::Frame { id, frame: f } => {
                        frames.insert(id, f);
                    }
                    _ => {}
                }
            }
        }
        let target = target.expect("popup probe node");
        (
            styles.remove(&target).expect("popup probe style"),
            frames.remove(&target).expect("popup probe frame"),
        )
    }

    #[test]
    fn mobile_tokens_meet_touch_and_chrome_contract() {
        assert_eq!(dimension::MOBILE_TOUCH, 44.0);
        assert_eq!(dimension::ANDROID_TOUCH, 48.0);
        assert_eq!(dimension::MOBILE_HEADER, 60.0);
        assert_eq!(shape::MOBILE_PANE, 20.0);
        assert_eq!(shape::MOBILE_DIALOG, 22.0);
        assert_eq!(shape::MOBILE_SHEET, 24.0);
        assert_eq!(shape::MOBILE_CONTROL, 10.0);
        assert_eq!(shape::MOBILE_COMPOSER_CONTROL, 10.0);
        assert_eq!(shape::MOBILE_DIALOG_ACTION, 12.0);
        assert_eq!(shape::MOBILE_INPUT, 12.0);
        assert_eq!(shape::MOBILE_ROW, 12.0);
        assert_eq!(shape::MOBILE_MEDIA, 12.0);
        assert_eq!(shape::MOBILE_CARD, 16.0);
        assert_eq!(shape::MOBILE_SEGMENTED_TRACK, 13.0);
        assert_eq!(shape::MOBILE_SEGMENTED, 10.0);
        assert_eq!(shape::MOBILE_TABS_TRACK, 14.0);
        assert_eq!(shape::MOBILE_TAB, 11.0);
    }

    #[test]
    fn fit_menu_popup_style_switches_between_phone_sheet_and_desktop_clamp() {
        let (phone_style, phone_frame) = popup_probe(Os::Ios, Idiom::Phone, 402.0, 874.0);
        assert_eq!(
            phone_style.corner_radius.top_left.map(|r| r.0),
            Some(shape::MOBILE_SHEET)
        );
        assert_eq!(
            phone_style.corner_radius.bottom_left.map(|r| r.0),
            Some(0.0)
        );
        assert_eq!(
            phone_frame.size.width.0, 402.0,
            "phone menu sheet must span full viewport width"
        );

        let (android_style, android_frame) = popup_probe(Os::Android, Idiom::Phone, 412.0, 915.0);
        assert_eq!(
            android_style.corner_radius.top_left.map(|r| r.0),
            Some(shape::MOBILE_SHEET)
        );
        assert_eq!(
            android_style.corner_radius.bottom_left.map(|r| r.0),
            Some(0.0)
        );
        assert!(!android_style.continuous_corners);
        assert!(phone_style.continuous_corners);
        assert_eq!(android_frame.size.width.0, 412.0);

        let (_, desktop_frame) = popup_probe(Os::MacOs, Idiom::Desktop, 1280.0, 800.0);
        assert!(
            desktop_frame.size.width.0 >= 225.0 && desktop_frame.size.width.0 <= 244.0,
            "desktop menu keeps 225..=244 clamp, got {}",
            desktop_frame.size.width.0
        );
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn platform_helpers_distinguish_ios_and_android_touch_and_curve() {
        let probe_platform = |os: Os| {
            let result = std::rc::Rc::new(std::cell::Cell::new((0.0_f32, BorderCurve::Circular)));
            let slot = result.clone();
            thread_local! {
                static SLOT: std::cell::RefCell<Option<std::rc::Rc<std::cell::Cell<(f32, BorderCurve)>>>> = const { std::cell::RefCell::new(None) };
            }
            SLOT.with(|s| *s.borrow_mut() = Some(slot));
            #[component]
            fn Probe() -> impl IntoElement {
                SLOT.with(|s| {
                    if let Some(slot) = s.borrow().as_ref() {
                        slot.set((style::mobile_touch_target(), style::mobile_border_curve()));
                    }
                });
                view()
            }
            let size = Size::new(Points(402.0), Points(874.0));
            let mut core = Core::new(ApproxTextEngine, size);
            core.set_environment(Environment {
                window: size,
                os,
                idiom: Idiom::Phone,
                ..Default::default()
            });
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<Probe>(|| ()));
            core.run_component_tasks();
            let _ = core.commit();
            SLOT.with(|s| s.borrow_mut().take());
            result.get()
        };
        assert_eq!(
            probe_platform(Os::Ios),
            (dimension::MOBILE_TOUCH, BorderCurve::Continuous)
        );
        assert_eq!(
            probe_platform(Os::Android),
            (dimension::ANDROID_TOUCH, BorderCurve::Circular)
        );
    }
}
