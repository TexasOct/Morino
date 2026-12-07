use nsh_core::{
    Points, Size,
    desktop::WindowState,
    element::{Environment, Root},
    platform::{Idiom, Os},
};
use octarium_ui_theme::style::{self, ModernStyled, SurfaceRole};

use super::*;
use crate::nsh::ui::shell::menu::tests::MenuHarness;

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
            octarium_ui_window::dock::frame(computed(|| false))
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
                        value.intensity =
                            octarium_domain::settings::material::MaterialIntensity::new(percent)
                                .unwrap();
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
    let mut app = MenuHarness::new(&Root::new::<MaterialFixture>(|| ()), 1200.0, 800.0);
    let shell = app.labels["Shell material"];
    let content = app.labels["Card material"];
    let alpha = |app: &MenuHarness| app.styles[&shell].background_color.0 & 0xff;
    for dark in [false, true] {
        app.core
            .set_environment(environment(WindowMode::Normal, dark));
        app.settle();
        app.press("Allow transparency");
        for (percent, expected) in [(0, 117), (37, 168), (72, 216), (88, 238), (100, 255)] {
            app.press(&format!("{percent}% frosting"));
            let workspace_alpha = |app: &MenuHarness| {
                app.styles[&app.labels["Workspace material"]]
                    .background_color
                    .0
                    & 0xff
            };
            // The harness's appearance can be overridden by its theme owner.
            // Test the mode transition here; the token test checks each appearance.
            let expected_workspace = workspace_alpha(&app);
            assert!([214, 224].contains(&expected_workspace));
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
    let mut app = MenuHarness::new(&Root::new::<GpuiMaterialFixture>(|| ()), 1200.0, 800.0);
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
    let mut app = MenuHarness::new(&Root::new::<MaterialFixture>(|| ()), 1200.0, 800.0);
    let shell = app.labels["Shell material"];
    let content = app.labels["Card material"];
    let alpha = |app: &MenuHarness| app.styles[&shell].background_color.0 & 0xff;
    let material_alpha = 216; // AppKit fill at the default 72%.
    assert_eq!(
        alpha(&app),
        255,
        "unknown window/accessibility starts solid"
    );
    assert!(app.styles[&shell].macos_backdrop.is_none());

    for dark in [false, true] {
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
            nsh_core::MacOsBackdropMaterial::UnderWindowBackground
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
        // Accessibility changes must not re-enable material inside full screen.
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
