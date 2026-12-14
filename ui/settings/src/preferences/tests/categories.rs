use octarium_client_store::ClientPreferences;
use octarium_domain::settings::{fonts::FontTarget, locale::LocalePreference};

use super::*;

#[test]
fn material_choices_use_category_receipts_and_reload_the_saved_toggle_and_intensity() {
    use octarium_domain::settings::material::{MaterialIntensity, MaterialPreferences};
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("preferences.json"));
    store
        .apply_materials(MaterialPreferences {
            enabled: true,
            intensity: MaterialIntensity::new(88).unwrap(),
        })
        .unwrap();
    let original = store.clone();
    let worker = Preferences::start(move || Ok(original)).unwrap();
    let mut selection = Selection::default();
    selection.select_material_enabled(false, Some(&worker));
    selection.apply(next(&worker), Some(&worker));
    assert_eq!(
        selection.state.preferences().materials,
        MaterialPreferences {
            enabled: false,
            intensity: MaterialIntensity::new(88).unwrap()
        }
    );
    selection.apply(next(&worker), Some(&worker));
    assert!(!selection.feedback(Category::Materials).unsaved);
    selection.select_material_intensity(MaterialIntensity::new(52).unwrap(), None);
    assert!(selection.feedback(Category::Materials).unsaved);
    assert!(selection.feedback(Category::Materials).error.is_some());
    selection.select(AppearancePreference::Dark, Some(&worker));
    selection.apply(next(&worker), Some(&worker));
    assert!(
        selection.feedback(Category::Materials).unsaved,
        "appearance cannot acknowledge materials"
    );
    selection.retry(Category::Materials, Some(&worker));
    selection.apply(next(&worker), Some(&worker));
    assert!(!selection.feedback(Category::Materials).unsaved);
    let expected = MaterialPreferences {
        enabled: false,
        intensity: MaterialIntensity::new(52).unwrap(),
    };
    assert_eq!(store.load_materials().unwrap(), expected);
    let shutdown = worker.shutdown_handle();
    drop(worker);
    shutdown.wait().unwrap();
    let worker = Preferences::start(move || Ok(store)).unwrap();
    let mut selection = Selection::default();
    selection.apply(next(&worker), Some(&worker));
    assert_eq!(selection.state.preferences().materials, expected);
    assert_eq!(
        selection.state.preferences().appearance,
        AppearancePreference::Dark
    );
    selection.reset_materials(Some(&worker));
    selection.apply(next(&worker), Some(&worker));
    assert_eq!(
        selection.state.preferences().materials,
        MaterialPreferences::default()
    );
    assert!(!selection.feedback(Category::Materials).unsaved);
}

#[test]
fn early_explicit_none_font_reset_and_locale_wait_for_validated_load() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("preferences.json"));
    let mut preferences = SettingsPreferences::default();
    preferences.fonts.ui = Some("Persisted UI".into());
    preferences.syntax.light = Some("persisted-light".into());
    store
        .apply(&ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Amber,
            Some("en-US".into()),
        ))
        .unwrap();
    // Seed remaining categories through their original independent store writes.
    store.apply_fonts(preferences.fonts).unwrap();
    store
        .apply_syntax_theme_patch(octarium_domain::settings::syntax::SyntaxThemePatch::Light(
            preferences.syntax.light,
        ))
        .unwrap();
    let original = store.clone();
    let worker = Preferences::start(move || Ok(original)).unwrap();
    let mut selection = Selection::default();
    selection.select_font(FontTarget::Ui, None, Some(&worker));
    selection.select_syntax_theme(false, None, Some(&worker));
    selection.select_locale(LocalePreference::System, Some(&worker));
    assert!(!selection.loaded);
    selection.apply(next(&worker), Some(&worker));
    assert!(selection.loaded);
    for _ in 0..3 {
        selection.apply(next(&worker), Some(&worker));
    }
    assert_eq!(selection.state.preferences().fonts.ui, None);
    assert_eq!(selection.state.preferences().syntax.light, None);
    assert_eq!(selection.state.preferences().locale_override, None);
    assert_eq!(
        selection.state.preferences().theme_preset,
        ThemePreset::Amber
    );
    let document = store.load_document().unwrap();
    assert_eq!(document.fonts.ui, None);
    assert_eq!(document.syntax_themes.light, None);
    assert_eq!(document.locale_override, None);
}

#[test]
fn category_success_cannot_clear_other_dirty_category_or_report_false_stored() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("preferences.json"));
    let worker = Preferences::start(move || Ok(store)).unwrap();
    let mut selection = Selection::default();
    selection.apply(next(&worker), Some(&worker));
    selection.select(AppearancePreference::Dark, Some(&worker));
    selection.select_preset(ThemePreset::Amber, None);
    assert!(selection.feedback(Category::Appearance).unsaved);
    assert!(selection.feedback(Category::Preset).unsaved);
    selection.apply(next(&worker), Some(&worker));
    assert!(!selection.feedback(Category::Appearance).unsaved);
    assert!(selection.feedback(Category::Preset).unsaved);
    assert!(selection.feedback(Category::Preset).error.is_some());
    selection.retry(Category::Preset, Some(&worker));
    assert!(
        selection.feedback(Category::Preset).unsaved,
        "admission is not Stored"
    );
    selection.apply(next(&worker), Some(&worker));
    assert!(!selection.feedback(Category::Preset).unsaved);
    assert!(selection.feedback(Category::Preset).error.is_none());
}
