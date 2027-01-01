use super::*;

#[test]
fn kit_exports_match_design_presets_and_icon_registry() {
    let presets = KitTokens::theme_presets();
    assert_eq!(presets.len(), design::PRESET_PALETTES.len());
    for (exported, palette) in presets.iter().zip(design::PRESET_PALETTES.iter()) {
        assert_eq!(exported.label, palette.label);
        assert_eq!(exported.swatch_light, palette.swatch[0]);
        assert_eq!(exported.swatch_dark, palette.swatch[1]);
    }

    for name in [
        "alert-circle",
        "archive",
        "arrow-left",
        "arrow-up",
        "bot",
        "brain",
        "check",
        "arrows-maximize",
        "browser",
        "chevron-down",
        "chevron-left",
        "chevron-right",
        "close",
        "circle-x",
        "columns-2",
        "ellipsis",
        "external-link",
        "layout-dashboard",
        "link",
        "loader-circle",
        "maximize",
        "message-square",
        "minimize",
        "minus",
        "panel-right-open",
        "refresh-cw",
        "replace",
        "rows-2",
        "copy",
        "dots",
        "files",
        "folder",
        "folder-open",
        "folder-plus",
        "git",
        "git-branch",
        "globe",
        "inbox",
        "info-circle",
        "image",
        "list",
        "message",
        "moon",
        "palette",
        "panel-left",
        "panel-left-fill",
        "panel-right",
        "panel-right-fill",
        "paperclip",
        "plus",
        "refresh",
        "search",
        "server",
        "settings",
        "settings-2",
        "square-terminal",
        "stack",
        "sun",
        "case-sensitive",
        "circle-check",
        "code",
        "grip-vertical",
        "info",
        "keyboard",
        "undo-2",
        "unlink",
        "worktree",
        "circle-gauge",
        "circle-check-big",
        "triangle-alert",
        "pencil",
        "trash",
        "terminal",
        "arrow-down",
        "arrow-right",
        "calendar",
        "chevron-up",
        "chevrons-up-down",
        "clock",
        "cloud",
        "file",
        "file-text",
        "fold",
        "git-all",
        "git-commit",
        "layers",
        "panel-left-close",
        "panel-left-open",
        "panel-right-close",
        "space",
        "tag",
        "unfold",
        "user",
        "wrap-text",
    ] {
        assert!(
            KitIcons::markup(name.to_owned()).is_some(),
            "missing SVG markup for icon `{name}`"
        );
    }

    let file_light = KitIcons::file_icon("main.rs".to_owned(), false);
    let file_dark = KitIcons::file_icon("main.rs".to_owned(), true);
    assert!(
        file_light.starts_with("<svg"),
        "file light SVG must start with <svg"
    );
    assert!(
        file_dark.starts_with("<svg"),
        "file dark SVG must start with <svg"
    );
    let folder_closed = KitIcons::folder_icon("src".to_owned(), false, true);
    let folder_open = KitIcons::folder_icon("src".to_owned(), true, true);
    assert!(folder_closed.starts_with("<svg"));
    assert!(folder_open.starts_with("<svg"));
    assert_ne!(folder_closed, folder_open);

    let light_mark = KitIcons::brand_mark(false);
    let dark_mark = KitIcons::brand_mark(true);
    assert!(
        light_mark.starts_with("<svg"),
        "light mark must start with <svg"
    );
    assert!(
        dark_mark.starts_with("<svg"),
        "dark mark must start with <svg"
    );
    assert_ne!(
        light_mark, dark_mark,
        "light and dark brand marks must differ"
    );
    assert!(
        light_mark.contains("#161616"),
        "light mark keeps base triad ink"
    );
    assert!(
        dark_mark.contains("#F2F2F2"),
        "dark mark derives light triad ink"
    );

    let icon_active_pair = design::color(crate::style::ColorRole::IconActive);
    let chrome_light = super::morino_chrome_mark_svg(icon_active_pair.light);
    let chrome_dark = super::morino_chrome_mark_svg(icon_active_pair.dark);
    for (label, svg) in [("light", &chrome_light), ("dark", &chrome_dark)] {
        assert!(
            svg.starts_with("<svg"),
            "chrome {label} mark must start with <svg"
        );
        assert!(
            svg.contains("<mask id=\"cutFront\"") && svg.contains("maskUnits=\"userSpaceOnUse\""),
            "chrome {label} mark must include cutFront mask with userSpaceOnUse"
        );
        assert!(
            svg.contains("fill-opacity=\"0.38\"") && svg.contains("fill-opacity=\"0.65\""),
            "chrome {label} mark must keep 3-tier alpha peaks"
        );
        assert!(
            !svg.contains("#INK"),
            "chrome {label} mark must substitute #INK placeholder"
        );
    }
    assert!(
        chrome_light.contains("#414c54"),
        "chrome light mark must tint with IconActive light color"
    );
    assert!(
        chrome_dark.contains("#d4dfe7"),
        "chrome dark mark must tint with IconActive dark color"
    );
    assert_ne!(
        chrome_light, chrome_dark,
        "chrome light and dark marks must differ"
    );

    assert!((KitMaterial::sky_opacity(50.0) - 0.79).abs() < 1e-6);
    assert!(KitMaterial::enabled(
        true,
        false,
        MaterialWindowMode::Normal,
        MaterialHost::Appkit
    ));
    assert!(!KitMaterial::enabled(
        true,
        false,
        MaterialWindowMode::FullScreen,
        MaterialHost::Appkit
    ));

    let resp = KitTokens::responsive();
    assert_eq!(resp.icon_xs, dimension::ICON_XS);
    assert_eq!(resp.mobile_icon_md, dimension::MOBILE_ICON_MD);
    assert_eq!(
        resp.mobile_row_tall_height,
        dimension::MOBILE_ROW_TALL_HEIGHT
    );
    assert_eq!(resp.mobile_sheet_radius, shape::MOBILE_SHEET);
    assert_eq!(resp.mobile_brand_header_logo, 28.0);
    assert_eq!(KitTokens::button_sizes().len(), 3);
    assert!(KitIcons::markup("corner-down-left".to_owned()).is_some());

    let fonts = KitTokens::fonts();
    assert_eq!(fonts.ui_latin, crate::fonts::BUNDLED_UI_LATIN_FAMILY);
    assert_eq!(fonts.ui_cjk, crate::fonts::BUNDLED_UI_CJK_FAMILY);
    assert_eq!(fonts.mono_primary, crate::fonts::BUNDLED_MONO_FAMILY);
    assert_eq!(fonts.nerd_mono, crate::fonts::EMBEDDED_NERD_MONO_FAMILY);
    assert_eq!(fonts.ui_stack, crate::fonts::DEFAULT_UI_FONT_STACK);
    assert_eq!(fonts.mono_stack, crate::fonts::DEFAULT_MONO_FONT_STACK);
    assert_eq!(fonts.ui_size, typography::UI.size);
    assert_eq!(fonts.code_size, typography::CODE.size);
    assert_eq!(fonts.terminal_size, typography::TERMINAL.size);

    let registry = crate::__nsh_native_module();
    let bundled_fonts: Vec<_> = registry
        .scoped_asset_files()
        .filter(|(_, file)| matches!(file.kind, nsh_core::element::AssetKind::Font))
        .collect();
    assert_eq!(
        bundled_fonts.len(),
        6,
        "morino-ui-kit registry must bundle all 6 build-fetched fonts"
    );
}

#[test]
fn exported_icons_resolve_current_color_in_light_and_dark_modes() {
    use std::collections::HashMap;

    use nsh_core::{
        ApproxTextEngine, Color, Core, MountItem,
        canvas::{CanvasOp, Paint},
        element::Root,
        platform::Appearance,
    };

    use super::components::{Icon, IconButton, IconButtonProps, IconProps};
    use crate::style::ColorRole;

    const EXPLICIT: Color = Color(0x12_34_56_ff);

    #[component]
    fn IconsFixture() -> impl IntoElement {
        view()
            .flex_row()
            .child(Icon::element(IconProps {
                name: Prop::from(IconName::Settings),
                size: Prop::from(16.0),
                tint_color: Prop::from(None),
            }))
            .child(Icon::element(IconProps {
                name: Prop::from(IconName::Sun),
                size: Prop::from(16.0),
                tint_color: Prop::from(Some(EXPLICIT)),
            }))
            .child(IconButton::element(IconButtonProps {
                icon: Prop::from(IconName::Moon),
                label: Prop::from(SharedString::from("Theme")),
                size: Prop::from(IconButtonSize::Md),
                icon_size: Prop::from(None),
                selected: Prop::from(false),
                disabled: Prop::from(false),
                spinning: Prop::from(false),
                tone: Prop::from(IconButtonTone::Muted),
            }))
            .child(IconButton::element(IconButtonProps {
                icon: Prop::from(IconName::Sun),
                label: Prop::from(SharedString::from("Active Theme")),
                size: Prop::from(IconButtonSize::Md),
                icon_size: Prop::from(None),
                selected: Prop::from(true),
                disabled: Prop::from(false),
                spinning: Prop::from(false),
                tone: Prop::from(IconButtonTone::Default),
            }))
    }

    let collect_canvas_colors =
        |batch: Option<nsh_core::MountBatch>| -> HashMap<nsh_core::NodeId, Color> {
            let mut colors = HashMap::new();
            if let Some(batch) = batch {
                for item in batch.items {
                    if let MountItem::Canvas { id, drawing } = item {
                        for op in &drawing.ops {
                            match op {
                                CanvasOp::FillStyle(Paint::Color(c))
                                | CanvasOp::StrokeStyle(Paint::Color(c)) => {
                                    colors.entry(id).or_insert(*c);
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            colors
        };

    let icon_pair = design::color(ColorRole::Icon);
    let icon_active_pair = design::color(ColorRole::IconActive);
    let icon_light: Color = rgb(icon_pair.light).into();
    let icon_dark: Color = rgb(icon_pair.dark).into();
    let icon_active_light: Color = rgb(icon_active_pair.light).into();
    let icon_active_dark: Color = rgb(icon_active_pair.dark).into();

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(240.0), Points(120.0)),
    );
    core.set_appearance(Appearance::Light);
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<IconsFixture>(|| ()));
    let mut current = collect_canvas_colors(core.commit());
    let light_colors: Vec<Color> = current.values().copied().collect();
    assert!(
        light_colors.contains(&icon_light),
        "light default Icon / muted IconButton color missing: {light_colors:?}"
    );
    assert!(
        light_colors.contains(&icon_active_light),
        "light active IconButton color missing: {light_colors:?}"
    );
    assert!(
        light_colors.contains(&EXPLICIT),
        "explicit light Icon color missing: {light_colors:?}"
    );

    // Live in-place Light -> Dark switch without remounting.
    core.set_appearance(Appearance::Dark);
    current.extend(collect_canvas_colors(core.commit()));
    let dark_colors: Vec<Color> = current.values().copied().collect();
    assert!(
        dark_colors.contains(&icon_dark),
        "dark default Icon / muted IconButton color missing after live switch: {dark_colors:?}"
    );
    assert!(
        dark_colors.contains(&icon_active_dark),
        "dark active IconButton color missing after live switch: {dark_colors:?}"
    );
    assert!(
        dark_colors.contains(&EXPLICIT),
        "explicit dark Icon color missing after live switch: {dark_colors:?}"
    );
    assert!(
        !dark_colors.iter().any(|c| c.0 == 0x00_00_00_ff),
        "dark icons must not fall back to black: {dark_colors:?}"
    );

    // Live in-place Dark -> Light switch without remounting.
    core.set_appearance(Appearance::Light);
    current.extend(collect_canvas_colors(core.commit()));
    let switched_back: Vec<Color> = current.values().copied().collect();
    assert!(
        switched_back.contains(&icon_light),
        "light default Icon / muted IconButton color missing after switching back: {switched_back:?}"
    );
    assert!(
        switched_back.contains(&icon_active_light),
        "light active IconButton color missing after switching back: {switched_back:?}"
    );
}

#[test]
fn exported_agent_icons_adapt_monochrome_marks_and_preserve_brand_colors() {
    use nsh_core::{
        ApproxTextEngine, Color, Core, MountItem,
        canvas::{CanvasOp, Paint},
        element::Root,
        platform::Appearance,
    };

    use super::components::{AgentIcon, AgentIconProps};
    use crate::style::ColorRole;

    let collect_paint_colors = |batch: Option<nsh_core::MountBatch>| -> Vec<Color> {
        let mut colors = Vec::new();
        if let Some(batch) = batch {
            for item in batch.items {
                if let MountItem::Canvas { drawing, .. } = item {
                    for op in &drawing.ops {
                        match op {
                            CanvasOp::FillStyle(Paint::Color(c))
                            | CanvasOp::StrokeStyle(Paint::Color(c)) => {
                                colors.push(*c);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        colors
    };

    let text_pair = design::color(ColorRole::Text);
    let text_light: Color = rgb(text_pair.light).into();
    let text_dark: Color = rgb(text_pair.dark).into();
    assert_ne!(text_light, text_dark);

    let icon_pair = design::color(ColorRole::Icon);
    let icon_light: Color = rgb(icon_pair.light).into();
    let icon_dark: Color = rgb(icon_pair.dark).into();
    assert_ne!(icon_light, icon_dark);

    let mount_and_check = |agent: &str,
                           expected_light: Color,
                           expected_dark: Color,
                           forbid_black_dark: bool| {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(64.0), Points(64.0)),
        );
        core.set_appearance(Appearance::Light);
        core.set_components(nsh_base::registry());
        let name = SharedString::from(agent.to_owned());
        core.mount_root(&Root::new::<AgentIcon>(move || AgentIconProps {
            name: Prop::from(name.clone()),
            size: Prop::from(16.0),
        }));

        let light_colors = collect_paint_colors(core.commit());
        assert!(
            light_colors.contains(&expected_light),
            "{agent} light colors missing {expected_light:?}: {light_colors:?}"
        );

        core.set_appearance(Appearance::Dark);
        let dark_colors = collect_paint_colors(core.commit());
        assert!(
            dark_colors.contains(&expected_dark),
            "{agent} dark colors missing {expected_dark:?} after live switch: {dark_colors:?}"
        );
        if forbid_black_dark {
            assert!(
                !dark_colors.iter().any(|c| c.0 == 0x00_00_00_ff),
                "{agent} dark icon must not fall back to black: {dark_colors:?}"
            );
        }

        core.set_appearance(Appearance::Light);
        let switched_back = collect_paint_colors(core.commit());
        assert!(
            switched_back.contains(&expected_light),
            "{agent} light colors missing {expected_light:?} after switching back: {switched_back:?}"
        );
    };

    mount_and_check("antigravity-acp", text_light, text_dark, true);
    mount_and_check("codex", text_light, text_dark, true);
    mount_and_check(
        "claude-code",
        Color(0xd9_77_57_ff),
        Color(0xd9_77_57_ff),
        true,
    );
    mount_and_check("unknown-agent", icon_light, icon_dark, true);
}

#[test]
fn switch_updates_track_and_thumb_colors_when_checked_changes() {
    use morino_domain::settings::appearance::ThemePreset;
    use nsh_core::{
        ApproxTextEngine, Color, Core, EventKind, EventPayload, MountItem, NodeId, ViewStyle,
        element::{Root, computed, signal},
        platform::Appearance,
        prelude::*,
    };
    use std::collections::HashMap;

    use super::components::{Switch, SwitchProps};
    use crate::style::{self, ColorRole};

    #[component]
    fn SwitchFixture() -> impl IntoElement {
        let checked = signal(true);
        style::install_preset(computed(|| ThemePreset::Original));
        view()
            .flex_col()
            .child(Switch::element(SwitchProps {
                checked: Prop::from(checked),
                disabled: Prop::from(false),
                accessibility_label: Prop::from(Some(SharedString::from("Agent enabled"))),
            }))
            .child(
                nsh_base::button()
                    .accessibility_label("Toggle")
                    .on_press(move || checked.update(|value| *value = !*value)),
            )
    }

    let role_color = |role: ColorRole, dark: bool| -> Color {
        let pair = design::surface_palette(Some(ThemePreset::Original));
        let rgb_pair = match role {
            ColorRole::ComposerBorder => pair.composer_border,
            _ => {
                let palette = design::preset_palette(ThemePreset::Original);
                match role {
                    ColorRole::Accent => {
                        let parse = |hex: &str| u32::from_str_radix(&hex[1..], 16).unwrap();
                        design::ColorPair {
                            light: parse(palette.light[0]),
                            dark: parse(palette.dark[0]),
                        }
                    }
                    ColorRole::OnAccent => {
                        let parse = |hex: &str| u32::from_str_radix(&hex[1..], 16).unwrap();
                        design::ColorPair {
                            light: design::color(ColorRole::OnAccent).light,
                            dark: parse(palette.dark[3]),
                        }
                    }
                    _ => design::color(role),
                }
            }
        };
        let value = if dark { rgb_pair.dark } else { rgb_pair.light };
        nsh_core::color::rgb(value).to_packed()
    };

    let apply_batch = |batch: Option<nsh_core::MountBatch>,
                       styles: &mut HashMap<NodeId, ViewStyle>,
                       labels: &mut HashMap<String, NodeId>| {
        if let Some(batch) = batch {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label {
                            labels.insert(label.to_string(), id);
                        }
                    }
                    MountItem::ViewStyle { id, style } => {
                        styles.insert(id, *style);
                    }
                    _ => {}
                }
            }
        }
    };

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(240.0), Points(120.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_appearance(Appearance::Dark);
    core.mount_root(&Root::new::<SwitchFixture>(|| ()));

    let mut styles = HashMap::new();
    let mut labels = HashMap::new();
    apply_batch(core.commit(), &mut styles, &mut labels);

    let toggle_id = labels["Toggle"];
    let find_bg = |styles: &HashMap<NodeId, ViewStyle>, target: Color| -> bool {
        styles
            .values()
            .any(|style| style.background_color == target)
    };

    for dark in [true, false] {
        core.set_appearance(if dark {
            Appearance::Dark
        } else {
            Appearance::Light
        });
        apply_batch(core.commit(), &mut styles, &mut labels);

        let accent = role_color(ColorRole::Accent, dark);
        let on_accent = role_color(ColorRole::OnAccent, dark);
        let off_track = role_color(ColorRole::ComposerBorder, dark);
        let off_thumb = role_color(ColorRole::ControlThumb, dark);

        // Initial state: checked = true.
        assert!(
            find_bg(&styles, accent),
            "checked=true track should use Accent (dark={dark}): {accent:?}"
        );
        assert!(
            find_bg(&styles, on_accent),
            "checked=true thumb should use OnAccent (dark={dark}): {on_accent:?}"
        );

        // Toggle to false.
        assert!(core.component_event(toggle_id, EventKind::Press, &EventPayload::None));
        core.run_component_tasks();
        apply_batch(core.commit(), &mut styles, &mut labels);

        assert!(
            find_bg(&styles, off_track),
            "checked=false track should use ComposerBorder (dark={dark}): {off_track:?}"
        );
        assert!(
            find_bg(&styles, off_thumb),
            "checked=false thumb should use ControlThumb (dark={dark}): {off_thumb:?}"
        );
        assert!(
            !find_bg(&styles, accent),
            "checked=false track must no longer use Accent (dark={dark})"
        );
        if on_accent != off_thumb {
            assert!(
                !find_bg(&styles, on_accent),
                "checked=false thumb must no longer use OnAccent (dark={dark})"
            );
        }

        // Toggle back to true.
        assert!(core.component_event(toggle_id, EventKind::Press, &EventPayload::None));
        core.run_component_tasks();
        apply_batch(core.commit(), &mut styles, &mut labels);

        assert!(
            find_bg(&styles, accent),
            "toggled back checked=true track should restore Accent (dark={dark})"
        );
        assert!(
            find_bg(&styles, on_accent),
            "toggled back checked=true thumb should restore OnAccent (dark={dark})"
        );
    }
}

#[test]
fn card_pane_tracks_surface_mode_and_canvas_opacity() {
    use nsh_core::{
        ApproxTextEngine, Color, Core, EventKind, EventPayload, MountItem, NodeId, ViewStyle,
        element::{Root, computed, signal},
        platform::Appearance,
        prelude::*,
    };
    use std::collections::HashMap;

    use super::{
        CardSurface,
        components::{Card, CardProps},
    };
    use crate::{
        design::material,
        style::{self, SurfaceMode},
    };

    #[component]
    fn CardHarness() -> impl IntoElement {
        let mode = signal(SurfaceMode::Vibrancy);
        let intensity =
            computed(|| morino_domain::settings::material::MaterialIntensity::default());
        style::install_surface_mode(computed(move || mode.get()), intensity);
        view()
            .flex_1()
            .child(
                view()
                    .label("Card under test")
                    .child(Card::element(CardProps {
                        surface: Prop::from(CardSurface::Pane),
                        children: Prop::new(Children::default()),
                    })),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Toggle mode")
                    .on_press(move || {
                        mode.update(|m| {
                            *m = match *m {
                                SurfaceMode::Vibrancy => SurfaceMode::Solid,
                                SurfaceMode::Solid => SurfaceMode::Vibrancy,
                            };
                        });
                    }),
            )
    }

    let apply_batch = |batch: Option<nsh_core::MountBatch>,
                       styles: &mut HashMap<NodeId, ViewStyle>,
                       labels: &mut HashMap<String, NodeId>| {
        if let Some(batch) = batch {
            for item in batch.items {
                match item {
                    MountItem::ViewStyle { id, style } => {
                        styles.insert(id, *style);
                    }
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label {
                            labels.insert(label.to_string(), id);
                        }
                    }
                    _ => {}
                }
            }
        }
    };

    let alpha_byte =
        |alpha: f32| Color::from(nsh_core::color::rgb(0).to_hsla().alpha(alpha)).0 & 0xff;

    for (dark, expected_vib) in [
        (false, alpha_byte(material::CANVAS_OPACITY_LIGHT)),
        (true, alpha_byte(material::CANVAS_OPACITY_DARK)),
    ] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(400.0), Points(300.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_appearance(if dark {
            Appearance::Dark
        } else {
            Appearance::Light
        });
        core.mount_root(&Root::new::<CardHarness>(|| ()));

        let mut styles = HashMap::new();
        let mut labels = HashMap::new();
        apply_batch(core.commit(), &mut styles, &mut labels);
        let toggle_id = labels["Toggle mode"];

        let find_pane_alpha = |styles: &HashMap<NodeId, ViewStyle>, expected: u32| {
            styles
                .values()
                .any(|s| s.background_color.0 != 0 && (s.background_color.0 & 0xff) == expected)
        };

        assert!(
            find_pane_alpha(&styles, expected_vib),
            "Vibrancy Card(pane) should have alpha byte {expected_vib} (dark={dark})"
        );

        assert!(core.component_event(toggle_id, EventKind::Press, &EventPayload::None));
        core.run_component_tasks();
        apply_batch(core.commit(), &mut styles, &mut labels);

        assert!(
            find_pane_alpha(&styles, 255),
            "Solid Card(pane) should update to opaque alpha byte 255 without remounting (dark={dark})"
        );
        assert!(
            !find_pane_alpha(&styles, expected_vib),
            "Solid Card(pane) must no longer carry vibrancy alpha {expected_vib} (dark={dark})"
        );
    }
}
