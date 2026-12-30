use morino_domain::settings::appearance::ThemePreset;

use super::*;
use crate::design::surfaces::SurfaceMode;

fn adaptive(role: ColorRole, preset: ThemePreset) -> AdaptiveColor {
    crate::style::preset::adaptive(role, Some(preset), 1.0)
}

#[test]
fn all_presets_project_accents_and_surfaces_without_recoloring_text_or_status() {
    for preset in ThemePreset::ALL {
        let palette = crate::design::preset_palette(preset);
        for (role, light, dark) in [
            (ColorRole::Accent, palette.light[0], palette.dark[0]),
            (
                ColorRole::SelectionBorder,
                palette.light[0],
                palette.dark[0],
            ),
            (ColorRole::Focus, palette.light[0], palette.dark[0]),
            (ColorRole::AccentHover, palette.light[1], palette.dark[1]),
            (ColorRole::Selection, palette.light[3], palette.dark[4]),
            (ColorRole::OnAccent, "#FFFFFF", palette.dark[3]),
        ] {
            let rgb = |hex: &str| u32::from_str_radix(&hex[1..], 16).unwrap();
            assert_eq!(
                adaptive(role, preset),
                AdaptiveColor::rgb(rgb(light), rgb(dark)),
                "{preset:?} {role:?}"
            );
        }
        let surfaces = crate::design::surface_palette(Some(preset));
        for (role, expected) in [
            (ColorRole::Shell, surfaces.shell),
            (ColorRole::Pane, surfaces.pane),
            (ColorRole::Chrome, surfaces.chrome),
            (ColorRole::Inset, surfaces.inset),
            (ColorRole::Hover, surfaces.hover),
            (ColorRole::Raised, surfaces.raised),
            (ColorRole::SelectedRow, surfaces.selected_row),
            (ColorRole::UserMessage, surfaces.user_message),
            (ColorRole::WindowEdge, surfaces.window_edge),
            (ColorRole::Composer, surfaces.input_active),
            (ColorRole::ComposerBorder, surfaces.composer_border),
        ] {
            assert_eq!(
                crate::style::preset::pair(role, Some(preset)),
                expected,
                "{preset:?} {role:?}"
            );
        }
        for role in [
            ColorRole::Text,
            ColorRole::Body,
            ColorRole::Danger,
            ColorRole::OnDanger,
            ColorRole::Success,
            ColorRole::Warning,
        ] {
            let pair = crate::design::color(role);
            assert_eq!(
                crate::style::preset::pair(role, Some(preset)),
                pair,
                "{preset:?} {role:?}"
            );
        }
    }
}

#[component]
fn PresetFixture() -> impl IntoElement {
    let selected = signal(ThemePreset::Original);
    install_preset(computed(move || selected.get()));
    effect(move || {
        let expected = adaptive(ColorRole::Accent, selected.get());
        nsh_core::element::after_answer(move || {
            assert_eq!(
                nsh_core::element::tokens().color("primary"),
                Some(expected),
                "startup barrier released before theme tokens"
            );
        });
    });
    view()
        .flex_col()
        .child(view().label("Direct accent").bg(color(ColorRole::Accent)))
        .child(
            view()
                .label("Closure accent")
                .bg(|| color(ColorRole::Accent)),
        )
        .child(
            view()
                .label("Token accent")
                .bg(|| nsh_core::element::tokens().color("primary").unwrap()),
        )
        .child(view().label("Preset shell").bg(color(ColorRole::Shell)))
        .child(view().label("Preset pane").bg(color(ColorRole::Pane)))
        .child(
            view()
                .label("Preset user bubble")
                .bg(color(ColorRole::UserMessage)),
        )
        .child(
            view()
                .label("Surface shell")
                .bg(surface_fill(SurfaceRole::Shell)),
        )
        .child(
            view()
                .label("Surface canvas")
                .bg(surface_fill(SurfaceRole::Canvas)),
        )
        .child(
            view()
                .label("Surface card")
                .bg(surface_fill(SurfaceRole::Card)),
        )
        .child(view().label("Sky top").bg(shell_sky_top()))
        .child(view().label("Status danger").bg(color(ColorRole::Danger)))
        .child(view().label("Selection").bg(color(ColorRole::Selection)))
        .child(
            nsh_base::button()
                .accessibility_label("Amber")
                .on_press(move || selected.set(ThemePreset::Amber)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Original")
                .on_press(move || selected.set(ThemePreset::Original)),
        )
}

#[test]
fn preset_changes_update_direct_closure_and_token_bindings_without_remounts() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(600.0), Points(400.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_appearance(nsh_core::platform::Appearance::Light);
    core.set_tokens(tokens_for_preset(Some(ThemePreset::Original)));
    core.mount_root(&Root::new::<PresetFixture>(|| ()));
    let mut labels = HashMap::new();
    let mut styles = HashMap::new();
    for item in core.commit().unwrap().items {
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
    let danger = styles[&labels["Status danger"]].background_color;
    let initial_shell = styles[&labels["Preset shell"]].background_color;
    let initial_pane = styles[&labels["Preset pane"]].background_color;
    let initial_sky = styles[&labels["Sky top"]].background_color;
    let assert_palette = |styles: &HashMap<NodeId, ViewStyle>, preset, dark| {
        let accent = adaptive(ColorRole::Accent, preset);
        let selection = adaptive(ColorRole::Selection, preset);
        let concrete = |color: AdaptiveColor| {
            nsh_core::Color::from(if dark { color.dark } else { color.light })
        };
        for label in ["Direct accent", "Closure accent", "Token accent"] {
            assert_eq!(
                styles[&labels[label]].background_color,
                concrete(accent),
                "{label} {preset:?} dark={dark}"
            );
        }
        assert_eq!(
            styles[&labels["Selection"]].background_color,
            concrete(selection)
        );
        let surfaces = crate::design::surface_palette(Some(preset));
        for (label, pair) in [
            ("Preset shell", surfaces.shell),
            ("Preset pane", surfaces.pane),
            ("Preset user bubble", surfaces.user_message),
        ] {
            let expected =
                nsh_core::color::rgb(if dark { pair.dark } else { pair.light }).to_packed();
            assert_eq!(
                styles[&labels[label]].background_color, expected,
                "{label} {preset:?} dark={dark}"
            );
        }
        for (label, role) in [
            ("Surface shell", SurfaceRole::Shell),
            ("Surface canvas", SurfaceRole::Canvas),
            ("Surface card", SurfaceRole::Card),
        ] {
            let p =
                crate::design::surfaces::palette_for(Some(preset), SurfaceMode::Solid, role, 0.72);
            let paint = p.fill[usize::from(dark)];
            let expected: nsh_core::Color = nsh_core::color::rgb(paint.rgb)
                .to_hsla()
                .alpha(paint.alpha)
                .into();
            assert_eq!(
                styles[&labels[label]].background_color, expected,
                "{label} {preset:?} dark={dark}"
            );
        }
        let sky_rgb = if dark {
            surfaces.sky_top.dark
        } else {
            surfaces.sky_top.light
        };
        let sky_alpha = if dark { 0.45 } else { 0.42 };
        let expected_sky: nsh_core::Color = nsh_core::color::rgb(sky_rgb)
            .to_hsla()
            .alpha(sky_alpha)
            .into();
        assert_eq!(
            styles[&labels["Sky top"]].background_color, expected_sky,
            "Sky top {preset:?} dark={dark}"
        );
    };
    assert_palette(&styles, ThemePreset::Original, false);
    for (label, preset, dark) in [
        ("Amber", ThemePreset::Amber, false),
        ("Original", ThemePreset::Original, true),
    ] {
        assert!(core.component_event(
            labels[label],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        if dark {
            core.set_appearance(nsh_core::platform::Appearance::Dark);
        }
        core.run_component_tasks();
        for item in core.commit().unwrap().items {
            match item {
                MountItem::Create { .. } | MountItem::Remove { .. } => {
                    panic!("palette change remounted a retained node")
                }
                MountItem::ViewStyle { id, style } => {
                    styles.insert(id, *style);
                }
                _ => {}
            }
        }
        assert_palette(&styles, preset, dark);
        if !dark {
            assert_eq!(styles[&labels["Status danger"]].background_color, danger);
            assert_ne!(
                styles[&labels["Preset shell"]].background_color,
                initial_shell
            );
            assert_ne!(
                styles[&labels["Preset pane"]].background_color,
                initial_pane
            );
            assert_ne!(styles[&labels["Sky top"]].background_color, initial_sky);
        }
        // The shell releases the daemon gate at this answer boundary, not a timer.
        core.commit();
    }
}

#[test]
fn local_startup_answer_barrier_waits_for_queued_tokens_without_a_seeded_host() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(600.0), Points(400.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_appearance(nsh_core::platform::Appearance::Light);
    core.mount_root(&Root::new::<PresetFixture>(|| ()));
    let mut labels = HashMap::new();
    let mut styles = HashMap::new();
    for item in core.commit().unwrap().items {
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
    core.run_component_tasks();
    let mut events = Vec::new();
    core.take_events(&mut events);
    assert!(
        core.has_due_answers(),
        "after_answer barrier should be due after events are taken"
    );
    if let Some(batch) = core.commit() {
        for item in batch.items {
            if let MountItem::ViewStyle { id, style } = item {
                styles.insert(id, *style);
            }
        }
    }
    assert!(
        !core.has_due_answers(),
        "after_answer assertion should drain on commit"
    );
    let expected_accent = adaptive(ColorRole::Accent, ThemePreset::Original);
    assert_eq!(core.tokens().color("primary"), Some(expected_accent));
    assert_eq!(
        styles[&labels["Token accent"]].background_color,
        nsh_core::Color::from(expected_accent.light)
    );
}

#[test]
fn eager_tone_buttons_and_chips_stay_mounted_and_recolor_on_preset_and_intensity_changes() {
    use std::cell::Cell;

    use morino_domain::settings::appearance::ThemeIntensity;

    use crate::{
        badge::{self, BadgeTone},
        button::{self, ButtonSize, ButtonTone},
    };

    thread_local! {
        static MOUNTS: Cell<usize> = const { Cell::new(0) };
    }

    #[component]
    fn EagerToneFixture() -> impl IntoElement {
        let selected = signal(ThemePreset::Original);
        let intensity = signal(ThemeIntensity::default());
        install_preset_with_intensity(
            computed(move || selected.get()),
            computed(move || intensity.get()),
        );
        view()
            .flex_col()
            .child(dynamic(move || {
                MOUNTS.with(|count| count.set(count.get() + 1));
                untracked(|| {
                    view()
                        .child(
                            button::labeled_button(
                                ButtonTone::AccentSoft,
                                ButtonSize::Medium,
                                "refresh-cw",
                            )
                            .test_id("tone-button")
                            .child(text("Retry")),
                        )
                        .child(
                            badge::chip(BadgeTone::Accent)
                                .test_id("tone-chip")
                                .child(text("Tag")),
                        )
                })
            }))
            .child(
                nsh_base::button()
                    .test_id("pick-violet")
                    .on_press(move || selected.set(ThemePreset::Violet)),
            )
            .child(
                nsh_base::button()
                    .test_id("pick-intensity-9")
                    .on_press(move || intensity.set(ThemeIntensity::new(9).unwrap())),
            )
    }

    MOUNTS.with(|count| count.set(0));
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(600.0), Points(400.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_appearance(nsh_core::platform::Appearance::Light);
    core.set_tokens(tokens_for_preset_with_intensity(
        Some(ThemePreset::Original),
        ThemeIntensity::default(),
    ));
    core.mount_root(&Root::new::<EagerToneFixture>(|| ()));

    let mut ids = HashMap::new();
    let mut styles = HashMap::new();
    let drain = |core: &mut Core<ApproxTextEngine>,
                 ids: &mut HashMap<String, NodeId>,
                 styles: &mut HashMap<NodeId, ViewStyle>| {
        for _ in 0..4 {
            core.run_component_tasks();
            let Some(batch) = core.commit() else { continue };
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(test_id) = props.test_id {
                            ids.insert(test_id.to_string(), id);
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
    drain(&mut core, &mut ids, &mut styles);
    assert_eq!(MOUNTS.with(Cell::get), 1);

    let button_id = ids["tone-button"];
    let chip_id = ids["tone-chip"];
    let initial_button_bg = styles[&button_id].background_color;
    let initial_chip_bg = styles[&chip_id].background_color;

    assert!(core.component_event(
        ids["pick-violet"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    drain(&mut core, &mut ids, &mut styles);
    assert_eq!(
        MOUNTS.with(Cell::get),
        1,
        "preset change must not rerun dynamic around eager-toned controls"
    );
    assert_ne!(styles[&button_id].background_color, initial_button_bg);
    assert_ne!(styles[&chip_id].background_color, initial_chip_bg);
    let violet_button_bg = styles[&button_id].background_color;

    assert!(core.component_event(
        ids["pick-intensity-9"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    drain(&mut core, &mut ids, &mut styles);
    assert_eq!(
        MOUNTS.with(Cell::get),
        1,
        "intensity change must not rerun dynamic around eager-toned controls"
    );
    assert_eq!(
        styles[&button_id].background_color, violet_button_bg,
        "accent-soft tint tracks preset without remounting"
    );
}
