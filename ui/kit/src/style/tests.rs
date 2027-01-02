use nsh_base::{ButtonElement, MenuItemElement};

use crate::{
    button::{ButtonSize, ButtonTone},
    dialog::DialogAction,
};
mod presets;
mod scroll;

use std::collections::HashMap;

use nsh_core::{ApproxTextEngine, Core, MountItem, NodeId, Points, ViewStyle, element::Root};

use super::*;

#[component]
fn StateFixture() -> impl IntoElement {
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(tab().selected(true).accessibility_label("Selected tab"))
        .child(tab().accessibility_label("Idle tab"))
        .child(files_tree_row().label("Idle file").child(text("file.rs")))
        .child(
            files_tree_row()
                .accessibility_state(nsh_core::AccessibilityState {
                    selected: true,
                    ..Default::default()
                })
                .label("Selected file")
                .child(text("active.rs")),
        )
        .child(
            files_tree_row()
                .disabled(true)
                .label("Disabled file")
                .child(text("blocked.rs")),
        )
        .child(
            segmented_option("files")
                .selected(true)
                .accessibility_label("Selected segment"),
        )
        .child(segmented_option("files").accessibility_label("Idle segment"))
        .child(
            picker_option()
                .checked(Some(true))
                .role(Some(AccessibilityRole::MenuItemRadio))
                .accessibility_label("Checked picker")
                .child(text("Model")),
        )
        .child(
            picker_option()
                .accessibility_label("Idle picker")
                .child(text("Action")),
        )
        .child(
            picker_option()
                .disabled(true)
                .accessibility_label("Disabled picker")
                .child(text("Unavailable")),
        )
        .child(
            selectable_card()
                .selected(true)
                .accessibility_label("Selected card")
                .child(text("Light")),
        )
        .child(
            selectable_card()
                .disabled(true)
                .accessibility_label("Disabled card")
                .child(text("Dark")),
        )
        .child(tab_close().accessibility_label("Close tab"))
        .child(quiet_button().accessibility_label("Quiet button"))
        .child(icon_action("plus").accessibility_label("Icon action"))
        .child(label_action("plus").accessibility_label("Label action"))
        .child(
            disclosure_action("panel-left")
                .optional_label(Some("Disclosure".into()))
                .accessibility_state(nsh_core::AccessibilityState {
                    expanded: Some(true),
                    ..Default::default()
                }),
        )
        .child(menu_trigger().label("Menu trigger").child(text("Model")))
        .child(
            resize_grip()
                .h(px(dimension::BORDER))
                .label("Resize divider")
                .bg(color(ColorRole::SoftBorder)),
        )
}
#[test]
fn resolved_combined_states_keep_preview_surfaces_and_one_disclosure_host() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(700.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<StateFixture>(|| ()));
    let mut labels = HashMap::<String, NodeId>::new();
    let mut styles = HashMap::<NodeId, ViewStyle>::new();
    let mut expanded = Vec::new();
    {
        let mut collect = |batch: nsh_core::MountBatch| {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if props.accessibility.state.expanded == Some(true) {
                            expanded.push((id, props.accessibility.role, props.focusable));
                        }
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
        };
        collect(core.commit().unwrap());
    }
    assert_eq!(expanded.len(), 1);
    assert_eq!(expanded[0].1, AccessibilityRole::Button);
    assert_eq!(expanded[0].2, Some(false));
    assert_eq!(
        styles[&labels["Close tab"]].border_radius,
        Points(shape::TAB_CLOSE)
    );
    assert_eq!(
        styles[&labels["Quiet button"]].border_radius,
        Points(shape::CONTROL)
    );
    assert_eq!(
        styles[&labels["Idle segment"]].border_radius,
        Points(shape::SEGMENTED)
    );
    let selected = styles[&labels["Selected tab"]].background_color;
    assert_ne!(selected, nsh_core::Color::TRANSPARENT);
    for label in [
        "Selected tab",
        "Idle tab",
        "Selected segment",
        "Idle segment",
    ] {
        core.set_states(labels[label], nsh_core::tailwind::state::HOVERED);
    }
    for item in core.commit().unwrap().items {
        if let MountItem::ViewStyle { id, style } = item {
            styles.insert(id, *style);
        }
    }
    for label in ["Selected tab", "Selected segment"] {
        assert_eq!(styles[&labels[label]].background_color, selected);
    }
    for label in ["Idle tab", "Idle segment"] {
        assert_eq!(
            styles[&labels[label]].background_color,
            nsh_core::Color::TRANSPARENT
        );
    }
}

#[component]
fn CompositionProtectedControls() -> impl IntoElement {
    let blocked = signal(false);
    let unavailable = signal(false);
    view()
        .flex_col()
        .child(
            nsh_base::button()
                .accessibility_label("Toggle composition")
                .on_press(move || blocked.update(|value| *value = !*value)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Toggle availability")
                .on_press(move || unavailable.update(|value| *value = !*value)),
        )
        .child(
            disclosure_action("panel-left-open")
                .label("Sidebar")
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get()),
        )
        .child(
            icon_action("settings-2")
                .accessibility_label("Settings")
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get()),
        )
        .child(
            label_action("plus")
                .accessibility_label("New workspace")
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get()),
        )
        .child(
            icon_action("refresh-cw")
                .accessibility_label("Reconnect")
                .disabled_style(|s| s.opacity(move || availability_opacity(unavailable.get(), 1.0)))
                .disabled(move || blocked.get() || unavailable.get()),
        )
}

#[test]
fn composition_gate_changes_accessibility_without_dimming_available_controls() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(700.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<CompositionProtectedControls>(|| ()));

    let mut labels = HashMap::new();
    let mut styles = HashMap::new();
    let mut disabled = HashMap::new();
    for (transition, is_blocked, is_unavailable) in [
        (None, false, false),
        (Some("Toggle composition"), true, false),
        (Some("Toggle availability"), true, true),
        (Some("Toggle composition"), false, true),
        (Some("Toggle availability"), false, false),
    ] {
        if let Some(label) = transition {
            assert!(core.component_event(
                labels[label],
                nsh_core::EventKind::Press,
                &nsh_core::EventPayload::None
            ));
            core.run_component_tasks();
        }
        for item in core.commit().unwrap().items {
            match item {
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label {
                        labels.insert(label.to_string(), id);
                        disabled.insert(id, props.accessibility.state.disabled);
                    }
                }
                MountItem::ViewStyle { id, style } => {
                    styles.insert(id, style.opacity);
                }
                _ => {}
            }
        }
        for label in ["Sidebar", "Settings", "New workspace", "Reconnect"] {
            let id = labels[label];
            let really_unavailable = label == "Reconnect" && is_unavailable;
            assert_eq!(disabled[&id], is_blocked || really_unavailable, "{label}");
            assert_eq!(
                styles[&id],
                availability_opacity(really_unavailable, 1.0),
                "{label}"
            );
        }
    }
}

#[component]
fn QuietActionFixture() -> impl IntoElement {
    let invoked = signal(false);
    action_button()
        .accessibility_label("Permission action")
        .disabled(move || invoked.get())
        .on_press(move || invoked.set(true))
        .child(text("Permission action"))
}

#[test]
fn quiet_action_exposes_keyboard_focus_and_updates_disabled_state_on_press() {
    use nsh_core::{EventKind, EventPayload, platform::InputModality, tailwind::state::FOCUSED};

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(700.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<QuietActionFixture>(|| ()));
    let mounted = core.commit().unwrap();
    let mut buttons = mounted.items.iter().filter_map(|item| match item {
        MountItem::ViewProps { id, props }
            if props.accessibility.label.as_deref() == Some("Permission action") =>
        {
            Some((*id, props))
        }
        _ => None,
    });
    let (id, props) = buttons.next().unwrap();
    assert!(buttons.next().is_none());
    assert_eq!(props.accessibility.role, AccessibilityRole::Button);
    assert!(props.focus_stop(true));

    let rest = mounted
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ViewStyle { id: target, style } if *target == id => {
                Some(style.background_color)
            }
            _ => None,
        })
        .unwrap();
    core.set_input_modality(InputModality::Keyboard);
    core.set_states(id, FOCUSED);
    assert!(core.commit().unwrap().items.iter().any(|item| matches!(
        item,
        MountItem::ViewStyle { id: target, style }
            if *target == id && style.background_color != rest
    )));

    assert!(core.component_event(id, EventKind::Press, &EventPayload::None));
    core.run_component_tasks();
    assert!(core.commit().unwrap().items.iter().any(|item| matches!(
        item,
        MountItem::ViewProps { id: target, props }
            if *target == id && props.accessibility.state.disabled && !props.focus_stop(true)
    )));
}

#[test]
fn buttons_and_selectors_never_draw_focus_outlines_or_take_focus_stops() {
    use nsh_core::{platform::InputModality, tailwind::state::FOCUSED};

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(900.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<StateFixture>(|| ()));
    let mut labels = HashMap::new();
    let mut focusable = HashMap::new();
    let mut styles = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ViewProps { id, props } => {
                if let Some(label) = props.accessibility.label {
                    let key = label.to_string();
                    focusable.insert(id, props.focusable);
                    labels.insert(key, id);
                }
            }
            MountItem::ViewStyle { id, style } => {
                styles.insert(id, *style);
            }
            _ => {}
        }
    }
    let collect_styles = |core: &mut Core<ApproxTextEngine>, styles: &mut HashMap<_, _>| {
        for item in core.commit().into_iter().flat_map(|batch| batch.items) {
            if let MountItem::ViewStyle { id, style } = item {
                styles.insert(id, *style);
            }
        }
    };
    for label in [
        "Disclosure",
        "Menu trigger",
        "Selected tab",
        "Close tab",
        "Selected file",
        "Selected card",
        "Icon action",
        "Label action",
    ] {
        let id = labels[label];
        if matches!(label, "Disclosure" | "Menu trigger" | "Selected file") {
            assert_eq!(focusable[&id], Some(false), "not focusable: {label}");
        }
        let fill = styles[&id].background_color;
        for modality in [InputModality::Pointer, InputModality::Keyboard] {
            core.set_input_modality(modality);
            core.set_states(id, FOCUSED);
            collect_styles(&mut core, &mut styles);
            assert!(
                !styles[&id].outline.is_visible(),
                "no focus outline ({modality:?}): {label}"
            );
            assert_eq!(styles[&id].background_color, fill);
        }
    }
}

#[test]
fn files_content_geometry_and_combined_states_preserve_selection_focus_and_disabled() {
    use nsh_core::tailwind::state::{FOCUSED, HOVERED, PRESSED};
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(700.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<StateFixture>(|| ()));
    let mut labels = HashMap::new();
    let mut styles = HashMap::new();
    let mut frames = HashMap::new();
    let mut type_checked = false;
    core.set_environment(nsh_core::element::Environment {
        pixel_ratio: 2.0,
        ..Default::default()
    });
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
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            MountItem::Text { text, .. } if text.text == "file.rs" => {
                assert_eq!(
                    text.spans[0].style.font_size,
                    Points(typography::FILE_TREE_LABEL.size)
                );
                assert_eq!(
                    text.spans[0].style.font_family,
                    Some(nsh_core::FontFamily::new(typography::FILE_TREE_FAMILY))
                );
                type_checked = true;
            }
            _ => {}
        }
    }
    assert!(type_checked);
    for label in ["Idle file", "Selected file", "Disabled file"] {
        assert_eq!(
            frames[&labels[label]].size.height,
            Points(dimension::FILE_TREE_ROW_HEIGHT)
        );
        assert_eq!(
            styles[&labels[label]].border_radius,
            Points(dimension::FILE_TREE_ROW_RADIUS)
        );
    }
    let selected = styles[&labels["Selected file"]].background_color;
    assert_ne!(selected, nsh_core::Color::TRANSPARENT);
    for states in [HOVERED, HOVERED | PRESSED, HOVERED | PRESSED | FOCUSED] {
        for label in ["Idle file", "Selected file", "Disabled file"] {
            core.set_states(labels[label], states);
        }
        for item in core.commit().into_iter().flat_map(|b| b.items) {
            if let MountItem::ViewStyle { id, style } = item {
                styles.insert(id, *style);
            }
        }
        assert_eq!(styles[&labels["Selected file"]].background_color, selected);
        assert!(styles[&labels["Disabled file"]].opacity < 1.0);
    }
}

#[test]
fn picker_and_card_recipes_resolve_real_combined_states_on_one_host() {
    use nsh_core::tailwind::state::{FOCUSED, HOVERED, PRESSED};
    for dark in [false, true] {
        let size = nsh_core::Size::new(Points(800.0), Points(900.0));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(nsh_core::element::Environment {
            dark,
            window: size,
            ..Default::default()
        });
        core.set_appearance(if dark {
            nsh_core::platform::Appearance::Dark
        } else {
            nsh_core::platform::Appearance::Light
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<StateFixture>(|| ()));
        let mut labels = HashMap::new();
        let mut styles = HashMap::new();
        let mut roles = HashMap::new();
        for item in core.commit().unwrap().items {
            match item {
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label {
                        roles.insert(id, props.accessibility.role);
                        labels.insert(label.to_string(), id);
                    }
                }
                MountItem::ViewStyle { id, style } => {
                    styles.insert(id, *style);
                }
                _ => {}
            }
        }
        assert_eq!(
            roles[&labels["Checked picker"]],
            AccessibilityRole::MenuItemRadio
        );
        assert_eq!(roles[&labels["Selected card"]], AccessibilityRole::Button);
        let palette = |role| {
            let pair = crate::design::color(role);
            nsh_core::color::rgb(if dark { pair.dark } else { pair.light }).to_packed()
        };
        assert_eq!(
            styles[&labels["Checked picker"]].background_color,
            palette(ColorRole::Hover)
        );
        assert_eq!(
            styles[&labels["Idle picker"]].background_color,
            nsh_core::Color::TRANSPARENT
        );
        for (states, fill) in [
            (HOVERED, ColorRole::Hover),
            (HOVERED | PRESSED, ColorRole::Raised),
            (FOCUSED, ColorRole::Raised),
            (HOVERED | PRESSED | FOCUSED, ColorRole::Raised),
        ] {
            for label in [
                "Checked picker",
                "Idle picker",
                "Disabled picker",
                "Selected card",
                "Disabled card",
            ] {
                core.set_states(labels[label], states);
            }
            for item in core.commit().unwrap().items {
                if let MountItem::ViewStyle { id, style } = item {
                    styles.insert(id, *style);
                }
            }
            for label in ["Disabled picker", "Disabled card"] {
                assert!(styles[&labels[label]].opacity < 1.0);
            }
            assert_eq!(
                styles[&labels["Disabled picker"]].background_color,
                nsh_core::Color::TRANSPARENT
            );
            assert!(!styles[&labels["Disabled picker"]].outline.is_visible());
            assert_ne!(
                styles[&labels["Selected card"]].background_color,
                nsh_core::Color::TRANSPARENT
            );
            for label in ["Checked picker", "Idle picker"] {
                assert!(!styles[&labels[label]].outline.is_visible());
                assert_ne!(
                    styles[&labels[label]].background_color,
                    nsh_core::Color::TRANSPARENT
                );
                assert_eq!(styles[&labels[label]].background_color, palette(fill));
            }
        }
    }
}

#[test]
fn status_kinds_map_only_to_real_semantic_roles() {
    assert_eq!(status_role(StatusLight::Normal), ColorRole::Quiet);
    assert_eq!(status_role(StatusLight::Running), ColorRole::Accent);
    assert_eq!(status_role(StatusLight::Done), ColorRole::Success);
    assert_eq!(status_role(StatusLight::Error), ColorRole::Danger);
    assert_eq!(status_glyph_role(StatusLight::Normal), ColorRole::Text);
    assert_eq!(status_glyph_role(StatusLight::Running), ColorRole::Accent);
    assert_eq!(status_glyph_role(StatusLight::Done), ColorRole::Success);
    assert_eq!(status_glyph_role(StatusLight::Error), ColorRole::Danger);
    assert_ne!(StatusLight::Running, StatusLight::Normal);
    assert_eq!(StatusLight::default(), StatusLight::Normal);
}

#[test]
fn every_new_recipe_has_the_published_additive_signature() {
    let _: fn() -> ButtonElement = tab;
    let _: fn() -> ButtonElement = tab_close;
    let _: fn(&str) -> ButtonElement = segmented_option;
    fn published_status_recipe<F, E>(_: F)
    where
        F: Fn(Memo<StatusLight>) -> E,
        E: IntoElement,
    {
    }
    published_status_recipe(status_light);
    let _: fn(&str) -> Svg = icon;
    let _: fn(&str) -> ButtonElement = icon_action;
    let _: fn(&str) -> ButtonElement = label_action;
    let _: fn() -> MenuItemElement = picker_option;
    let _: fn() -> ButtonElement = selectable_card;
    let _: fn(&str, &str, &str) -> View = empty_state;
    let _: fn() -> View = row;
    let _: fn() -> View = files_tree_row;
    let _: fn(usize) -> View = files_tree_guides;
    let _: fn() -> View = action;

    // NSH text bindings need an entered reactive owner even when merely
    // constructing declarations. No window, model or backend is started.
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = nsh_core::element::reactive::create_root(|| {
        let _ = view().modern_card().into_element();
        let _ = view().modern_overlay_card().into_element();
        let _ = tab().into_element();
        let _ = tab_close().into_element();
        let _ = segmented_option("files").into_element();
        let _ = status_light(computed(|| StatusLight::Running)).into_element();
        let _ = sidebar_heading_text(String::from("caller-owned copy")).into_element();
        let _ = kbd(SharedString::from("caller-owned binding")).into_element();
    });
    owner.dispose();
}

#[test]
fn card_recipes_resolve_material_and_appearance_in_all_four_quadrants() {
    use nsh_core::{
        element::Environment,
        platform::{Appearance, Os},
    };

    for os in [Os::Ios, Os::MacOs] {
        for dark in [false, true] {
            for mode in [SurfaceMode::Solid, SurfaceMode::Vibrancy] {
                let size = nsh_core::Size::new(Points(800.0), Points(600.0));
                let mut core = Core::new(ApproxTextEngine, size);
                core.set_environment(Environment {
                    dark,
                    os,
                    idiom: nsh_core::platform::Idiom::Desktop,
                    window: size,
                    ..Default::default()
                });
                core.set_appearance(if dark {
                    Appearance::Dark
                } else {
                    Appearance::Light
                });
                match mode {
                    SurfaceMode::Solid => {
                        core.mount_root(&Root::new::<SolidSurfaceRecipeFixture>(|| ()))
                    }
                    SurfaceMode::Vibrancy => {
                        core.mount_root(&Root::new::<VibrantSurfaceRecipeFixture>(|| ()))
                    }
                };
                let mut ids = HashMap::new();
                let mut styles = HashMap::new();
                for item in core.commit().unwrap().items {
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
                for (name, role) in [
                    ("card-recipe", SurfaceRole::Card),
                    ("menu-recipe", SurfaceRole::Popover),
                    ("overlay-recipe", SurfaceRole::Popover),
                    ("modal-recipe", SurfaceRole::Modal),
                ] {
                    let actual = &styles[&ids[name]];
                    assert_eq!(actual.border_radius.0, shape::CARD);
                    assert!(!actual.borders.is_visible());
                    let expected_bg = if mode == SurfaceMode::Vibrancy
                        && matches!(name, "menu-recipe" | "overlay-recipe")
                    {
                        assert_eq!(actual.glass_effect, nsh_core::GlassEffect::Regular);
                        assert!(actual.continuous_corners);
                        let token = if name == "menu-recipe" && os == Os::MacOs {
                            GlassOverlayToken::Fallback
                        } else {
                            GlassOverlayToken::MenuFill
                        };
                        let glass = glass_overlay_adaptive(token, None);
                        if dark { glass.dark } else { glass.light }.into()
                    } else {
                        let intensity = crate::design::material::shell_tint(Default::default());
                        let paint = crate::design::surfaces::palette(mode, role, intensity).fill
                            [usize::from(dark)];
                        nsh_core::color::rgb(paint.rgb)
                            .to_hsla()
                            .alpha(paint.alpha)
                            .into()
                    };
                    assert_eq!(
                        actual.background_color, expected_bg,
                        "{name}: {os:?}, {mode:?}, dark={dark}"
                    );
                }
            }
        }
    }
}

#[test]
fn menu_glass_tokens_track_preset_hue_intensity_and_neutral_original() {
    use morino_domain::settings::appearance::{ThemeIntensity, ThemePreset};

    let token_pair = |preset: ThemePreset, intensity: u8, name: &str| {
        let vars = theme_css_vars_with_intensity(Some(preset), ThemeIntensity::clamped(intensity));
        vars.into_iter()
            .find(|(k, _, _)| *k == name)
            .map(|(_, light, dark)| (light, dark))
            .expect(name)
    };
    let chroma = |hex: &str| {
        let r = u8::from_str_radix(&hex[1..3], 16).unwrap() as i32;
        let g = u8::from_str_radix(&hex[3..5], 16).unwrap() as i32;
        let b = u8::from_str_radix(&hex[5..7], 16).unwrap() as i32;
        r.max(g).max(b) - r.min(g).min(b)
    };

    for name in [
        "glass-menu-tint",
        "glass-menu-fill",
        "glass-overlay-fallback",
        "glass-edge",
    ] {
        let (orig_l, orig_d) = token_pair(ThemePreset::Original, 5, name);
        assert!(
            chroma(&orig_l) <= 4 && chroma(&orig_d) <= 4,
            "Original {name} should stay neutral: {orig_l} / {orig_d}"
        );
        for preset in [
            ThemePreset::Blue,
            ThemePreset::Rose,
            ThemePreset::Amber,
            ThemePreset::Green,
        ] {
            let (l1, d1) = token_pair(preset, 1, name);
            let (l5, d5) = token_pair(preset, 5, name);
            let (l9, d9) = token_pair(preset, 9, name);
            assert_ne!(
                (l5.as_str(), d5.as_str()),
                (orig_l.as_str(), orig_d.as_str()),
                "{preset:?} {name}"
            );
            assert_ne!(
                (l1.as_str(), d1.as_str()),
                (l5.as_str(), d5.as_str()),
                "{preset:?} {name} level 1 vs 5"
            );
            assert_ne!(
                (l9.as_str(), d9.as_str()),
                (l5.as_str(), d5.as_str()),
                "{preset:?} {name} level 9 vs 5"
            );
            assert!(
                chroma(&l9) >= chroma(&l5) && chroma(&l5) >= chroma(&l1),
                "{preset:?} {name} light chroma should scale with intensity: {l1} {l5} {l9}"
            );
            assert!(
                chroma(&d9) >= chroma(&d5) && chroma(&d5) >= chroma(&d1),
                "{preset:?} {name} dark chroma should scale with intensity: {d1} {d5} {d9}"
            );
        }
    }

    let blue_l5 = token_pair(ThemePreset::Blue, 5, "glass-overlay-fallback").0;
    let rose_l5 = token_pair(ThemePreset::Rose, 5, "glass-overlay-fallback").0;
    let amber_l5 = token_pair(ThemePreset::Amber, 5, "glass-overlay-fallback").0;
    let green_l5 = token_pair(ThemePreset::Green, 5, "glass-overlay-fallback").0;
    assert!(
        chroma(&blue_l5) >= 16,
        "Blue menu fallback should stay visibly blue: {blue_l5}"
    );
    assert_ne!(blue_l5, rose_l5);
    assert_ne!(amber_l5, green_l5);
}

#[component]
fn SolidSurfaceRecipeFixture() -> impl IntoElement {
    surface_recipe_fixture(SurfaceMode::Solid)
}

#[component]
fn VibrantSurfaceRecipeFixture() -> impl IntoElement {
    surface_recipe_fixture(SurfaceMode::Vibrancy)
}

fn surface_recipe_fixture(mode: SurfaceMode) -> View {
    install_surface_mode(computed(move || mode), computed(Default::default));
    view()
        .child(view().test_id("card-recipe").modern_card())
        .child(view().test_id("menu-recipe").modern_menu_card())
        .child(view().test_id("overlay-recipe").modern_overlay_card())
        .child(
            view()
                .test_id("modal-recipe")
                .bg(surface_fill(SurfaceRole::Modal))
                .rounded(px(shape::CARD)),
        )
}

#[test]
fn dock_resize_grip_highlights_as_a_single_line_without_an_outline_box() {
    use nsh_core::{
        platform::InputModality,
        tailwind::state::{FOCUSED, HOVERED, PRESSED},
    };

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(900.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<StateFixture>(|| ()));
    let mut grip = None;
    let mut styles = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ViewProps { id, props }
                if props.accessibility.label.as_deref() == Some("Resize divider") =>
            {
                grip = Some(id);
            }
            MountItem::ViewStyle { id, style } => {
                styles.insert(id, *style);
            }
            _ => {}
        }
    }
    let grip = grip.unwrap();
    let rest_bg = styles[&grip].background_color;
    assert!(!styles[&grip].outline.is_visible());

    for (modality, states) in [
        (InputModality::Pointer, FOCUSED),
        (InputModality::Pointer, HOVERED),
        (InputModality::Pointer, PRESSED),
        (InputModality::Keyboard, FOCUSED),
    ] {
        core.set_input_modality(modality);
        core.set_states(grip, states);
        for item in core.commit().into_iter().flat_map(|batch| batch.items) {
            if let MountItem::ViewStyle { id, style } = item {
                styles.insert(id, *style);
            }
        }
        let s = &styles[&grip];
        assert!(!s.outline.is_visible(), "no outline box on {states:?}");
        if modality == InputModality::Pointer && states == FOCUSED {
            assert_eq!(s.background_color, rest_bg);
        } else {
            assert_ne!(s.background_color, rest_bg);
        }
    }
}

#[test]
fn adapter_preserves_preview_colors_without_a_second_palette() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    for role in [
        ColorRole::SuccessSurface,
        ColorRole::DangerSurface,
        ColorRole::Overlay,
        ColorRole::WindowEdge,
        ColorRole::Composer,
        ColorRole::UserMessage,
    ] {
        let pair = crate::design::color(role);
        let [light, dark] = crate::design::opacity(role);
        let rgb = AdaptiveColor::rgb(pair.light, pair.dark);
        assert_eq!(
            AdaptiveColor::from(color(role)),
            AdaptiveColor::new(rgb.light.alpha(light), rgb.dark.alpha(dark))
        );
    }
}

#[test]
fn scrim_tokens_dim_both_light_and_dark_surfaces() {
    let modal = modal_scrim();
    let viewer = viewer_scrim();
    let drawer = drawer_scrim();
    assert_eq!(modal.light.a, 0.48);
    assert_eq!(modal.dark.a, 0.48);
    assert!(modal.light.a < viewer.light.a && modal.dark.a < viewer.dark.a);
    assert!(drawer.light.a > 0.0 && drawer.dark.a > 0.0);
    assert!(drawer.light.a < modal.light.a && drawer.dark.a < modal.dark.a);
    assert!(modal.light.l < 0.2 && modal.dark.l < 0.05);
    assert!(viewer.light.l < 0.2 && viewer.dark.l < 0.05);
}

#[test]
fn kit_primitives_and_presets_resolve_cleanly() {
    use morino_domain::settings::appearance::ThemePreset;

    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = nsh_core::element::reactive::create_root(|| {
        let _ = crate::surface::sidebar_group_card(|| true).into_element();
        let _ = crate::surface::sidebar_group_card(|| false).into_element();
        let _ = crate::button::pill_button(ButtonTone::Primary, ButtonSize::Dense).into_element();
        assert_ne!(wash_surface().light, tile_surface().light);
        assert_ne!(line_border().dark, wash_surface().dark);
        assert_eq!(composer_shadows().len(), 2);
        assert_eq!(selected_row_shadows().len(), 1);
        assert_ne!(
            composer_shadows_for(false)[0].color,
            composer_shadows_for(true)[0].color
        );
        assert_ne!(
            popover_shadows_for(false)[0].color,
            popover_shadows_for(true)[0].color
        );
    });
    owner.dispose();

    for preset in ThemePreset::ALL {
        let palette = crate::design::preset_palette(preset);
        let rgb = |hex: &str| u32::from_str_radix(&hex[1..], 16).unwrap();
        let link = crate::style::preset::pair(ColorRole::Link, Some(preset));
        assert_eq!(link.light, rgb(palette.light[0]));
        assert_eq!(link.dark, rgb(palette.dark[0]));
        let selected_row = crate::style::preset::pair(ColorRole::SelectedRow, Some(preset));
        assert_eq!(
            selected_row,
            crate::design::surface_palette(Some(preset)).selected_row
        );
    }
}

#[component]
fn DividerFixture() -> impl IntoElement {
    view()
        .w(px(300.0))
        .child(divider().optional_label(Some("Region divider".into())))
}

#[test]
fn region_divider_reserves_space_without_painting_a_line() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(300.0), Points(100.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<DividerFixture>(|| ()));
    let mut divider = None;
    let mut frames = HashMap::<NodeId, nsh_core::Bounds<Points>>::new();
    let mut styles = HashMap::<NodeId, ViewStyle>::new();
    let mut parents = HashMap::<NodeId, NodeId>::new();
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else {
            continue;
        };
        for item in batch.items {
            match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("Region divider") =>
                {
                    divider = Some(id);
                }
                MountItem::Frame { id, frame } => {
                    frames.insert(id, frame);
                }
                MountItem::ViewStyle { id, style } => {
                    styles.insert(id, *style);
                }
                MountItem::Insert { parent, child, .. } => {
                    parents.insert(child, parent);
                }
                _ => {}
            }
        }
    }
    let divider = divider.expect("divider mounts");
    assert_eq!(frames[&divider].size.height.0, dimension::BORDER);
    assert!(!parents.values().any(|parent| *parent == divider));
    assert!(styles.get(&divider).is_none_or(|style| !style.borders.is_visible() && style.background_color.0 & 0xff == 0));
}

#[test]
fn reading_fading_edge_sets_native_scroll_behavior_lengths() {
    let expected = nsh_core::FadingEdge {
        start: Points(dimension::READING_FADE_TOP),
        end: Points(dimension::READING_FADE_BOTTOM),
    };
    assert_eq!(reading_fading_edge(), expected);

    #[component]
    fn ReadingFadingEdgeHarness() -> impl IntoElement {
        scroll()
            .w(px(300.0))
            .h(px(200.0))
            .fading_edge_length(reading_fading_edge)
    }

    let size = nsh_core::Size::new(Points(300.0), Points(200.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ReadingFadingEdgeHarness>(|| ()));

    let mut behaviors = Vec::new();
    for _ in 0..4 {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let MountItem::ScrollBehavior { behavior, .. } = item {
                    behaviors.push(behavior.fading_edge);
                }
            }
        }
    }
    assert_eq!(behaviors, vec![expected]);
}

#[test]
fn mobile_button_primitives_separate_touch_targets_from_visual_caps() {
    use nsh_core::{
        element::Environment,
        platform::{Appearance, Idiom, Os},
    };

    #[component]
    fn MobileButtonsFixture() -> impl IntoElement {
        view()
            .flex_row()
            .items_center()
            .child(
                crate::button::compact_action_button(ButtonTone::AccentSoft, "check", || {
                    "Allow once".to_owned()
                })
                .test_id("compact-action")
                .accessibility_label("Allow once"),
            )
            .child(
                elevated_round_icon_button("arrow-down")
                    .test_id("jump-latest")
                    .accessibility_label("Jump to latest"),
            )
            .child(
                crate::dialog::action("link", DialogAction::Primary)
                    .test_id("dialog-action")
                    .accessibility_label("Connect to host")
                    .child(text("Connect to host")),
            )
    }

    for (
        os,
        idiom,
        width,
        height,
        expected_compact_target,
        expected_compact_cap,
        expected_round_target,
        expected_round_cap,
        expected_dialog_h,
    ) in [
        (
            Os::MacOs,
            Idiom::Desktop,
            1200.0,
            800.0,
            dimension::DENSE_CONTROL_HEIGHT,
            dimension::DENSE_CONTROL_HEIGHT,
            dimension::COMPOSER_ACTION,
            dimension::COMPOSER_ACTION,
            dimension::DIALOG_ACTION,
        ),
        (
            Os::Ios,
            Idiom::Phone,
            402.0,
            874.0,
            dimension::MOBILE_TOUCH,
            dimension::MOBILE_COMPACT_ACTION,
            dimension::MOBILE_TOUCH,
            dimension::MOBILE_COMPOSER_ACTION,
            dimension::MOBILE_DIALOG_ACTION,
        ),
    ] {
        let size = nsh_core::Size::new(Points(width), Points(height));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(Environment {
            os,
            idiom,
            window: size,
            ..Default::default()
        });
        core.set_appearance(Appearance::Light);
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<MobileButtonsFixture>(|| ()));

        let mut test_ids = HashMap::<String, NodeId>::new();
        let mut parents = HashMap::<NodeId, NodeId>::new();
        let mut frames = HashMap::<NodeId, nsh_core::Bounds<Points>>::new();
        for _ in 0..16 {
            let Some(batch) = core.commit() else {
                continue;
            };
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(test_id) = props.test_id {
                            test_ids.insert(test_id.to_string(), id);
                        }
                    }
                    MountItem::Insert { parent, child, .. } => {
                        parents.insert(child, parent);
                    }
                    MountItem::Frame { id, frame } => {
                        frames.insert(id, frame);
                    }
                    _ => {}
                }
            }
        }

        let compact_id = test_ids["compact-action"];
        let compact_cap = *parents
            .iter()
            .find(|(_, parent)| **parent == compact_id)
            .expect("compact action cap")
            .0;
        assert_eq!(
            frames[&compact_id].size.height.0, expected_compact_target,
            "{idiom:?} compact outer height"
        );
        assert_eq!(
            frames[&compact_cap].size.height.0, expected_compact_cap,
            "{idiom:?} compact inner cap height"
        );

        let round_id = test_ids["jump-latest"];
        let round_cap = *parents
            .iter()
            .find(|(_, parent)| **parent == round_id)
            .expect("round icon cap")
            .0;
        assert_eq!(
            frames[&round_id].size.height.0, expected_round_target,
            "{idiom:?} round outer height"
        );
        assert_eq!(
            frames[&round_cap].size.height.0, expected_round_cap,
            "{idiom:?} round inner cap height"
        );

        let dialog_id = test_ids["dialog-action"];
        assert_eq!(
            frames[&dialog_id].size.height.0, expected_dialog_h,
            "{idiom:?} dialog action height"
        );
    }
}

#[test]
fn ios_shapes_use_larger_continuous_radii_without_changing_desktop() {
    use nsh_core::{
        element::Environment,
        platform::{Appearance, Idiom, Os},
    };

    #[component]
    fn ShapesFixture() -> impl IntoElement {
        view()
            .flex_col()
            .child(crate::dialog::card(360.0).test_id("shape-dialog"))
            .child(
                crate::dialog::text_action(|| DialogAction::Primary)
                    .test_id("shape-dialog-action")
                    .child(text("Confirm")),
            )
            .child(crate::input::text_field().test_id("shape-input"))
            .child(crate::surface::item_card().test_id("shape-card"))
            .child(
                row()
                    .adaptive_rounded(shape::WORKSPACE_ROW, shape::MOBILE_ROW)
                    .test_id("shape-agent-row")
                    .child(text("Row")),
            )
            .child(
                crate::button::pill_button(ButtonTone::Secondary, ButtonSize::Default)
                    .test_id("shape-pill-button")
                    .child(text("Pill")),
            )
            .child(
                crate::button::button(ButtonTone::ElevatedRound, ButtonSize::Default)
                    .test_id("shape-elevated-round")
                    .child(text("Round")),
            )
            .child(elevated_round_icon_button("arrow-down").test_id("shape-elevated-icon"))
            .child(crate::dialog::close_button().test_id("shape-dialog-close"))
            .child(
                menu_trigger()
                    .adaptive_rounded_full()
                    .test_id("shape-pill-trigger")
                    .child(text("Codex")),
            )
    }

    for (os, idiom, width, height, continuous, expected) in [
        (
            Os::MacOs,
            Idiom::Desktop,
            1280.0,
            800.0,
            false,
            [
                ("shape-dialog", shape::DIALOG),
                ("shape-dialog-action", shape::CONTROL),
                ("shape-input", shape::CONTROL),
                ("shape-card", shape::CARD),
                ("shape-agent-row", shape::WORKSPACE_ROW),
            ],
        ),
        (
            Os::Ios,
            Idiom::Phone,
            402.0,
            874.0,
            true,
            [
                ("shape-dialog", shape::MOBILE_DIALOG),
                ("shape-dialog-action", shape::MOBILE_DIALOG_ACTION),
                ("shape-input", shape::MOBILE_INPUT),
                ("shape-card", shape::MOBILE_CARD),
                ("shape-agent-row", shape::MOBILE_ROW),
            ],
        ),
    ] {
        let size = nsh_core::Size::new(Points(width), Points(height));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(Environment {
            os,
            idiom,
            window: size,
            ..Default::default()
        });
        core.set_appearance(Appearance::Light);
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<ShapesFixture>(|| ()));

        let mut test_ids = HashMap::<String, NodeId>::new();
        let mut parents = HashMap::<NodeId, NodeId>::new();
        let mut styles = HashMap::<NodeId, ViewStyle>::new();
        for _ in 0..8 {
            core.run_component_tasks();
            let Some(batch) = core.commit() else {
                continue;
            };
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(test_id) = props.test_id {
                            test_ids.insert(test_id.to_string(), id);
                        }
                    }
                    MountItem::Insert { parent, child, .. } => {
                        parents.insert(child, parent);
                    }
                    MountItem::ViewStyle { id, style } => {
                        styles.insert(id, *style);
                    }
                    _ => {}
                }
            }
        }

        for (id, radius) in expected {
            let style = &styles[&test_ids[id]];
            assert_eq!(
                style.border_radius.0, radius,
                "{idiom:?} {id} radius mismatch"
            );
            assert_eq!(
                style.continuous_corners,
                continuous || id == "shape-dialog",
                "{idiom:?} {id} continuous_corners mismatch"
            );
        }

        for id in [
            "shape-pill-button",
            "shape-elevated-round",
            "shape-pill-trigger",
        ] {
            let style = &styles[&test_ids[id]];
            assert!(
                style.border_radius.0 >= 999.0,
                "{idiom:?} {id} should stay pill-rounded, got {}",
                style.border_radius.0
            );
        }

        let elevated_icon_id = test_ids["shape-elevated-icon"];
        let elevated_icon_cap = *parents
            .iter()
            .find(|(_, parent)| **parent == elevated_icon_id)
            .expect("elevated round icon cap")
            .0;
        assert!(
            styles[&elevated_icon_cap].border_radius.0 >= 999.0,
            "{idiom:?} shape-elevated-icon cap should stay pill-rounded, got {}",
            styles[&elevated_icon_cap].border_radius.0
        );

        let close_radius = styles[&test_ids["shape-dialog-close"]].border_radius.0;
        if idiom == Idiom::Desktop {
            assert_eq!(
                close_radius,
                shape::CONTROL,
                "Desktop shape-dialog-close radius mismatch"
            );
        } else {
            assert!(
                close_radius >= 999.0,
                "{idiom:?} shape-dialog-close should stay circular, got {close_radius}"
            );
        }
    }
}

#[test]
fn floating_surfaces_use_soft_shadows_in_both_themes() {
    for dark in [false, true] {
        for shadow in canvas_shadows_for(dark)
            .into_iter()
            .chain(popover_shadows_for(dark))
            .chain(composer_shadows_for(dark))
            .chain(drag_ghost_shadows_for(dark))
        {
            if shadow.inset {
                assert!(shadow.spread.0 > 0.0);
            } else {
                assert!(shadow.blur.0 > 0.0);
            }
        }
    }
}

#[test]
fn canvas_shadows_mix_with_theme_preset_and_intensity() {
    let default_intensity = ThemeIntensity::default();
    for dark in [false, true] {
        let original =
            canvas_shadows_for_preset(Some(ThemePreset::Original), default_intensity, dark);
        let blue = canvas_shadows_for_preset(Some(ThemePreset::Blue), default_intensity, dark);
        let rose = canvas_shadows_for_preset(Some(ThemePreset::Rose), default_intensity, dark);
        let expected_len = if dark { 3 } else { 2 };
        assert_eq!(original.len(), expected_len, "dark={dark} original len");
        assert_eq!(blue.len(), expected_len, "dark={dark} blue len");
        assert_eq!(rose.len(), expected_len, "dark={dark} rose len");
        for idx in 0..expected_len {
            assert_ne!(
                blue[idx].color, original[idx].color,
                "dark={dark} layer {idx} blue vs original"
            );
            assert_ne!(
                rose[idx].color, original[idx].color,
                "dark={dark} layer {idx} rose vs original"
            );
            assert_ne!(
                blue[idx].color, rose[idx].color,
                "dark={dark} layer {idx} blue vs rose"
            );
        }
        if dark {
            for set in [&original, &blue, &rose] {
                assert!(!set[0].inset && set[0].blur.0 > 0.0 && set[0].spread.0 <= 0.0);
                assert!(!set[1].inset && set[1].blur.0 > 0.0 && set[1].spread.0 == 0.0);
                assert!(set[2].inset && set[2].spread.0 > 0.0);
            }
        } else {
            for set in [&original, &blue, &rose] {
                for shadow in set {
                    assert!(!shadow.inset && shadow.blur.0 > 0.0);
                }
            }
        }
    }
    for dark in [false, true] {
        let soft_blue = canvas_shadows_for_preset(
            Some(ThemePreset::Blue),
            ThemeIntensity::new(2).unwrap(),
            dark,
        );
        let vivid_blue = canvas_shadows_for_preset(
            Some(ThemePreset::Blue),
            ThemeIntensity::new(9).unwrap(),
            dark,
        );
        assert_eq!(soft_blue.len(), vivid_blue.len());
        for idx in 0..soft_blue.len() {
            assert_ne!(
                soft_blue[idx].color, vivid_blue[idx].color,
                "dark={dark} layer {idx} intensity 2 vs 9"
            );
        }
    }
}

#[test]
fn animated_status_light_collapses_when_normal_and_expands_when_active() {
    use nsh_core::{EventKind, EventPayload};

    #[component]
    fn Fixture() -> impl IntoElement {
        let state = signal(StatusLight::Normal);
        let status = computed(move || state.get());
        view()
            .flex_row()
            .child(
                animated_status_light(status, dimension::ICON, space::XS)
                    .test_id("animated-status"),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Set running")
                    .on_press(move || state.set(StatusLight::Running)),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Set done")
                    .on_press(move || state.set(StatusLight::Done)),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Set normal")
                    .on_press(move || state.set(StatusLight::Normal)),
            )
    }

    let size = nsh_core::Size::new(Points(300.0), Points(100.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Fixture>(|| ()));

    let drain = |core: &mut Core<ApproxTextEngine>| {
        let mut slot_id = None;
        let mut slot_width = None;
        let mut labels = HashMap::new();
        for _ in 0..6 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if props.test_id.as_deref() == Some("animated-status") {
                                slot_id = Some(id);
                            }
                            if let Some(label) = props.accessibility.label {
                                labels.insert(label.to_string(), id);
                            }
                        }
                        MountItem::Frame { id, frame } if Some(id) == slot_id => {
                            slot_width = Some(frame.size.width.0);
                        }
                        _ => {}
                    }
                }
            }
        }
        (slot_id, slot_width, labels)
    };

    let (slot_id, initial_w, labels) = drain(&mut core);
    let slot_id = slot_id.expect("animated-status node");
    let mut current_width = initial_w;
    assert_eq!(current_width, Some(0.0));

    let width_after =
        |core: &mut Core<ApproxTextEngine>, btn: NodeId, current_width: &mut Option<f32>| {
            assert!(core.component_event(btn, EventKind::Press, &EventPayload::None));
            for _ in 0..6 {
                core.run_component_tasks();
                if let Some(batch) = core.commit() {
                    for item in batch.items {
                        if let MountItem::Frame { id, frame } = item
                            && id == slot_id
                        {
                            *current_width = Some(frame.size.width.0);
                        }
                    }
                }
            }
            *current_width
        };

    assert_eq!(
        width_after(&mut core, labels["Set running"], &mut current_width),
        Some(dimension::ICON)
    );
    assert_eq!(
        width_after(&mut core, labels["Set done"], &mut current_width),
        Some(dimension::ICON)
    );
    assert_eq!(
        width_after(&mut core, labels["Set normal"], &mut current_width),
        Some(0.0)
    );
}

#[test]
fn context_chips_use_glass_pill_geometry() {
    #[component]
    fn Chips() -> impl IntoElement {
        view()
            .flex_row()
            .child(crate::badge::context_chip(
                "git-branch",
                "chip-branch",
                || "release/v1.4".into(),
                || "release/v1.4".into(),
            ))
            .child(crate::badge::context_chip_accent(
                "worktree",
                "chip-worktree",
                || "wt-demo".into(),
                || "wt-demo".into(),
            ))
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(480.0), Points(120.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Chips>(|| ()));
    let mut test_ids = HashMap::new();
    let mut styles = HashMap::new();
    let mut frames = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ViewProps { id, props } => {
                if let Some(tid) = props.test_id {
                    test_ids.insert(tid.to_string(), id);
                }
            }
            MountItem::ViewStyle { id, style } => {
                styles.insert(id, *style);
            }
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            _ => {}
        }
    }
    for tid in ["chip-branch", "chip-worktree"] {
        let id = test_ids[tid];
        let style = &styles[&id];
        assert!(
            style.border_radius.0 >= 999.0,
            "{tid} must be pill-rounded, got {}",
            style.border_radius.0
        );
        assert!(
            style.borders.widths.top > Points::ZERO && style.borders.widths.top <= Points(1.0),
            "{tid} must have a hairline border, got {:?}",
            style.borders.widths.top
        );
        assert!(
            style.effects.is_some(),
            "{tid} must include glass pill specular shadow"
        );
        assert_eq!(
            frames[&id].size.height,
            Points(dimension::COMPACT_CONTROL_HEIGHT),
            "{tid} must match COMPACT_CONTROL_HEIGHT"
        );
    }
}

#[test]
fn syntax_comment_italic_is_disabled_for_every_preset() {
    use morino_domain::settings::appearance::{ThemeIntensity, ThemePreset};

    for preset in ThemePreset::ALL {
        let tokens = tokens_for_preset_with_intensity(Some(preset), ThemeIntensity::default());
        assert_eq!(
            tokens.number("syntax-comment-italic"),
            Some(0.0),
            "{preset:?} must disable comment italics"
        );
    }
}
