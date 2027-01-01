//! Shared window material policy for AppKit and GPUI Fast. AppKit draws the
//! backdrop on the shell view; GPUI Fast draws it at the window level. Full
//! screen, unknown window state and Reduce Transparency use a solid shell.

#[cfg(target_os = "macos")]
use std::time::Duration;

use morino_domain::settings::material::MaterialPreferences;
use morino_ui_kit::style::SurfaceMode;
#[cfg(target_os = "macos")]
use nsh_core::element::{run_on_main_thread, timer};
use nsh_core::{
    desktop::{Backdrop, WindowAttributes, WindowMode},
    element::desktop,
    prelude::*,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Host {
    #[cfg_attr(any(not(target_os = "macos"), feature = "gpui"), allow(dead_code))]
    AppKit,
    #[cfg_attr(not(all(target_os = "macos", feature = "gpui")), allow(dead_code))]
    GpuiFast,
    #[cfg(not(target_os = "macos"))]
    Unsupported,
}

#[cfg(target_os = "macos")]
impl From<crate::platform::Host> for Host {
    fn from(host: crate::platform::Host) -> Self {
        match host {
            #[cfg(not(feature = "gpui"))]
            crate::platform::Host::AppKit => Self::AppKit,
            #[cfg(feature = "gpui")]
            crate::platform::Host::Gpui => Self::GpuiFast,
        }
    }
}

pub(crate) fn current_host() -> Host {
    #[cfg(target_os = "macos")]
    {
        crate::platform::try_host()
            .map(Host::from)
            .unwrap_or(Host::AppKit)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Host::Unsupported
    }
}

fn material_enabled(mode: Option<WindowMode>, reduce_transparency: bool, requested: bool) -> bool {
    requested
        && !reduce_transparency
        && matches!(mode, Some(WindowMode::Normal | WindowMode::Maximized))
}

fn attributes(host: Host, enabled: bool) -> WindowAttributes {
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
    let native_window = desktop::current_window();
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

#[cfg(target_os = "macos")]
fn observe_reduce_transparency(reduce_transparency: Signal<bool>) {
    spawn(async move {
        loop {
            let reduce = run_on_main_thread(crate::platform::os::reduce_transparency)
                .await
                .unwrap_or(true);
            if reduce_transparency.get() != reduce {
                reduce_transparency.set(reduce);
            }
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

/// Decorative full-window fill. AppKit samples behind it; GPUI Fast already
/// owns the backdrop at the window level.
#[cfg(test)]
pub(crate) fn shell_background(host: Host, mode: Memo<SurfaceMode>) -> View {
    use morino_ui_kit::style::{self, SurfaceRole};
    use nsh_core::{
        MacOsBackdrop, MacOsBackdropBlending, MacOsBackdropMaterial, MacOsBackdropState,
    };
    let appkit = host == Host::AppKit;
    let fill: Box<dyn Fn() -> _> = if appkit {
        Box::new(style::appkit_shell_fill())
    } else {
        Box::new(style::surface_fill(SurfaceRole::Shell))
    };
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
        .macos_backdrop(move || {
            (appkit && mode.get() == SurfaceMode::Vibrancy).then(|| {
                let mut backdrop = MacOsBackdrop::default();
                backdrop.material = MacOsBackdropMaterial::HudWindow;
                backdrop.blending = MacOsBackdropBlending::BehindWindow;
                backdrop.state = MacOsBackdropState::Active;
                backdrop
            })
        })
        .bg(fill)
        .bg_linear(deg(162.0))
        .gradient_from(style::shell_sky_top())
        .gradient_via(AdaptiveColor::TRANSPARENT)
        .gradient_via_position(percentage(0.55))
        .gradient_to(style::shell_sky_bottom())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use morino_domain::settings::material::MaterialIntensity;
    use morino_ui_kit::{
        self as ui_kit,
        style::{self, ModernStyled, SurfaceRole},
    };
    use nsh_core::{
        Points, Size,
        desktop::WindowState,
        element::{Environment, Root},
        platform::{Idiom, Os},
    };

    use super::*;
    use crate::harness::Harness;

    #[test]
    fn only_known_windowed_modes_enable_material() {
        for (mode, expected) in [
            (None, false),
            (Some(WindowMode::Normal), true),
            (Some(WindowMode::Maximized), true),
            (Some(WindowMode::FullScreen), false),
        ] {
            assert_eq!(material_enabled(mode, false, true), expected);
            assert!(!material_enabled(mode, true, true));
            assert!(!material_enabled(mode, false, false));
        }
    }

    #[test]
    fn material_attributes_do_not_change_titlebar_or_window_geometry() {
        for (host, enabled, backdrop) in [
            (Host::AppKit, false, Backdrop::None),
            (Host::AppKit, true, Backdrop::None),
            (Host::GpuiFast, false, Backdrop::None),
            (Host::GpuiFast, true, Backdrop::Window),
        ] {
            let attributes = attributes(host, enabled);
            assert_eq!(attributes.names().len(), 2);
            assert_eq!(attributes.transparent, Some(enabled));
            assert_eq!(attributes.backdrop, Some(backdrop));
            assert!(attributes.title_bar.is_none());
            assert!(attributes.frame.is_none());
        }
    }

    #[component]
    fn MaterialFixture() -> impl IntoElement {
        fixture_for_host(Host::AppKit)
    }

    #[component]
    fn GpuiMaterialFixture() -> impl IntoElement {
        fixture_for_host(Host::GpuiFast)
    }

    fn fixture_for_host(host: Host) -> impl IntoElement {
        let reduce = signal(true);
        let preferences = signal(MaterialPreferences::default());
        let live = computed(move || preferences.get());
        let mode = surface_mode(install(host, reduce.read_only(), live));
        style::install_surface_mode(mode, computed(move || live.get().intensity));
        view()
            .relative()
            .w_full()
            .h_full()
            .p_safe_area()
            .child(shell_background(host, mode).optional_label(Some("Shell material".into())))
            .child(
                view()
                    .bg(style::surface_fill(SurfaceRole::Canvas))
                    .optional_label(Some("Workspace material".into())),
            )
            .child(
                view()
                    .flex_1()
                    .modern_card()
                    .optional_label(Some("Card material".into())),
            )
            .children([0, 37, 72, 88, 100].map(|percent| {
                view()
                    .optional_label(Some(format!("{percent}% frosting").into()))
                    .on_press(move || {
                        preferences.update(|value| {
                            value.intensity = MaterialIntensity::new(percent).unwrap();
                        })
                    })
            }))
            .child(
                view()
                    .optional_label(Some("Toggle material".into()))
                    .on_press(move || preferences.update(|value| value.enabled = !value.enabled)),
            )
            .child(
                view()
                    .optional_label(Some("Allow transparency".into()))
                    .on_press(move || reduce.set(false)),
            )
            .child(
                view()
                    .optional_label(Some("Reduce transparency".into()))
                    .on_press(move || reduce.set(true)),
            )
    }

    fn environment(mode: WindowMode, dark: bool) -> Environment {
        let mut state = WindowState::default();
        state.mode = mode;
        let mut env = Environment {
            window: Size::new(px(1200.0), px(800.0)),
            window_state: Some(state),
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            dark,
            ..Default::default()
        };
        env.safe_area.top = px(24.0);
        env
    }

    #[test]
    fn shell_follows_intensity_while_canvas_keeps_its_contrast_floor() {
        let mut app = Harness::new(&Root::new::<MaterialFixture>(|| ()), 1200.0, 800.0);
        let shell = app.labels["Shell material"];
        let content = app.labels["Card material"];
        let alpha = |app: &Harness| app.styles[&shell].background_color.0 & 0xff;
        let expected_byte = |percent: u8, dark: bool| {
            let a = ui_kit::design::material::appkit_shell_opacity(percent as f32 / 100.0, dark);
            nsh_core::Color::from(nsh_core::color::rgb(0).to_hsla().alpha(a)).0 & 0xff
        };
        for dark in [false, true] {
            let backdrop_alpha = if dark { 0.40_f32 } else { 0.48_f32 };
            app.core.set_appearance(if dark {
                nsh_core::platform::Appearance::Dark
            } else {
                nsh_core::platform::Appearance::Light
            });
            app.core
                .set_environment(environment(WindowMode::Normal, dark));
            app.settle();
            app.press("Allow transparency");
            let cases = if dark {
                [(0, 77), (37, 143), (72, 205), (88, 234), (100, 255)]
            } else {
                [(0, 49), (37, 125), (72, 197), (88, 230), (100, 255)]
            };
            for (percent, expected) in cases {
                assert_eq!(expected, expected_byte(percent, dark));
                let gpui_alpha = ui_kit::design::material::shell_opacity(percent as f32 / 100.0);
                let appkit_alpha =
                    ui_kit::design::material::appkit_shell_opacity(percent as f32 / 100.0, dark);
                assert!(
                    ((1.0 - backdrop_alpha) * (1.0 - appkit_alpha) - (1.0 - gpui_alpha)).abs()
                        <= 1e-5
                );
                app.press(&format!("{percent}% frosting"));
                let workspace_alpha = |app: &Harness| {
                    app.styles[&app.labels["Workspace material"]]
                        .background_color
                        .0
                        & 0xff
                };
                let expected_workspace = workspace_alpha(&app);
                let expected_canvas_alpha = if dark {
                    ui_kit::design::material::CANVAS_OPACITY_DARK
                } else {
                    ui_kit::design::material::CANVAS_OPACITY_LIGHT
                };
                let expected_canvas_byte = nsh_core::Color::from(
                    nsh_core::color::rgb(0)
                        .to_hsla()
                        .alpha(expected_canvas_alpha),
                )
                .0 & 0xff;
                assert_eq!(expected_workspace, expected_canvas_byte);
                assert_eq!(alpha(&app), expected);
                app.press("Toggle material");
                assert_eq!(alpha(&app), 255);
                app.press("Toggle material");
                assert_eq!(workspace_alpha(&app), expected_workspace);
                assert_eq!(alpha(&app), expected, "toggle retains intensity");
                app.press("Reduce transparency");
                assert_eq!(alpha(&app), 255);
                assert_eq!(workspace_alpha(&app), 255);
                app.press("Allow transparency");
                assert_eq!(alpha(&app), expected, "accessibility retains intensity");
                app.core
                    .set_environment(environment(WindowMode::FullScreen, dark));
                app.settle();
                assert_eq!(alpha(&app), 255);
                app.core
                    .set_environment(environment(WindowMode::Normal, dark));
                app.settle();
                assert_eq!(workspace_alpha(&app), expected_workspace);
                assert_eq!(alpha(&app), expected, "full screen retains intensity");
                assert_eq!(app.labels["Shell material"], shell);
                assert_eq!(app.labels["Card material"], content);
                assert!((7..=9).contains(&(app.styles[&content].background_color.0 & 0xff)));
            }
            app.press("Toggle material");
            app.core
                .set_environment(environment(WindowMode::FullScreen, dark));
            app.settle();
            app.core
                .set_environment(environment(WindowMode::Normal, dark));
            app.settle();
            assert_eq!(alpha(&app), 255, "leaving full screen cannot override off");
            app.press("Toggle material");
        }
    }

    #[test]
    fn gpui_retains_the_shared_tint_curve_and_uses_no_view_backdrop() {
        let mut app = Harness::new(&Root::new::<GpuiMaterialFixture>(|| ()), 1200.0, 800.0);
        app.core
            .set_environment(environment(WindowMode::Normal, true));
        app.settle();
        app.press("Allow transparency");
        let shell = app.labels["Shell material"];
        for (percent, expected) in [(0, 148), (72, 225), (100, 255)] {
            app.press(&format!("{percent}% frosting"));
            assert_eq!(app.styles[&shell].background_color.0 & 0xff, expected);
            assert!(app.styles[&shell].macos_backdrop.is_none());
        }
    }

    #[test]
    fn fullscreen_and_accessibility_restore_solid_without_remounting_content() {
        let mut app = Harness::new(&Root::new::<MaterialFixture>(|| ()), 1200.0, 800.0);
        let shell = app.labels["Shell material"];
        let content = app.labels["Card material"];
        let alpha = |app: &Harness| app.styles[&shell].background_color.0 & 0xff;
        assert_eq!(
            alpha(&app),
            255,
            "unknown window/accessibility starts solid"
        );
        assert!(app.styles[&shell].macos_backdrop.is_none());

        for (dark, material_alpha) in [(false, 197), (true, 205)] {
            app.core.set_appearance(if dark {
                nsh_core::platform::Appearance::Dark
            } else {
                nsh_core::platform::Appearance::Light
            });
            app.core
                .set_environment(environment(WindowMode::Normal, dark));
            app.settle();
            app.press("Reduce transparency");
            assert_eq!(alpha(&app), 255);
            app.press("Allow transparency");
            assert_eq!(alpha(&app), material_alpha);
            let backdrop = app.styles[&shell]
                .macos_backdrop
                .expect("AppKit shell backdrop");
            assert_eq!(
                backdrop.material,
                nsh_core::MacOsBackdropMaterial::HudWindow
            );
            assert_eq!(
                backdrop.blending,
                nsh_core::MacOsBackdropBlending::BehindWindow
            );
            assert_eq!(backdrop.state, nsh_core::MacOsBackdropState::Active);

            app.core
                .set_environment(environment(WindowMode::FullScreen, dark));
            app.settle();
            assert_eq!(
                alpha(&app),
                255,
                "full-screen Space must have a solid shell"
            );
            assert!(app.styles[&shell].macos_backdrop.is_none());
            app.press("Reduce transparency");
            app.press("Allow transparency");
            assert_eq!(alpha(&app), 255);

            app.core
                .set_environment(environment(WindowMode::Normal, dark));
            app.settle();
            assert_eq!(alpha(&app), material_alpha);
            assert_eq!(app.styles[&shell].macos_backdrop, Some(backdrop));
            app.press("Reduce transparency");
            assert_eq!(alpha(&app), 255);
            assert!(app.styles[&shell].macos_backdrop.is_none());
            assert_eq!(app.labels["Shell material"], shell);
            assert_eq!(app.labels["Card material"], content);
            assert_eq!(app.styles[&content].background_color.0 & 0xff, 255);

            let frame = app.frames[&shell];
            assert_eq!(frame.origin.x, Points::ZERO);
            assert_eq!(frame.origin.y, Points::ZERO);
            assert_eq!(frame.size, Size::new(px(1200.0), px(800.0)));
        }
    }

    #[test]
    fn shell_background_attaches_sky_gradient_across_modes_and_appearances() {
        let mut app = Harness::new(&Root::new::<MaterialFixture>(|| ()), 1200.0, 800.0);
        let shell = app.labels["Shell material"];
        for dark in [false, true] {
            app.core
                .set_environment(environment(WindowMode::Normal, dark));
            app.settle();
            app.press("Allow transparency");
            let vibrant_images = app.styles[&shell]
                .effects
                .as_ref()
                .map(|effects| effects.background_images.len())
                .unwrap_or(0);
            assert_eq!(vibrant_images, 1, "vibrancy shell keeps sky gradient");
            app.press("Reduce transparency");
            let solid_images = app.styles[&shell]
                .effects
                .as_ref()
                .map(|effects| effects.background_images.len())
                .unwrap_or(0);
            assert_eq!(solid_images, 1, "solid shell keeps sky gradient");
            assert_eq!(app.labels["Shell material"], shell);
        }
    }
}
