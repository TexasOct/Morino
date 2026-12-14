//! App surfaces share the window's effective material mode, not its preference.

use nsh_core::{element::AdaptiveColor, prelude::*};
use octarium_domain::settings::material::MaterialIntensity;

use crate::design::surfaces::{Paint, palette};
pub use crate::design::surfaces::{SurfaceMode, SurfaceRole};

pub fn canvas_opacity(mode: SurfaceMode, dark: bool) -> f32 {
    palette(mode, SurfaceRole::Canvas, 0.0).fill[usize::from(dark)].alpha
}

pub fn canvas_shadows() -> [nsh_core::element::BoxShadow; 2] {
    use nsh_core::element::BoxShadow;
    let ink = crate::design::surface::INK_DARK;
    let shade = crate::design::surface::SCRIM_DARK;
    [
        BoxShadow {
            offset_y: px(2.0),
            blur: px(8.0),
            color: hsla(Paint {
                rgb: shade,
                alpha: 0.10,
            })
            .into(),
            ..BoxShadow::default()
        },
        BoxShadow {
            offset_y: px(1.0),
            inset: true,
            color: hsla(Paint {
                rgb: ink,
                alpha: 0.055,
            })
            .into(),
            ..BoxShadow::default()
        },
    ]
}

pub fn popover_shadows() -> [nsh_core::element::BoxShadow; 2] {
    [(3.0, 9.0, 0.14), (12.0, 30.0, 0.20)].map(|(y, blur, alpha)| nsh_core::element::BoxShadow {
        offset_y: px(y),
        blur: px(blur),
        color: hsla(Paint {
            rgb: crate::design::surface::SCRIM_DARK,
            alpha,
        })
        .into(),
        ..Default::default()
    })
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
        let pair = palette(mode, role, intensity);
        let [light, dark] = if border { pair.edge } else { pair.fill };
        let color = |mut paint: Paint| {
            if appkit_shell && mode == SurfaceMode::Vibrancy {
                paint.alpha = crate::design::material::appkit_shell_opacity(intensity);
            }
            hsla(paint)
        };
        AdaptiveColor::new(color(light), color(dark))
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

pub fn vibrancy_active() -> impl Fn() -> bool + Clone + 'static {
    let material = use_context::<ShellMaterial>();
    move || {
        material
            .as_ref()
            .is_some_and(|m| m.mode.get() == SurfaceMode::Vibrancy)
    }
}
