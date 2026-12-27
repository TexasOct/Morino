//! Shared composer layout, independent of draft or session state.
use morino_ui_kit::style::{self, dimension, space};
use nsh_core::{element::View, prelude::*};

use crate::{
    composer::protocol::EditorMeasure,
    style::{
        dimension::{
            COMPOSER_ACTION_GAP, COMPOSER_HINT_INSET_TOP, COMPOSER_LINE_MIN,
            COMPOSER_NARROW_COMPACT, COMPOSER_NARROW_TIGHT, COMPOSER_NATIVE_TOP,
            COMPOSER_TEXTAREA_HEIGHT_FRACTION, COMPOSER_TEXTAREA_MAX, COMPOSER_TOOLBAR_GAP,
            COMPOSER_TOOLBAR_INSET_BOTTOM, COMPOSER_TOOLBAR_INSET_TOP, COMPOSER_TOOLBAR_INSET_X,
            COMPOSER_WRAP_INSET_BOTTOM, COMPOSER_WRAP_INSET_X,
        },
        shape::MOBILE_COMPOSER,
        space::{MOBILE_COMPOSER_BOTTOM, MOBILE_COMPOSER_X},
    },
};

/// Density tiers driven by each composer card's own measured width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerDensity {
    Standard,
    Compact,
    Tight,
}

impl ComposerDensity {
    pub fn from_width(width: Option<f32>) -> Self {
        let Some(width) = width.filter(|w| w.is_finite() && *w > 0.0) else {
            return Self::Standard;
        };
        if width <= COMPOSER_NARROW_TIGHT {
            Self::Tight
        } else if width <= COMPOSER_NARROW_COMPACT {
            Self::Compact
        } else {
            Self::Standard
        }
    }
}

/// Measured width and derived density shared between a composer surface and its toolbars.
#[derive(Clone, Copy)]
pub(crate) struct ComposerDensityHost {
    pub width: Signal<Option<f32>>,
    pub density: Memo<ComposerDensity>,
}

impl ComposerDensityHost {
    pub(crate) fn new() -> Self {
        let width = signal(None);
        let density = computed(move || ComposerDensity::from_width(width.get()));
        Self { width, density }
    }

    pub fn record(self, bounds: &Bounds<Points>) {
        let width = bounds.size.width.0;
        if width.is_finite()
            && width > 0.0
            && self
                .width
                .get_untracked()
                .is_none_or(|prev| (prev - width).abs() > 0.5)
        {
            self.width.set(Some(width));
        }
    }
}

pub(super) fn current_density() -> Memo<ComposerDensity> {
    use_context::<ComposerDensityHost>()
        .map(|host| host.density)
        .unwrap_or_else(|| computed(|| ComposerDensity::Standard))
}

/// Bottom inset for the floating mobile composer column.
///
/// On Face ID iPhones `safe_area().bottom` is ~34pt while the Home Indicator
/// pill occupies only the bottom ~13pt; adding `MOBILE_COMPOSER_BOTTOM` on
/// top leaves an oversized ~42pt gap. Trimming 14pt off the iOS home-bar
/// safe inset yields ~20pt (~7pt clearance above the indicator).
pub(crate) fn mobile_composer_bottom_inset(
    safe_bottom: f32,
    keyboard_height: f32,
    is_ios: bool,
) -> f32 {
    if keyboard_height > 0.0 {
        return MOBILE_COMPOSER_BOTTOM;
    }
    if is_ios && safe_bottom > 0.0 {
        return (safe_bottom - 14.0).max(MOBILE_COMPOSER_BOTTOM);
    }
    MOBILE_COMPOSER_BOTTOM + safe_bottom.max(0.0)
}

/// Reading-width column surrounding the composer surface.
pub fn composer_column() -> View {
    crate::style::composer_column()
        .flex_none()
        // No band above the surface: the input starts where the stream's
        // viewport ends, and the floating controls hang over the stream.
        .px(px(COMPOSER_WRAP_INSET_X))
        .pb(px(COMPOSER_WRAP_INSET_BOTTOM))
        .style_when(style::is_mobile_layout, |s| {
            s.px(px(MOBILE_COMPOSER_X)).pb(move || {
                px(mobile_composer_bottom_inset(
                    safe_area().bottom.0,
                    keyboard_height().0,
                    os() == nsh_core::platform::Os::Ios,
                ))
            })
        })
        .gap(px(COMPOSER_HINT_INSET_TOP))
        .relative()
}

/// Card surface shared by draft and active session.
pub fn composer_surface() -> View {
    let base = crate::style::composer_frame()
        .flex_none()
        .style_when(style::is_mobile_layout, |s| {
            s.rounded(px(MOBILE_COMPOSER))
                .border_curve(BorderCurve::Continuous)
        })
        .style_when(
            || style::is_mobile_layout() && style::is_android(),
            |s| s.border_curve(BorderCurve::Circular),
        );
    if let Some(host) = use_context::<ComposerDensityHost>() {
        base.on_layout(move |bounds: &Bounds<Points>| host.record(bounds))
    } else {
        base
    }
}

/// Toolbar geometry below the native text area.
pub fn composer_toolbar() -> View {
    let density = current_density();
    view()
        .flex_row()
        .flex_none()
        .min_w(px(0.0))
        .items_center()
        .gap(px(COMPOSER_ACTION_GAP))
        .pt(px(COMPOSER_TOOLBAR_INSET_TOP))
        .px(px(COMPOSER_TOOLBAR_INSET_X))
        .pb(px(COMPOSER_TOOLBAR_INSET_BOTTOM))
        .style_when(style::is_mobile_layout, |s| {
            s.gap(px(space::XS))
                .pt(px(space::XS))
                .px(px(space::SM))
                .pb(px(space::SM))
        })
        .style_when(
            move || density.get() == ComposerDensity::Tight,
            |s| s.gap(px(space::XXS)).px(px(space::XS)),
        )
}

/// Wrap whole picker chips when width allows; keep Tight toolbars on a single strip.
pub fn composer_picker_group() -> View {
    let density = current_density();
    view()
        .flex_row()
        .items_center()
        .min_w(px(0.0))
        .flex_1()
        .gap(px(COMPOSER_TOOLBAR_GAP))
        .style_when(
            move || density.get() != ComposerDensity::Tight,
            |s| s.flex_wrap(),
        )
        .style_when(
            move || density.get() == ComposerDensity::Tight,
            |s| s.gap(px(space::XXS)),
        )
}

/// Extra height from wrapped picker chips above the built-in one-row allowance.
pub(super) fn toolbar_extra(bounds: &Bounds<Points>) -> f32 {
    (bounds.size.height.0
        - dimension::COMPOSER_ACTION
        - COMPOSER_TOOLBAR_INSET_TOP
        - COMPOSER_TOOLBAR_INSET_BOTTOM)
        .max(0.0)
}

/// Size the native editor from its measured content and available viewport.
/// The composer's textarea height.
///
/// `available_height` is the room the reported window leaves, or `None` when
/// that report cannot bound the composer (see
/// [`morino_ui_kit::viewport::room`]); a composer measured against its own
/// host passes its own room instead.
pub fn composer_textarea_height(
    native_content: Option<EditorMeasure>,
    available_height: Option<f32>,
    short: bool,
    measured_extras: f32,
) -> f32 {
    // Real measured shelves include permission/queue/completion, attachments and
    // the hint. Toolbar/outer insets are construction metrics, not fake lines.
    let reserved = dimension::COMPOSER_ACTION
        + COMPOSER_TOOLBAR_INSET_TOP
        + COMPOSER_TOOLBAR_INSET_BOTTOM
        + dimension::BORDER * 2.0
        + COMPOSER_WRAP_INSET_BOTTOM
        + COMPOSER_HINT_INSET_TOP * 2.0
        + if measured_extras.is_finite() {
            measured_extras.max(0.0)
        } else {
            0.0
        };
    let ceiling = available_height.map_or(COMPOSER_TEXTAREA_MAX, |height| {
        if height.is_finite() {
            (height.max(0.0) * COMPOSER_TEXTAREA_HEIGHT_FRACTION).min(COMPOSER_TEXTAREA_MAX)
        } else {
            COMPOSER_TEXTAREA_MAX
        }
    });
    let budget = available_height.map_or(ceiling, |height| {
        if height.is_finite() {
            (height.max(0.0) * if short { 0.45 } else { 0.55 } - reserved).min(ceiling)
        } else {
            ceiling
        }
    });
    let measured = native_content
        .filter(|measure| measure.valid())
        .map(|measure| {
            // The first line uses the theme's line box, not the fallback font's
            // taller fragment. Empty and one-line CJK/emoji drafts otherwise jump
            // by the difference between the typing face and its fallback.
            if measure.height <= measure.minimum_height + 1.0 {
                EditorMeasure {
                    height: COMPOSER_LINE_MIN - COMPOSER_NATIVE_TOP,
                    minimum_height: COMPOSER_LINE_MIN - COMPOSER_NATIVE_TOP,
                    ..measure
                }
            } else {
                measure
            }
        });
    let minimum = measured
        .map(|measure| measure.minimum_height + COMPOSER_NATIVE_TOP)
        .unwrap_or(COMPOSER_LINE_MIN)
        .min(COMPOSER_TEXTAREA_MAX);
    let cap = budget.clamp(minimum, COMPOSER_TEXTAREA_MAX);
    measured
        .map(|measure| measure.height + COMPOSER_NATIVE_TOP)
        .unwrap_or(minimum)
        .clamp(minimum, cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_composer_bottom_inset_trims_ios_home_indicator_gap() {
        assert_eq!(mobile_composer_bottom_inset(34.0, 0.0, true), 20.0);
        assert_eq!(
            mobile_composer_bottom_inset(34.0, 336.0, true),
            MOBILE_COMPOSER_BOTTOM
        );
        assert_eq!(
            mobile_composer_bottom_inset(0.0, 0.0, true),
            MOBILE_COMPOSER_BOTTOM
        );
        assert_eq!(mobile_composer_bottom_inset(24.0, 0.0, false), 32.0);
        assert_eq!(
            mobile_composer_bottom_inset(24.0, 300.0, false),
            MOBILE_COMPOSER_BOTTOM
        );
    }
}
