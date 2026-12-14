use super::{
    ColorRole, TypeRole, breakpoint, color, dimension, shape, space, state, typography, weight,
};

#[test]
fn feedback_levels_use_distinct_available_icons_and_semantic_colors() {
    use super::FeedbackLevel;
    for (level, icon, role) in [
        (FeedbackLevel::Error, "circle-x", ColorRole::Danger),
        (FeedbackLevel::Warning, "triangle-alert", ColorRole::Warning),
        (FeedbackLevel::Info, "info", ColorRole::Accent),
    ] {
        assert_eq!(level.icon(), icon);
        assert_eq!(level.color(), role);
        assert!(crate::icons::DRAWINGS.iter().any(|(name, _)| *name == icon));
        assert_ne!(color(role).light, color(ColorRole::Overlay).light);
        assert_ne!(color(role).dark, color(ColorRole::Overlay).dark);
    }
}

#[test]
fn material_intensity_maps_percentage_to_background_only_tint() {
    use octarium_domain::settings::material::MaterialIntensity;
    assert_eq!(
        super::material::shell_tint(MaterialIntensity::default()),
        super::material::SHELL_TINT
    );
    let mut previous = -1.0;
    for percent in 0..=100 {
        let tint = super::material::shell_tint(MaterialIntensity::new(percent).unwrap());
        assert!((0.0..=1.0).contains(&tint));
        assert!(tint > previous);
        previous = tint;
    }
}

#[test]
fn space_steps_stay_on_the_base_grid() {
    // The grid is what keeps independently authored insets visually related.
    let steps = [
        space::XXS,
        space::XS,
        space::SM,
        space::MD,
        space::LG,
        space::XL,
    ];
    let mut previous = 0.0;
    for step in steps {
        assert_eq!(step % 2.0, 0.0, "{step} is off the two-pixel grid");
        assert!(step > previous, "{step} does not grow after {previous}");
        previous = step;
    }
}

#[test]
fn tab_spacing_keeps_marks_and_title_uniform_with_independent_close_insets() {
    assert_eq!(dimension::TAB_INSET_X, space::SM);
    assert_eq!(dimension::TAB_GAP, space::XS);
    assert_eq!(dimension::TAB_MARK_GAP, dimension::TAB_GAP);
    assert_eq!(dimension::TAB_CLOSE_INSET, space::XS);
    assert_eq!(dimension::TAB_STATUS_DOT, space::XS);
    assert_eq!(dimension::TAB_STATUS_GAP, dimension::DETAIL_GAP);
    const {
        assert!(dimension::STATUS_DOT < dimension::ICON);
    }
    assert_eq!(dimension::TAB_CLOSE_TARGET, 20.0);
}

#[test]
fn quiet_ink_and_modal_edges_are_calibrated_in_both_materials() {
    use super::{ColorRole::*, opacity, surfaces::*};
    assert_eq!(
        [Text, Body, Muted, Quiet].map(|role| opacity(role)[1]),
        [0.92, 0.85, 0.56, 0.33]
    );
    assert_eq!(opacity(Quiet)[0], 0.38);
    assert_eq!(opacity(SoftBorder), [0.08, 0.06]);
    for mode in [SurfaceMode::Solid, SurfaceMode::Vibrancy] {
        let modal = palette(mode, SurfaceRole::Popover, 0.72);
        assert_eq!(modal.edge.map(|paint| paint.alpha), [0.10, 0.11]);
        assert!(modal.fill.iter().all(|paint| paint.alpha >= 0.90));
        let canvas = palette(mode, SurfaceRole::Canvas, 0.72);
        assert_eq!(canvas.edge.map(|paint| paint.alpha), [0.10, 0.085]);
        let group = palette(mode, SurfaceRole::ToolGroup, 0.72);
        assert_eq!(group.edge[1].alpha, 0.065);
    }
}

#[test]
fn dense_query_includes_1250_and_invalid_widths_stay_usable() {
    for width in [
        f32::NEG_INFINITY,
        -1.0,
        0.0,
        560.0,
        800.0,
        1080.0,
        1250.0,
        f32::NAN,
    ] {
        assert_eq!(dimension::navigation_width(width), 195.0);
        assert_eq!(dimension::inspector_width(width), 225.0);
        assert_eq!(dimension::pane_inset(width), 15.0);
    }
    assert!(dimension::navigation_width(1250.01) < 195.0);
    assert!(dimension::inspector_width(1250.01) < 225.0);
    assert!(dimension::pane_inset(1250.01) > 15.0);
}

#[test]
fn wide_geometry_matches_the_preview_clamps() {
    for (width, navigation, inspector, inset) in [
        (1251.0, 180.0, 210.0, 18.765),
        (1500.0, 190.5, 246.0, 22.5),
        (1800.0, 228.6, 295.2, 27.0),
        (2200.0, 262.5, 315.0, 28.5),
        (f32::INFINITY, 262.5, 315.0, 28.5),
    ] {
        for (actual, expected) in [
            (dimension::navigation_width(width), navigation),
            (dimension::inspector_width(width), inspector),
            (dimension::pane_inset(width), inset),
        ] {
            assert!(
                (actual - expected).abs() < 0.001,
                "width={width}: {actual} != {expected}"
            );
        }
    }
}

#[test]
fn modern_geometry_and_compatibility_names_are_explicit() {
    assert_eq!(dimension::WINDOW_HEADER, 48.0);
    assert_eq!(dimension::CANVAS_INSET, 7.0);
    assert_eq!(dimension::WINDOW_HEADER_COMPACT, 48.0);
    assert_eq!(
        dimension::WINDOW_HEADER,
        dimension::TITLEBAR_ACTION + dimension::TITLEBAR_ACTION_PADDING * 2.0,
    );
    // The native window buttons keep their own box line.
    assert_eq!(
        dimension::window_control_inset(dimension::WINDOW_HEADER),
        (dimension::WINDOW_HEADER - dimension::WINDOW_CONTROL) / 2.0,
    );
    assert_eq!(dimension::PANE_HEADER, 38.0);
    assert_eq!(dimension::CARD_GAP, 6.0);
    assert_eq!(dimension::READING, 780.0);
    assert_eq!(dimension::READING_MAX, dimension::READING);
    assert_eq!(dimension::INSPECTOR_OVERLAY_WIDTH, 285.0);
    assert_eq!(dimension::COMPACT_NAVIGATION_WIDTH, 1.0);
    assert_eq!(dimension::COMPOSER_POPUP_MAX, 225.0);
    assert_eq!(dimension::COMPOSER_POPUP_MAX_HEIGHT, 400.0);
    assert_eq!(dimension::COMPOSER_POPUP_HEIGHT_FRACTION, 0.5);
    assert_eq!(dimension::COMPOSER_THINKING_POPUP, 165.0);
    assert_eq!(dimension::SETTINGS_READING, 864.0);
    assert_eq!(dimension::SETTINGS_MODE_PREVIEW, 48.0);
    assert_eq!(dimension::SETTINGS_FONT_SELECT, 244.0);
    assert_eq!(dimension::SETTINGS_PICKER_POPUP, 280.0);
    assert_eq!(dimension::SETTINGS_SWATCH, 27.0);
    assert_eq!(dimension::SETTINGS_SWATCH_OPTION, 40.0);
    assert_eq!(dimension::SETTINGS_ROW_INSET_Y, 16.0);
    assert_eq!(dimension::SETTINGS_NAV_ROW_INSET_Y, 8.0);
    assert_eq!(shape::CARD, 11.0);
    assert_eq!(shape::TAB, 7.0);
    assert_eq!(shape::COMPOSER, 12.0);
    assert_eq!(shape::COMPOSER_CONTROL, 6.0);
    assert_eq!(shape::MESSAGE, 11.0);
    assert_eq!(shape::PANE, shape::CARD);
    assert_eq!(
        [
            breakpoint::COMPACT,
            breakpoint::INSPECTOR_OVERLAY,
            breakpoint::DENSE
        ],
        [560.0, 800.0, 1250.0]
    );
}

#[test]
fn surface_matrix_preserves_a_canvas_and_distinct_card_and_popover_in_each_appearance() {
    use super::surfaces::{SurfaceMode, SurfaceRole, palette};
    for appearance in 0..2 {
        for mode in [SurfaceMode::Solid, SurfaceMode::Vibrancy] {
            let [shell, canvas, card, popover] = [
                SurfaceRole::Shell,
                SurfaceRole::Canvas,
                SurfaceRole::Card,
                SurfaceRole::Popover,
            ]
            .map(|role| palette(mode, role, 0.72));
            assert_ne!(shell.fill[appearance], canvas.fill[appearance]);
            assert_ne!(canvas.fill[appearance], card.fill[appearance]);
            assert_ne!(card.fill[appearance], popover.fill[appearance]);
            assert!(popover.edge[appearance].alpha > card.edge[appearance].alpha);
            if mode == SurfaceMode::Solid {
                assert!(
                    [shell, canvas, card, popover]
                        .iter()
                        .all(|role| role.fill[appearance].alpha == 1.0)
                );
            } else {
                assert!(popover.fill[appearance].alpha > canvas.fill[appearance].alpha);
                let low = palette(mode, SurfaceRole::Shell, 0.25).fill[appearance];
                assert!(low.alpha < shell.fill[appearance].alpha);
                assert!(shell.fill[appearance].alpha >= 0.88);
                assert_eq!(
                    palette(mode, SurfaceRole::Shell, 0.0).fill[appearance].alpha,
                    0.58
                );
                assert_eq!(
                    palette(mode, SurfaceRole::Canvas, 0.25).fill[appearance],
                    canvas.fill[appearance]
                );
            }
        }
    }
}

#[test]
fn typography_and_weights_keep_preview_intermediate_values() {
    assert_eq!(
        [
            weight::REGULAR.0,
            weight::MEDIUM.0,
            weight::EMPHASIS.0,
            weight::STRONG.0,
            weight::BRAND.0
        ],
        [400, 500, 550, 600, 650]
    );
    assert_eq!(
        typography::UI,
        TypeRole {
            size: 14.0,
            line_height: 20.0
        }
    );
    assert_eq!(
        typography::BODY,
        TypeRole {
            size: 13.5,
            line_height: 22.0
        }
    );
    assert_eq!(
        typography::COMPOSER,
        TypeRole {
            size: 13.95,
            line_height: 22.32
        }
    );
    assert_eq!(dimension::COMPOSER_TEXTAREA, 38.32);
    assert_eq!(dimension::COMPOSER_ACTION, 28.0);
    assert_eq!(dimension::STATUS_DOT, 6.0);
    assert_eq!(state::DISABLED_OPACITY, 0.45);
}

#[test]
fn git_change_tints_stay_distinct_and_legible_on_both_appearances() {
    fn luminance(hex: u32) -> f32 {
        let channel = |shift: u32| {
            let value = ((hex >> shift) & 0xff) as f32 / 255.0;
            if value <= 0.039_28 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }
    fn contrast(a: u32, b: u32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    let roles = [
        ColorRole::GitAdded,
        ColorRole::GitModified,
        ColorRole::GitDeleted,
        ColorRole::GitRenamed,
        ColorRole::GitConflict,
    ];
    for (index, role) in roles.iter().enumerate() {
        for other in &roles[index + 1..] {
            assert_ne!(role, other);
            // Two kinds of change must never resolve to the same tint.
            assert_ne!(
                color(*role).light,
                color(*other).light,
                "{role:?} and {other:?} share a light tint"
            );
            assert_ne!(
                color(*role).dark,
                color(*other).dark,
                "{role:?} and {other:?} share a dark tint"
            );
        }
        // Legible on the pane and on the inset surface a folded row can sit on.
        for (tint, surface) in [
            (color(*role).light, ColorRole::Pane),
            (color(*role).light, ColorRole::Inset),
            (color(*role).light, ColorRole::Hover),
        ] {
            assert!(
                contrast(tint, color(surface).light) >= 4.5,
                "{role:?} is too faint on {surface:?} in light"
            );
        }
        for (tint, surface) in [
            (color(*role).dark, ColorRole::Pane),
            (color(*role).dark, ColorRole::Inset),
            (color(*role).dark, ColorRole::Hover),
        ] {
            assert!(
                contrast(tint, color(surface).dark) >= 4.5,
                "{role:?} is too faint on {surface:?} in dark"
            );
        }
    }
}
