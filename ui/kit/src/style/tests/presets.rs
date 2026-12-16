use octarium_domain::settings::appearance::ThemePreset;

use super::*;

fn adaptive(role: ColorRole, preset: ThemePreset) -> AdaptiveColor {
    let pair = crate::style::preset::pair(role, Some(preset));
    AdaptiveColor::rgb(pair.light, pair.dark)
}

#[test]
fn all_presets_project_accents_without_recoloring_neutral_or_status_roles() {
    for preset in ThemePreset::ALL {
        let palette = preset.palette();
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
        for role in [
            ColorRole::Shell,
            ColorRole::Pane,
            ColorRole::Text,
            ColorRole::Danger,
            ColorRole::OnDanger,
            ColorRole::Success,
        ] {
            let pair = crate::design::color(role);
            assert_eq!(
                adaptive(role, preset),
                AdaptiveColor::rgb(pair.light, pair.dark)
            );
        }
    }
}

#[component]
fn PresetFixture() -> impl IntoElement {
    let selected = signal(ThemePreset::Teal);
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
        .child(view().label("Neutral pane").bg(color(ColorRole::Pane)))
        .child(view().label("Selection").bg(color(ColorRole::Selection)))
        .child(
            nsh_base::button()
                .accessibility_label("Amber")
                .on_press(move || selected.set(ThemePreset::Amber)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Teal")
                .on_press(move || selected.set(ThemePreset::Teal)),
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
    core.set_tokens(tokens_for_preset(Some(ThemePreset::Teal)));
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
    let neutral = styles[&labels["Neutral pane"]].background_color;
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
    };
    assert_palette(&styles, ThemePreset::Teal, false);
    for (label, preset, dark) in [
        ("Amber", ThemePreset::Amber, false),
        ("Teal", ThemePreset::Teal, true),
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
            assert_eq!(styles[&labels["Neutral pane"]].background_color, neutral);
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
    let expected_accent = adaptive(ColorRole::Accent, ThemePreset::Teal);
    assert_eq!(core.tokens().color("primary"), Some(expected_accent));
    assert_eq!(
        styles[&labels["Token accent"]].background_color,
        nsh_core::Color::from(expected_accent.light)
    );
}
