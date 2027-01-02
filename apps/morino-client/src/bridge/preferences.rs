//! Client preferences bridge exported as `MorinoPreferences`.
//!
//! The shared Rust `ClientCore` owns the preference document/worker. TSX reads
//! and writes the same `SettingsPanel` state as the Rust shell; the local store
//! is only read for the pre-core bootstrap snapshot.

use morino_domain::settings::{
    appearance::{AppearancePreference, ThemeIntensity, ThemePreset},
    fonts::FontTarget,
    locale::{LocalePreference, SupportedLocale},
    material::{MaterialIntensity, MaterialPreferences},
    shortcuts::{Platform, Shortcut, ShortcutOverride, ShortcutPatch},
};
use morino_ui_kit::style;
use morino_ui_settings::SettingsPreferences;
use nsh_core::{platform::Appearance, prelude::*};

use super::i18n;
use crate::{
    core::{client::ClientCore, process::client_directory},
    persistence::preferences::load_local_preferences,
};

/// One accepted syntax theme exposed to TSX.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct SyntaxThemeSummary {
    /// Stable theme resource ID.
    pub id: String,
    /// Display name shown in pickers.
    pub name: String,
}

/// Result of one typed syntax import admission.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct SyntaxImportResult {
    /// `cancelled`, `pending`, `rejected`, or `unavailable`.
    pub status: String,
    /// Worker request ID when admitted (`pending`).
    pub request: Option<u64>,
    /// Refusal detail when rejected/unavailable.
    pub detail: Option<String>,
}

/// Serialized client preferences snapshot consumed by TSX Settings and Shell.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct PreferencesSnapshot {
    /// Appearance mode (`system`, `light`, or `dark`).
    pub appearance: String,
    /// Resolved global bindings. An empty string means explicitly unbound.
    pub settings_shortcut: String,
    pub sidebar_shortcut: String,
    pub inspector_shortcut: String,
    pub save_shortcut: String,
    /// Active theme preset (`original`, `blue`, `indigo`, `violet`, `rose`, `amber`, `green`).
    pub preset: String,
    /// Theme-color tint intensity level (`1`..=`9`, default `5`).
    pub theme_intensity: u32,
    /// Locale preference (`system`, `en-US`, or `zh-CN`).
    pub locale: String,
    /// Whether window vibrancy material is enabled.
    pub material_enabled: bool,
    /// Window material intensity percentage (`0`..=`100`).
    pub material_intensity: u32,
    /// Resolved UI font family.
    pub ui_font_family: String,
    /// Resolved CSS UI font-family stack.
    pub ui_font_stack: String,
    /// UI typography scale multiplier relative to `typography::UI.size` (`1.0` when unset).
    pub ui_font_scale: f64,
    /// Resolved UI font size in points.
    pub ui_font_size: f64,
    /// Resolved terminal font family.
    pub terminal_font_family: String,
    /// Resolved CSS terminal font-family stack.
    pub terminal_font_stack: String,
    /// Resolved terminal font size in points.
    pub terminal_font_size: f64,
    /// Resolved file/editor font family.
    pub file_font_family: String,
    /// Resolved CSS file/editor font-family stack.
    pub file_font_stack: String,
    /// Resolved file/editor font size in points.
    pub file_font_size: f64,
    /// Resolved terminal line-height scale (`1.0`..=`1.5`).
    pub line_height_scale: f64,
    /// Selected light-mode syntax highlighting theme id.
    pub syntax_light: String,
    /// Selected dark-mode syntax highlighting theme id.
    pub syntax_dark: String,
}

/// One palette token projected from the Rust theme for NSH `setTheme`.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ThemeColorToken {
    /// CSS variable / Tailwind token name.
    pub name: String,
    /// Light-appearance CSS color.
    pub light: String,
    /// Dark-appearance CSS color.
    pub dark: String,
}

/// Complete TSX theme payload generated from the shared Rust design tokens.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ThemeSnapshot {
    /// Semantic color variables in both appearances.
    pub colors: Vec<ThemeColorToken>,
    /// Global control radius value (`8px`).
    pub radius: String,
}

/// Reactive snapshot of the Settings navigation rail state consumed by the desktop titlebar.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SettingsNavSnapshot {
    /// Localized title of the collapsible navigation group containing the active category.
    pub active_group: String,
    /// Localized title of the currently active Settings category.
    pub active_title: String,
    /// Whether the collapsible Settings search bar is currently open or non-empty.
    pub search_open: bool,
}

/// Client-global preference reader and atomic writer for TSX.
#[module]
pub struct MorinoPreferences;

#[module]
impl MorinoPreferences {
    /// Reactive preference snapshot shared by TSX settings, shell, and material policy.
    pub fn state(_cx: &mut ModuleCx) -> Signal<PreferencesSnapshot> {
        let state = global::<PreferencesSnapshot>();
        let core = ClientCore::ensure_for_tsx();
        let initial = to_snapshot(&current_preferences(&core));
        if state.get_untracked() != initial {
            state.set(initial);
        }
        let already_started = core.bridge.preferences_state_started.replace(true);
        if !already_started && let Some(settings) = core.settings.clone() {
            effect(move || {
                let next = to_snapshot(&settings.preferences().get());
                nsh_core::element::spawn(async move {
                    if state.get_untracked() != next {
                        state.set(next);
                    }
                });
            });
        }
        state
    }

    /// Reactive Settings navigation snapshot for the shell titlebar breadcrumb and search toggle.
    pub fn settings_nav_state(_cx: &mut ModuleCx) -> Signal<SettingsNavSnapshot> {
        let state = global::<SettingsNavSnapshot>();
        let core = ClientCore::ensure_for_tsx();
        if let Some(settings) = core.settings.clone() {
            let initial = SettingsNavSnapshot {
                active_group: untracked(|| settings.active_group_title()),
                active_title: untracked(|| settings.active_category_title()),
                search_open: untracked(|| settings.is_search_active()),
            };
            if state.get_untracked() != initial {
                state.set(initial);
            }
            let already_started = core.bridge.settings_nav_started.replace(true);
            if !already_started {
                effect(move || {
                    let next = SettingsNavSnapshot {
                        active_group: settings.active_group_title(),
                        active_title: settings.active_category_title(),
                        search_open: settings.is_search_active(),
                    };
                    nsh_core::element::spawn(async move {
                        if state.get_untracked() != next {
                            state.set(next);
                        }
                    });
                });
            }
        }
        state
    }

    /// Toggles the collapsible Settings sidebar search bar.
    pub fn toggle_settings_search(_cx: &mut ModuleCx) {
        if let Some(core) = ClientCore::current()
            && let Some(settings) = core.settings.clone()
        {
            settings.toggle_search();
        }
    }

    /// Jumps the retained Settings destination directly to the Notifications page.
    pub fn open_notifications_settings(_cx: &mut ModuleCx) {
        if let Some(core) = ClientCore::current()
            && let Some(settings) = core.settings.clone()
        {
            settings.jump_to_notifications();
        }
    }

    /// Reads the shared preference document, falling back to local storage only
    /// before the client core has been initialized.
    pub fn snapshot() -> PreferencesSnapshot {
        if let Some(core) = ClientCore::current()
            && core.settings.is_some()
        {
            return to_snapshot(&current_preferences(&core));
        }
        to_snapshot(&read_current())
    }

    /// Projects the complete Rust theme token table for `preset` for NSH `setTheme`.
    pub fn theme_tokens(preset: String) -> ThemeSnapshot {
        theme_snapshot(&preset, ThemeIntensity::default())
    }

    /// Projects the complete Rust theme token table for `preset` modulated by `intensity` (`1..=9`).
    pub fn theme_tokens_with_intensity(preset: String, intensity: u32) -> ThemeSnapshot {
        theme_snapshot(
            &preset,
            ThemeIntensity::clamped(intensity.min(u8::MAX as u32) as u8),
        )
    }

    /// Reads persisted preferences and applies both color scheme and Dia design tokens live.
    pub fn apply_current_theme(cx: &mut ModuleCx) -> PreferencesSnapshot {
        let core = ClientCore::ensure_for_tsx();
        let prefs = current_preferences(&core);
        cx.set_color_scheme(match prefs.appearance {
            AppearancePreference::System => Appearance::System,
            AppearancePreference::Light => Appearance::Light,
            AppearancePreference::Dark => Appearance::Dark,
        });
        nsh_core::element::set_tokens(style::tokens_for_preset_with_intensity(
            Some(prefs.theme_preset),
            prefs.theme_intensity,
        ));
        to_snapshot(&prefs)
    }

    /// Persists appearance mode (`system`, `light`, or `dark`) and updates the NSH color scheme.
    pub fn set_appearance(appearance: String, cx: &mut ModuleCx) -> PreferencesSnapshot {
        let parsed = parse_appearance(&appearance);
        let (_core, settings) = settings_core();
        settings.select_appearance(parsed);
        cx.set_color_scheme(match parsed {
            AppearancePreference::System => Appearance::System,
            AppearancePreference::Light => Appearance::Light,
            AppearancePreference::Dark => Appearance::Dark,
        });
        to_snapshot(&settings.preference_snapshot())
    }

    /// Persists the Dia theme preset and updates live NSH design tokens.
    pub fn set_preset(preset: String, _cx: &mut ModuleCx) -> PreferencesSnapshot {
        let parsed = parse_preset(&preset);
        let (_core, settings) = settings_core();
        settings.select_preset(parsed);
        let snapshot = settings.preference_snapshot();
        nsh_core::element::set_tokens(style::tokens_for_preset_with_intensity(
            Some(parsed),
            snapshot.theme_intensity,
        ));
        to_snapshot(&snapshot)
    }

    /// Persists the theme tint intensity (`1..=9`) and updates live NSH design tokens.
    pub fn set_theme_intensity(intensity: u32, _cx: &mut ModuleCx) -> PreferencesSnapshot {
        let parsed = ThemeIntensity::clamped(intensity.min(u8::MAX as u32) as u8);
        let (_core, settings) = settings_core();
        settings.select_theme_intensity(parsed);
        let snapshot = settings.preference_snapshot();
        nsh_core::element::set_tokens(style::tokens_for_preset_with_intensity(
            Some(snapshot.theme_preset),
            parsed,
        ));
        to_snapshot(&snapshot)
    }

    /// Persists locale preference (`system`, `en-US`, or `zh-CN`) and refreshes `MorinoI18n`.
    pub fn set_locale(locale: String, _cx: &mut ModuleCx) -> PreferencesSnapshot {
        let parsed = parse_locale_preference(&locale);
        let (_core, settings) = settings_core();
        settings.select_locale(parsed);
        i18n::set_active_locale_preference(parsed);
        to_snapshot(&settings.preference_snapshot())
    }

    /// Persists window vibrancy material toggle and tint intensity (`0`..=`100`).
    pub fn set_material(enabled: bool, intensity: u32, _cx: &mut ModuleCx) -> PreferencesSnapshot {
        let clamped = intensity.min(100) as u8;
        let (_core, settings) = settings_core();
        let materials = MaterialPreferences {
            enabled,
            intensity: MaterialIntensity::new(clamped).unwrap_or_default(),
        };
        settings.select_material_enabled(enabled);
        settings.select_material_intensity(materials.intensity);
        to_snapshot(&settings.preference_snapshot())
    }

    /// Persists UI and monospace font families and sizes.
    pub fn set_fonts(
        ui_family: String,
        ui_size: f64,
        mono_family: String,
        mono_size: f64,
        _cx: &mut ModuleCx,
    ) -> PreferencesSnapshot {
        let (_core, settings) = settings_core();
        let ui_clean = ui_family.trim();
        let mono_clean = mono_family.trim();
        let ui = (!ui_clean.is_empty() && ui_clean != "system-ui").then(|| ui_clean.to_owned());
        let mono = (!mono_clean.is_empty()).then(|| mono_clean.to_owned());
        let ui_size_value = ui_size.round().clamp(10.0, 24.0) as u8;
        let mono_clamped = mono_size.round().clamp(10.0, 24.0) as u8;
        settings.select_font_family(FontTarget::Ui, ui);
        settings.select_font_family(FontTarget::Terminal, mono.clone());
        settings.select_font_family(FontTarget::File, mono);
        settings.select_font_size(FontTarget::Ui, Some(ui_size_value));
        settings.select_font_size(FontTarget::Terminal, Some(mono_clamped));
        settings.select_font_size(FontTarget::File, Some(mono_clamped));
        to_snapshot(&settings.preference_snapshot())
    }

    /// Validates and persists global shortcut overrides; returns None on invalid/conflicting strokes.
    pub fn set_shortcuts(
        settings_text: String,
        sidebar: String,
        inspector: String,
        save: String,
        _cx: &mut ModuleCx,
    ) -> Option<PreferencesSnapshot> {
        let (core, settings) = settings_core();
        let mut patch = ShortcutPatch::new();
        for (action, raw) in [
            (Shortcut::OpenSettings, settings_text),
            (Shortcut::ToggleSidebar, sidebar),
            (Shortcut::ToggleInspector, inspector),
            (Shortcut::SaveActiveFile, save),
        ] {
            let trimmed = raw.trim().to_ascii_lowercase().replace('+', "-");
            let value = if trimmed.is_empty() {
                ShortcutOverride::Unbound
            } else {
                ShortcutOverride::Bound(trimmed)
            };
            patch.insert(action, Some(value));
        }
        if !settings.try_select_shortcuts(patch) {
            return None;
        }
        Some(to_snapshot(&current_preferences(&core)))
    }

    /// Reads the shared syntax service's accepted theme catalog.
    pub fn syntax_themes() -> Vec<SyntaxThemeSummary> {
        let Some(core) = ClientCore::current() else {
            return Vec::new();
        };
        let Some(service) = core.syntax.as_ref() else {
            return Vec::new();
        };
        match service.catalog_state() {
            morino_ui_syntax::service::CatalogRead::Ready(snapshot) => snapshot
                .themes()
                .iter()
                .map(|theme| SyntaxThemeSummary {
                    id: theme.id.clone(),
                    name: theme.name.clone(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Picks one syntax resource through NSH FileDialog and admits its import.
    pub async fn import_syntax_resource() -> SyntaxImportResult {
        let Some(core) = ClientCore::current() else {
            return SyntaxImportResult {
                status: "unavailable".to_owned(),
                request: None,
                detail: Some("client core is not started".to_owned()),
            };
        };
        let Some(service) = core.syntax.clone() else {
            return SyntaxImportResult {
                status: "unavailable".to_owned(),
                request: None,
                detail: Some("syntax service is unavailable".to_owned()),
            };
        };
        let picked = crate::core::preferences::syntax::pick_resource("Import".to_owned()).await;
        let path = match picked {
            Ok(Some(path)) => path,
            Ok(None) => {
                return SyntaxImportResult {
                    status: "cancelled".to_owned(),
                    request: None,
                    detail: None,
                };
            }
            Err(error) => {
                return SyntaxImportResult {
                    status: "rejected".to_owned(),
                    request: None,
                    detail: Some(error),
                };
            }
        };
        match service.import(path) {
            Ok(request) => SyntaxImportResult {
                status: "pending".to_owned(),
                request: Some(request),
                detail: None,
            },
            Err(error) => SyntaxImportResult {
                status: "rejected".to_owned(),
                request: None,
                detail: Some(error.to_string()),
            },
        }
    }

    /// Persists light and dark syntax highlighting theme identifiers.
    pub fn set_syntax_themes(
        light: String,
        dark: String,
        _cx: &mut ModuleCx,
    ) -> PreferencesSnapshot {
        let (_core, settings) = settings_core();
        let light_opt = (!light.trim().is_empty()).then(|| light.trim().to_owned());
        let dark_opt = (!dark.trim().is_empty()).then(|| dark.trim().to_owned());
        settings.select_syntax(false, light_opt);
        settings.select_syntax(true, dark_opt);
        to_snapshot(&settings.preference_snapshot())
    }
}

fn read_current() -> SettingsPreferences {
    load_local_preferences(&client_directory()).unwrap_or_default()
}

fn current_preferences(core: &ClientCore) -> SettingsPreferences {
    let Some(settings) = &core.settings else {
        return read_current();
    };
    if settings.preferences_hydrated() {
        settings.preference_snapshot()
    } else {
        read_current()
    }
}

fn settings_core() -> (
    std::rc::Rc<ClientCore>,
    morino_ui_settings::view::panel::SettingsPanel,
) {
    let core = ClientCore::ensure_for_tsx();
    if let Some(settings) = core.settings.clone() {
        return (core, settings);
    }
    let fallback = morino_ui_settings::view::panel::SettingsPanel::new(Err("offline".to_owned()));
    (core, fallback)
}

fn theme_snapshot(preset: &str, intensity: ThemeIntensity) -> ThemeSnapshot {
    let parsed = parse_preset(preset);
    let colors = style::theme_css_vars_with_intensity(Some(parsed), intensity)
        .into_iter()
        .map(|(name, light, dark)| ThemeColorToken {
            name: name.to_owned(),
            light,
            dark,
        })
        .collect();
    ThemeSnapshot {
        colors,
        radius: format!("{}px", morino_ui_kit::style::shape::CONTROL),
    }
}

fn parse_appearance(raw: &str) -> AppearancePreference {
    match raw.trim().to_ascii_lowercase().as_str() {
        "light" => AppearancePreference::Light,
        "dark" => AppearancePreference::Dark,
        _ => AppearancePreference::System,
    }
}

fn appearance_tag(pref: AppearancePreference) -> &'static str {
    match pref {
        AppearancePreference::System => "system",
        AppearancePreference::Light => "light",
        AppearancePreference::Dark => "dark",
    }
}

fn parse_preset(raw: &str) -> ThemePreset {
    match raw.trim().to_ascii_lowercase().as_str() {
        "blue" => ThemePreset::Blue,
        "indigo" => ThemePreset::Indigo,
        "violet" => ThemePreset::Violet,
        "rose" => ThemePreset::Rose,
        "amber" => ThemePreset::Amber,
        "green" => ThemePreset::Green,
        _ => ThemePreset::Original,
    }
}

fn preset_tag(preset: ThemePreset) -> &'static str {
    match preset {
        ThemePreset::Original => "original",
        ThemePreset::Blue => "blue",
        ThemePreset::Indigo => "indigo",
        ThemePreset::Violet => "violet",
        ThemePreset::Rose => "rose",
        ThemePreset::Amber => "amber",
        ThemePreset::Green => "green",
    }
}

fn parse_locale_preference(raw: &str) -> LocalePreference {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") {
        LocalePreference::System
    } else {
        LocalePreference::from_persisted(Some(trimmed))
    }
}

fn locale_tag(override_tag: Option<&str>) -> String {
    match override_tag.and_then(SupportedLocale::from_candidate) {
        Some(locale) => locale.tag().to_owned(),
        None => "system".to_owned(),
    }
}

fn to_snapshot(prefs: &SettingsPreferences) -> PreferencesSnapshot {
    use morino_ui_kit::fonts::{
        BUNDLED_MONO_FAMILY, BUNDLED_UI_LATIN_FAMILY, mono_font_stack, ui_font_stack,
    };
    let ui_font = prefs.fonts.resolve(FontTarget::Ui);
    let ui_font_stack = ui_font_stack(ui_font);
    let ui_font_scale = prefs
        .fonts
        .resolve_size(FontTarget::Ui)
        .map(|size| f64::from(size) / f64::from(style::typography::UI.size))
        .unwrap_or(1.0);
    let terminal_font = prefs.fonts.resolve(FontTarget::Terminal);
    let file_font = prefs.fonts.resolve(FontTarget::File);
    let terminal_font_stack = mono_font_stack(terminal_font);
    let file_font_stack = mono_font_stack(file_font);
    let ui_size = prefs
        .fonts
        .resolve_size(FontTarget::Ui)
        .unwrap_or(style::typography::UI.size as u8);
    let terminal_size = prefs
        .fonts
        .resolve_size(FontTarget::Terminal)
        .unwrap_or(style::typography::TERMINAL.size as u8);
    let file_size = prefs
        .fonts
        .resolve_size(FontTarget::File)
        .unwrap_or(style::typography::CODE.size as u8);
    let binding = |action| {
        prefs
            .shortcuts
            .stroke(action, Platform::current())
            .unwrap_or_default()
            .replace('-', "+")
    };
    PreferencesSnapshot {
        settings_shortcut: binding(Shortcut::OpenSettings),
        sidebar_shortcut: binding(Shortcut::ToggleSidebar),
        inspector_shortcut: binding(Shortcut::ToggleInspector),
        save_shortcut: binding(Shortcut::SaveActiveFile),
        appearance: appearance_tag(prefs.appearance).to_owned(),
        preset: preset_tag(prefs.theme_preset).to_owned(),
        theme_intensity: u32::from(prefs.theme_intensity.level()),
        locale: locale_tag(prefs.locale_override.as_deref()),
        material_enabled: prefs.materials.enabled,
        material_intensity: u32::from(prefs.materials.intensity.percent()),
        ui_font_family: ui_font.unwrap_or(BUNDLED_UI_LATIN_FAMILY).to_owned(),
        ui_font_stack,
        ui_font_scale,
        ui_font_size: f64::from(ui_size),
        terminal_font_family: terminal_font.unwrap_or(BUNDLED_MONO_FAMILY).to_owned(),
        terminal_font_stack,
        terminal_font_size: f64::from(terminal_size),
        file_font_family: file_font.unwrap_or(BUNDLED_MONO_FAMILY).to_owned(),
        file_font_stack,
        file_font_size: f64::from(file_size),
        line_height_scale: prefs.fonts.terminal_line_height_scale.scale(),
        syntax_light: prefs.syntax.light.clone().unwrap_or_default(),
        syntax_dark: prefs.syntax.dark.clone().unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::PathBuf};

    use super::*;

    #[test]
    fn snapshot_projects_resolved_fonts_and_line_height() {
        use morino_domain::settings::fonts::TerminalLineHeight;
        let mut prefs = SettingsPreferences::default();
        prefs.fonts.ui = Some("Inter".to_owned());
        prefs.fonts.terminal = Some("JetBrains Mono".to_owned());
        prefs.fonts.file = Some("Fira Code".to_owned());
        prefs.fonts.ui_font_size = Some(15);
        prefs.fonts.terminal_font_size = Some(14);
        prefs.fonts.file_font_size = Some(13);
        prefs.fonts.terminal_line_height_scale = TerminalLineHeight::new(1.35);
        let snapshot = to_snapshot(&prefs);
        assert_eq!(snapshot.ui_font_family, "Inter");
        assert_eq!(
            snapshot.ui_font_stack,
            "Inter, \"Noto Sans SC\", system-ui, sans-serif"
        );
        assert!((snapshot.ui_font_scale - 15.0 / 14.0).abs() < 1e-9);
        assert_eq!(snapshot.ui_font_size, 15.0);
        assert_eq!(snapshot.terminal_font_family, "JetBrains Mono");
        assert_eq!(
            snapshot.terminal_font_stack,
            "\"JetBrains Mono\", \"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace"
        );
        assert_eq!(snapshot.terminal_font_size, 14.0);
        assert_eq!(snapshot.file_font_family, "Fira Code");
        assert_eq!(
            snapshot.file_font_stack,
            "\"Fira Code\", \"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace"
        );
        assert_eq!(snapshot.file_font_size, 13.0);
        assert!((snapshot.line_height_scale - 1.35).abs() < 1e-9);

        let default_snapshot = to_snapshot(&SettingsPreferences::default());
        assert_eq!(
            default_snapshot.ui_font_family,
            morino_ui_kit::fonts::BUNDLED_UI_LATIN_FAMILY
        );
        assert_eq!(
            default_snapshot.ui_font_stack,
            morino_ui_kit::fonts::DEFAULT_UI_FONT_STACK
        );
        assert_eq!(
            default_snapshot.terminal_font_family,
            morino_ui_kit::fonts::BUNDLED_MONO_FAMILY
        );
        assert_eq!(
            default_snapshot.terminal_font_stack,
            morino_ui_kit::fonts::DEFAULT_MONO_FONT_STACK
        );
        assert_eq!(
            default_snapshot.file_font_family,
            morino_ui_kit::fonts::BUNDLED_MONO_FAMILY
        );
        assert_eq!(
            default_snapshot.file_font_stack,
            morino_ui_kit::fonts::DEFAULT_MONO_FONT_STACK
        );
        assert_eq!(default_snapshot.ui_font_size, 14.0);
        assert_eq!(default_snapshot.terminal_font_size, 14.0);
        assert_eq!(default_snapshot.file_font_size, 13.0);
        assert!((default_snapshot.ui_font_scale - 1.0).abs() < 1e-9);
    }

    #[test]
    fn static_theme_json_matches_rust_original_tokens() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("theme.json");
        let raw = std::fs::read_to_string(path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let snapshot = theme_snapshot("original", ThemeIntensity::default());
        let mut expected_light = BTreeMap::new();
        let mut expected_dark = BTreeMap::new();
        expected_light.insert("radius".to_owned(), snapshot.radius.clone());
        expected_dark.insert("radius".to_owned(), snapshot.radius.clone());
        for color in &snapshot.colors {
            expected_light.insert(color.name.clone(), color.light.clone());
            expected_dark.insert(color.name.clone(), color.dark.clone());
        }
        let light = parsed["cssVars"]["light"].as_object().unwrap();
        let dark = parsed["cssVars"]["dark"].as_object().unwrap();
        assert_eq!(
            parsed["cssVars"]["theme"]["font-mono"].as_str(),
            Some(morino_ui_kit::fonts::DEFAULT_MONO_FONT_STACK)
        );
        assert_eq!(
            parsed["cssVars"]["theme"]["syntax-comment-italic"].as_i64(),
            Some(0)
        );
        assert_eq!(light.len(), expected_light.len());
        assert_eq!(dark.len(), expected_dark.len());
        for (name, value) in &expected_light {
            assert_eq!(
                light.get(name).and_then(|v| v.as_str()),
                Some(value.as_str()),
                "light token {name}"
            );
        }
        for (name, value) in &expected_dark {
            assert_eq!(
                dark.get(name).and_then(|v| v.as_str()),
                Some(value.as_str()),
                "dark token {name}"
            );
        }
        let blue_default = theme_snapshot("blue", ThemeIntensity::default());
        assert_ne!(blue_default.colors, snapshot.colors);
        assert_ne!(
            theme_snapshot("blue", ThemeIntensity::new(9).unwrap()).colors,
            blue_default.colors
        );
        assert!(
            snapshot
                .colors
                .iter()
                .any(|token| token.name == "control-thumb")
        );
        assert!(
            snapshot
                .colors
                .iter()
                .any(|token| token.name == "border" && token.light.ends_with("17"))
        );
    }
}
