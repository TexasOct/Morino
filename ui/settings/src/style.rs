//! Settings-specific layout metrics, typography, and view recipes.
//!
//! Shared semantic colors, base spacing/radius scales, and generic controls
//! live in [`morino_ui_kit`]; this module owns only Settings-exclusive tokens
//! and compositions.

use morino_ui_kit::style::{
    self, ColorRole, ModernStyled, TypeRole, raised_surface, space, weight,
};
use nsh_base::{ButtonElement, SelectElement};
use nsh_core::prelude::*;

pub(crate) mod typography {
    use morino_ui_kit::style::{TypeRole, typography::VALUE_FIELD};

    #[cfg(test)]
    pub(crate) const SETTINGS_SEARCH: TypeRole = morino_ui_kit::style::typography::SEARCH_FIELD;
    pub(crate) const SETTINGS_GROUP_TITLE: TypeRole = TypeRole::new(15.0, 21.0);
    pub(crate) const SETTINGS_TITLE: TypeRole = TypeRole::new(14.0, 20.0);
    pub(crate) const SETTINGS_NAV: TypeRole = TypeRole::new(13.5, 20.0);
    pub(crate) const SETTINGS_INTRO: TypeRole = TypeRole::new(11.5, 16.5);
    pub(crate) const SETTINGS_ROW: TypeRole = VALUE_FIELD;
    pub(crate) const SETTINGS_NOTE: TypeRole = TypeRole::new(11.0, 18.7);
}

pub(crate) mod dimension {
    pub(crate) const SETTINGS_MODE_PREVIEW: f32 = 48.0;
    /// Settings is a form, not a prose reading column. The wider measure keeps
    /// labels and controls aligned while compact windows stack the same nodes.
    pub(crate) const SETTINGS_READING: f32 = 720.0;
    pub(crate) const SETTINGS_INSET_Y: f32 = 24.0;
    pub(crate) const SETTINGS_INSET_COMPACT_X: f32 = 16.0;
    pub(crate) const SETTINGS_INSET_COMPACT_Y: f32 = 20.0;
    pub(crate) const SETTINGS_NAV_INSET_X: f32 = 10.5;
    pub(crate) const SETTINGS_NAV_INSET_Y: f32 = 7.5;
    pub(crate) const SETTINGS_NAV_ROW_INSET_X: f32 = 12.0;
    pub(crate) const SETTINGS_NAV_ROW_INSET_Y: f32 = 8.0;
    pub(crate) const SETTINGS_SEARCH_MARGIN_TOP: f32 = 5.25;
    pub(crate) const SETTINGS_SEARCH_MARGIN_X: f32 = 13.5;
    pub(crate) const SETTINGS_SEARCH_MARGIN_BOTTOM: f32 = 7.5;
    #[cfg(test)]
    pub(crate) const SETTINGS_SEARCH_INSET: f32 =
        morino_ui_kit::style::dimension::SEARCH_FIELD_INSET;
    pub(crate) const SETTINGS_SEARCH_GAP: f32 = 7.5;
    pub(crate) const SETTINGS_GROUP_GAP: f32 = 24.0;
    pub(crate) const SETTINGS_ROW_INSET_Y: f32 = 16.0;
    pub(crate) const SETTINGS_ROW_GAP: f32 = 24.0;
    pub(crate) const SETTINGS_FONT_SELECT: f32 = 244.0;
    pub(crate) const SETTINGS_FONT_STEPPER: f32 = 104.0;
    #[cfg(test)]
    pub(crate) const SETTINGS_FONT_SELECT_INSET_Y: f32 =
        morino_ui_kit::style::dimension::VALUE_FIELD_INSET_Y;
    pub(crate) const SETTINGS_PICKER_POPUP: f32 = 280.0;
    pub(crate) const SETTINGS_SWATCH: f32 = 27.0;
    pub(crate) const SETTINGS_SWATCH_OPTION: f32 = 40.0;
    pub(crate) const SETTINGS_CHOICES: f32 = 440.0;
    pub(crate) const SETTINGS_LABEL_MIN: f32 = 180.0;
    /// Includes the sidebar and form insets; below this budget use stacked rows.
    pub(crate) const SETTINGS_STACK_WINDOW: f32 = 900.0;
}

/// Settings category navigation reserves its filled state for the active
/// section; hovering another entry only emphasizes its label.
pub(crate) fn settings_nav() -> ButtonElement {
    style::quiet_button()
        .justify_start()
        .w_full()
        .h(auto())
        .modern_type(typography::SETTINGS_NAV)
        .gap(px(space::SM))
        .rounded(px(10.0))
        .px(px(dimension::SETTINGS_NAV_ROW_INSET_X))
        .py(px(dimension::SETTINGS_NAV_ROW_INSET_Y))
        .hover(|s| {
            s.bg(AdaptiveColor::TRANSPARENT)
                .text_color(style::color(ColorRole::Text))
                .selected(|s| {
                    s.bg(raised_surface())
                        .text_color(style::color(ColorRole::Text))
                })
        })
        .selected_style(|s| {
            s.bg(raised_surface())
                .text_color(style::color(ColorRole::Text))
                .font_weight(weight::EMPHASIS)
        })
}

/// Crisp hairline divider separating rows inside a grouped Settings card.
pub(crate) fn settings_hairline() -> View {
    view()
        .w_full()
        .flex_none()
        .h(px(1.0))
        .bg(style::line_border())
}

/// Pill-shaped dropdown trigger for Settings selectors.
pub(crate) fn settings_select_trigger(
    icon_name: &str,
    label: impl Fn() -> String + 'static,
    expanded: impl Fn() -> bool + Copy + 'static,
) -> View {
    morino_ui_kit::input::select_trigger(icon_name, label, expanded)
        .rounded_full()
        .px(px(12.0))
        .border(px(0.5))
        .border_color(style::surface_border())
        .bg(style::wash_surface())
        .shadow(style::glass_pill_shadows())
        .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
        .disabled_style(|s| s.opacity(1.0))
}

/// Settings selectors use the shared menu with settings-specific field geometry.
pub(crate) fn settings_select() -> SelectElement {
    style::menu_select(dimension::SETTINGS_PICKER_POPUP)
        .w(px(dimension::SETTINGS_FONT_SELECT))
        .max_w(percentage(1.0))
        .min_w(px(0.0))
        .margin(px(space::MD))
        .style_when(
            || window().width.0 <= dimension::SETTINGS_STACK_WINDOW,
            |s| s.w_full(),
        )
}

/// Two-line left-aligned title and optional description stack for Settings rows.
pub(crate) fn setting_label_stack(
    title: impl Fn() -> String + 'static,
    description: Option<impl Fn() -> String + 'static>,
) -> View {
    let mut labels = view()
        .flex_col()
        .items_start()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(2.0))
        .child(
            text(title)
                .modern_type(typography::SETTINGS_TITLE)
                .font_weight(weight::EMPHASIS)
                .text_color(style::color(ColorRole::Text))
                .text_left(),
        );
    if let Some(description) = description {
        labels = labels.child(
            text(description)
                .modern_type(typography::SETTINGS_INTRO)
                .text_color(style::color(ColorRole::Quiet))
                .text_left(),
        );
    }
    labels
}

/// Responsive two-column setting row (`title` + optional `hint` on left, `control` on right).
pub(crate) fn setting_row(
    title: impl Fn() -> String + 'static,
    hint: Option<impl Fn() -> String + 'static>,
    control: impl IntoElement,
) -> View {
    let has_hint = hint.is_some();
    let labels = setting_label_stack(title, hint);

    view()
        .flex_row()
        .items_center()
        .gap(px(dimension::SETTINGS_ROW_GAP))
        .py(px(if has_hint {
            dimension::SETTINGS_ROW_INSET_Y
        } else {
            space::MD
        }))
        .style_when(
            || window().width.0 <= dimension::SETTINGS_STACK_WINDOW,
            |s| s.flex_col().items_stretch().gap(px(space::MD)),
        )
        .style_when(style::is_touch_layout, |s| s.py(px(space::MD + 2.0)))
        .child(labels)
        .child(control)
}

// Keep TypeRole imported for convenience in sibling type checks.
#[allow(dead_code)]
const _: TypeRole = typography::SETTINGS_ROW;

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

    #[component]
    fn TwoLineRowFixture() -> impl IntoElement {
        view().w(px(480.0)).child(setting_row(
            || "Interface language".to_owned(),
            Some(|| "Changes take effect immediately.".to_owned()),
            view().test_id("row-control").w(px(180.0)).h(px(38.0)),
        ))
    }

    #[test]
    fn two_line_setting_row_left_aligns_title_and_description() {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(480.0), Points(140.0)),
        );
        core.set_environment(nsh_core::element::Environment {
            window: nsh_core::Size::new(Points(1024.0), Points(720.0)),
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<TwoLineRowFixture>(|| ()));
        let mut title_id = None;
        let mut desc_id = None;
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let MountItem::Text { id, text, .. } = item {
                    if text.text == "Interface language" {
                        title_id = Some(id);
                    } else if text.text == "Changes take effect immediately." {
                        desc_id = Some(id);
                    }
                }
            }
        }
        let title = core.measure(title_id.expect("title mounted")).unwrap();
        let desc = core.measure(desc_id.expect("description mounted")).unwrap();
        assert!(
            (title.page.x.0 - desc.page.x.0).abs() <= 1.0,
            "title and description must share left edge: title={title:?}, desc={desc:?}"
        );
        assert!(
            desc.page.y.0 >= title.page.y.0 + title.frame.size.height.0 - 0.5,
            "description must render on the line below title: title={title:?}, desc={desc:?}"
        );
    }

    #[test]
    fn settings_metrics_match_design_tokens() {
        assert_eq!(dimension::SETTINGS_READING, 720.0);
        assert_eq!(dimension::SETTINGS_MODE_PREVIEW, 48.0);
        assert_eq!(dimension::SETTINGS_FONT_SELECT, 244.0);
        assert_eq!(dimension::SETTINGS_PICKER_POPUP, 280.0);
        assert_eq!(dimension::SETTINGS_SWATCH, 27.0);
        assert_eq!(dimension::SETTINGS_SWATCH_OPTION, 40.0);
        assert_eq!(dimension::SETTINGS_ROW_INSET_Y, 16.0);
        assert_eq!(dimension::SETTINGS_NAV_ROW_INSET_Y, 8.0);
    }
}
