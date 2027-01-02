//! Modern NSH style adapter: the single place NSH colour, type and radii come from.
//!
//! Neutral/status values come from [`crate::design`]; selected accent values
//! come from the domain preset palette. This module projects those owners into
//! reactive roles, NSH tokens and shared recipes without a second color table.
//! App page geometry and window material stay with the application shell.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

pub use morino_domain::settings::appearance::{ThemeIntensity, ThemePreset};
use nsh_base::{ButtonElement, MenuItemElement, SelectElement, SelectEntry, Theme};

use crate::{
    design::{
        breakpoint::COMPACT,
        state::{DISABLED_OPACITY, SEND_PRESSED_BRIGHTNESS, TAB_CLOSE_OPACITY},
        surface::{
            BORDER_DARK_ALPHA, BORDER_LIGHT_ALPHA, DRAG_SHEEN_DARK_ALPHA, DRAG_SHEEN_LIGHT_ALPHA,
            DRAWER_SCRIM_DARK_ALPHA, DRAWER_SCRIM_LIGHT_ALPHA, FOCUS_DARK_ALPHA, FOCUS_LIGHT_ALPHA,
            GHOST_HOVER, HOVER_DARK_ALPHA, HOVER_LIGHT_ALPHA, INK_DARK, INK_LIGHT,
            MODAL_SCRIM_ALPHA, RAISED_DARK_ALPHA, RAISED_LIGHT_ALPHA, REST_DARK_ALPHA,
            REST_LIGHT_ALPHA, SCRIM_DARK, SCRIM_LIGHT, SELECTION_FILL_ALPHA,
            VIEWER_SCRIM_DARK_ALPHA, VIEWER_SCRIM_LIGHT_ALPHA,
        },
    },
    occlusion::{TooltipContent, TooltipWithDelay},
};
mod preset;
mod progress;
mod resize_edge;
mod surfaces;

pub use crate::occlusion::popover as animated_popover;
use nsh_core::{
    AccessibilityRole,
    element::{ImageSrc, Svg, Tokens, linked_signal, svg},
    prelude::*,
};
pub use preset::{RoleColor, install_preset, install_preset_with_intensity};
pub use progress::progress_ring;
pub use resize_edge::canvas_resize_edge;
pub use surfaces::{
    GLASS_OVERLAY_TOKENS, GlassOverlayToken, appkit_shell_fill, canvas_opacity, canvas_shadows,
    canvas_shadows_for, canvas_shadows_for_preset, canvas_shadows_reactive, composer_shadows,
    composer_shadows_for, current_canvas_opacity, drag_ghost_shadows, drag_ghost_shadows_for,
    glass_dialog_fill_or_solid, glass_lifted_shadows, glass_lifted_shadows_for,
    glass_menu_fill_or_solid, glass_overlay_adaptive, glass_overlay_adaptive_with_intensity,
    glass_overlay_color, glass_overlay_tint, glass_pill_shadows, glass_pill_shadows_for,
    glass_popover_shadows, glass_popover_shadows_for, install_canvas_opacity, install_surface_mode,
    mix_rgb, popover_shadows, popover_shadows_for, selected_row_shadows, selected_row_shadows_for,
    shell_sky_bottom, shell_sky_top, surface_edge, surface_fill, vibrancy_active,
};

pub use crate::design::{
    ColorPair, ColorRole, TypeRole, dimension, material, motion, shape, space, state, surface,
    surfaces::{SurfaceMode, SurfaceRole},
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
    let animate = computed(move || active() && animations_active());
    let phase = linked_signal(move || if animate.get() { 0 } else { 255 });
    let task: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> = Rc::new(RefCell::new(None));
    let cleanup_task = Rc::clone(&task);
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
            *task.borrow_mut() = Some(set_interval(Duration::from_millis(180), move || {
                phase.update(|step| {
                    *step = if *step >= 8 { 0 } else { *step + 1 };
                });
            }));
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
    if unavailable { DISABLED_OPACITY } else { ready }
}

// Keep the default declaration static. NSH applies reactive declarations after
// static ones, so a reactive default would mask a caller's static override even
// when the caller put it later in the same disabled variant.
const fn disabled_opacity() -> f32 {
    DISABLED_OPACITY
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
        nsh_core::color::rgb(INK_LIGHT).to_hsla().alpha(light_alpha),
        nsh_core::color::rgb(INK_DARK).to_hsla().alpha(dark_alpha),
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

/// Hairline `glass-edge` border for macOS floating popup panels.
pub(crate) fn glass_edge_border() -> impl Fn() -> AdaptiveColor + 'static {
    move || {
        let pair = preset::current_pair(ColorRole::Border);
        AdaptiveColor::new(
            nsh_core::color::rgb(pair.light)
                .to_hsla()
                .alpha(0x24 as f32 / 255.0),
            nsh_core::color::rgb(pair.dark)
                .to_hsla()
                .alpha(0x22 as f32 / 255.0),
        )
    }
}

/// Active behind-window macOS HUD material for floating `NshPopupPanel` overlays
/// (`Menu`, `ContextMenu`, `Popover`, `Select`). Overrides `NSGlassEffectView` on
/// macOS so child panels never flash inactive grey across key-window transitions.
pub(crate) fn macos_popup_backdrop() -> nsh_core::MacOsViewProps {
    if nsh_core::prelude::os() == nsh_core::platform::Os::MacOs
        && !is_sheet_menu()
        && vibrancy_active()()
    {
        let mut backdrop = nsh_core::MacOsBackdrop::default();
        backdrop.material = nsh_core::MacOsBackdropMaterial::HudWindow;
        backdrop.blending = nsh_core::MacOsBackdropBlending::BehindWindow;
        backdrop.state = nsh_core::MacOsBackdropState::Active;
        nsh_core::MacOsViewProps::default().backdrop(backdrop)
    } else {
        nsh_core::MacOsViewProps::default()
    }
}

/// Preserve the header layout without painting a separator.
pub fn divider() -> View {
    view().w_full().flex_none().h(px(dimension::BORDER))
}

/// Soft scrolling edge fade for reading surfaces that omit the pane header
/// hairline divider and dissolve scrolled content into the header and footer
/// via true content alpha masking (seamless across Solid and Vibrancy modes).
pub const fn reading_fading_edge() -> nsh_core::FadingEdge {
    nsh_core::FadingEdge {
        start: nsh_core::geometry::Points(dimension::READING_FADE_TOP),
        end: nsh_core::geometry::Points(dimension::READING_FADE_BOTTOM),
    }
}

/// Subtle translucent fill for pill controls and chips, blended over any surface.
pub fn neutral([light, dark]: [f32; 2]) -> AdaptiveColor {
    translucent(light, dark)
}

pub fn surface_tint() -> AdaptiveColor {
    translucent(REST_LIGHT_ALPHA, REST_DARK_ALPHA)
}

/// Translucent hover fill blended over the underlying surface.
pub fn hover_surface() -> AdaptiveColor {
    translucent(HOVER_LIGHT_ALPHA, HOVER_DARK_ALPHA)
}

/// Translucent pressed and neutral-selected fill.
pub fn raised_surface() -> AdaptiveColor {
    translucent(RAISED_LIGHT_ALPHA, RAISED_DARK_ALPHA)
}

/// Moving specular band on a picked-up drag card.
pub fn drag_sheen() -> AdaptiveColor {
    AdaptiveColor::new(
        nsh_core::color::rgb(0xffffff)
            .to_hsla()
            .alpha(DRAG_SHEEN_LIGHT_ALPHA),
        nsh_core::color::rgb(0xffffff)
            .to_hsla()
            .alpha(DRAG_SHEEN_DARK_ALPHA),
    )
}

/// Subtle translucent hairline border for pill controls.
pub fn surface_border() -> AdaptiveColor {
    translucent(BORDER_LIGHT_ALPHA, BORDER_DARK_ALPHA)
}

/// Input outline for the active pane, independent of the material mode.
pub fn focus_border() -> AdaptiveColor {
    translucent(FOCUS_LIGHT_ALPHA, FOCUS_DARK_ALPHA)
}

/// Dimmed full-window scrim behind modal dialogs and archive overlays.
pub fn modal_scrim() -> AdaptiveColor {
    AdaptiveColor::new(
        nsh_core::color::rgb(SCRIM_DARK)
            .to_hsla()
            .alpha(MODAL_SCRIM_ALPHA),
        nsh_core::color::rgb(SCRIM_DARK)
            .to_hsla()
            .alpha(MODAL_SCRIM_ALPHA),
    )
}

/// Deeper full-window scrim behind the media/image lightbox overlay.
pub fn viewer_scrim() -> AdaptiveColor {
    AdaptiveColor::new(
        nsh_core::color::rgb(SCRIM_LIGHT)
            .to_hsla()
            .alpha(VIEWER_SCRIM_LIGHT_ALPHA),
        nsh_core::color::rgb(SCRIM_DARK)
            .to_hsla()
            .alpha(VIEWER_SCRIM_DARK_ALPHA),
    )
}

/// Light scrim behind overlay and bottom-sheet drawers.
pub fn drawer_scrim() -> AdaptiveColor {
    AdaptiveColor::new(
        nsh_core::color::rgb(SCRIM_LIGHT)
            .to_hsla()
            .alpha(DRAWER_SCRIM_LIGHT_ALPHA),
        nsh_core::color::rgb(SCRIM_DARK)
            .to_hsla()
            .alpha(DRAWER_SCRIM_DARK_ALPHA),
    )
}

/// Keyboard focus uses a stronger accent fill than selection.
pub fn focus_surface() -> RoleColor {
    tint(ColorRole::Accent, 0.22)
}

pub fn selection_surface() -> RoleColor {
    tint(ColorRole::Accent, SELECTION_FILL_ALPHA)
}

/// App-wide translucent text selection highlight color (solid handles derived by NSH).
pub fn text_selection() -> RoleColor {
    color(ColorRole::TextSelection)
}

/// Resolved HSLA text selection highlight for immediate `Canvas` painting.
pub fn text_selection_hsla() -> nsh_core::color::Hsla {
    let adaptive = preset::adaptive_with_intensity(
        ColorRole::TextSelection,
        preset::current_preset(),
        preset::current_intensity(),
        1.0,
    );
    if dark() {
        adaptive.dark
    } else {
        adaptive.light
    }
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

/// Semantic color role bindings exposed as NSH theme tokens.
const THEME_COLOR_TOKENS: [(&str, ColorRole); 45] = [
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
    ("icon", ColorRole::Icon),
    ("icon-active", ColorRole::IconActive),
    ("accent", ColorRole::Selection),
    ("accent-foreground", ColorRole::Text),
    ("destructive", ColorRole::Danger),
    ("destructive-foreground", ColorRole::OnDanger),
    ("border", ColorRole::Border),
    ("input", ColorRole::InputBorder),
    ("ring", ColorRole::Focus),
    ("selection", ColorRole::TextSelection),
    ("text-selection", ColorRole::TextSelection),
    ("sidebar", ColorRole::Shell),
    ("sidebar-foreground", ColorRole::Text),
    ("sidebar-primary", ColorRole::Accent),
    ("sidebar-primary-foreground", ColorRole::OnAccent),
    ("sidebar-accent", ColorRole::Selection),
    ("sidebar-accent-foreground", ColorRole::Text),
    ("sidebar-border", ColorRole::SoftBorder),
    ("sidebar-ring", ColorRole::Focus),
    ("shell", ColorRole::Shell),
    ("pane", ColorRole::Pane),
    ("chrome", ColorRole::Chrome),
    ("inset", ColorRole::Inset),
    ("hover", ColorRole::Hover),
    ("selected-row", ColorRole::SelectedRow),
    ("composer", ColorRole::Composer),
    ("composer-border", ColorRole::ComposerBorder),
    ("user-message", ColorRole::UserMessage),
    ("status-running", ColorRole::Accent),
    ("status-done", ColorRole::Success),
    ("status-error", ColorRole::Danger),
    ("status-warning", ColorRole::Warning),
    ("control-thumb", ColorRole::ControlThumb),
];

/// Semantic translucent glass pill tokens exported to TSX alongside `THEME_COLOR_TOKENS`.
const GLASS_THEME_TOKENS: [(&str, u32, f32, u32, f32); 5] = [
    (
        "glass-fill",
        0x18181c,
        0x0c as f32 / 255.0,
        0xffffff,
        0x0e as f32 / 255.0,
    ),
    (
        "glass-fill-hover",
        0x18181c,
        0x16 as f32 / 255.0,
        0xffffff,
        0x1a as f32 / 255.0,
    ),
    (
        "glass-edge",
        0x18181c,
        0x24 as f32 / 255.0,
        0xffffff,
        0x22 as f32 / 255.0,
    ),
    (
        "glass-specular",
        0xffffff,
        0xe0 as f32 / 255.0,
        0xffffff,
        0x18 as f32 / 255.0,
    ),
    (
        "glass-shadow",
        0x181e2c,
        0x17 as f32 / 255.0,
        0x000000,
        0x4d as f32 / 255.0,
    ),
];

/// Semantic Git status and graph-lane color tokens shared between `theme.json` and runtime `setTheme`.
const GIT_THEME_TOKENS: [(&str, u32, u32); 11] = [
    ("git-added", 0x14723c, 0x4ed48e),
    ("git-modified", 0x8a5600, 0xe8ba62),
    ("git-deleted", 0xa63a33, 0xff9d94),
    ("git-renamed", 0x6236b0, 0xc8acf9),
    ("git-conflict", 0xb0380a, 0xf59969),
    ("git-lane-blue", 0x32649c, 0x8db6e2),
    ("git-lane-violet", 0x704b9e, 0xbb9ce3),
    ("git-lane-green", 0x33704f, 0x86c4a2),
    ("git-lane-amber", 0x975a26, 0xe1ad78),
    ("git-lane-cyan", 0x287482, 0x7cc6ce),
    ("git-lane-rose", 0x974b70, 0xd9a0bc),
];

pub fn tokens_for_preset(preset: Option<ThemePreset>) -> Tokens {
    tokens_for_preset_with_intensity(preset, ThemeIntensity::default())
}

pub fn tokens_for_preset_with_intensity(
    preset: Option<ThemePreset>,
    intensity: ThemeIntensity,
) -> Tokens {
    let mut theme = Theme::default();
    for (name, role) in THEME_COLOR_TOKENS {
        theme.set_color(
            name,
            preset::adaptive_with_intensity(role, preset, intensity, 1.0),
        );
    }
    let border_pair = preset::pair_with_intensity(ColorRole::Border, preset, intensity);
    for (name, l_rgb, l_alpha, d_rgb, d_alpha) in GLASS_THEME_TOKENS {
        let (l_rgb, d_rgb) = match name {
            "glass-fill" | "glass-fill-hover" | "glass-edge" => {
                (border_pair.light, border_pair.dark)
            }
            _ => (l_rgb, d_rgb),
        };
        theme.set_color(
            name,
            AdaptiveColor::new(
                nsh_core::color::rgb(l_rgb).to_hsla().alpha(l_alpha),
                nsh_core::color::rgb(d_rgb).to_hsla().alpha(d_alpha),
            ),
        );
    }
    for (name, kind) in GLASS_OVERLAY_TOKENS {
        theme.set_color(
            name,
            glass_overlay_adaptive_with_intensity(kind, preset, intensity),
        );
    }
    for (name, l_rgb, d_rgb) in GIT_THEME_TOKENS {
        theme.set_color(
            name,
            AdaptiveColor::new(
                nsh_core::color::rgb(l_rgb).to_hsla(),
                nsh_core::color::rgb(d_rgb).to_hsla(),
            ),
        );
    }
    theme.set_number("radius", shape::CONTROL);
    theme.set_number("syntax-comment-italic", 0.0);
    theme.into_tokens()
}

/// CSS color values for every semantic theme token, in NSH's `#rrggbbaa` form.
/// Light and dark are rendered from the same Rust palette the Rust host uses.
pub fn theme_css_vars(preset: Option<ThemePreset>) -> Vec<(&'static str, String, String)> {
    theme_css_vars_with_intensity(preset, ThemeIntensity::default())
}

pub fn theme_css_vars_with_intensity(
    preset: Option<ThemePreset>,
    intensity: ThemeIntensity,
) -> Vec<(&'static str, String, String)> {
    let tokens = tokens_for_preset_with_intensity(preset, intensity);
    THEME_COLOR_TOKENS
        .iter()
        .map(|(name, _)| *name)
        .chain(GLASS_THEME_TOKENS.iter().map(|(name, _, _, _, _)| *name))
        .chain(GLASS_OVERLAY_TOKENS.iter().map(|(name, _)| *name))
        .chain(GIT_THEME_TOKENS.iter().map(|(name, _, _)| *name))
        .filter_map(|name| {
            tokens
                .color(name)
                .map(|color| (name, css_hex(color.light), css_hex(color.dark)))
        })
        .collect()
}

fn css_hex(color: nsh_core::color::Hsla) -> String {
    let rgb = color.to_rgb();
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        channel(rgb.r),
        channel(rgb.g),
        channel(rgb.b),
        channel(rgb.a)
    )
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
            .min_h(px(typography::SEARCH_FIELD.line_height
                + dimension::SEARCH_FIELD_INSET * 2.0
                + dimension::BORDER * 2.0))
            .p(px(dimension::SEARCH_FIELD_INSET))
            .modern_type(typography::SEARCH_FIELD)
            .text_color(color(ColorRole::Body))
            .bg(color(ColorRole::Inset))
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
            .min_h(px(dimension::VALUE_FIELD_HEIGHT))
            .px(px(dimension::VALUE_FIELD_INSET_X))
            .py(px(dimension::VALUE_FIELD_INSET_Y))
            .modern_type(typography::VALUE_FIELD)
            .text_color(color(ColorRole::Body))
            .bg(color(ColorRole::Inset))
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
            .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
            .overflow_hidden()
    }

    /// Completion previews and notifications use the same elevated material as menus.
    fn modern_overlay_card(self) -> Self {
        self.min_w(px(0.0)).modern_popover()
    }

    /// Unified popup menu surface: overlay fill, floating shadow, card corner,
    /// compact padding and elevation shadow.
    fn modern_menu_card(self) -> Self {
        let vibrant = vibrancy_active();
        self.min_w(px(0.0))
            .modern_popover()
            .style_when(
                move || nsh_core::prelude::os() == nsh_core::platform::Os::MacOs && vibrant(),
                |s| s.bg(glass_overlay_color(GlassOverlayToken::Fallback)),
            )
            .p(px(dimension::COMPOSER_POPUP_INSET))
    }

    /// A floating surface; uses Liquid Glass when vibrancy is active and crisp
    /// opaque popover fill in Solid / Reduce Transparency mode.
    fn modern_popover(self) -> Self {
        let vibrant = vibrancy_active();
        let vibrant_shadow = vibrant.clone();
        self.bg(glass_menu_fill_or_solid())
            .text_color(color(ColorRole::Text))
            .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
            .border_curve(BorderCurve::Continuous)
            .shadow(popover_shadows())
            .style_when(dark, |s| s.shadow(popover_shadows_for(true)))
            .style_when(vibrant, |s| {
                s.glass_effect(nsh_core::GlassEffect::Regular)
                    .glass_tint_color(glass_overlay_tint(GlassOverlayToken::MenuTint))
                    .backdrop_blur(px(24.0))
                    .shadow(glass_popover_shadows())
            })
            .style_when(
                move || vibrant_shadow() && dark(),
                |s| s.shadow(glass_popover_shadows_for(true)),
            )
    }
    /// An inset surface inside a pane (code, tool payloads, fields).
    fn modern_inset(self) -> Self {
        self.min_w(px(0.0))
            .bg(color(ColorRole::Inset))
            .adaptive_rounded(shape::INPUT, shape::MOBILE_CARD)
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

impl Pressable for ButtonElement {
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
pub fn glass_icon(name: &str) -> ButtonElement {
    press_feedback(
        glass_control(neutral(surface::GLASS_FILL))
            .size(px(dimension::TITLEBAR_ACTION))
            .child(icon(name)),
        motion::ICON_PRESS_SCALE,
    )
}

/// Quiet icon-only footer command. The caller supplies the tooltip,
/// accessibility name, state and press target.
pub fn sidebar_footer_button(name: &str) -> ButtonElement {
    press_feedback(
        quiet_button()
            .size(px(dimension::SIDEBAR_FOOTER_BUTTON))
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
            .style_when(is_touch_layout, |s| s.size(|| px(mobile_touch_target())))
            .hover(|s| {
                s.bg(neutral(GHOST_HOVER))
                    .text_color(color(ColorRole::Text))
            })
            .selected_style(|s| s.bg(raised_surface()).text_color(color(ColorRole::Text)))
            .focus_visible(|s| s.bg(focus_surface()).text_color(color(ColorRole::Text)))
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
pub fn mobile_close_button(test_id: &'static str) -> ButtonElement {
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
                s.bg(focus_surface())
                    .text_color(color(ColorRole::IconActive))
            })
            .child(
                view()
                    .flex_none()
                    .size(px(dimension::MOBILE_CLOSE_CIRCLE))
                    .rounded_full()
                    .bg(wash_surface())
                    .items_center()
                    .justify_center()
                    .text_color(color(ColorRole::Icon))
                    .hover(|s| {
                        s.bg(raised_surface())
                            .text_color(color(ColorRole::IconActive))
                    })
                    .child(
                        icon("close")
                            .size(px(dimension::MOBILE_ICON_MD))
                            .accessibility_elements_hidden(true),
                    ),
            ),
        motion::ICON_PRESS_SCALE,
    )
}

fn glass_control(fill: AdaptiveColor) -> ButtonElement {
    quiet_button()
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
        .bg(fill)
        .hover(|s| {
            s.bg(neutral(surface::ACTION_HOVER))
                .text_color(color(ColorRole::Text))
        })
        .active(|s| s.bg(neutral(surface::GLASS_ACTIVE)))
        .selected_style(|s| {
            s.bg(neutral(surface::GLASS_ACTIVE))
                .text_color(color(ColorRole::Text))
        })
        .focus_visible(|s| s.bg(focus_surface()).text_color(color(ColorRole::Text)))
}

/// The standard quiet command with button semantics and visible keyboard focus.
pub fn action_button() -> ButtonElement {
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
        .style_when(is_touch_layout, |s| s.size(px(dimension::MOBILE_ICON_XS)))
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

/// Shared select popup and option treatment; callers own the trigger and field geometry.
pub fn menu_select(popup_width: f32) -> SelectElement {
    crate::occlusion::animated_select()
        .align(Align::End)
        .placement(Placement::Bottom)
        .cover(Some(false))
        .offset(px(6.0))
        .backdrop_style(|s| s.bg(modal_scrim()))
        .popup_style(move |s| {
            let vibrant = vibrancy_active();
            let solid = {
                let vibrant = vibrant.clone();
                move || !vibrant()
            };
            if is_sheet_menu() {
                return s
                    .w_full()
                    .min_w(px(0.0))
                    .bg(glass_dialog_fill_or_solid())
                    .text_color(color(ColorRole::Text))
                    .shadow(popover_shadows_for(dark()))
                    .rounded_t(px(shape::MOBILE_SHEET))
                    .rounded_b(px(0.0))
                    .border_curve(mobile_border_curve())
                    .pt(px(space::MOBILE_SECTION_GAP))
                    .px(px(space::MOBILE_PAGE_X))
                    .pb_safe_area_plus(px(space::LG))
                    .gap(px(space::MOBILE_LIST_GAP))
                    .style_when(vibrant, |s| {
                        s.glass_effect(nsh_core::GlassEffect::Regular)
                            .glass_tint_color(glass_overlay_tint(GlassOverlayToken::DialogTint))
                            .backdrop_blur(px(24.0))
                            .shadow(glass_popover_shadows_for(dark()))
                    });
            }
            s.modern_menu_card()
                .rounded(px(14.0))
                .border_curve(BorderCurve::Continuous)
                .border(px(0.0))
                .style_when(
                    move || nsh_core::prelude::os() == nsh_core::platform::Os::MacOs && vibrant(),
                    |s| s.border(px(0.5)).border_color(glass_edge_border()),
                )
                .style_when(solid, |s| {
                    s.border(px(0.5)).border_color(surface_border())
                })
                .w(px(popup_width))
                .max_w(percentage(0.9))
                .p(px(6.0))
                .gap(px(4.0))
        })
        .list_style(move |s| {
            if is_sheet_menu() {
                return s.gap(px(space::MOBILE_LIST_GAP)).max_h(move || {
                    px((crate::viewport::size().height.0 * 0.55).clamp(240.0, 440.0))
                });
            }
            s.gap(px(2.0)).max_h(px(260.0))
        })
        .search_style(move |s| {
            let base = s
                .min_w(px(0.0))
                .min_h(px(30.0))
                .px(px(10.0))
                .py(px(5.0))
                .mb(px(2.0))
                .rounded(px(8.0))
                .border(px(0.5))
                .border_color(line_border())
                .bg(wash_surface())
                .modern_type(typography::PICKER_SEARCH)
                .text_color(color(ColorRole::Body));
            if is_sheet_menu() {
                return base
                    .min_h(|| px(mobile_touch_target()))
                    .px(px(space::MD))
                    .py(px(space::SM))
                    .mb(px(space::XS))
                    .rounded(px(shape::MOBILE_INPUT))
                    .border(px(0.5))
                    .border_color(line_border())
                    .bg(color(ColorRole::Inset))
                    .border_curve(mobile_border_curve())
                    .modern_type(typography::MOBILE_UI);
            }
            base
        })
        .search_class(
            "outline-none placeholder:text-muted-foreground transition-colors duration-[110ms] ease-out motion-reduce:transition-none focus:!border-border/80 focus:!bg-inset",
        )
        .item_style(move |s| {
            let base = s
                .px(px(10.0))
                .py(px(6.5))
                .rounded(px(8.0))
                .modern_type(typography::PICKER_OPTION)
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
            "group transition-colors duration-[110ms] ease-out motion-reduce:transition-none hover:bg-glass-fill-hover focus:bg-glass-fill-hover selected:bg-selected-row selected:!text-foreground selected:font-medium",
        )
        .render_group(|_group: &nsh_base::SelectGroup| {
            view()
                .w_full()
                .py(px(4.0))
                .px(px(6.0))
                .child(view().w_full().h(px(1.0)).bg(line_border()))
        })
        .render_item(|entry: &SelectEntry| {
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
                            adaptive_icon("check", dimension::MENU_ICON, dimension::MOBILE_ICON_SM)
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
pub fn icon_action(name: &str) -> ButtonElement {
    icon_action_size(name, dimension::ICON)
}

/// Secondary reading/queue commands: smaller ink, unchanged keyboard/press
/// recipe. Features may bound the target, never shrink it to the glyph alone.
pub fn icon_action_with_hint(name: &str, hint: impl Fn() -> String + 'static) -> ButtonElement {
    icon_action_base().child(
        view()
            .tooltip(TooltipContent(text(hint).modern_secondary().into_element()))
            .child(icon(name).size(px(dimension::ICON))),
    )
}

/// Compact toolbar command with a root-overlay hint on the entire target.
pub fn toolbar_icon_action(
    name: &str,
    icon_size: f32,
    hint: impl Fn() -> String + Clone + 'static,
) -> ButtonElement {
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
        .hover(|style| {
            style
                .bg(wash_surface())
                .text_color(color(ColorRole::IconActive))
        })
        .selected_style(|style| {
            style
                .bg(selection_surface())
                .text_color(color(ColorRole::IconActive))
        })
        .child(
            view()
                .w_full()
                .h_full()
                .flex_row()
                .items_center()
                .justify_center()
                .tooltip(TooltipWithDelay(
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
        .h(px(dimension::DENSE_CONTROL_HEIGHT))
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
fn icon_action_base() -> ButtonElement {
    nsh_base::button()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(dimension::CONTROL_HEIGHT))
        .h(px(dimension::CONTROL_HEIGHT))
        .rounded(px(shape::CONTROL))
        .text_color(color(ColorRole::Icon))
        .hover(|style| {
            style
                .bg(hover_surface())
                .text_color(color(ColorRole::IconActive))
        })
        .active(|style| style.bg(raised_surface()))
        .selected_style(|style| {
            style
                .bg(raised_surface())
                .text_color(color(ColorRole::IconActive))
        })
        .disabled_style(|style| style.opacity(disabled_opacity()))
}

fn icon_action_size(name: &str, icon_size: f32) -> ButtonElement {
    icon_action_base().child(icon(name).w(px(icon_size)).h(px(icon_size)))
}

/// Shared copy icon button that briefly morphs to a green checkmark after a
/// confirmed copy, then transitions back to the copy icon.
pub fn copy_action_button(compact: bool, on_copy: impl Fn() -> bool + 'static) -> ButtonElement {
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
                .rounded(px(shape::MOBILE_CONTROL))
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
) -> ButtonElement {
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

pub fn copy_feedback_button(
    base: ButtonElement,
    icon_size: f32,
    mobile_icon_size: f32,
    hint: Option<Box<dyn Fn() -> String>>,
    on_copy: impl Fn() -> bool + 'static,
) -> ButtonElement {
    copy_feedback_adaptive(base, icon_size, mobile_icon_size, hint, on_copy)
}

fn copy_feedback(
    base: ButtonElement,
    icon_size: f32,
    hint: Option<Box<dyn Fn() -> String>>,
    on_copy: impl Fn() -> bool + 'static,
) -> ButtonElement {
    copy_feedback_adaptive(base, icon_size, icon_size, hint, on_copy)
}

fn copy_feedback_adaptive(
    base: ButtonElement,
    icon_size: f32,
    mobile_icon_size: f32,
    hint: Option<Box<dyn Fn() -> String>>,
    on_copy: impl Fn() -> bool + 'static,
) -> ButtonElement {
    let copied = signal(false);
    let reset_task: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> =
        Rc::new(RefCell::new(None));
    let cleanup_task = Rc::clone(&reset_task);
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
            .tooltip(TooltipWithDelay(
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
                    nsh_core::element::timer(Duration::from_millis(1400)).await;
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
pub fn picker_option() -> MenuItemElement {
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
pub fn selectable_card() -> ButtonElement {
    press_feedback(
        nsh_base::button()
            .flex_col()
            .flex_1()
            .min_w(px(dimension::CONTROL_HEIGHT * 3.0))
            .px(px(dimension::SELECTABLE_CARD_INSET_X))
            .py(px(dimension::SELECTABLE_CARD_INSET_Y))
            .gap(px(space::SM))
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_CARD)
            .text_color(color(ColorRole::Muted))
            .modern_type(typography::UI)
            .hover(|s| s.bg(hover_surface()))
            .active(|s| s.bg(raised_surface()))
            .selected_style(|s| {
                s.bg(selection_surface())
                    .text_color(color(ColorRole::Accent))
            })
            .disabled_style(|s| s.opacity(disabled_opacity())),
        motion::ROW_PRESS_SCALE,
    )
}

/// A quiet labelled command with a leading icon and state-complete feedback.
pub fn label_action(name: &str) -> ButtonElement {
    label_action_style(typography::UI, dimension::CONTROL_HEIGHT, space::SM).child(icon(name))
}

fn label_action_style(role: TypeRole, height: f32, gap: f32) -> ButtonElement {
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
pub fn quiet_button() -> ButtonElement {
    press_feedback(
        nsh_base::button()
            .flex_row()
            .items_center()
            .justify_center()
            .flex_none()
            .rounded(px(shape::CONTROL))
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
pub fn tab() -> ButtonElement {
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
pub fn tab_close() -> ButtonElement {
    press_feedback(
        quiet_button()
            .w(px(dimension::TAB_CLOSE_TARGET))
            .h(px(dimension::TAB_CLOSE_TARGET))
            .rounded(px(shape::TAB_CLOSE))
            .opacity(TAB_CLOSE_OPACITY)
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
pub fn segmented_option(icon: &str) -> ButtonElement {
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

pub fn status_role(kind: StatusLight) -> ColorRole {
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

/// A collapsible leading slot that reserves zero width when hidden and glides
/// neighboring icons and labels smoothly when its content appears or leaves.
pub fn animated_leading_slot(
    visible: Memo<bool>,
    slot_width: f32,
    slot_height: f32,
    margin_before: f32,
    margin_after: f32,
    content: impl IntoElement,
) -> View {
    let slot_ref = element_ref();
    let prev = Cell::new(None::<bool>);
    effect(move || {
        let next = visible.get();
        if let Some(old) = prev.replace(Some(next))
            && old != next
            && animations_active()
        {
            slot_ref.animate_layout(if next {
                nsh_core::LayoutTransition::new(
                    nsh_core::LayoutCurve::Bezier([0.22, 1.0, 0.36, 1.0]),
                    motion::FAST_MS,
                )
            } else {
                nsh_core::LayoutTransition::new(nsh_core::LayoutCurve::EaseOut, motion::FEEDBACK_MS)
            });
        }
    });
    view()
        .element_ref(&slot_ref)
        .flex_none()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .w(move || px(if visible.get() { slot_width } else { 0.0 }))
        .h(px(slot_height))
        .ml(move || px(if visible.get() { margin_before } else { 0.0 }))
        .mr(move || px(if visible.get() { margin_after } else { 0.0 }))
        .opacity(move || if visible.get() { 1.0_f32 } else { 0.0_f32 })
        .scale(move || {
            if visible.get() || reduce_motion() {
                1.0_f32
            } else {
                0.45_f32
            }
        })
        .translate_x(move || {
            px(if visible.get() || reduce_motion() {
                0.0_f32
            } else {
                -3.0_f32
            })
        })
        .style_when(
            || !reduce_motion(),
            |s| {
                s.transition()
                    .duration(move || {
                        if visible.get() {
                            motion::FAST_MS
                        } else {
                            motion::FEEDBACK_MS
                        }
                    })
                    .ease_bezier(0.22, 1.0, 0.36, 1.0)
            },
        )
        .child(content)
}

/// Animated status dot that occupies zero width while `Normal`, retains its
/// last active color while collapsing, and glides adjacent content smoothly.
pub fn animated_status_light(
    status: Memo<StatusLight>,
    slot_width: f32,
    margin_after: f32,
) -> View {
    let visible = computed(move || status.get() != StatusLight::Normal);
    let last = Cell::new(StatusLight::Running);
    let retained_status = computed(move || {
        let current = status.get();
        if current != StatusLight::Normal {
            last.set(current);
        }
        last.get()
    });
    let dot = view()
        .flex_none()
        .w(px(dimension::STATUS_DOT))
        .h(px(dimension::STATUS_DOT))
        .rounded_full()
        .accessibility_elements_hidden(true)
        .bg(move || color(status_role(retained_status.get())))
        .style_when(
            || !reduce_motion(),
            |s| {
                s.transition_colors()
                    .duration(motion::FEEDBACK_MS)
                    .ease_out()
            },
        )
        .style_when(
            move || status.get() == StatusLight::Running && animations_active(),
            |style| style.animate_pulse(),
        );
    animated_leading_slot(visible, slot_width, dimension::ICON, 0.0, margin_after, dot)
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
            || !reduce_motion(),
            |s| {
                s.transition_colors()
                    .duration(motion::FEEDBACK_MS)
                    .ease_out()
            },
        )
        .style_when(
            move || status.get() == StatusLight::Running && animations_active(),
            |style| style.animate_pulse(),
        )
}

pub fn round_action_target() -> ButtonElement {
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
                    .brightness(SEND_PRESSED_BRIGHTNESS)
            })
            .focus_visible(|s| s.bg(focus_surface()).text_color(color(ColorRole::Text))),
        motion::ICON_PRESS_SCALE,
    )
}

pub fn round_action_cap() -> nsh_core::element::View {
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

/// Localized sidebar section copy, not a new hard-coded product string.
pub fn sidebar_heading_text(text: impl Into<SharedString>) -> impl IntoElement {
    self::text(text.into())
        .modern_type(typography::SIDEBAR_HEADING)
        .font_weight(weight::MEDIUM)
        .text_color(color(ColorRole::SidebarGroup))
}

pub fn ghost_icon(name: &str) -> ButtonElement {
    press_feedback(
        quiet_button()
            .size(px(dimension::COMPOSER_ACTION))
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
            .hover(|s| {
                s.bg(neutral(GHOST_HOVER))
                    .text_color(color(ColorRole::Text))
            })
            .selected_style(|s| s.bg(raised_surface()).text_color(color(ColorRole::Text)))
            .focus_visible(|s| s.bg(focus_surface()).text_color(color(ColorRole::Text)))
            .child(icon(name)),
        motion::ICON_PRESS_SCALE,
    )
}

pub fn round_icon_button_with(content: impl IntoElement) -> ButtonElement {
    round_action_target()
        .disabled_style(|s| s.bg(AdaptiveColor::TRANSPARENT).opacity(disabled_opacity()))
        .child(
            round_action_cap()
                .bg(neutral(surface::COMPOSER_ACTION_FILL))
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
pub fn elevated_round_icon_button(icon_name: &str) -> ButtonElement {
    round_action_target()
        .disabled_style(|s| s.bg(AdaptiveColor::TRANSPARENT).opacity(disabled_opacity()))
        .child(
            round_action_cap()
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

pub fn equal_segment(icon: &str) -> ButtonElement {
    segmented_option(icon)
        .flex_1()
        .min_w(px(0.0))
        .justify_center()
}

/// Equal-width segment whose selection surface is painted by a shared moving indicator.
pub fn sliding_segment(icon: &str) -> ButtonElement {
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
    (dimension::VIEWPORT_BOUNDING_FLOOR..=COMPACT).contains(&w)
}

pub fn is_touch_layout() -> bool {
    if let Some(surface) = use_context::<MobileSurface>() {
        return surface.0.get() || is_touch_device();
    }
    let w = window().width.0;
    (dimension::VIEWPORT_BOUNDING_FLOOR..=COMPACT).contains(&w)
}

/// Whether NSH presents `Menu` as a bottom sheet on the current surface.
pub fn is_sheet_menu() -> bool {
    idiom() == nsh_core::platform::Idiom::Phone
        || (idiom() == nsh_core::platform::Idiom::Pad
            && horizontal_size_class() == nsh_core::platform::SizeClass::Compact)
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
        .child(
            self::text(text.into())
                .modern_type(typography::KEYBOARD_HINT)
                .font_family(typography::KEYBOARD_FAMILY)
                .text_color(color(ColorRole::Quiet)),
        )
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod theme_css_tests {
    use morino_domain::settings::appearance::ThemePreset;

    use super::theme_css_vars;

    #[test]
    fn theme_css_vars_cover_every_semantic_token_with_real_alpha_and_presets() {
        let original = theme_css_vars(Some(ThemePreset::Original));
        assert!(original.iter().any(|(name, _, _)| *name == "shell"));
        assert!(original.iter().any(|(name, _, _)| *name == "control-thumb"));
        assert!(
            original
                .iter()
                .any(|(name, light, _)| *name == "border" && light.len() == 9)
        );
        let blue = theme_css_vars(Some(ThemePreset::Blue));
        assert_ne!(original, blue);
        let original_text_sel = original
            .iter()
            .find(|(name, _, _)| *name == "text-selection")
            .expect("text-selection token");
        let original_sel = original
            .iter()
            .find(|(name, _, _)| *name == "selection")
            .expect("selection token");
        assert_eq!(original_text_sel.1, "#2f7cf62e");
        assert_eq!(original_text_sel.2, "#5ea2ff42");
        assert_eq!(original_sel.1, original_text_sel.1);
        assert_eq!(original_sel.2, original_text_sel.2);
        let blue_text_sel = blue
            .iter()
            .find(|(name, _, _)| *name == "text-selection")
            .expect("blue text-selection token");
        assert_ne!(original_text_sel, blue_text_sel);
    }
}
