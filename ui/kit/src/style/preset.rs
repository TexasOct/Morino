//! Window-scoped accent projection. Preference authority stays with Settings;
//! bindings retain their native nodes when the selected palette changes.
use std::rc::Rc;

use morino_domain::settings::appearance::{ThemeIntensity, ThemePreset};
use nsh_core::{
    element::{IntoReactive, Reactive},
    prelude::*,
};

use crate::design::{ColorPair, ColorRole};

#[derive(Clone, Copy)]
struct AccentPreset {
    preset: Memo<ThemePreset>,
    intensity: Memo<ThemeIntensity>,
}

/// Install the effective preference for this owner and its descendants, and
/// keep framework token controls on the same palette as explicit role colors.
/// Call once at the shell root, before constructing any styled descendants.
pub fn install_preset(preset: Memo<ThemePreset>) {
    install_preset_with_intensity(preset, computed(|| ThemeIntensity::default()));
}

/// Install both the theme preset and tint intensity level for this owner and its descendants.
pub fn install_preset_with_intensity(preset: Memo<ThemePreset>, intensity: Memo<ThemeIntensity>) {
    provide_context(AccentPreset { preset, intensity });
    effect(move || {
        nsh_core::element::set_tokens(super::tokens_for_preset_with_intensity(
            Some(preset.get()),
            intensity.get(),
        ))
    });
}

/// A semantic color binding, resolved against the nearest shell's preset.
/// Direct setters and closures both subscribe without remounting their owners.
#[derive(Clone, Copy, Debug)]
pub struct RoleColor {
    role: ColorRole,
    opacity: f32,
}

impl RoleColor {
    pub(super) fn new(role: ColorRole) -> Self {
        Self { role, opacity: 1.0 }
    }

    pub fn opacity(mut self, factor: f32) -> Self {
        self.opacity *= factor;
        self
    }

    fn resolve(self, preset: Option<ThemePreset>, intensity: ThemeIntensity) -> AdaptiveColor {
        adaptive_with_intensity(self.role, preset, intensity, self.opacity)
    }
}

#[cfg(test)]
pub(super) fn adaptive(
    role: ColorRole,
    preset: Option<ThemePreset>,
    opacity: f32,
) -> AdaptiveColor {
    adaptive_with_intensity(role, preset, ThemeIntensity::default(), opacity)
}

pub(super) fn adaptive_with_intensity(
    role: ColorRole,
    preset: Option<ThemePreset>,
    intensity: ThemeIntensity,
    opacity: f32,
) -> AdaptiveColor {
    let pair = pair_with_intensity(role, preset, intensity);
    let [light, dark] = crate::design::opacity(role);
    AdaptiveColor::new(
        nsh_core::color::rgb(pair.light)
            .to_hsla()
            .alpha(light * opacity),
        nsh_core::color::rgb(pair.dark)
            .to_hsla()
            .alpha(dark * opacity),
    )
}

impl IntoReactive<AdaptiveColor> for RoleColor {
    fn into_reactive(self) -> Reactive<AdaptiveColor> {
        match use_context::<AccentPreset>() {
            Some(ctx) => Reactive::Bound(Rc::new(move || {
                self.resolve(Some(ctx.preset.get()), ctx.intensity.get())
            })),
            None => Reactive::Static(self.resolve(None, ThemeIntensity::default())),
        }
    }
}

// NSH's closure blanket implementation converts the returned value during
// tracked evaluation on the engine; this is a snapshot only outside a binding.
impl From<RoleColor> for AdaptiveColor {
    fn from(color: RoleColor) -> Self {
        let ctx = use_context::<AccentPreset>();
        color.resolve(
            ctx.map(|c| c.preset.get()),
            ctx.map_or_else(ThemeIntensity::default, |c| c.intensity.get()),
        )
    }
}

pub(super) fn resolve_hex_rgba(role: ColorRole, alpha: f32) -> String {
    let ctx = use_context::<AccentPreset>();
    let pair = pair_with_intensity(
        role,
        ctx.map(|c| c.preset.get()),
        ctx.map_or_else(ThemeIntensity::default, |c| c.intensity.get()),
    );
    let rgb = if dark() { pair.dark } else { pair.light };
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    let opacity = crate::design::opacity(role)[usize::from(dark())];
    let a = (alpha.clamp(0.0, 1.0) * opacity * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
}

pub(super) fn current_preset() -> Option<ThemePreset> {
    use_context::<AccentPreset>().map(|ctx| ctx.preset.get())
}

pub(super) fn current_intensity() -> ThemeIntensity {
    use_context::<AccentPreset>().map_or_else(ThemeIntensity::default, |ctx| ctx.intensity.get())
}

pub(super) fn accent_memos() -> Option<(Memo<ThemePreset>, Memo<ThemeIntensity>)> {
    use_context::<AccentPreset>().map(|ctx| (ctx.preset, ctx.intensity))
}

pub(crate) fn current_pair(role: ColorRole) -> ColorPair {
    pair_with_intensity(role, current_preset(), current_intensity())
}

#[cfg(test)]
pub(super) fn pair(role: ColorRole, preset: Option<ThemePreset>) -> ColorPair {
    pair_with_intensity(role, preset, ThemeIntensity::default())
}

pub(super) fn pair_with_intensity(
    role: ColorRole,
    preset: Option<ThemePreset>,
    intensity: ThemeIntensity,
) -> ColorPair {
    let fallback = crate::design::color(role);
    let Some(preset) = preset else {
        return fallback;
    };
    let surfaces = crate::design::surface_palette_with_intensity(Some(preset), intensity);
    match role {
        ColorRole::Shell => return surfaces.shell,
        ColorRole::Pane => return surfaces.pane,
        ColorRole::Chrome | ColorRole::Overlay => return surfaces.chrome,
        ColorRole::Inset => return surfaces.inset,
        ColorRole::Hover => return surfaces.hover,
        ColorRole::Raised => return surfaces.raised,
        ColorRole::SelectedRow => return surfaces.selected_row,
        ColorRole::WindowEdge => return surfaces.window_edge,
        ColorRole::UserMessage => return surfaces.user_message,
        ColorRole::Border
        | ColorRole::SoftBorder
        | ColorRole::InputBorder
        | ColorRole::UserMessageBorder => return surfaces.ink,
        ColorRole::Composer => return surfaces.input_active,
        ColorRole::ComposerBorder => return surfaces.composer_border,
        _ => {}
    }
    let palette = crate::design::preset_palette(preset);
    let (light, dark) = match role {
        ColorRole::Accent | ColorRole::SelectionBorder | ColorRole::Focus => {
            (palette.light[0], palette.dark[0])
        }
        ColorRole::Link => (palette.light[0], palette.dark[0]),
        ColorRole::AccentHover => (palette.light[1], palette.dark[1]),
        ColorRole::OnAccent => {
            return ColorPair {
                light: fallback.light,
                dark: rgb(palette.dark[3]),
            };
        }
        ColorRole::Selection => (palette.light[3], palette.dark[4]),
        ColorRole::TextSelection => {
            return if preset == ThemePreset::Original {
                ColorPair {
                    light: 0x2f7cf6,
                    dark: 0x5ea2ff,
                }
            } else {
                ColorPair {
                    light: rgb(palette.light[0]),
                    dark: rgb(palette.dark[0]),
                }
            };
        }
        _ => return fallback,
    };
    ColorPair {
        light: rgb(light),
        dark: rgb(dark),
    }
}

fn rgb(hex: &str) -> u32 {
    u32::from_str_radix(&hex[1..], 16).expect("embedded preset colors are six-digit RGB")
}
