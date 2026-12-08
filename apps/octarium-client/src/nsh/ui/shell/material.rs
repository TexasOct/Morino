//! Shared window material policy for AppKit and GPUI Fast. AppKit draws the
//! backdrop on the shell view; GPUI Fast draws it at the window level. Full
//! screen, unknown window state and Reduce Transparency use a solid shell.

#[cfg(target_os = "macos")]
use std::time::Duration;

#[cfg(target_os = "macos")]
use nsh_core::element::{run_on_main_thread, timer};
use nsh_core::{
    MacOsBackdrop, MacOsBackdropBlending, MacOsBackdropMaterial, MacOsBackdropState,
    desktop::{Backdrop, WindowAttributes, WindowMode},
    element::desktop as window,
    prelude::*,
};
use octarium_domain::settings::material::MaterialPreferences;
use octarium_ui_theme::style::{self, SurfaceMode, SurfaceRole};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Host {
    AppKit,
    GpuiFast,
    #[cfg(not(target_os = "macos"))]
    Unsupported,
}

/// The material policy the running host's window needs.
///
/// The app root passes the framework's host, so this mapping stays with the
/// shell instead of putting a platform arm in the composition root.
#[cfg(target_os = "macos")]
impl From<crate::nsh::framework::Host> for Host {
    fn from(host: crate::nsh::framework::Host) -> Self {
        match host {
            crate::nsh::framework::Host::AppKit => Self::AppKit,
            #[cfg(feature = "gpui")]
            crate::nsh::framework::Host::Gpui => Self::GpuiFast,
        }
    }
}

fn material_enabled(mode: Option<WindowMode>, reduce_transparency: bool, requested: bool) -> bool {
    requested
        && !reduce_transparency
        && matches!(mode, Some(WindowMode::Normal | WindowMode::Maximized))
}

fn attributes(host: Host, enabled: bool) -> WindowAttributes {
    // Incremental attributes leave titlebar, traffic lights and geometry alone.
    let mut attributes = WindowAttributes::default();
    attributes.transparent = Some(enabled);
    attributes.backdrop = Some(if enabled && host == Host::GpuiFast {
        Backdrop::Window
    } else {
        Backdrop::None
    });
    attributes
}

fn install(
    host: Host,
    reduce_transparency: ReadSignal<bool>,
    preferences: Memo<MaterialPreferences>,
) -> Memo<bool> {
    let native_window = window::current_window();
    let observed_window = native_window.clone();
    let enabled = computed(move || {
        material_enabled(
            observed_window.state().map(|state| state.mode),
            reduce_transparency.get(),
            preferences.get().enabled,
        )
    });
    effect(move || {
        native_window.set(attributes(host, enabled.get()));
    });
    enabled
}

/// Poll AppKit's Reduce Transparency setting: NSH's environment exposes
/// Reduce Motion, but not this yet. Only AppKit draws a translucent shell.
#[cfg(target_os = "macos")]
fn observe_reduce_transparency(reduce_transparency: Signal<bool>) {
    spawn(async move {
        loop {
            let reduce = run_on_main_thread(crate::nsh::framework::platform::reduce_transparency)
                .await
                .unwrap_or(true);
            if reduce_transparency.get() != reduce {
                reduce_transparency.set(reduce);
            }
            // Owner-scoped polling covers both AppKit and the opt-in GPUI host;
            // only a bool crosses threads, and disposal cancels the task/timer.
            timer(Duration::from_millis(500)).await;
        }
    });
}

/// Install the window attributes and publish the shared effective surface mode.
pub(crate) fn mount(host: Host, preferences: Memo<MaterialPreferences>) -> Memo<SurfaceMode> {
    #[cfg(not(target_os = "macos"))]
    if host == Host::Unsupported {
        return computed(|| SurfaceMode::Solid);
    }
    // Fail closed until the platform has supplied its accessibility setting.
    let reduce_transparency = signal(true);
    #[cfg(target_os = "macos")]
    observe_reduce_transparency(reduce_transparency);
    surface_mode(install(host, reduce_transparency.read_only(), preferences))
}

fn surface_mode(enabled: Memo<bool>) -> Memo<SurfaceMode> {
    computed(move || {
        if enabled.get() {
            SurfaceMode::Vibrancy
        } else {
            SurfaceMode::Solid
        }
    })
}

/// The decorative full-window fill. AppKit samples behind it; GPUI Fast
/// already owns the backdrop at the window level.
pub(crate) fn shell_background(host: Host, mode: Memo<SurfaceMode>) -> View {
    let fill: Box<dyn Fn() -> _> = if host == Host::AppKit {
        Box::new(style::appkit_shell_fill())
    } else {
        Box::new(style::surface_fill(SurfaceRole::Shell))
    };
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
        .macos_backdrop(move || {
            (host == Host::AppKit && mode.get() == SurfaceMode::Vibrancy).then(|| {
                let mut backdrop = MacOsBackdrop::default();
                backdrop.material = MacOsBackdropMaterial::UnderWindowBackground;
                backdrop.blending = MacOsBackdropBlending::BehindWindow;
                backdrop.state = MacOsBackdropState::Active;
                backdrop
            })
        })
        .bg(fill)
}

#[cfg(test)]
mod tests;
