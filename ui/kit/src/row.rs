//! Unified section headings, key-value rows, responsive settings rows, collapsible headers, and toolbars.

use crate::style::{self, ColorRole, ModernStyled, dimension, motion, space, typography, weight};
use nsh_base::ButtonElement;
use nsh_core::prelude::*;

use crate::button::{ButtonSize, ButtonTone, button};

/// Uppercase sidebar / settings navigation group heading.
pub fn section_heading(title: impl Fn() -> String + 'static) -> View {
    view()
        .flex_row()
        .items_center()
        .h(px(dimension::PANE_HEADER))
        .flex_none()
        .pl(px(dimension::SIDEBAR_HEADING_INSET_LEFT))
        .pr(px(dimension::SIDEBAR_HEADING_INSET_RIGHT))
        .child(
            text(title)
                .modern_type(typography::SIDEBAR_HEADING)
                .font_weight(weight::STRONG)
                .letter_spacing(px(typography::SIDEBAR_HEADING_TRACKING))
                .text_color(style::color(ColorRole::Quiet)),
        )
}

/// Two-column key-value metadata row (`key` muted on left, `value` right-aligned or monospace).
pub fn key_value_row(
    key: impl Fn() -> String + 'static,
    value: impl Fn() -> String + 'static,
) -> View {
    view()
        .flex_row()
        .items_baseline()
        .min_w(px(0.0))
        .gap(px(dimension::AGENT_FACT_GAP))
        .py(px(dimension::AGENT_FACT_INSET_Y))
        .modern_type(typography::AGENT_FACT)
        .style_when(style::is_touch_layout, |s| {
            s.modern_type(typography::MOBILE_META)
        })
        .child(
            text(key)
                .flex_none()
                .text_color(style::color(ColorRole::Muted)),
        )
        .child(text(value).flex_1().min_w(px(0.0)).text_right())
}

/// Responsive two-column setting row (`title` + optional `hint` on left, `control` on right).
pub fn setting_row(
    title: impl Fn() -> String + 'static,
    hint: Option<impl Fn() -> String + 'static>,
    control: impl IntoElement,
) -> View {
    let has_hint = hint.is_some();
    let mut labels = view().flex_col().flex_1().min_w(px(0.0)).child(
        text(title)
            .modern_type(typography::SETTINGS_TITLE)
            .font_weight(weight::EMPHASIS)
            .text_color(style::color(ColorRole::Text)),
    );
    if let Some(hint) = hint {
        labels = labels.child(
            text(hint)
                .modern_type(typography::SETTINGS_INTRO)
                .text_color(style::color(ColorRole::Muted))
                .mt(px(space::XS)),
        );
    }

    let row = view()
        .flex_row()
        .gap(px(dimension::SETTINGS_ROW_GAP))
        .py(px(if has_hint {
            dimension::SETTINGS_ROW_INSET_Y
        } else {
            space::MD
        }));
    let row = if has_hint {
        row.items_start()
    } else {
        row.items_center()
    };
    row.style_when(
        || window().width.0 <= dimension::SETTINGS_STACK_WINDOW,
        |s| s.flex_col().items_stretch().gap(px(space::MD)),
    )
    .style_when(style::is_touch_layout, |s| s.py(px(space::MD + 2.0)))
    .child(labels)
    .child(control)
}

/// Collapsible section header row with leading chevron and truncated secondary label.
pub fn collapsible_header(
    open: impl Fn() -> bool + Copy + 'static,
    label: impl Fn() -> String + Copy + 'static,
    on_toggle: impl Fn() + 'static,
) -> ButtonElement {
    button(ButtonTone::Ghost, ButtonSize::Dense)
        .w_full()
        .justify_start()
        .px(px(space::XS))
        .style_when(style::is_touch_layout, |s| {
            s.min_h(|| px(style::mobile_touch_target()))
                .px(px(space::SM))
                .gap(px(space::SM))
        })
        .min_w(px(0.0))
        .accessibility_label(move || Some(label().into()))
        .on_press(on_toggle)
        .child(
            style::adaptive_icon(
                "chevron-right",
                dimension::COMPACT_ICON,
                dimension::MOBILE_ICON_XS,
            )
            .text_color(style::color(ColorRole::Quiet))
            .rotate(move || deg(if open() { 90.0 } else { 0.0 }))
            .style_when(style::animations_active, |s| {
                s.transition().duration(motion::FEEDBACK_MS).ease_out()
            })
            .accessibility_elements_hidden(true),
        )
        .child(
            text(label)
                .modern_secondary()
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_META)
                        .text_color(style::color(ColorRole::Muted))
                })
                .font_weight(weight::SELECTED_ROW)
                .flex_1()
                .truncate(),
        )
}

/// Standard pane top toolbar strip with bottom hairline separator.
pub fn pane_toolbar() -> View {
    view()
        .flex_row()
        .flex_none()
        .w_full()
        .items_center()
        .gap(px(space::XS))
        .border_b(px(dimension::BORDER))
        .border_color(style::line_border())
}

#[cfg(test)]
mod tests {
    use nsh_core::{ApproxTextEngine, Core, MountItem, element::Root};

    use super::*;

    #[component]
    fn SingleLineRowFixture() -> impl IntoElement {
        view().w(px(480.0)).child(setting_row(
            || "Interface language".to_owned(),
            None::<fn() -> String>,
            view().test_id("row-control").w(px(180.0)).h(px(38.0)),
        ))
    }

    #[test]
    fn single_line_setting_row_vertically_centers_label_with_tall_control() {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(480.0), Points(120.0)),
        );
        core.set_environment(nsh_core::element::Environment {
            window: nsh_core::Size::new(Points(1024.0), Points(720.0)),
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<SingleLineRowFixture>(|| ()));
        let mut label_id = None;
        let mut control_id = None;
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Text { id, text, .. } if text.text == "Interface language" => {
                        label_id = Some(id);
                    }
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some("row-control") =>
                    {
                        control_id = Some(id);
                    }
                    _ => {}
                }
            }
        }
        let label = core.measure(label_id.expect("label mounted")).unwrap();
        let control = core.measure(control_id.expect("control mounted")).unwrap();
        let center = |m: nsh_core::Measurement| m.page.y.0 + m.frame.size.height.0 / 2.0;
        assert!(
            (center(label) - center(control)).abs() <= 1.0,
            "label={label:?}, control={control:?}"
        );
    }
}
