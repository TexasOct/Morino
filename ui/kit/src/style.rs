//! Modern NSH style adapter: the single place NSH colour, type and radii come from.
//!
//! Neutral/status values come from [`crate::design`]; selected accent values
//! come from the domain preset palette. This module projects those owners into
//! reactive roles, NSH tokens and shared recipes without a second color table.
//! App page geometry and window material stay with the application shell.

mod preset;
mod progress;
mod resize_edge;
mod surfaces;

use nsh_core::{
    AccessibilityRole,
    element::{ImageSrc, Svg, Tokens, svg},
    prelude::*,
};
pub use preset::{RoleColor, install_preset};
pub use progress::progress_ring;
pub use resize_edge::canvas_resize_edge;
pub use surfaces::{
    appkit_shell_fill, canvas_opacity, canvas_shadows, canvas_shadows_for, composer_shadows,
    composer_shadows_for, current_canvas_opacity, drag_ghost_shadows, drag_ghost_shadows_for,
    install_canvas_opacity, install_surface_mode, popover_shadows, popover_shadows_for,
    selected_row_shadows, selected_row_shadows_for, shell_sky_bottom, shell_sky_top, surface_edge,
    surface_fill, vibrancy_active,
};

pub use crate::design::surfaces::{SurfaceMode, SurfaceRole};
pub use crate::design::{
    ColorPair, ColorRole, TypeRole, dimension, material, motion, shape, space, state, surface,
    typography, weight,
};

/// Native scrolling with no scrollbar chrome. This changes indicators only;
/// wheel, trackpad, keyboard, focus and accessibility remain framework-owned.
pub fn quiet_scroll() -> nsh_core::element::Scroll {
    scroll().scrollbar(false)
}

/// The same chrome-free scroll, but along the horizontal axis. Content that is
/// wider than its column (long paths, wide tables) stays readable instead of
/// being truncated to the viewport.
pub fn quiet_scroll_x() -> nsh_core::element::Scroll {
    scroll().horizontal().scrollbar(false)
}

/// Schedule a short ease-out layout transition for expand/collapse interactions
/// when Reduce Motion is off.
pub fn animate_disclosure() {
    if !reduce_motion() {
        animate_layout(nsh_core::LayoutAnimation {
            create: Some(nsh_core::LayoutTransition::new(
                nsh_core::LayoutCurve::EaseOut,
                170.0,
            )),
            update: Some(nsh_core::LayoutTransition::new(
                nsh_core::LayoutCurve::EaseInEaseOut,
                190.0,
            )),
            delete: Some(nsh_core::LayoutTransition::new(
                nsh_core::LayoutCurve::EaseOut,
                130.0,
            )),
        });
    }
}

/// Visibility gate for continuous animations inside retained hidden subtrees
/// (such as parked session instances or inactive workspace pages).
/// When absent, animations follow the system Reduce Motion preference.
#[derive(Clone, Copy)]
pub struct AnimationActive(pub Memo<bool>);

/// Whether continuous animations should run in the current subtree.
pub fn animations_active() -> bool {
    !reduce_motion() && use_context::<AnimationActive>().is_none_or(|gate| gate.0.get())
}

/// Three sky-blue accent dots pulsing in a rhythmic wave with a calm rest
/// pause between sweeps, respecting Reduce Motion.
pub fn wave_dots(
    dot_size: f32,
    track_height: f32,
    active: impl Fn() -> bool + Copy + 'static,
) -> View {
    let phase = signal(255u8);
    let animate = computed(move || active() && animations_active());
    let task: std::rc::Rc<std::cell::RefCell<Option<nsh_core::element::Spawned<()>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let cleanup_task = std::rc::Rc::clone(&task);
    cleanup(move || {
        if let Some(handle) = cleanup_task.borrow_mut().take() {
            handle.cancel();
        }
    });
    effect(move || {
        if let Some(handle) = task.borrow_mut().take() {
            handle.cancel();
        }
        if animate.get() {
            phase.set(0);
            *task.borrow_mut() = Some(set_interval(
                std::time::Duration::from_millis(180),
                move || {
                    phase.update(|step| {
                        *step = if *step >= 8 { 0 } else { *step + 1 };
                    });
                },
            ));
        } else {
            phase.set(255);
        }
    });
    let gap = (dot_size * 0.85).max(2.5);
    let lift = -(dot_size * 0.85).max(2.6);
    let mut container = view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .gap(px(gap));
    for index in 0..3u8 {
        let boosted = computed(move || animate.get() && phase.get() == index);
        container = container.child(
            view()
                .w(px(dot_size))
                .h(px(track_height))
                .items_center()
                .justify_center()
                .child(
                    view()
                        .w(px(dot_size))
                        .h(px(dot_size))
                        .rounded_full()
                        .bg(color(ColorRole::Accent))
                        .translate_y(move || px(if boosted.get() { lift } else { 0.0 }))
                        .scale(move || if boosted.get() { 1.16_f32 } else { 1.0_f32 })
                        .opacity(move || {
                            if !animate.get() || boosted.get() {
                                1.0_f32
                            } else {
                                0.58_f32
                            }
                        })
                        .style_when(
                            move || animate.get(),
                            |s| s.transition().duration(170.0).ease_in_out(),
                        ),
                ),
        );
    }
    container
}

/// Resting opacity for a control whose command may be temporarily gated
/// without being intrinsically unavailable (for example during native IME).
pub fn availability_opacity(unavailable: bool, ready: f32) -> f32 {
    if unavailable {
        crate::design::state::DISABLED_OPACITY
    } else {
        ready
    }
}

// Keep the default declaration static. NSH applies reactive declarations after
// static ones, so a reactive default would mask a caller's static override even
// when the caller put it later in the same disabled variant.
const fn disabled_opacity() -> f32 {
    crate::design::state::DISABLED_OPACITY
}

/// One Modern role, reactively projected through the shell's accent preset.
pub fn color(role: ColorRole) -> RoleColor {
    RoleColor::new(role)
}

pub const fn git_lane(index: usize) -> ColorRole {
    const PALETTE: [ColorRole; 6] = [
        ColorRole::GitLaneBlue,
        ColorRole::GitLaneViolet,
        ColorRole::GitLaneGreen,
        ColorRole::GitLaneAmber,
        ColorRole::GitLaneCyan,
        ColorRole::GitLaneRose,
    ];
    PALETTE[index % PALETTE.len()]
}

/// Resolve a Modern color role to `#rrggbbaa` for inline text styling.
pub fn role_hex_rgba(role: ColorRole, alpha: f32) -> String {
    preset::resolve_hex_rgba(role, alpha)
}

/// Resolve a color role to its active light/dark RGB pair for the installed `ThemePreset`.
pub fn resolved_rgb(role: ColorRole) -> ColorPair {
    preset::current_pair(role)
}

/// One Modern role with its alpha reduced (material tints only, never foreground).
pub fn tint(role: ColorRole, opacity: f32) -> RoleColor {
    color(role).opacity(opacity)
}

fn translucent(light_alpha: f32, dark_alpha: f32) -> AdaptiveColor {
    AdaptiveColor::new(
        nsh_core::color::rgb(crate::design::surface::INK_LIGHT)
            .to_hsla()
            .alpha(light_alpha),
        nsh_core::color::rgb(crate::design::surface::INK_DARK)
            .to_hsla()
            .alpha(dark_alpha),
    )
}

/// Translucent `--wash` fill over any surface.
pub fn wash_surface() -> AdaptiveColor {
    translucent(surface::WASH[0], surface::WASH[1])
}

/// Translucent `--tile` surface for segmented tracks and pill controls.
pub fn tile_surface() -> AdaptiveColor {
    translucent(surface::TILE[0], surface::TILE[1])
}

/// Hairline `--line` separator and group border.
pub fn line_border() -> AdaptiveColor {
    translucent(surface::LINE[0], surface::LINE[1])
}

/// A region boundary that keeps the 1px `--line` hairline in the middle and
/// dissolves into the surface over [`dimension::DIVIDER_TAPER`] at both ends.
///
/// A full-bleed top/bottom border ends on a pixel edge and reads as the edge of
/// a card; tapering the ends makes the same separator dissolve into the regions
/// it divides.
pub fn divider() -> View {
    let solid = line_border();
    let clear = solid.opacity(0.0);
    let taper = px(dimension::DIVIDER_TAPER);
    view()
        .flex_row()
        .w_full()
        .flex_none()
        .h(px(dimension::BORDER))
        .child(
            view()
                .w(taper)
                .h_full()
                .flex_none()
                .bg_linear_to_r()
                .gradient_from(clear)
                .gradient_to(solid),
        )
        .child(view().flex_1().min_w(px(0.0)).h_full().bg(solid))
        .child(
            view()
                .w(taper)
                .h_full()
                .flex_none()
                .bg_linear_to_r()
                .gradient_from(solid)
                .gradient_to(clear),
        )
}

fn reading_edge_fade(id: &'static str, height: f32, bottom: bool) -> View {
    let base = view()
        .test_id(id)
        .absolute()
        .left(px(0.0))
        .right(px(space::SM))
        .h(px(height))
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true);
    let anchored = if bottom {
        base.bottom(px(0.0)).bg_linear_to_t()
    } else {
        base.top(px(0.0)).bg_linear_to_b()
    };
    anchored
        .gradient_from(surfaces::canvas_fade_from())
        .gradient_to(surfaces::canvas_fade_to())
}

/// Soft top and bottom gradient overlays for reading surfaces that omit the
/// pane header hairline divider and dissolve scrolled content cleanly.
///
/// Uses static `PointerEvents::None` canvas-matched scrim overlays instead of
/// NSH 0.10.0 `fading_edge_length`: on macOS AppKit `fading_edge_length`
/// places a `CAGradientLayer` mask on the scroll container whose layer
/// `sublayerTransform` shifts the mask during live scroll and blanks the
/// viewport, while on GPUI Fast it repaints clipped opacity bands per frame.
pub fn reading_edge_fades() -> [View; 2] {
    [
        reading_edge_fade("reading-fade-top", dimension::READING_FADE_TOP, false),
        reading_edge_fade("reading-fade-bottom", dimension::READING_FADE_BOTTOM, true),
    ]
}

/// Subtle translucent fill for pill controls and chips, blended over any surface.
pub fn neutral([light, dark]: [f32; 2]) -> AdaptiveColor {
    translucent(light, dark)
}

pub fn surface_tint() -> AdaptiveColor {
    translucent(
        crate::design::surface::REST_LIGHT_ALPHA,
        crate::design::surface::REST_DARK_ALPHA,
    )
}

/// Translucent hover fill blended over the underlying surface.
pub fn hover_surface() -> AdaptiveColor {
    translucent(
        crate::design::surface::HOVER_LIGHT_ALPHA,
        crate::design::surface::HOVER_DARK_ALPHA,
    )
}

/// Translucent pressed and neutral-selected fill.
pub fn raised_surface() -> AdaptiveColor {
    translucent(
        crate::design::surface::RAISED_LIGHT_ALPHA,
        crate::design::surface::RAISED_DARK_ALPHA,
    )
}

/// Moving specular band on a picked-up drag card.
pub fn drag_sheen() -> AdaptiveColor {
    AdaptiveColor::new(
        nsh_core::color::rgb(0xffffff)
            .to_hsla()
            .alpha(crate::design::surface::DRAG_SHEEN_LIGHT_ALPHA),
        nsh_core::color::rgb(0xffffff)
            .to_hsla()
            .alpha(crate::design::surface::DRAG_SHEEN_DARK_ALPHA),
    )
}

/// Subtle translucent hairline border for pill controls.
pub fn surface_border() -> AdaptiveColor {
    translucent(
        crate::design::surface::BORDER_LIGHT_ALPHA,
        crate::design::surface::BORDER_DARK_ALPHA,
    )
}

/// Input outline for the active pane, independent of the material mode.
pub fn focus_border() -> AdaptiveColor {
    translucent(
        crate::design::surface::FOCUS_LIGHT_ALPHA,
        crate::design::surface::FOCUS_DARK_ALPHA,
    )
}

/// Dimmed full-window scrim behind modal dialogs and archive overlays.
pub fn modal_scrim() -> AdaptiveColor {
    AdaptiveColor::new(
        nsh_core::color::rgb(crate::design::surface::SCRIM_DARK)
            .to_hsla()
            .alpha(crate::design::surface::MODAL_SCRIM_ALPHA),
        nsh_core::color::rgb(crate::design::surface::SCRIM_DARK)
            .to_hsla()
            .alpha(crate::design::surface::MODAL_SCRIM_ALPHA),
    )
}

/// Deeper full-window scrim behind the media/image lightbox overlay.
pub fn viewer_scrim() -> AdaptiveColor {
    AdaptiveColor::new(
        nsh_core::color::rgb(crate::design::surface::SCRIM_LIGHT)
            .to_hsla()
            .alpha(crate::design::surface::VIEWER_SCRIM_LIGHT_ALPHA),
        nsh_core::color::rgb(crate::design::surface::SCRIM_DARK)
            .to_hsla()
            .alpha(crate::design::surface::VIEWER_SCRIM_DARK_ALPHA),
    )
}

/// Light scrim behind overlay and bottom-sheet drawers.
pub fn drawer_scrim() -> AdaptiveColor {
    AdaptiveColor::new(
        nsh_core::color::rgb(crate::design::surface::SCRIM_LIGHT)
            .to_hsla()
            .alpha(crate::design::surface::DRAWER_SCRIM_LIGHT_ALPHA),
        nsh_core::color::rgb(crate::design::surface::SCRIM_DARK)
            .to_hsla()
            .alpha(crate::design::surface::DRAWER_SCRIM_DARK_ALPHA),
    )
}

/// Translucent accent-tinted selection fill (adapts to the active ThemePreset).
pub fn selection_surface() -> RoleColor {
    tint(
        ColorRole::Accent,
        crate::design::surface::SELECTION_FILL_ALPHA,
    )
}

/// Translucent accent-tinted selection border (adapts to the active ThemePreset).
pub fn selection_border() -> RoleColor {
    tint(
        ColorRole::Accent,
        crate::design::surface::SELECTION_BORDER_ALPHA,
    )
}

/// Host indicator dot color by daemon index (`--h1`..`--h4`).
pub fn host_dot_color(index: usize) -> AdaptiveColor {
    let pair = crate::design::surface::host_color(index);
    AdaptiveColor::rgb(pair.light, pair.dark)
}

/// The app theme: shadcn's token names bound onto Modern roles.
///
/// Components read these names (`background`, `primary`, `muted-foreground`, …)
/// so a Kit or NSH control inherits the product look without a second table.
pub fn tokens() -> Tokens {
    tokens_for_preset(None)
}

fn tokens_for_preset(preset: Option<octarium_domain::settings::appearance::ThemePreset>) -> Tokens {
    let mut theme = nsh_base::Theme::default();
    for (name, role) in [
        ("background", ColorRole::Shell),
        ("foreground", ColorRole::Text),
        ("card", ColorRole::Pane),
        ("card-foreground", ColorRole::Text),
        ("popover", ColorRole::Chrome),
        ("popover-foreground", ColorRole::Text),
        ("primary", ColorRole::Accent),
        ("primary-foreground", ColorRole::OnAccent),
        ("secondary", ColorRole::Raised),
        ("secondary-foreground", ColorRole::Text),
        ("muted", ColorRole::Inset),
        ("muted-foreground", ColorRole::Muted),
        ("accent", ColorRole::Selection),
        ("accent-foreground", ColorRole::Text),
        ("destructive", ColorRole::Danger),
        ("destructive-foreground", ColorRole::OnDanger),
        ("border", ColorRole::Border),
        ("input", ColorRole::InputBorder),
        ("ring", ColorRole::Focus),
        ("selection", ColorRole::Selection),
        ("sidebar", ColorRole::Shell),
        ("sidebar-foreground", ColorRole::Text),
        ("sidebar-primary", ColorRole::Accent),
        ("sidebar-primary-foreground", ColorRole::OnAccent),
        ("sidebar-accent", ColorRole::Selection),
        ("sidebar-accent-foreground", ColorRole::Text),
        ("sidebar-border", ColorRole::SoftBorder),
        ("sidebar-ring", ColorRole::Focus),
    ] {
        theme.set_color(name, preset::adaptive(role, preset, 1.0));
    }
    theme.set_number("radius", shape::CONTROL);
    theme.into_tokens()
}

/// Live font size overrides for this window. App text and document text have
/// separate defaults, so an unset override never changes stock typography.
#[derive(Clone, Copy)]
pub struct FontSizes {
    pub ui: Memo<Option<u8>>,
    pub file: Memo<Option<u8>>,
}

pub fn ui_type(role: TypeRole) -> impl Fn() -> TypeRole + Copy {
    let sizes = use_context::<FontSizes>();
    move || {
        scale_type(
            role,
            sizes.and_then(|sizes| sizes.ui.get()),
            typography::UI.size,
        )
    }
}

pub fn file_type(role: TypeRole) -> impl Fn() -> TypeRole + Copy {
    let sizes = use_context::<FontSizes>();
    move || {
        scale_type(
            role,
            sizes.and_then(|sizes| sizes.file.get()),
            typography::CODE.size,
        )
    }
}

pub fn scale_type(mut role: TypeRole, size: Option<u8>, base: f32) -> TypeRole {
    if let Some(size) = size {
        let scale = f32::from(size) / base;
        role.size *= scale;
        role.line_height *= scale;
    }
    role
}

/// Modern text, surfaces and controls as one extension over every NSH element.
pub trait ModernStyled: Styled + Sized {
    /// A design type role: size and line height chosen together.
    fn modern_type(self, role: TypeRole) -> Self {
        let role = ui_type(role);
        self.text_size(move || px(role().size))
            .line_height(move || px(role().line_height))
    }

    /// Platform corner curve: `Continuous` on iOS, `Circular` on Android.
    /// Evaluated lazily inside `Core` so elements constructed outside a Core
    /// environment never panic.
    fn mobile_curve(self) -> Self {
        self.border_curve(BorderCurve::Continuous)
            .style_when(is_android, |s| s.border_curve(BorderCurve::Circular))
    }

    /// Desktop corner radius by default, upgrading to the platform mobile radius
    /// with `Continuous` on iOS and `Circular` on Android on touch layouts.
    fn adaptive_rounded(self, desktop: f32, mobile: f32) -> Self {
        self.rounded(px(desktop))
            .style_when(is_touch_layout, move |s| {
                s.rounded(px(mobile)).border_curve(BorderCurve::Continuous)
            })
            .style_when(
                || is_touch_layout() && is_android(),
                |s| s.border_curve(BorderCurve::Circular),
            )
    }

    /// Top-only corners (sheets, headers) with platform curve on touch layouts.
    fn adaptive_rounded_t(self, desktop: f32, mobile: f32) -> Self {
        self.rounded_t(px(desktop))
            .style_when(is_touch_layout, move |s| {
                s.rounded_t(px(mobile))
                    .border_curve(BorderCurve::Continuous)
            })
            .style_when(
                || is_touch_layout() && is_android(),
                |s| s.border_curve(BorderCurve::Circular),
            )
    }

    /// Bottom-only corners with platform curve on touch layouts.
    fn adaptive_rounded_b(self, desktop: f32, mobile: f32) -> Self {
        self.rounded_b(px(desktop))
            .style_when(is_touch_layout, move |s| {
                s.rounded_b(px(mobile))
                    .border_curve(BorderCurve::Continuous)
            })
            .style_when(
                || is_touch_layout() && is_android(),
                |s| s.border_curve(BorderCurve::Circular),
            )
    }

    /// Left-only corners (right slide-over drawers) with platform curve on touch layouts.
    fn adaptive_rounded_l(self, desktop: f32, mobile: f32) -> Self {
        self.rounded_l(px(desktop))
            .style_when(is_touch_layout, move |s| {
                s.rounded_l(px(mobile))
                    .border_curve(BorderCurve::Continuous)
            })
            .style_when(
                || is_touch_layout() && is_android(),
                |s| s.border_curve(BorderCurve::Circular),
            )
    }

    /// Full pill/circle corners that stay circular on both desktop and touch
    /// layouts, even when chained after an [`adaptive_rounded`](Self::adaptive_rounded)
    /// base primitive.
    fn adaptive_rounded_full(self) -> Self {
        self.rounded_full()
            .style_when(is_touch_layout, |s| s.rounded_full())
    }

    /// Shared inset search field: native input and searchable picker parts use
    /// the same type, spacing and surface. Callers own focus and input state.
    fn modern_search_field(self) -> Self {
        self.min_w(px(0.0))
            .min_h(px(typography::SETTINGS_SEARCH.line_height
                + dimension::SETTINGS_SEARCH_INSET * 2.0
                + dimension::BORDER * 2.0))
            .p(px(dimension::SETTINGS_SEARCH_INSET))
            .modern_type(typography::SETTINGS_SEARCH)
            .text_color(color(ColorRole::Body))
            .bg(color(ColorRole::Inset))
            .border(px(dimension::BORDER))
            .border_color(line_border())
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_INPUT)
            .style_when(is_touch_layout, |s| {
                s.min_h(|| px(mobile_touch_target()))
                    .px(px(space::MD))
                    .modern_type(typography::MOBILE_UI)
            })
    }

    /// Settings value fields share one frame for native Select triggers and
    /// retained custom-family inputs. Focus/expanded state stays on the host.
    fn modern_value_field(self) -> Self {
        self.min_w(px(0.0))
            .min_h(px(dimension::SETTINGS_VALUE_HEIGHT))
            .px(px(dimension::SETTINGS_FONT_SELECT_INSET_X))
            .py(px(dimension::SETTINGS_FONT_SELECT_INSET_Y))
            .modern_type(typography::SETTINGS_ROW)
            .text_color(color(ColorRole::Body))
            .bg(color(ColorRole::Inset))
            .border(px(dimension::BORDER))
            .border_color(line_border())
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_INPUT)
            .style_when(is_touch_layout, |s| {
                s.min_h(|| px(mobile_touch_target()))
                    .px(px(space::MD))
                    .modern_type(typography::MOBILE_UI)
            })
    }

    /// Supporting copy: secondary size in the muted role.
    fn modern_secondary(self) -> Self {
        self.modern_type(typography::SECONDARY)
            .text_color(color(ColorRole::Muted))
    }

    /// A pane surface: opaque fill, Modern pane radius, shrinkable.
    fn modern_pane(self) -> Self {
        self.min_w(px(0.0))
            .bg(color(ColorRole::Pane))
            .adaptive_rounded(shape::PANE, shape::MOBILE_PANE)
    }

    /// The one outer reading/inspector/settings card; do not nest card skins.
    fn modern_card(self) -> Self {
        self.min_w(px(0.0))
            .bg(surface_fill(SurfaceRole::Card))
            .border(px(dimension::BORDER))
            .border_color(surface_edge(SurfaceRole::Card))
            .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
            .overflow_hidden()
    }

    /// Completion previews and notifications use the same elevated material as menus.
    fn modern_overlay_card(self) -> Self {
        self.min_w(px(0.0)).modern_popover()
    }

    /// Unified popup menu surface: overlay fill, soft border, card corner,
    /// compact padding and elevation shadow.
    fn modern_menu_card(self) -> Self {
        self.min_w(px(0.0))
            .modern_popover()
            .p(px(dimension::COMPOSER_POPUP_INSET))
    }

    /// A floating surface; translucency follows the window, elevation does not.
    fn modern_popover(self) -> Self {
        self.bg(surface_fill(SurfaceRole::Popover))
            .text_color(color(ColorRole::Text))
            .border(px(dimension::BORDER))
            .border_color(surface_edge(SurfaceRole::Popover))
            .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
            .shadow(popover_shadows())
            .style_when(dark, |s| s.shadow(popover_shadows_for(true)))
    }
    /// An inset surface inside a pane (code, tool payloads, fields).
    fn modern_inset(self) -> Self {
        self.min_w(px(0.0))
            .bg(color(ColorRole::Inset))
            .adaptive_rounded(shape::INPUT, shape::MOBILE_CARD)
    }

    /// Elevated floating composer card with bright input surface and soft drop shadow.
    fn composer_card_surface(self) -> Self {
        self.min_w(px(0.0))
            .bg(surface_fill(SurfaceRole::InputActive))
            .border(px(dimension::BORDER))
            .border_color(color(ColorRole::ComposerBorder))
            .adaptive_rounded(shape::COMPOSER, shape::MOBILE_COMPOSER)
            .shadow(composer_shadows())
            .style_when(dark, |s| s.shadow(composer_shadows_for(true)))
            .style_when(
                || !reduce_motion(),
                |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
            )
    }
}

impl<E: Styled> ModernStyled for E {}

/// Elements that accept a pressed-state style refinement (`View` via
/// `Interactive::active`, and `nsh_base::ButtonElement` via its inherent
/// `active` method).
pub trait Pressable: Styled {
    fn on_active_style(
        self,
        f: impl FnOnce(nsh_core::element::StyleRefinement) -> nsh_core::element::StyleRefinement,
    ) -> Self;
}

impl Pressable for View {
    fn on_active_style(
        self,
        f: impl FnOnce(nsh_core::element::StyleRefinement) -> nsh_core::element::StyleRefinement,
    ) -> Self {
        Interactive::active(self, f)
    }
}

impl Pressable for nsh_base::ButtonElement {
    fn on_active_style(
        self,
        f: impl FnOnce(nsh_core::element::StyleRefinement) -> nsh_core::element::StyleRefinement,
    ) -> Self {
        self.active(f)
    }
}

/// Soft-settle color + transform transition with tactile press scale,
/// disabled completely when Reduce Motion is active.
pub fn press_feedback<E: Pressable>(element: E, scale: f32) -> E {
    element
        .style_when(
            || !reduce_motion(),
            |s| {
                s.transition()
                    .duration(motion::FEEDBACK_MS)
                    .ease_bezier(0.22, 1.0, 0.36, 1.0)
            },
        )
        .on_active_style(move |a| a.scale(move || if reduce_motion() { 1.0_f32 } else { scale }))
}

/// Standard soft-settle state transition without scale (rows, menus, fields).
pub fn state_transition<E: Styled>(element: E) -> E {
    element.style_when(
        || !reduce_motion(),
        |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
    )
}

/// The standard quiet command in a header or toolbar.
pub fn action() -> View {
    press_feedback(action_frame(control_feedback(view())), motion::PRESS_SCALE)
}

/// Matched light-glass titlebar and sidebar toolbar controls.
pub fn glass_icon(name: &str) -> nsh_base::ButtonElement {
    press_feedback(
        glass_control(neutral(surface::GLASS_FILL), neutral(surface::GLASS_EDGE))
            .size(px(dimension::TITLEBAR_ACTION))
            .child(icon(name)),
        motion::ICON_PRESS_SCALE,
    )
}

/// Quiet icon-only footer command. The caller supplies the tooltip,
/// accessibility name, state and press target.
pub fn sidebar_footer_button(name: &str) -> nsh_base::ButtonElement {
    press_feedback(
        quiet_button()
            .size(px(dimension::SIDEBAR_FOOTER_BUTTON))
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
            .style_when(is_touch_layout, |s| {
                s.size(|| px(mobile_touch_target()))
            })
            .hover(|s| {
                s.bg(neutral(crate::design::surface::GHOST_HOVER))
                    .text_color(color(ColorRole::Text))
            })
            .selected_style(|s| s.bg(raised_surface()).text_color(color(ColorRole::Text)))
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(color(ColorRole::Focus))
            })
            .child(adaptive_icon(
                name,
                dimension::ICON,
                dimension::MOBILE_ICON_LG,
            )),
        motion::ICON_PRESS_SCALE,
    )
}

/// Product icon that scales smoothly from `desktop` to `mobile` on touch layouts.
pub fn adaptive_icon(name: &str, desktop: f32, mobile: f32) -> Svg {
    icon(name)
        .w(px(desktop))
        .h(px(desktop))
        .style_when(is_touch_layout, move |s| s.w(px(mobile)).h(px(mobile)))
}

/// Unified circular close button for mobile full-screen drawers (`36pt` circle + `18pt` icon
/// inside a `MOBILE_TOUCH` hit target).
pub fn mobile_close_button(test_id: &'static str) -> nsh_base::ButtonElement {
    press_feedback(
        nsh_base::button()
            .test_id(test_id)
            .flex_row()
            .items_center()
            .justify_center()
            .flex_none()
            .size(move || px(mobile_touch_target()))
            .rounded_full()
            .bg(AdaptiveColor::TRANSPARENT)
            .hover(|s| s.bg(AdaptiveColor::TRANSPARENT))
            .active(|s| s.bg(AdaptiveColor::TRANSPARENT))
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(color(ColorRole::Focus))
            })
            .child(
                view()
                    .flex_none()
                    .size(px(dimension::MOBILE_CLOSE_CIRCLE))
                    .rounded_full()
                    .bg(wash_surface())
                    .border(px(dimension::BORDER))
                    .border_color(line_border())
                    .items_center()
                    .justify_center()
                    .text_color(color(ColorRole::Muted))
                    .hover(|s| s.bg(raised_surface()).text_color(color(ColorRole::Text)))
                    .child(
                        icon("close")
                            .size(px(dimension::MOBILE_ICON_MD))
                            .accessibility_elements_hidden(true),
                    ),
            ),
        motion::ICON_PRESS_SCALE,
    )
}

fn glass_control(fill: AdaptiveColor, edge: AdaptiveColor) -> nsh_base::ButtonElement {
    quiet_button()
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
        .bg(fill)
        .border(px(dimension::BORDER))
        .border_color(edge)
        .hover(|s| {
            s.bg(neutral(surface::ACTION_HOVER))
                .text_color(color(ColorRole::Text))
        })
        .active(|s| s.bg(neutral(surface::GLASS_ACTIVE)))
        .selected_style(|s| {
            s.bg(neutral(surface::GLASS_ACTIVE))
                .text_color(color(ColorRole::Text))
        })
        .focus_visible(|s| {
            s.outline(px(dimension::FOCUS_RING))
                .outline_color(color(ColorRole::Focus))
        })
}

/// The standard quiet command with button semantics and visible keyboard focus.
pub fn action_button() -> nsh_base::ButtonElement {
    press_feedback(
        action_frame(
            nsh_base::button()
                .hover(|style| style.bg(hover_surface()).text_color(color(ColorRole::Text)))
                .active(|style| style.bg(raised_surface()))
                .focus_visible(|style| style.bg(color(ColorRole::Focus)))
                .disabled_style(|style| style.opacity(disabled_opacity())),
        ),
        motion::PRESS_SCALE,
    )
}

fn action_frame<E: ModernStyled>(base: E) -> E {
    base.flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(dimension::CONTROL_HEIGHT))
        .px(px(space::SM))
        .gap(px(space::XS))
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
        .bg(surface_tint())
        .text_color(color(ColorRole::Text))
        .modern_type(typography::UI)
}

/// A full-width control row (navigation rows, settings entries).
pub fn row() -> View {
    control_feedback(row_frame()).adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
}

/// A selector's menu trigger: the row's frame and feedback without taking
/// focus or drawing a selection outline box around the chip.
pub fn menu_trigger() -> View {
    press_feedback(feedback(row_frame()).focusable(false), motion::PRESS_SCALE)
}

/// The row's geometry and type, without its feedback states.
fn row_frame() -> View {
    view()
        .flex_row()
        .items_center()
        .w_full()
        .min_w(px(0.0))
        .h(px(dimension::CONTROL_HEIGHT))
        .px(px(space::SM))
        .gap(px(space::XS))
        .rounded(px(shape::CONTROL))
        .modern_type(typography::UI)
}

/// Compact Files content in the Modern palette. The feature supplies actual
/// selection and hierarchy; no unprojected Git state is inferred here.
pub fn files_tree_row() -> View {
    state_transition(
        control_feedback(view())
            .flex_row()
            .items_center()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h(px(dimension::FILE_TREE_ROW_HEIGHT))
            .px(px(dimension::FILE_TREE_ROW_INSET_X))
            .py(px(0.0))
            .gap(px(space::XS))
            .rounded(px(dimension::FILE_TREE_ROW_RADIUS))
            .modern_type(typography::FILE_TREE_LABEL)
            .font_family(typography::FILE_TREE_FAMILY)
            .style_when(
                || use_context::<MobileSurface>().is_some_and(|surface| surface.0.get()),
                |s| {
                    s.h(auto())
                        .min_h(px(dimension::MOBILE_ROW_HEIGHT))
                        .gap(px(space::SM + 2.0))
                        .px(px(space::SM + 2.0))
                        .modern_type(typography::MOBILE_UI)
                        .rounded(px(shape::MOBILE_ROW))
                        .border_curve(BorderCurve::Continuous)
                },
            )
            .style_when(
                || {
                    use_context::<MobileSurface>().is_some_and(|surface| surface.0.get())
                        && is_android()
                },
                |s| s.border_curve(BorderCurve::Circular),
            )
            .selected(|style| {
                style
                    .bg(color(ColorRole::SelectedRow))
                    .text_color(color(ColorRole::Text))
                    .font_weight(weight::SELECTED_ROW)
            })
            .hover(|style| {
                style.bg(hover_surface()).selected(|style| {
                    style
                        .bg(color(ColorRole::SelectedRow))
                        .text_color(color(ColorRole::Text))
                        .font_weight(weight::SELECTED_ROW)
                })
            })
            .active(|style| {
                style.bg(raised_surface()).selected(|style| {
                    style
                        .bg(color(ColorRole::SelectedRow))
                        .text_color(color(ColorRole::Text))
                        .font_weight(weight::SELECTED_ROW)
                })
            }),
    )
}

/// Exactly one semantic indentation slot per ancestor. A slot's trailing
/// hairline joins across adjacent rows, including an expanded empty row.
/// This is decoration only: it owns neither focus nor business identity.
pub fn git_tree_guides(depth: usize) -> View {
    // Guide n runs under the icon in the ancestor at depth n. The guide
    // sits inside the indent, without moving the current row's hit target.
    view()
        .flex_row()
        .h_full()
        .flex_none()
        .children((0..depth).map(|_| {
            view()
                .relative()
                .w(px(dimension::GIT_TREE_DEPTH))
                .style_when(is_touch_layout, |s| s.w(px(dimension::MOBILE_TREE_DEPTH)))
                .h_full()
                .flex_none()
                .child(
                    view()
                        .absolute()
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .left(px(dimension::GIT_TREE_GUIDE_X))
                        .style_when(is_touch_layout, |s| {
                            s.left(px(dimension::MOBILE_TREE_DEPTH - dimension::BORDER))
                        })
                        .w(px(dimension::BORDER))
                        .bg(line_border())
                        .pointer_events(PointerEvents::None),
                )
        }))
}

pub fn files_tree_guides(depth: usize) -> View {
    tree_guides(depth, dimension::FILE_TREE_DEPTH)
}

/// Rotating disclosure chevron (`chevron-right`, 0° -> 90° on expand)
/// shared by Files and Git drawer trees.
pub fn tree_disclosure_chevron(expanded: impl Fn() -> bool + Copy + 'static) -> Svg {
    adaptive_icon(
        "chevron-right",
        dimension::COMPACT_ICON,
        dimension::MOBILE_ICON_XS,
    )
    .flex_none()
    .text_color(color(ColorRole::Quiet))
    .rotate(move || deg(if expanded() { 90.0 } else { 0.0 }))
    .style_when(animations_active, |s| {
        s.transition().duration(motion::FEEDBACK_MS).ease_out()
    })
    .accessibility_elements_hidden(true)
}

/// Fixed-width leading disclosure slot so folders (with a chevron) and leaf
/// files (empty slot) align their icons and labels on the same vertical spine.
pub fn tree_disclosure_slot() -> View {
    view()
        .size(px(dimension::COMPACT_ICON))
        .style_when(is_touch_layout, |s| {
            s.size(px(dimension::MOBILE_ICON_XS))
        })
        .flex_none()
        .items_center()
        .justify_center()
        .accessibility_elements_hidden(true)
}

fn tree_guides(depth: usize, step: f32) -> View {
    view()
        .flex_row()
        .h_full()
        .flex_none()
        .children((0..depth).map(move |_| {
            view()
                .w(px(step))
                .style_when(is_touch_layout, |s| s.w(px(dimension::MOBILE_TREE_DEPTH)))
                .h_full()
                .flex_none()
                .border_r(px(dimension::FILE_TREE_GUIDE_WIDTH))
                .border_color(line_border())
        }))
}

/// Agent inventory command root: Hover and Selection follow the clean sidebar row palette.
pub fn agent_row() -> View {
    row()
        .adaptive_rounded(shape::WORKSPACE_ROW, shape::MOBILE_ROW)
        .hover(|style| {
            style
                .bg(hover_surface())
                .selected(|style| style.bg(color(ColorRole::SelectedRow)))
        })
        .selected(|style| style.bg(color(ColorRole::SelectedRow)))
}
/// Settings category navigation reserves its filled state for the active
/// section; hovering another entry only emphasizes its label.
pub fn settings_nav() -> nsh_base::ButtonElement {
    quiet_button()
        .justify_start()
        .w_full()
        .h(auto())
        .modern_type(typography::SETTINGS_NAV)
        .gap(px(space::SM))
        .rounded(px(shape::CONTROL))
        .px(px(dimension::SETTINGS_NAV_ROW_INSET_X))
        .py(px(dimension::SETTINGS_NAV_ROW_INSET_Y))
        .hover(|style| {
            style
                .bg(AdaptiveColor::TRANSPARENT)
                .text_color(color(ColorRole::Text))
                .selected(|style| {
                    style
                        .bg(raised_surface())
                        .text_color(color(ColorRole::Text))
                })
        })
        .selected_style(|style| {
            style
                .bg(raised_surface())
                .text_color(color(ColorRole::Text))
                .font_weight(weight::EMPHASIS)
        })
}
/// Settings selectors use the shared menu with settings-specific field geometry.
pub fn settings_select() -> nsh_base::SelectElement {
    menu_select(dimension::SETTINGS_PICKER_POPUP)
        .w(px(dimension::SETTINGS_FONT_SELECT))
        .max_w(percentage(1.0))
        .min_w(px(0.0))
        .margin(px(space::MD))
        .style_when(
            || window().width.0 <= dimension::SETTINGS_STACK_WINDOW,
            |s| s.w_full(),
        )
}

/// Shared select popup and option treatment; callers own the trigger and field geometry.
pub fn menu_select(popup_width: f32) -> nsh_base::SelectElement {
    crate::occlusion::animated_select()
        .align(Align::End)
        .placement(Placement::Bottom)
        .offset(px(space::XS))
        .backdrop_style(|s| s.bg(modal_scrim()))
        .popup_style(move |s| {
            if is_sheet_menu() {
                return s
                    .w_full()
                    .min_w(px(0.0))
                    .bg(surface_fill(SurfaceRole::Modal))
                    .text_color(color(ColorRole::Text))
                    .border_t(px(dimension::BORDER))
                    .border_color(surface_edge(SurfaceRole::Modal))
                    .shadow(popover_shadows_for(dark()))
                    .rounded_t(px(shape::MOBILE_SHEET))
                    .rounded_b(px(0.0))
                    .border_curve(mobile_border_curve())
                    .pt(px(space::MOBILE_SECTION_GAP))
                    .px(px(space::MOBILE_PAGE_X))
                    .pb_safe_area_plus(px(space::LG))
                    .gap(px(space::MOBILE_LIST_GAP));
            }
            s.modern_menu_card()
                .w(px(popup_width))
                .max_w(percentage(0.9))
                .p(px(space::SM))
                .gap(px(space::SM))
        })
        .list_style(move |s| {
            if is_sheet_menu() {
                return s.max_h(move || {
                    px((crate::viewport::size().height.0 * 0.55).clamp(240.0, 440.0))
                });
            }
            s.max_h(px(dimension::SETTINGS_PICKER_LIST_MAX))
        })
        .item_style(move |s| {
            let base = s
                .px(px(space::MD))
                .py(px(space::SM))
                .rounded(px(shape::PICKER_OPTION))
                .modern_type(typography::SETTINGS_ROW)
                .text_color(color(ColorRole::Body));
            if is_sheet_menu() {
                return base
                    .min_h(|| px(mobile_touch_target()))
                    .px(px(space::MD))
                    .py(px(space::SM + 2.0))
                    .rounded(px(shape::MOBILE_ROW))
                    .border_curve(mobile_border_curve())
                    .modern_type(typography::MOBILE_UI);
            }
            base
        })
        .item_class(
            "group focus:bg-[var(--secondary)] selected:bg-[var(--accent)] selected:font-medium",
        )
        .render_item(|entry: &nsh_base::SelectEntry| {
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .w_full()
                .child(text(entry.title.clone()).flex_1().min_w(px(0.0)).truncate())
                .child(
                    view()
                        .flex_none()
                        .app_class(Some("opacity-0 group-selected:opacity-100".into()))
                        .child(
                            adaptive_icon("check", dimension::ICON, dimension::MOBILE_ICON_SM)
                                .text_color(color(ColorRole::Accent)),
                        ),
                )
        })
}

/// One product icon from [`crate::icons`], drawn in the current text color at
/// the control icon size. The name is a product icon key
/// (`"panel-left-close"`); an unknown name draws nothing rather than a
/// substitute glyph. Icons are decoration: the control carrying one names
/// itself with an accessibility label.
pub fn icon(name: &str) -> Svg {
    let markup = crate::icons::markup(name).unwrap_or_default();
    svg(ImageSrc::svg_markup(markup))
        .flex_none()
        .w(px(dimension::ICON))
        .h(px(dimension::ICON))
}

/// The square icon command of headers, sidebars and pane toolbars (C03):
/// transparent at rest, a hover fill, a pressed and a selected fill, a focus
/// ring and the shared disabled opacity. The caller supplies the label,
/// state and press.
pub fn icon_action(name: &str) -> nsh_base::ButtonElement {
    icon_action_size(name, dimension::ICON)
}

/// Secondary reading/queue commands: smaller ink, unchanged keyboard/press
/// recipe. Features may bound the target, never shrink it to the glyph alone.
pub fn icon_action_with_hint(
    name: &str,
    hint: impl Fn() -> String + 'static,
) -> nsh_base::ButtonElement {
    icon_action_base().child(
        view()
            .tooltip(crate::occlusion::TooltipContent(
                text(hint).modern_secondary().into_element(),
            ))
            .child(icon(name).size(px(dimension::ICON))),
    )
}

/// Compact toolbar command with a root-overlay hint on the entire target.
pub fn toolbar_icon_action(
    name: &str,
    icon_size: f32,
    hint: impl Fn() -> String + Clone + 'static,
) -> nsh_base::ButtonElement {
    let label = hint.clone();
    let mobile_icon = icon_size.max(dimension::MOBILE_ICON_MD);
    icon_action_base()
        .w(px(dimension::COMPACT_CONTROL_HEIGHT))
        .h(px(dimension::COMPACT_CONTROL_HEIGHT))
        .style_when(is_touch_layout, |s| {
            s.w(|| px(mobile_touch_target()))
                .h(|| px(mobile_touch_target()))
                .rounded(px(shape::MOBILE_CONTROL))
        })
        .accessibility_label(move || Some(label().into()))
        .hover(|style| style.bg(wash_surface()).text_color(color(ColorRole::Text)))
        .selected_style(|style| {
            style
                .bg(selection_surface())
                .text_color(color(ColorRole::Link))
        })
        .child(
            view()
                .w_full()
                .h_full()
                .flex_row()
                .items_center()
                .justify_center()
                .tooltip(crate::occlusion::TooltipWithDelay(
                    text(hint).modern_secondary().into_element(),
                    350.0,
                ))
                .child(adaptive_icon(name, icon_size, mobile_icon)),
        )
}

/// Borderless inline filter dropdown trigger for pane toolbars (`label` + trailing `chevron-down`).
pub fn toolbar_filter_trigger(
    label: impl Fn() -> String + 'static,
    active: impl Fn() -> bool + Copy + 'static,
) -> View {
    control_feedback(view())
        .flex_row()
        .items_center()
        .flex_none()
        .h(px(dimension::GIT_FIELD_HEIGHT))
        .px(px(space::SM))
        .gap(px(space::XS))
        .rounded(px(shape::CONTROL))
        .border(px(0.0))
        .bg(AdaptiveColor::TRANSPARENT)
        .text_color(move || {
            color(if active() {
                ColorRole::Link
            } else {
                ColorRole::Muted
            })
        })
        .style_when(active, |style| style.bg(selection_surface()))
        .hover(|style| style.bg(wash_surface()).text_color(color(ColorRole::Text)))
        .active(|style| style.bg(raised_surface()))
        .child(text(label).modern_type(typography::TAB).truncate())
        .child(
            icon("chevron-down")
                .size(px(dimension::COMPACT_ICON))
                .flex_none()
                .accessibility_elements_hidden(true),
        )
}
fn icon_action_base() -> nsh_base::ButtonElement {
    nsh_base::button()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(dimension::CONTROL_HEIGHT))
        .h(px(dimension::CONTROL_HEIGHT))
        .rounded(px(shape::CONTROL))
        .text_color(color(ColorRole::Muted))
        .hover(|style| style.bg(hover_surface()).text_color(color(ColorRole::Text)))
        .active(|style| style.bg(raised_surface()))
        .selected_style(|style| {
            style
                .bg(raised_surface())
                .text_color(color(ColorRole::Text))
        })
        .disabled_style(|style| style.opacity(disabled_opacity()))
}

fn icon_action_size(name: &str, icon_size: f32) -> nsh_base::ButtonElement {
    icon_action_base().child(icon(name).w(px(icon_size)).h(px(icon_size)))
}

/// Shared copy icon button that briefly morphs to a green checkmark after a
/// confirmed copy, then transitions back to the copy icon.
pub fn copy_action_button(
    compact: bool,
    on_copy: impl Fn() -> bool + 'static,
) -> nsh_base::ButtonElement {
    let icon_size = if compact {
        dimension::COMPACT_ICON
    } else {
        dimension::ICON
    };
    let touch_target = move || {
        if compact {
            use_context::<MobileSurface>().is_some() && is_touch_device()
        } else {
            is_touch_layout()
        }
    };
    copy_feedback(
        icon_action_base().style_when(touch_target, |s| {
            s.min_w(px(dimension::MOBILE_TOUCH))
                .min_h(px(dimension::MOBILE_TOUCH))
        }),
        icon_size,
        None,
        on_copy,
    )
}

/// Compact toolbar copy command: the shared toolbar tooltip, label and size
/// around the same copy → check → copy feedback as every other copy button.
pub fn toolbar_copy_action(
    icon_size: f32,
    hint: impl Fn() -> String + Clone + 'static,
    on_copy: impl Fn() -> bool + 'static,
) -> nsh_base::ButtonElement {
    let label = hint.clone();
    let mobile_icon = icon_size.max(dimension::MOBILE_ICON_MD);
    let base = icon_action_base()
        .w(px(dimension::COMPACT_CONTROL_HEIGHT))
        .h(px(dimension::COMPACT_CONTROL_HEIGHT))
        .style_when(is_touch_layout, |s| {
            s.w(|| px(mobile_touch_target()))
                .h(|| px(mobile_touch_target()))
                .rounded(px(shape::MOBILE_CONTROL))
        })
        .accessibility_label(move || Some(label().into()));
    copy_feedback_adaptive(base, icon_size, mobile_icon, Some(Box::new(hint)), on_copy)
}

pub fn reply_copy_button(on_copy: impl Fn() -> bool + 'static) -> nsh_base::ButtonElement {
    copy_feedback_adaptive(
        quiet_button()
            .justify_start()
            .h(px(typography::REPLY_ACTION.line_height))
            .gap(px(space::XS))
            .modern_type(typography::REPLY_ACTION)
            .text_color(color(ColorRole::ReplyAction))
            .hover(|s| {
                s.bg(AdaptiveColor::TRANSPARENT)
                    .text_color(color(ColorRole::ReplyActionHover))
            })
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(color(ColorRole::Focus))
            })
            .style_when(is_touch_layout, |s| {
                s.min_w(|| px(mobile_touch_target()))
                    .min_h(|| px(mobile_touch_target()))
                    .modern_type(typography::MOBILE_META)
                    .gap(px(space::XS + 2.0))
            }),
        dimension::COMPACT_ICON,
        dimension::MOBILE_ICON_SM,
        None,
        on_copy,
    )
}

fn copy_feedback(
    base: nsh_base::ButtonElement,
    icon_size: f32,
    hint: Option<Box<dyn Fn() -> String>>,
    on_copy: impl Fn() -> bool + 'static,
) -> nsh_base::ButtonElement {
    copy_feedback_adaptive(base, icon_size, icon_size, hint, on_copy)
}

fn copy_feedback_adaptive(
    base: nsh_base::ButtonElement,
    icon_size: f32,
    mobile_icon_size: f32,
    hint: Option<Box<dyn Fn() -> String>>,
    on_copy: impl Fn() -> bool + 'static,
) -> nsh_base::ButtonElement {
    let copied = signal(false);
    let reset_task: std::rc::Rc<std::cell::RefCell<Option<nsh_core::element::Spawned<()>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let cleanup_task = std::rc::Rc::clone(&reset_task);
    cleanup(move || {
        if let Some(handle) = cleanup_task.borrow_mut().take() {
            handle.cancel();
        }
    });
    let glyphs = view()
        .relative()
        .w(px(icon_size))
        .h(px(icon_size))
        .style_when(is_touch_layout, move |s| {
            s.w(px(mobile_icon_size)).h(px(mobile_icon_size))
        })
        .items_center()
        .justify_center()
        .child(
            adaptive_icon("copy", icon_size, mobile_icon_size)
                .opacity(move || if copied.get() { 0.0_f32 } else { 1.0_f32 })
                .scale(move || if copied.get() { 0.6_f32 } else { 1.0_f32 })
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FAST_MS).ease_out(),
                ),
        )
        .child(
            adaptive_icon("check", icon_size, mobile_icon_size)
                .absolute()
                .inset(px(0.0))
                .text_color(color(ColorRole::Success))
                .opacity(move || if copied.get() { 1.0_f32 } else { 0.0_f32 })
                .scale(move || if copied.get() { 1.0_f32 } else { 0.6_f32 })
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FAST_MS).ease_out(),
                ),
        );
    let glyphs: AnyElement = match hint {
        Some(hint) => view()
            .w_full()
            .h_full()
            .flex_row()
            .items_center()
            .justify_center()
            .tooltip(crate::occlusion::TooltipWithDelay(
                text(hint).modern_secondary().into_element(),
                350.0,
            ))
            .child(glyphs)
            .into_element(),
        None => glyphs.into_element(),
    };
    base.style_when(move || copied.get(), |s| s.opacity(1.0_f32))
        .on_press(move || {
            if on_copy() {
                copied.set(true);
                if let Some(handle) = reset_task.borrow_mut().take() {
                    handle.cancel();
                }
                *reset_task.borrow_mut() = Some(spawn(async move {
                    nsh_core::element::timer(std::time::Duration::from_millis(1400)).await;
                    copied.set(false);
                }));
            }
        })
        .child(glyphs)
}

/// A disclosure uses the same icon geometry, but exposes `expanded` on its
/// single View press host. Unlike ButtonElement this does not replace the
/// caller's accessibility state with a selected-only state.
/// The caller supplies the localized name, expanded value, disabled guard and
/// press.
pub fn disclosure_action(name: &str) -> View {
    press_feedback(
        feedback(view())
            .role(AccessibilityRole::Button)
            .focusable(false)
            .flex_row()
            .items_center()
            .justify_center()
            .flex_none()
            .w(px(dimension::CONTROL_HEIGHT))
            .h(px(dimension::CONTROL_HEIGHT))
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
            .text_color(color(ColorRole::Muted))
            .child(icon(name)),
        motion::ICON_PRESS_SCALE,
    )
}

/// The adjustable hit target, without decoration. Pointer gestures belong to
/// the NSH ResizeHandle child; the caller owns the focus indicator and range.
pub fn resize_target() -> View {
    view()
        .role(AccessibilityRole::Adjustable)
        .accessible(true)
        .focusable(true)
        .flex_none()
        .disabled_style(|style| style.opacity(disabled_opacity()))
}

/// Dock splitters decorate only the divider line itself (never an outline box).
pub fn resize_grip() -> View {
    resize_target()
        .w(px(dimension::RESIZE_HANDLE))
        .hover(|style| style.bg(focus_border()))
        .active(|style| style.bg(color(ColorRole::Accent)))
        .focus_visible(|style| style.bg(color(ColorRole::Focus)))
}

/// One semantic menu-item host, with the preview's trailing check slot.
/// Fill-based focus stays inside the menu viewport; an outward ring is clipped.
/// The caller owns checked state, commands and authority guards.
pub fn picker_option() -> nsh_base::MenuItemElement {
    // The native mark is the first child; reverse it visually without moving
    // checked semantics or click custody away from this same native host.
    state_transition(
        nsh_base::menu_item()
            .flex_row_reverse()
            .items_center()
            .flex_none()
            .w_full()
            .min_w(px(0.0))
            .gap(px(dimension::PICKER_OPTION_GAP))
            .px(px(dimension::PICKER_OPTION_INSET_X))
            .py(px(dimension::PICKER_OPTION_INSET_Y))
            .adaptive_rounded(shape::PICKER_OPTION, shape::MOBILE_ROW)
            .modern_type(typography::PICKER_OPTION)
            .style_when(is_touch_layout, |s| {
                s.min_h(|| px(mobile_touch_target()))
                    .modern_type(typography::MOBILE_UI)
            })
            .text_color(color(ColorRole::Body))
            .outline(px(0.0))
            .indicator_style(|s| {
                s.flex_none()
                    .w(px(dimension::PICKER_OPTION_MARK))
                    .h(px(dimension::PICKER_OPTION_MARK))
                    .style_when(is_touch_layout, |s| {
                        s.w(px(dimension::MOBILE_ICON_SM))
                            .h(px(dimension::MOBILE_ICON_SM))
                    })
            })
            .hover(|s| s.bg(color(ColorRole::Hover)))
            .active(|s| s.bg(color(ColorRole::Raised)))
            .focus(|s| {
                s.bg(color(ColorRole::Raised))
                    .text_color(color(ColorRole::Text))
            })
            .checked_style(|s| {
                s.bg(color(ColorRole::Hover))
                    .text_color(color(ColorRole::Text))
                    .font_weight(weight::STRONG)
            })
            .disabled_style(|s| {
                s.opacity(disabled_opacity())
                    .bg(AdaptiveColor::TRANSPARENT)
                    .outline(px(0.0))
            }),
    )
}

/// Vertical selectable card, not an icon action with a full-width sibling.
/// Children occupy the card's content width on the same native Button host.
pub fn selectable_card() -> nsh_base::ButtonElement {
    press_feedback(
        nsh_base::button()
            .flex_col()
            .flex_1()
            .min_w(px(dimension::CONTROL_HEIGHT * 3.0))
            .px(px(dimension::SELECTABLE_CARD_INSET_X))
            .py(px(dimension::SELECTABLE_CARD_INSET_Y))
            .gap(px(space::SM))
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_CARD)
            .border(px(dimension::BORDER))
            .border_color(color(ColorRole::Border))
            .text_color(color(ColorRole::Muted))
            .modern_type(typography::UI)
            .hover(|s| s.bg(hover_surface()))
            .active(|s| s.bg(raised_surface()))
            .selected_style(|s| {
                s.bg(selection_surface())
                    .text_color(color(ColorRole::Accent))
                    .border_color(selection_border())
            })
            .disabled_style(|s| s.opacity(disabled_opacity())),
        motion::ROW_PRESS_SCALE,
    )
}

/// A quiet labelled command with a leading icon and state-complete feedback.
pub fn label_action(name: &str) -> nsh_base::ButtonElement {
    label_action_style(typography::UI, dimension::CONTROL_HEIGHT, space::SM).child(icon(name))
}

fn label_action_style(role: TypeRole, height: f32, gap: f32) -> nsh_base::ButtonElement {
    press_feedback(
        nsh_base::button()
            .flex_row()
            .items_center()
            .flex_none()
            .min_h(px(height))
            .px(px(space::SM))
            .gap(px(gap))
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
            .modern_type(role)
            .text_color(color(ColorRole::Muted))
            .hover(|style| style.bg(hover_surface()).text_color(color(ColorRole::Text)))
            .active(|style| style.bg(raised_surface()))
            .selected_style(|style| {
                style
                    .bg(raised_surface())
                    .text_color(color(ColorRole::Text))
            })
            .disabled_style(|style| style.opacity(disabled_opacity())),
        motion::PRESS_SCALE,
    )
}

/// A centered empty state (Modern C11): icon, title and a short explanation
/// of what belongs here. The caller appends the real next action, if one
/// exists; an empty state never offers a demonstration action.
pub fn empty_state(name: &str, title: &str, detail: &str) -> View {
    view()
        .flex_col()
        .items_center()
        .justify_center()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(space::SM))
        .p(px(space::XL))
        .child(
            adaptive_icon(
                name,
                dimension::EMPTY_STATE_ICON,
                dimension::MOBILE_EMPTY_STATE_ICON,
            )
            .text_color(color(ColorRole::Quiet)),
        )
        .child(
            text(title.to_owned())
                .modern_type(typography::HEADING)
                .text_color(color(ColorRole::Text))
                .text_center(),
        )
        .child(text(detail.to_owned()).modern_secondary().text_center())
}

/// Preserve the legacy `View` signatures while completing their state skins.
/// Native press/disabled semantics remain with the caller's control root.
fn control_feedback(base: View) -> View {
    feedback(base).focusable(false)
}

/// The shared pointer and disabled states, without a focus outline box.
fn feedback(base: View) -> View {
    base.hover(|style| style.bg(hover_surface()).text_color(color(ColorRole::Text)))
        .active(|style| style.bg(raised_surface()))
        .selected(|style| {
            style
                .bg(raised_surface())
                .text_color(color(ColorRole::Text))
        })
        .disabled_style(|style| style.opacity(disabled_opacity()))
}

/// State-complete native press target; callers own names, values and commands.
fn quiet_button() -> nsh_base::ButtonElement {
    press_feedback(
        nsh_base::button()
            .flex_row()
            .items_center()
            .justify_center()
            .flex_none()
            .bg(AdaptiveColor::TRANSPARENT)
            .text_color(color(ColorRole::Muted))
            .font_weight(weight::REGULAR)
            .hover(|style| style.bg(hover_surface()).text_color(color(ColorRole::Text)))
            .active(|style| style.bg(raised_surface()))
            .disabled_style(|style| style.opacity(disabled_opacity())),
        motion::PRESS_SCALE,
    )
}

/// A pane tab (C12). Supply the real label, stable identity, selected state and
/// press. A close command is a sibling target, never a button nested in this.
pub fn tab() -> nsh_base::ButtonElement {
    let metrics = ui_type(typography::TAB);
    let tab_type = move || {
        let mut role = metrics();
        // The tab strip height also defines native drop zones and retained bounds.
        let fit = (dimension::COMPOSER_ACTION / role.line_height).min(1.0);
        role.size *= fit;
        role.line_height *= fit;
        role
    };
    // Tabs own their surface: the selected row paints `raised_surface()` behind
    // the label, so the generic quiet-button hover fill would leave a lighter
    // patch under the close affordance. Keep hover to text only.
    press_feedback(
        nsh_base::button()
            .flex_row()
            .items_center()
            .justify_start()
            .flex_none()
            .bg(AdaptiveColor::TRANSPARENT)
            .font_weight(weight::REGULAR)
            .active(|style| style.bg(raised_surface()))
            .disabled_style(|style| style.opacity(disabled_opacity()))
            .role(AccessibilityRole::Tab)
            .min_w(px(dimension::TAB_MIN))
            .max_w(px(dimension::TAB_MAX))
            .px(px(dimension::TAB_INSET_X))
            .h(px(dimension::COMPOSER_ACTION))
            .gap(px(dimension::TAB_GAP))
            .adaptive_rounded(shape::TAB, shape::MOBILE_CONTROL)
            .text_size(move || px(tab_type().size))
            .line_height(move || px(tab_type().line_height))
            .text_color(color(ColorRole::Muted))
            .hover(|style| {
                style
                    .bg(AdaptiveColor::TRANSPARENT)
                    .text_color(color(ColorRole::Text))
                    .selected(|style| style.bg(color(ColorRole::SelectedRow)))
            })
            .selected_style(|style| {
                style
                    .bg(color(ColorRole::SelectedRow))
                    .text_color(color(ColorRole::Text))
                    .font_weight(weight::EMPHASIS)
            }),
        motion::ROW_PRESS_SCALE,
    )
}

/// The compact sibling close target for pane tabs. Caller provides a localized
/// accessible name and the real close/confirmation command.
pub fn tab_close() -> nsh_base::ButtonElement {
    press_feedback(
        quiet_button()
            .w(px(dimension::TAB_CLOSE_TARGET))
            .h(px(dimension::TAB_CLOSE_TARGET))
            .rounded(px(shape::TAB_CLOSE))
            .opacity(crate::design::state::TAB_CLOSE_OPACITY)
            .hover(|style| style.bg(hover_surface()).opacity(1.0))
            .child(
                icon("close")
                    .w(px(dimension::TAB_CLOSE_ICON))
                    .h(px(dimension::TAB_CLOSE_ICON)),
            ),
        motion::ICON_PRESS_SCALE,
    )
}

/// One inspector segment (C10). Caller supplies localized content and selection.
pub fn segmented_option(icon: &str) -> nsh_base::ButtonElement {
    quiet_button()
        .role(AccessibilityRole::Tab)
        .px(px(dimension::SEGMENTED_INSET_X))
        .py(px(dimension::SEGMENTED_INSET_Y))
        .gap(px(dimension::SEGMENTED_GAP))
        .adaptive_rounded(shape::SEGMENTED, shape::MOBILE_SEGMENTED)
        .modern_type(typography::SEGMENTED)
        .style_when(is_touch_layout, |s| {
            s.modern_type(typography::MOBILE_SEGMENT)
        })
        .border(px(dimension::BORDER))
        .border_color(AdaptiveColor::TRANSPARENT)
        .hover(|style| {
            style
                .bg(AdaptiveColor::TRANSPARENT)
                .text_color(color(ColorRole::Text))
                .selected(|style| style.bg(color(ColorRole::SelectedRow)))
        })
        .selected_style(|style| {
            style
                .bg(color(ColorRole::SelectedRow))
                .border_color(neutral(surface::GROOVE_EDGE))
                .text_color(color(ColorRole::Text))
                .font_weight(weight::EMPHASIS)
        })
        .child(
            adaptive_icon(icon, dimension::SEGMENTED_ICON, dimension::MOBILE_ICON_MD).flex_none(),
        )
}

/// The one status a session or a workspace shows: nothing while quiet,
/// the theme accent while a turn is open, the success tone once it finished,
/// the alert tone once it failed. Done and error are one-shot: reading the
/// tab or workspace returns it to normal. Daemon liveness and connection
/// state are not statuses. Callers pair the light with real text or an
/// accessible name, because the light alone never carries the meaning.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum StatusLight {
    #[default]
    Normal,
    Running,
    Done,
    Error,
}

fn status_role(kind: StatusLight) -> ColorRole {
    match kind {
        StatusLight::Normal => ColorRole::Quiet,
        StatusLight::Running => ColorRole::Accent,
        StatusLight::Done => ColorRole::Success,
        StatusLight::Error => ColorRole::Danger,
    }
}

fn status_glyph_role(kind: StatusLight) -> ColorRole {
    match kind {
        StatusLight::Normal => ColorRole::Text,
        StatusLight::Running => ColorRole::Accent,
        StatusLight::Done => ColorRole::Success,
        StatusLight::Error => ColorRole::Danger,
    }
}

/// A six-point mark (C13), not an invented progress or timer value. Normal
/// draws no element at all, so a quiet row or tab keeps its compact footprint
/// instead of reserving space for a light that is not there. Running pulses in
/// the accent tone unless Reduce Motion is on; an error holds the alert tone
/// still, so work in progress and failure never read as the same event.
pub fn status_light(status: Memo<StatusLight>) -> impl IntoElement {
    when(
        move || status.get() != StatusLight::Normal,
        move || {
            view()
                .flex_none()
                .w(px(dimension::STATUS_DOT))
                .h(px(dimension::STATUS_DOT))
                .rounded_full()
                .accessibility_elements_hidden(true)
                .bg(move || color(status_role(status.get())))
                .style_when(
                    move || status.get() == StatusLight::Running && animations_active(),
                    |style| style.animate_pulse(),
                )
        },
    )
}

/// A glyph that carries its own status light (for example the terminal icon in
/// a tab strip): quiet keeps the normal type mark tone, running holds the theme
/// accent and pulses when animations are active, done holds success still, and
/// error holds danger still. No second dot is added, so the tab keeps one width
/// in every state.
pub fn status_glyph(status: Memo<StatusLight>, icon_name: &'static str) -> impl IntoElement {
    icon(icon_name)
        .flex_none()
        .accessibility_elements_hidden(true)
        .text_color(move || color(status_glyph_role(status.get())))
        .style_when(
            move || status.get() == StatusLight::Running && animations_active(),
            |style| style.animate_pulse(),
        )
}

/// The real send command's circular appearance (C22). Caller supplies its
/// localized accessibility label, disabled state and press; this sends nothing.
pub fn send_action() -> nsh_base::ButtonElement {
    press_feedback(
        quiet_button()
            .w(px(dimension::COMPOSER_ACTION))
            .h(px(dimension::COMPOSER_ACTION))
            .rounded_full()
            .bg(color(ColorRole::Accent))
            .text_color(color(ColorRole::OnAccent))
            .hover(|style| {
                style
                    .bg(color(ColorRole::AccentHover))
                    .text_color(color(ColorRole::OnAccent))
            })
            .active(|style| {
                style
                    .bg(color(ColorRole::Accent))
                    .text_color(color(ColorRole::OnAccent))
                    .brightness(crate::design::state::SEND_PRESSED_BRIGHTNESS)
            })
            .disabled_style(|style| {
                style
                    .bg(color(ColorRole::Hover))
                    .text_color(color(ColorRole::Muted))
                    .opacity(disabled_opacity())
            })
            .child(
                icon("arrow-up")
                    .w(px(dimension::COMPOSER_ACTION_ICON))
                    .h(px(dimension::COMPOSER_ACTION_ICON)),
            ),
        motion::ICON_PRESS_SCALE,
    )
}

/// Send button that distinguishes temporary unavailability from an active
/// asynchronous send (keeping Accent fill and showing a spinning loader).
pub fn send_action_with_status(
    unavailable: Memo<bool>,
    sending: Memo<bool>,
) -> nsh_base::ButtonElement {
    composer_send_action(unavailable, sending, computed(|| true))
}

fn composer_action_target() -> nsh_base::ButtonElement {
    press_feedback(
        nsh_base::button()
            .flex_row()
            .items_center()
            .justify_center()
            .flex_none()
            .w(px(dimension::COMPOSER_ACTION))
            .h(px(dimension::COMPOSER_ACTION))
            .style_when(is_touch_layout, |s| {
                s.w(|| px(mobile_touch_target()))
                    .h(|| px(mobile_touch_target()))
            })
            .rounded_full()
            .bg(AdaptiveColor::TRANSPARENT)
            .hover(|s| s.bg(AdaptiveColor::TRANSPARENT))
            .active(|s| {
                s.bg(AdaptiveColor::TRANSPARENT)
                    .brightness(crate::design::state::SEND_PRESSED_BRIGHTNESS)
            })
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(color(ColorRole::Focus))
            }),
        motion::ICON_PRESS_SCALE,
    )
}

fn composer_action_cap() -> nsh_core::element::View {
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(dimension::COMPOSER_ACTION))
        .h(px(dimension::COMPOSER_ACTION))
        .style_when(is_touch_layout, |s| {
            s.w(px(dimension::MOBILE_COMPOSER_ACTION))
                .h(px(dimension::MOBILE_COMPOSER_ACTION))
        })
        .rounded_full()
}

pub fn composer_send_action(
    unavailable: Memo<bool>,
    sending: Memo<bool>,
    focused: Memo<bool>,
) -> nsh_base::ButtonElement {
    let ready = move || sending.get() || !unavailable.get();
    let emphasis = move || {
        if focused.get() {
            1.0
        } else {
            surface::COMPOSER_INACTIVE_INK
        }
    };
    let background = move || {
        if ready() {
            tint(ColorRole::Accent, emphasis()).into()
        } else {
            neutral(surface::COMPOSER_ACTION_FILL)
        }
    };
    let foreground = move || {
        if ready() {
            color(ColorRole::OnAccent)
        } else {
            tint(ColorRole::Muted, emphasis())
        }
    };
    let edge = move || {
        if ready() {
            AdaptiveColor::TRANSPARENT
        } else {
            neutral(surface::COMPOSER_ACTION_EDGE)
        }
    };
    composer_action_target()
        .disabled_style(|style| style.bg(AdaptiveColor::TRANSPARENT).opacity(1.0))
        .child(
            composer_action_cap()
                .test_id("composer-send-cap")
                .bg(background)
                .border(px(dimension::BORDER))
                .border_color(edge)
                .text_color(foreground)
                .hover(move |style| {
                    style
                        .bg(move || {
                            if ready() {
                                color(ColorRole::AccentHover).into()
                            } else {
                                background()
                            }
                        })
                        .text_color(move || {
                            if ready() {
                                color(ColorRole::OnAccent)
                            } else {
                                foreground()
                            }
                        })
                })
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                )
                .child(
                    view()
                        .relative()
                        .w(px(dimension::COMPOSER_ACTION_ICON))
                        .h(px(dimension::COMPOSER_ACTION_ICON))
                        .style_when(is_touch_layout, |s| {
                            s.w(px(dimension::MOBILE_ICON_MD))
                                .h(px(dimension::MOBILE_ICON_MD))
                        })
                        .items_center()
                        .justify_center()
                        .child(
                            adaptive_icon(
                                "arrow-up",
                                dimension::COMPOSER_ACTION_ICON,
                                dimension::MOBILE_ICON_MD,
                            )
                            .opacity(move || if sending.get() { 0.0_f32 } else { 1.0_f32 })
                            .scale(move || if sending.get() { 0.6_f32 } else { 1.0_f32 })
                            .style_when(
                                || !reduce_motion(),
                                |s| s.transition().duration(motion::FAST_MS).ease_out(),
                            ),
                        )
                        .child(
                            adaptive_icon(
                                "loader-circle",
                                dimension::COMPOSER_ACTION_ICON,
                                dimension::MOBILE_ICON_MD,
                            )
                            .absolute()
                            .inset(px(0.0))
                            .opacity(move || if sending.get() { 1.0_f32 } else { 0.0_f32 })
                            .scale(move || if sending.get() { 1.0_f32 } else { 0.6_f32 })
                            .style_when(
                                || !reduce_motion(),
                                |s| s.transition().duration(motion::FAST_MS).ease_out(),
                            )
                            .style_when(
                                move || sending.get() && animations_active(),
                                |s| s.animate_spin(),
                            ),
                        ),
                ),
        )
}

/// The running session's stop command (C22). Caller owns whether it is shown,
/// its accessible name and cancellation callback; no running state is created.
pub fn stop_action() -> nsh_base::ButtonElement {
    composer_action_target()
        .disabled_style(|s| s.bg(AdaptiveColor::TRANSPARENT).opacity(disabled_opacity()))
        .child(
            composer_action_cap()
                .test_id("composer-stop-cap")
                .bg(neutral(surface::COMPOSER_ACTION_FILL))
                .border(px(dimension::BORDER))
                .border_color(neutral(surface::COMPOSER_ACTION_EDGE))
                .text_color(color(ColorRole::StopMark))
                .hover(|s| {
                    s.bg(neutral(surface::ACTION_HOVER))
                        .text_color(color(ColorRole::Text))
                })
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                )
                .child(
                    view()
                        .size(px(dimension::COMPOSER_STOP_MARK))
                        .style_when(is_touch_layout, |s| {
                            s.size(px(dimension::MOBILE_COMPOSER_STOP_MARK))
                        })
                        .rounded(px(shape::STOP_MARK))
                        .bg(color(ColorRole::StopMark)),
                ),
        )
}

/// Circular composer attachment trigger sharing the same hit-target and cap geometry.
pub fn composer_attach_action() -> nsh_base::ButtonElement {
    composer_action_target()
        .disabled_style(|s| s.bg(AdaptiveColor::TRANSPARENT).opacity(disabled_opacity()))
        .child(
            composer_action_cap()
                .bg(wash_surface())
                .text_color(color(ColorRole::Muted))
                .hover(|s| s.bg(tile_surface()).text_color(color(ColorRole::Text)))
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                )
                .child(
                    adaptive_icon(
                        "paperclip",
                        dimension::COMPACT_ICON,
                        dimension::MOBILE_ICON_MD,
                    )
                    .accessibility_elements_hidden(true),
                ),
        )
}

/// Localized sidebar section copy, not a new hard-coded product string.
pub fn sidebar_heading_text(text: impl Into<SharedString>) -> impl IntoElement {
    self::text(text.into())
        .modern_type(typography::SIDEBAR_HEADING)
        .font_weight(weight::MEDIUM)
        .text_color(color(ColorRole::SidebarGroup))
}

pub fn ghost_icon(name: &str) -> nsh_base::ButtonElement {
    press_feedback(
        quiet_button()
            .size(px(dimension::COMPOSER_ACTION))
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
            .hover(|s| {
                s.bg(neutral(crate::design::surface::GHOST_HOVER))
                    .text_color(color(ColorRole::Text))
            })
            .selected_style(|s| s.bg(raised_surface()).text_color(color(ColorRole::Text)))
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(color(ColorRole::Focus))
            })
            .child(icon(name)),
        motion::ICON_PRESS_SCALE,
    )
}

pub fn attachment_remove() -> nsh_base::ButtonElement {
    press_feedback(
        quiet_button()
            .size(px(dimension::COMPOSER_REMOVE_TARGET))
            .style_when(is_touch_layout, |s| {
                s.size(px(dimension::MOBILE_REMOVE_TARGET))
            })
            .rounded_full()
            .border(px(dimension::BORDER))
            .border_color(neutral(surface::REMOVE_EDGE))
            .bg(color(ColorRole::AttachmentRemove))
            .text_color(color(ColorRole::AttachmentRemoveInk))
            .hover(|s| {
                s.bg(color(ColorRole::AttachmentRemoveHover))
                    .text_color(color(ColorRole::AttachmentRemoveInk))
            })
            .child(adaptive_icon(
                "close",
                dimension::COMPOSER_REMOVE_ICON,
                dimension::MOBILE_ICON_XS,
            )),
        motion::ICON_PRESS_SCALE,
    )
}

pub fn round_icon_button() -> nsh_base::ButtonElement {
    press_feedback(
        quiet_button()
            .w(px(dimension::COMPOSER_ACTION))
            .h(px(dimension::COMPOSER_ACTION))
            .style_when(is_touch_layout, |s| {
                s.w(|| px(mobile_touch_target()))
                    .h(|| px(mobile_touch_target()))
            })
            .rounded_full()
            .bg(neutral(surface::COMPOSER_ACTION_FILL))
            .border(px(dimension::BORDER))
            .border_color(neutral(surface::COMPOSER_ACTION_EDGE))
            .hover(|s| {
                s.bg(neutral(surface::ACTION_HOVER))
                    .text_color(color(ColorRole::Text))
            }),
        motion::ICON_PRESS_SCALE,
    )
}

pub fn round_icon_button_with(content: impl IntoElement) -> nsh_base::ButtonElement {
    composer_action_target()
        .disabled_style(|s| s.bg(AdaptiveColor::TRANSPARENT).opacity(disabled_opacity()))
        .child(
            composer_action_cap()
                .bg(neutral(surface::COMPOSER_ACTION_FILL))
                .border(px(dimension::BORDER))
                .border_color(neutral(surface::COMPOSER_ACTION_EDGE))
                .text_color(color(ColorRole::Muted))
                .hover(|s| {
                    s.bg(neutral(surface::ACTION_HOVER))
                        .text_color(color(ColorRole::Text))
                })
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                )
                .child(content),
        )
}

/// Elevated floating circular icon button (e.g. jump-to-latest) keeping a
/// refined visual circle centered inside a `MOBILE_TOUCH` hit target.
pub fn elevated_round_icon_button(icon_name: &str) -> nsh_base::ButtonElement {
    composer_action_target()
        .disabled_style(|s| s.bg(AdaptiveColor::TRANSPARENT).opacity(disabled_opacity()))
        .child(
            composer_action_cap()
                .modern_popover()
                .adaptive_rounded_full()
                .text_color(color(ColorRole::Accent))
                .hover(|s| s.bg(wash_surface()))
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                )
                .child(
                    adaptive_icon(
                        icon_name,
                        dimension::FILE_TREE_ICON,
                        dimension::MOBILE_ICON_MD,
                    )
                    .accessibility_elements_hidden(true),
                ),
        )
}

pub fn equal_segment(icon: &str) -> nsh_base::ButtonElement {
    segmented_option(icon)
        .flex_1()
        .min_w(px(0.0))
        .justify_center()
}

/// Equal-width segment whose selection surface is painted by a shared moving indicator.
pub fn sliding_segment(icon: &str) -> nsh_base::ButtonElement {
    segmented_option(icon)
        .flex_1()
        .min_w(px(0.0))
        .h(px(dimension::TOP_SPLIT_SEG_HEIGHT))
        .py(px(0.0))
        .justify_center()
        .px(px(dimension::SEGMENTED_INSET_X))
        .style_when(is_touch_layout, |s| {
            s.h(px(dimension::MOBILE_SEGMENT_HEIGHT)).px(px(space::MD))
        })
        .hover(|s| {
            s.bg(wash_surface())
                .text_color(color(ColorRole::Text))
                .selected(|s| s.bg(AdaptiveColor::TRANSPARENT))
        })
        .active(|s| {
            s.bg(raised_surface())
                .selected(|s| s.bg(AdaptiveColor::TRANSPARENT))
        })
        .selected_style(|s| {
            s.bg(AdaptiveColor::TRANSPARENT)
                .border_color(AdaptiveColor::TRANSPARENT)
                .text_color(color(ColorRole::Text))
                .font_weight(weight::EMPHASIS)
        })
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
}

/// Whether the current surface runs on a phone idiom.
pub fn is_phone() -> bool {
    idiom() == nsh_core::platform::Idiom::Phone
}

/// Whether the current surface runs on a touch device (phone or tablet).
pub fn is_touch_device() -> bool {
    matches!(
        idiom(),
        nsh_core::platform::Idiom::Phone | nsh_core::platform::Idiom::Pad
    )
}

/// Shell-provided compact/mobile layout mode (`idiom() == Idiom::Phone || width <= COMPACT`).
/// Standalone component tests without a shell fall back to a width check so default
/// `Core::new` environments (`Idiom::Phone`) at desktop widths do not trigger mobile chrome.
#[derive(Clone, Copy)]
pub struct MobileSurface(pub Memo<bool>);

pub fn is_android() -> bool {
    os() == nsh_core::platform::Os::Android
}

/// Squircle continuous corners on iOS; circular corners on Android.
pub fn mobile_border_curve() -> BorderCurve {
    if is_android() {
        BorderCurve::Circular
    } else {
        BorderCurve::Continuous
    }
}

/// Platform minimum touch target (`44pt` on iOS, `48dp` on Android).
pub fn mobile_touch_target() -> f32 {
    if is_android() {
        dimension::ANDROID_TOUCH
    } else {
        dimension::MOBILE_TOUCH
    }
}

pub fn is_mobile_layout() -> bool {
    if let Some(surface) = use_context::<MobileSurface>() {
        return surface.0.get();
    }
    let w = window().width.0;
    w >= dimension::VIEWPORT_BOUNDING_FLOOR && w <= crate::design::breakpoint::COMPACT
}

pub fn is_touch_layout() -> bool {
    if let Some(surface) = use_context::<MobileSurface>() {
        return surface.0.get() || is_touch_device();
    }
    let w = window().width.0;
    w >= dimension::VIEWPORT_BOUNDING_FLOOR && w <= crate::design::breakpoint::COMPACT
}

/// Whether NSH presents `Menu` as a bottom sheet on the current surface.
pub fn is_sheet_menu() -> bool {
    idiom() == nsh_core::platform::Idiom::Phone
        || (idiom() == nsh_core::platform::Idiom::Pad
            && horizontal_size_class() == nsh_core::platform::SizeClass::Compact)
}

/// Whether the composer uses mobile phone consolidation (bottom-sheet
/// agent/model/thinking/mode controls and a single adaptive Send/Stop slot).
pub fn is_mobile_composer() -> bool {
    use_context::<MobileSurface>().is_some_and(|surface| surface.0.get()) && is_sheet_menu()
}

/// A real, already-bound shortcut hint. This recipe invents no key binding.
pub fn kbd(text: impl Into<SharedString>) -> impl IntoElement {
    view()
        .min_w(px(24.0))
        .items_center()
        .justify_center()
        .px(px(4.0))
        .py(px(1.0))
        .rounded(px(shape::KEYCAP))
        .bg(surface_tint())
        .border(px(dimension::BORDER))
        .border_color(surface_border())
        .border_b_color(focus_border())
        .child(
            self::text(text.into())
                .modern_type(typography::KEYBOARD_HINT)
                .font_family(typography::KEYBOARD_FAMILY)
                .text_color(color(ColorRole::Quiet)),
        )
}

#[cfg(test)]
mod tests;
