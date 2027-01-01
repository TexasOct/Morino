//! App surfaces share the window's effective material mode, not its preference.

use morino_domain::settings::{
    appearance::{ThemeIntensity, ThemePreset},
    material::MaterialIntensity,
};
use nsh_core::{element::AdaptiveColor, prelude::*};

use crate::design::{
    surface::{FLOAT_SHADOW, POPOVER_SHADOW, SCRIM_DARK, SHADE_SHADOW},
    surfaces::{Paint, SurfaceMode, SurfaceRole, palette, palette_for_with_intensity},
};

pub fn canvas_opacity(mode: SurfaceMode, dark: bool) -> f32 {
    palette(mode, SurfaceRole::Canvas, 0.0).fill[usize::from(dark)].alpha
}

pub fn canvas_shadows() -> [nsh_core::element::BoxShadow; 2] {
    canvas_shadows_for(false)
}

pub fn canvas_shadows_for(dark: bool) -> [nsh_core::element::BoxShadow; 2] {
    canvas_shadows_for_preset(None, ThemeIntensity::default(), dark)
}

/// Resolves the theme-mixed 2-layer outer shadow for floating content containers
/// (`PaneCard`, `RightDrawer`, `MainPage`, empty canvas).
///
/// Light mode blends the active preset's deep chromatic `ink` with the neutral
/// shadow anchor; dark mode blends `SCRIM_DARK` with the preset's dark `shell`
/// so shadows inherit the ambient theme hue instead of looking muddy or flat.
pub fn canvas_shadows_for_preset(
    preset: Option<ThemePreset>,
    intensity: ThemeIntensity,
    dark: bool,
) -> [nsh_core::element::BoxShadow; 2] {
    use nsh_core::element::BoxShadow;
    let surfaces = crate::design::surface_palette_with_intensity(preset, intensity);
    if dark {
        let ambient_rgb = mix_rgb(SCRIM_DARK, surfaces.shell.dark, 0.28);
        let contact_rgb = mix_rgb(SCRIM_DARK, surfaces.shell.dark, 0.16);
        [
            BoxShadow {
                offset_y: px(4.0),
                blur: px(18.0),
                color: hsla(Paint {
                    rgb: ambient_rgb,
                    alpha: 0.56,
                })
                .into(),
                ..BoxShadow::default()
            },
            BoxShadow {
                offset_y: px(1.0),
                blur: px(4.0),
                spread: px(0.5),
                color: hsla(Paint {
                    rgb: contact_rgb,
                    alpha: 0.44,
                })
                .into(),
                ..BoxShadow::default()
            },
        ]
    } else {
        let ambient_rgb = mix_rgb(surfaces.ink.light, SHADE_SHADOW, 0.22);
        let contact_rgb = mix_rgb(surfaces.ink.light, SHADE_SHADOW, 0.35);
        [
            BoxShadow {
                offset_y: px(4.0),
                blur: px(16.0),
                color: hsla(Paint {
                    rgb: ambient_rgb,
                    alpha: 0.16,
                })
                .into(),
                ..BoxShadow::default()
            },
            BoxShadow {
                offset_y: px(1.0),
                blur: px(3.5),
                spread: px(0.5),
                color: hsla(Paint {
                    rgb: contact_rgb,
                    alpha: 0.14,
                })
                .into(),
                ..BoxShadow::default()
            },
        ]
    }
}

/// Reactive closure returning the current theme-mixed outer shadows for
/// `SurfaceRole::Canvas` containers, tracking preset, intensity, and dark mode.
pub fn canvas_shadows_reactive() -> impl Fn() -> [nsh_core::element::BoxShadow; 2] + 'static {
    let accent = super::preset::accent_memos();
    move || {
        let (preset, intensity) = match accent {
            Some((preset, intensity)) => (Some(preset.get()), intensity.get()),
            None => (None, ThemeIntensity::default()),
        };
        canvas_shadows_for_preset(preset, intensity, dark())
    }
}

pub fn popover_shadows() -> [nsh_core::element::BoxShadow; 2] {
    popover_shadows_for(false)
}

pub fn popover_shadows_for(dark: bool) -> [nsh_core::element::BoxShadow; 2] {
    let (rgb, stops) = if dark {
        (SCRIM_DARK, [(14.0, 40.0, 0.56), (2.0, 6.0, 0.32)])
    } else {
        (POPOVER_SHADOW, [(9.0, 32.0, 0.20), (1.0, 4.0, 0.11)])
    };
    stops.map(|(y, blur, alpha)| nsh_core::element::BoxShadow {
        offset_y: px(y),
        blur: px(blur),
        color: hsla(Paint { rgb, alpha }).into(),
        ..Default::default()
    })
}

pub fn composer_shadows() -> [nsh_core::element::BoxShadow; 2] {
    composer_shadows_for(false)
}

pub fn composer_shadows_for(dark: bool) -> [nsh_core::element::BoxShadow; 2] {
    use nsh_core::element::BoxShadow;
    if dark {
        [
            BoxShadow {
                offset_y: px(14.0),
                blur: px(32.0),
                spread: px(-6.0),
                color: hsla(Paint {
                    rgb: SCRIM_DARK,
                    alpha: 0.55,
                })
                .into(),
                ..BoxShadow::default()
            },
            BoxShadow {
                offset_y: px(1.0),
                blur: px(4.0),
                color: hsla(Paint {
                    rgb: SCRIM_DARK,
                    alpha: 0.36,
                })
                .into(),
                ..BoxShadow::default()
            },
        ]
    } else {
        [
            BoxShadow {
                offset_y: px(12.0),
                blur: px(28.0),
                spread: px(-6.0),
                color: hsla(Paint {
                    rgb: FLOAT_SHADOW,
                    alpha: 0.17,
                })
                .into(),
                ..BoxShadow::default()
            },
            BoxShadow {
                offset_y: px(1.0),
                blur: px(4.0),
                color: hsla(Paint {
                    rgb: SHADE_SHADOW,
                    alpha: 0.08,
                })
                .into(),
                ..BoxShadow::default()
            },
        ]
    }
}

pub fn selected_row_shadows() -> [nsh_core::element::BoxShadow; 1] {
    selected_row_shadows_for(false)
}

pub fn selected_row_shadows_for(dark: bool) -> [nsh_core::element::BoxShadow; 1] {
    let (rgb, alpha) = if dark {
        (SCRIM_DARK, 0.38)
    } else {
        (SHADE_SHADOW, 0.14)
    };
    [nsh_core::element::BoxShadow {
        offset_y: px(1.0),
        blur: px(4.0),
        color: hsla(Paint { rgb, alpha }).into(),
        ..Default::default()
    }]
}

/// Inner top-edge specular sheen for Dia/Apple translucent glass pill controls.
pub fn glass_pill_shadows() -> [nsh_core::element::BoxShadow; 1] {
    glass_pill_shadows_for(false)
}

/// Appearance-aware inner top-edge specular sheen for glass pill controls.
pub fn glass_pill_shadows_for(dark: bool) -> [nsh_core::element::BoxShadow; 1] {
    let alpha = if dark { 0.095 } else { 0.88 };
    [nsh_core::element::BoxShadow {
        offset_y: px(1.0),
        blur: px(0.0),
        inset: true,
        color: hsla(Paint {
            rgb: 0xffffff,
            alpha,
        })
        .into(),
        ..Default::default()
    }]
}

/// Grounding drop shadow plus inner top specular sheen for lifted active pills.
pub fn glass_lifted_shadows() -> [nsh_core::element::BoxShadow; 2] {
    glass_lifted_shadows_for(false)
}

/// Appearance-aware grounding drop shadow plus inner top specular sheen.
pub fn glass_lifted_shadows_for(dark: bool) -> [nsh_core::element::BoxShadow; 2] {
    use nsh_core::element::BoxShadow;
    let (drop_rgb, drop_alpha, spec_alpha) = if dark {
        (SCRIM_DARK, 0.30, 0.10)
    } else {
        (SHADE_SHADOW, 0.09, 0.90)
    };
    [
        BoxShadow {
            offset_y: px(1.0),
            blur: px(3.0),
            color: hsla(Paint {
                rgb: drop_rgb,
                alpha: drop_alpha,
            })
            .into(),
            ..Default::default()
        },
        BoxShadow {
            offset_y: px(1.0),
            blur: px(0.0),
            inset: true,
            color: hsla(Paint {
                rgb: 0xffffff,
                alpha: spec_alpha,
            })
            .into(),
            ..Default::default()
        },
    ]
}

pub fn drag_ghost_shadows() -> [nsh_core::element::BoxShadow; 1] {
    drag_ghost_shadows_for(false)
}

pub fn drag_ghost_shadows_for(dark: bool) -> [nsh_core::element::BoxShadow; 1] {
    use nsh_core::element::BoxShadow;

    use crate::design::surface::{
        DRAG_SHADOW_DARK, DRAG_SHADOW_DARK_ALPHA, DRAG_SHADOW_LIGHT, DRAG_SHADOW_LIGHT_ALPHA,
    };
    let (rgb, alpha, blur, y) = if dark {
        (DRAG_SHADOW_DARK, DRAG_SHADOW_DARK_ALPHA, 68.0, 24.0)
    } else {
        (DRAG_SHADOW_LIGHT, DRAG_SHADOW_LIGHT_ALPHA, 58.0, 22.0)
    };
    [BoxShadow {
        offset_y: px(y),
        blur: px(blur),
        color: hsla(Paint { rgb, alpha }).into(),
        ..Default::default()
    }]
}

#[derive(Clone)]
struct ShellMaterial {
    mode: Memo<SurfaceMode>,
    intensity: Memo<MaterialIntensity>,
}

pub fn install_surface_mode(mode: Memo<SurfaceMode>, intensity: Memo<MaterialIntensity>) {
    provide_context(ShellMaterial { mode, intensity });
}

#[derive(Clone, Copy)]
struct CanvasOpacity(Memo<f32>);

pub fn install_canvas_opacity(opacity: Memo<f32>) {
    provide_context(CanvasOpacity(opacity));
}

pub fn current_canvas_opacity() -> Option<Memo<f32>> {
    use_context::<CanvasOpacity>().map(|opacity| opacity.0)
}

fn resolved(
    role: SurfaceRole,
    border: bool,
    appkit_shell: bool,
) -> impl Fn() -> AdaptiveColor + 'static {
    let material = use_context::<ShellMaterial>();
    move || {
        let mode = material
            .as_ref()
            .map_or(SurfaceMode::Solid, |m| m.mode.get());
        let intensity = material.as_ref().map_or(0.72, |m| {
            crate::design::material::shell_tint(m.intensity.get())
        });
        let pair = palette_for_with_intensity(
            super::preset::current_preset(),
            super::preset::current_intensity(),
            mode,
            role,
            intensity,
        );
        let [light, dark] = if border { pair.edge } else { pair.fill };
        let color = |mut paint: Paint, dark: bool| {
            if appkit_shell && mode == SurfaceMode::Vibrancy {
                paint.alpha = crate::design::material::appkit_shell_opacity(intensity, dark);
            }
            hsla(paint)
        };
        AdaptiveColor::new(color(light, false), color(dark, true))
    }
}

fn hsla(paint: Paint) -> nsh_core::color::Hsla {
    nsh_core::color::rgb(paint.rgb).to_hsla().alpha(paint.alpha)
}

pub fn surface_fill(role: SurfaceRole) -> impl Fn() -> AdaptiveColor + 'static {
    resolved(role, false, false)
}

/// The full-window AppKit fill, over the system-tinted native backdrop.
pub fn appkit_shell_fill() -> impl Fn() -> AdaptiveColor + 'static {
    resolved(SurfaceRole::Shell, false, true)
}

pub fn surface_edge(role: SurfaceRole) -> impl Fn() -> AdaptiveColor + 'static {
    resolved(role, true, false)
}

#[derive(Clone, Copy)]
enum SkyStop {
    Top,
    Bottom,
}

pub fn shell_sky_top() -> impl Fn() -> AdaptiveColor + 'static {
    shell_sky_stop(SkyStop::Top, 0.42, 0.45)
}

pub fn shell_sky_bottom() -> impl Fn() -> AdaptiveColor + 'static {
    shell_sky_stop(SkyStop::Bottom, 0.52, 0.48)
}

fn shell_sky_stop(
    stop: SkyStop,
    light_alpha: f32,
    dark_alpha: f32,
) -> impl Fn() -> AdaptiveColor + 'static {
    let material = use_context::<ShellMaterial>();
    move || {
        let mode = material
            .as_ref()
            .map_or(SurfaceMode::Solid, |m| m.mode.get());
        let intensity = material.as_ref().map_or(0.72, |m| {
            crate::design::material::shell_tint(m.intensity.get())
        });
        let scale = match mode {
            SurfaceMode::Solid => 1.0,
            SurfaceMode::Vibrancy => crate::design::material::shell_opacity(intensity),
        };
        let sp = crate::design::surface_palette_with_intensity(
            super::preset::current_preset(),
            super::preset::current_intensity(),
        );
        let pair = match stop {
            SkyStop::Top => sp.sky_top,
            SkyStop::Bottom => sp.sky_warm,
        };
        AdaptiveColor::new(
            hsla(Paint {
                rgb: pair.light,
                alpha: light_alpha * scale,
            }),
            hsla(Paint {
                rgb: pair.dark,
                alpha: dark_alpha * scale,
            }),
        )
    }
}

pub fn glass_popover_shadows() -> [nsh_core::element::BoxShadow; 2] {
    glass_popover_shadows_for(false)
}

pub fn glass_popover_shadows_for(dark: bool) -> [nsh_core::element::BoxShadow; 2] {
    use nsh_core::element::BoxShadow;
    let (drop_rgb, drop_alpha, blur, y, spec_alpha) = if dark {
        (SCRIM_DARK, 0.34, 24.0, 10.0, 0.095)
    } else {
        (POPOVER_SHADOW, 0.14, 22.0, 8.0, 0.88)
    };
    [
        BoxShadow {
            offset_y: px(y),
            blur: px(blur),
            color: hsla(Paint {
                rgb: drop_rgb,
                alpha: drop_alpha,
            })
            .into(),
            ..Default::default()
        },
        BoxShadow {
            offset_y: px(1.0),
            blur: px(0.0),
            inset: true,
            color: hsla(Paint {
                rgb: 0xffffff,
                alpha: spec_alpha,
            })
            .into(),
            ..Default::default()
        },
    ]
}

pub fn mix_rgb(rgb: u32, target: u32, weight: f32) -> u32 {
    let w = weight.clamp(0.0, 1.0);
    let mix = |shift: u32| -> u32 {
        let a = ((rgb >> shift) & 0xff) as f32;
        let b = ((target >> shift) & 0xff) as f32;
        (a + (b - a) * w).round().clamp(0.0, 255.0) as u32
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassOverlayToken {
    MenuTint,
    MenuFill,
    DialogTint,
    DialogFill,
    Fallback,
}

pub const GLASS_OVERLAY_TOKENS: [(&str, GlassOverlayToken); 5] = [
    ("glass-menu-tint", GlassOverlayToken::MenuTint),
    ("glass-menu-fill", GlassOverlayToken::MenuFill),
    ("glass-dialog-tint", GlassOverlayToken::DialogTint),
    ("glass-dialog-fill", GlassOverlayToken::DialogFill),
    ("glass-overlay-fallback", GlassOverlayToken::Fallback),
];

pub fn glass_overlay_adaptive(
    token: GlassOverlayToken,
    preset: Option<morino_domain::settings::appearance::ThemePreset>,
) -> AdaptiveColor {
    glass_overlay_adaptive_with_intensity(token, preset, ThemeIntensity::default())
}

pub fn glass_overlay_adaptive_with_intensity(
    token: GlassOverlayToken,
    preset: Option<morino_domain::settings::appearance::ThemePreset>,
    intensity: ThemeIntensity,
) -> AdaptiveColor {
    let chrome =
        super::preset::pair_with_intensity(crate::design::ColorRole::Chrome, preset, intensity);
    let shell =
        super::preset::pair_with_intensity(crate::design::ColorRole::Shell, preset, intensity);
    let menu_light = mix_rgb(chrome.light, shell.light, 0.42);
    let menu_dark = mix_rgb(chrome.dark, shell.dark, 0.20);
    let (light_rgb, light_alpha, dark_rgb, dark_alpha) = match token {
        GlassOverlayToken::MenuTint => (menu_light, 0.42, menu_dark, 0.62),
        GlassOverlayToken::MenuFill => (menu_light, 0.34, menu_dark, 0.36),
        GlassOverlayToken::DialogTint => (
            mix_rgb(chrome.light, 0xffffff, 0.40),
            0.32,
            chrome.dark,
            0.60,
        ),
        GlassOverlayToken::DialogFill => (
            mix_rgb(chrome.light, 0xffffff, 0.50),
            0.52,
            chrome.dark,
            0.48,
        ),
        GlassOverlayToken::Fallback => (menu_light, 0.76, menu_dark, 0.80),
    };
    AdaptiveColor::new(
        hsla(Paint {
            rgb: light_rgb,
            alpha: light_alpha,
        }),
        hsla(Paint {
            rgb: dark_rgb,
            alpha: dark_alpha,
        }),
    )
}

pub fn glass_overlay_color(token: GlassOverlayToken) -> impl Fn() -> AdaptiveColor + 'static {
    move || {
        glass_overlay_adaptive_with_intensity(
            token,
            super::preset::current_preset(),
            super::preset::current_intensity(),
        )
    }
}

pub fn glass_overlay_tint(
    token: GlassOverlayToken,
) -> impl Fn() -> Option<AdaptiveColor> + 'static {
    let vibrant = vibrancy_active();
    move || {
        vibrant().then(|| {
            glass_overlay_adaptive_with_intensity(
                token,
                super::preset::current_preset(),
                super::preset::current_intensity(),
            )
        })
    }
}

pub fn glass_menu_fill_or_solid() -> impl Fn() -> AdaptiveColor + 'static {
    let material = use_context::<ShellMaterial>();
    move || {
        let mode = material
            .as_ref()
            .map_or(SurfaceMode::Solid, |m| m.mode.get());
        if mode == SurfaceMode::Vibrancy {
            glass_overlay_adaptive_with_intensity(
                GlassOverlayToken::MenuFill,
                super::preset::current_preset(),
                super::preset::current_intensity(),
            )
        } else {
            let intensity = material.as_ref().map_or(0.72, |m| {
                crate::design::material::shell_tint(m.intensity.get())
            });
            let pair = palette_for_with_intensity(
                super::preset::current_preset(),
                super::preset::current_intensity(),
                SurfaceMode::Solid,
                SurfaceRole::Popover,
                intensity,
            );
            AdaptiveColor::new(hsla(pair.fill[0]), hsla(pair.fill[1]))
        }
    }
}

pub fn glass_dialog_fill_or_solid() -> impl Fn() -> AdaptiveColor + 'static {
    let material = use_context::<ShellMaterial>();
    move || {
        let mode = material
            .as_ref()
            .map_or(SurfaceMode::Solid, |m| m.mode.get());
        if mode == SurfaceMode::Vibrancy {
            glass_overlay_adaptive_with_intensity(
                GlassOverlayToken::DialogFill,
                super::preset::current_preset(),
                super::preset::current_intensity(),
            )
        } else {
            let intensity = material.as_ref().map_or(0.72, |m| {
                crate::design::material::shell_tint(m.intensity.get())
            });
            let pair = palette_for_with_intensity(
                super::preset::current_preset(),
                super::preset::current_intensity(),
                SurfaceMode::Solid,
                SurfaceRole::Modal,
                intensity,
            );
            AdaptiveColor::new(hsla(pair.fill[0]), hsla(pair.fill[1]))
        }
    }
}

pub fn vibrancy_active() -> impl Fn() -> bool + Clone + 'static {
    let material = use_context::<ShellMaterial>();
    move || {
        material
            .as_ref()
            .is_some_and(|m| m.mode.get() == SurfaceMode::Vibrancy)
    }
}
