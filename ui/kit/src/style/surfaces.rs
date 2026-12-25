//! App surfaces share the window's effective material mode, not its preference.

use morino_domain::settings::material::MaterialIntensity;
use nsh_core::{element::AdaptiveColor, prelude::*};

use crate::design::{
    surface::{FLOAT_SHADOW, POPOVER_SHADOW, SCRIM_DARK, SHADE_SHADOW},
    surfaces::{Paint, SurfaceMode, SurfaceRole, palette, palette_for},
};

pub fn canvas_opacity(mode: SurfaceMode, dark: bool) -> f32 {
    palette(mode, SurfaceRole::Canvas, 0.0).fill[usize::from(dark)].alpha
}

pub fn canvas_shadows() -> [nsh_core::element::BoxShadow; 1] {
    canvas_shadows_for(false)
}

pub fn canvas_shadows_for(dark: bool) -> [nsh_core::element::BoxShadow; 1] {
    use nsh_core::element::BoxShadow;
    if dark {
        [BoxShadow {
            offset_y: px(2.0),
            blur: px(6.0),
            color: hsla(Paint {
                rgb: SCRIM_DARK,
                alpha: 0.56,
            })
            .into(),
            ..BoxShadow::default()
        }]
    } else {
        [BoxShadow {
            offset_y: px(1.0),
            blur: px(5.0),
            color: hsla(Paint {
                rgb: SHADE_SHADOW,
                alpha: 0.18,
            })
            .into(),
            ..BoxShadow::default()
        }]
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
        let pair = palette_for(super::preset::current_preset(), mode, role, intensity);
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
        let sp = crate::design::surface_palette(super::preset::current_preset());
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

pub fn vibrancy_active() -> impl Fn() -> bool + Clone + 'static {
    let material = use_context::<ShellMaterial>();
    move || {
        material
            .as_ref()
            .is_some_and(|m| m.mode.get() == SurfaceMode::Vibrancy)
    }
}
