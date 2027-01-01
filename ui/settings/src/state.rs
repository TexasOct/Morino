use morino_domain::settings::{
    appearance::{AppearancePreference, ThemeIntensity, ThemePreset},
    fonts::{FontPreferences, FontTarget},
    locale::LocalePreference,
    material::{MaterialIntensity, MaterialPreferences},
    notifications::NotificationPreferences,
    shortcuts::{Platform, ShortcutPatch, ShortcutPreferences},
    syntax::SyntaxThemePreferences,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsPreferences {
    pub appearance: AppearancePreference,
    pub theme_preset: ThemePreset,
    pub theme_intensity: ThemeIntensity,
    pub fonts: FontPreferences,
    pub shortcuts: ShortcutPreferences,
    pub materials: MaterialPreferences,
    pub notifications: NotificationPreferences,
    pub locale_override: Option<String>,
    pub syntax: SyntaxThemePreferences,
}

#[derive(Clone, Debug)]
pub enum SettingsIntent {
    Appearance(AppearancePreference),
    ThemePreset(ThemePreset),
    ThemeIntensity(ThemeIntensity),
    Font(FontTarget, Option<String>),
    FontSize(FontTarget, Option<u8>),
    ResetFonts,
    Shortcuts(ShortcutPatch),
    MaterialEnabled(bool),
    MaterialIntensity(MaterialIntensity),
    ResetMaterials,
    Notifications(NotificationPreferences),
    ResetNotifications,
    Locale(LocalePreference),
    SyntaxTheme { dark: bool, id: Option<String> },
}

/// Apply this snapshot to live UI and schedule through the existing writer.
#[derive(Clone, Debug)]
pub struct PreferenceChange {
    pub intent: SettingsIntent,
    pub preferences: SettingsPreferences,
}

#[derive(Default)]
pub struct SettingsState {
    preferences: SettingsPreferences,
    pending: PendingOverrides,
    pub error: Option<String>,
    closing: bool,
}

impl SettingsState {
    pub fn preferences(&self) -> &SettingsPreferences {
        &self.preferences
    }

    pub fn set_closing(&mut self, closing: bool) {
        self.closing = closing;
    }

    /// True once the surface began closing; selections are refused from then on.
    pub fn is_closing(&self) -> bool {
        self.closing
    }

    /// Early choices, including explicit System/inherit, win over late loads.
    pub fn adopt(&mut self, mut loaded: SettingsPreferences) {
        self.pending.merge(&mut loaded);
        self.preferences = loaded;
    }

    pub fn select(&mut self, intent: SettingsIntent) -> Option<PreferenceChange> {
        if self.closing {
            return None;
        }
        let mut preferences = self.preferences.clone();
        apply(&mut preferences, &intent);
        if !preferences.fonts.is_valid()
            || !preferences.syntax.is_valid()
            || preferences.shortcuts.validate(Platform::current()).is_err()
        {
            return None;
        }
        self.preferences = preferences.clone();
        self.pending.record(&intent, &preferences);
        Some(PreferenceChange {
            intent,
            preferences,
        })
    }

    pub fn save_failed(&mut self, error: String) {
        self.error = Some(error);
    }

    /// Clear any surface bootstrap/read error once validated hydration succeeds.
    pub fn clear_error(&mut self) {
        self.error = None;
    }
}

#[derive(Default)]
struct PendingOverrides {
    appearance: Option<AppearancePreference>,
    preset: Option<ThemePreset>,
    theme_intensity: Option<ThemeIntensity>,
    fonts: [Option<Option<String>>; 4],
    font_sizes: [Option<Option<u8>>; 4],
    reset_terminal_line_height: bool,
    shortcuts: ShortcutPatch,
    material_enabled: Option<bool>,
    material_intensity: Option<MaterialIntensity>,
    notifications: Option<NotificationPreferences>,
    locale: Option<Option<String>>,
    syntax: [Option<Option<String>>; 2],
}

impl PendingOverrides {
    fn record(&mut self, intent: &SettingsIntent, preferences: &SettingsPreferences) {
        match intent {
            SettingsIntent::Appearance(value) => self.appearance = Some(*value),
            SettingsIntent::ThemePreset(value) => self.preset = Some(*value),
            SettingsIntent::ThemeIntensity(value) => self.theme_intensity = Some(*value),
            SettingsIntent::Font(target, _) => {
                self.fonts[target.index()] =
                    Some(preferences.fonts.get(*target).map(str::to_owned));
            }
            SettingsIntent::FontSize(target, _) => {
                self.font_sizes[target.index()] = Some(preferences.fonts.size_override(*target));
            }
            SettingsIntent::ResetFonts => {
                self.fonts = std::array::from_fn(|_| Some(None));
                self.font_sizes = [Some(None); 4];
                self.reset_terminal_line_height = true;
            }
            SettingsIntent::Shortcuts(patch) => self.shortcuts.extend(patch.clone()),
            SettingsIntent::MaterialEnabled(value) => self.material_enabled = Some(*value),
            SettingsIntent::MaterialIntensity(value) => self.material_intensity = Some(*value),
            SettingsIntent::ResetMaterials => {
                self.material_enabled = Some(preferences.materials.enabled);
                self.material_intensity = Some(preferences.materials.intensity);
            }
            SettingsIntent::Notifications(value) => self.notifications = Some(*value),
            SettingsIntent::ResetNotifications => {
                self.notifications = Some(preferences.notifications);
            }
            SettingsIntent::Locale(_) => self.locale = Some(preferences.locale_override.clone()),
            SettingsIntent::SyntaxTheme { dark, id } => {
                self.syntax[usize::from(*dark)] = Some(id.clone())
            }
        }
    }

    fn merge(&self, preferences: &mut SettingsPreferences) {
        for target in FontTarget::ALL {
            if let Some(size) = self.font_sizes[target.index()] {
                preferences.fonts.set_size(target, size);
            }
        }
        if self.reset_terminal_line_height {
            preferences.fonts.terminal_line_height_scale = Default::default();
        }
        let mut shortcuts = preferences.shortcuts.clone();
        shortcuts.apply(&self.shortcuts);
        if shortcuts.validate(Platform::current()).is_ok() {
            preferences.shortcuts = shortcuts;
        }
        if let Some(value) = self.appearance {
            preferences.appearance = value;
        }
        if let Some(value) = self.preset {
            preferences.theme_preset = value;
        }
        if let Some(value) = self.theme_intensity {
            preferences.theme_intensity = value;
        }
        if let Some(value) = self.material_enabled {
            preferences.materials.enabled = value;
        }
        if let Some(value) = self.material_intensity {
            preferences.materials.intensity = value;
        }
        if let Some(value) = self.notifications {
            preferences.notifications = value;
        }
        for target in FontTarget::ALL {
            if let Some(value) = &self.fonts[target.index()] {
                preferences.fonts.set(target, value.clone());
            }
        }
        if let Some(value) = &self.locale {
            preferences.locale_override = value.clone();
        }
        if let Some(value) = &self.syntax[0] {
            preferences.syntax.light = value.clone();
        }
        if let Some(value) = &self.syntax[1] {
            preferences.syntax.dark = value.clone();
        }
    }
}

fn apply(preferences: &mut SettingsPreferences, intent: &SettingsIntent) {
    match intent {
        SettingsIntent::Appearance(value) => preferences.appearance = *value,
        SettingsIntent::ThemePreset(value) => preferences.theme_preset = *value,
        SettingsIntent::ThemeIntensity(value) => preferences.theme_intensity = *value,
        SettingsIntent::Font(target, family) => preferences.fonts.set(*target, family.clone()),
        SettingsIntent::FontSize(target, size) => preferences.fonts.set_size(*target, *size),
        SettingsIntent::ResetFonts => preferences.fonts = FontPreferences::default(),
        SettingsIntent::Shortcuts(patch) => preferences.shortcuts.apply(patch),
        SettingsIntent::MaterialEnabled(value) => preferences.materials.enabled = *value,
        SettingsIntent::MaterialIntensity(value) => preferences.materials.intensity = *value,
        SettingsIntent::ResetMaterials => preferences.materials = MaterialPreferences::default(),
        SettingsIntent::Notifications(value) => preferences.notifications = *value,
        SettingsIntent::ResetNotifications => {
            preferences.notifications = NotificationPreferences::default();
        }
        SettingsIntent::Locale(value) => {
            preferences.locale_override = value.persisted_override().map(str::to_owned);
        }
        SettingsIntent::SyntaxTheme { dark, id } => {
            if *dark {
                preferences.syntax.dark = id.clone();
            } else {
                preferences.syntax.light = id.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use morino_domain::settings::{
        fonts::TerminalLineHeight,
        locale::{LocalePreference, SupportedLocale},
    };

    use super::*;

    #[test]
    fn early_font_size_does_not_override_loaded_line_height() {
        let mut state = SettingsState::default();
        state
            .select(SettingsIntent::FontSize(FontTarget::Terminal, Some(99)))
            .unwrap();
        state.adopt(SettingsPreferences {
            fonts: FontPreferences {
                terminal_font_size: Some(18),
                terminal_line_height_scale: TerminalLineHeight::new(1.25),
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(state.preferences().fonts.terminal_font_size, Some(32));
        assert_eq!(
            state.preferences().fonts.terminal_line_height_scale.scale(),
            1.25
        );
    }

    #[test]
    fn early_material_choices_merge_per_field_and_reset_wins_over_late_hydration() {
        let saved = SettingsPreferences {
            materials: MaterialPreferences {
                enabled: true,
                intensity: MaterialIntensity::new(88).unwrap(),
            },
            ..Default::default()
        };
        let mut state = SettingsState::default();
        state
            .select(SettingsIntent::MaterialEnabled(false))
            .unwrap();
        state.adopt(saved.clone());
        assert_eq!(
            state.preferences().materials,
            MaterialPreferences {
                enabled: false,
                intensity: MaterialIntensity::new(88).unwrap()
            }
        );
        let mut state = SettingsState::default();
        state
            .select(SettingsIntent::MaterialIntensity(
                MaterialIntensity::new(52).unwrap(),
            ))
            .unwrap();
        let mut disabled = saved.clone();
        disabled.materials.enabled = false;
        state.adopt(disabled);
        assert!(!state.preferences().materials.enabled);
        assert_eq!(
            state.preferences().materials.intensity,
            MaterialIntensity::new(52).unwrap()
        );
        state.select(SettingsIntent::ResetMaterials).unwrap();
        state.adopt(saved);
        assert_eq!(
            state.preferences().materials,
            MaterialPreferences::default()
        );
        state.set_closing(true);
        assert!(
            state
                .select(SettingsIntent::MaterialEnabled(false))
                .is_none()
        );
    }

    #[test]
    fn startup_adopts_saved_fonts_but_preserves_explicit_inherit_and_early_selection() {
        let mut state = SettingsState::default();
        state.select(SettingsIntent::Font(FontTarget::Ui, None));
        state.select(SettingsIntent::Font(
            FontTarget::Terminal,
            Some("Local terminal".into()),
        ));
        state.adopt(SettingsPreferences {
            fonts: FontPreferences {
                unified: Some("Shared".into()),
                ui: Some("Saved UI".into()),
                terminal: None,
                file: Some("Saved file".into()),
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(
            state.preferences.fonts.resolve(FontTarget::Ui),
            Some("Shared")
        );
        assert_eq!(
            state.preferences.fonts.resolve(FontTarget::Terminal),
            Some("Local terminal")
        );
        assert_eq!(
            state.preferences.fonts.resolve(FontTarget::File),
            Some("Saved file")
        );
        assert!(state.pending.fonts.iter().any(Option::is_some));
    }

    #[test]
    fn early_system_and_font_reset_override_late_load() {
        let mut state = SettingsState::default();
        state
            .select(SettingsIntent::Locale(LocalePreference::System))
            .unwrap();
        state.select(SettingsIntent::ResetFonts).unwrap();
        let loaded = SettingsPreferences {
            locale_override: Some("zh-CN".into()),
            fonts: FontPreferences {
                file: Some("Code".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        state.adopt(loaded);
        assert_eq!(state.preferences().locale_override, None);
        assert_eq!(state.preferences().fonts, FontPreferences::default());
    }

    #[test]
    fn invalid_fonts_and_closing_preserve_preferences_and_feedback() {
        let mut state = SettingsState::default();
        state.save_failed("disk full".into());
        assert!(
            state
                .select(SettingsIntent::Font(
                    FontTarget::File,
                    Some("bad\nfont".into())
                ))
                .is_none()
        );
        state.set_closing(true);
        assert!(
            state
                .select(SettingsIntent::Appearance(AppearancePreference::Dark))
                .is_none()
        );
        assert_eq!(state.preferences(), &SettingsPreferences::default());
        assert_eq!(state.error.as_deref(), Some("disk full"));
    }

    #[test]
    fn unsupported_locale_survives_unrelated_early_choice() {
        let mut state = SettingsState::default();
        state
            .select(SettingsIntent::Appearance(AppearancePreference::Dark))
            .unwrap();
        state.adopt(SettingsPreferences {
            locale_override: Some("future-Latn".into()),
            ..Default::default()
        });
        assert_eq!(
            state.preferences().locale_override.as_deref(),
            Some("future-Latn")
        );
        assert_eq!(state.preferences().appearance, AppearancePreference::Dark);
    }

    /// Successor of
    /// `preferences/original_locale.rs::startup_merges_early_system_selection_over_stored_explicit`.
    #[test]
    fn startup_merges_early_system_selection_over_stored_explicit() {
        let mut state = SettingsState::default();
        // Choosing System before the load clears the stored explicit language.
        state
            .select(SettingsIntent::Locale(LocalePreference::System))
            .unwrap();
        state.adopt(SettingsPreferences {
            locale_override: Some("zh-CN".into()),
            ..Default::default()
        });
        assert_eq!(state.preferences().locale_override, None);
        assert_eq!(
            LocalePreference::from_persisted(state.preferences().locale_override.as_deref()),
            LocalePreference::System
        );
        // The recorded override keeps winning, so no later load resurrects the
        // stored language the user replaced.
        state.adopt(SettingsPreferences {
            locale_override: Some("zh-CN".into()),
            ..Default::default()
        });
        assert_eq!(state.preferences().locale_override, None);
    }

    /// Successor of
    /// `preferences/original_locale.rs::unsupported_stored_value_does_not_rewrite_metadata`.
    #[test]
    fn unsupported_stored_value_does_not_rewrite_metadata() {
        let mut state = SettingsState::default();
        state.adopt(SettingsPreferences {
            locale_override: Some("future-Latn".into()),
            ..Default::default()
        });
        assert_eq!(
            state.preferences().locale_override.as_deref(),
            Some("future-Latn")
        );
        // The unsupported tag resolves to System for painting without rewriting
        // the persisted value the user still has.
        assert_eq!(
            LocalePreference::from_persisted(state.preferences().locale_override.as_deref()),
            LocalePreference::System
        );
    }

    /// Successor of the in-view half of
    /// `preferences/syntax/original_tests.
    /// rs::preload_theme_controls_survive_invalid_hydration_and_restore_on_cold_start`.
    #[test]
    fn preload_theme_choices_survive_invalid_hydration() {
        let mut state = SettingsState::default();
        state
            .select(SettingsIntent::SyntaxTheme {
                dark: false,
                id: Some("builtin:InspiredGitHub".into()),
            })
            .unwrap();
        state
            .select(SettingsIntent::SyntaxTheme {
                dark: true,
                id: Some("builtin:base16-ocean.dark".into()),
            })
            .unwrap();
        // A rejected hydration re-adopts the empty snapshot; both pre-load
        // choices must survive it and stay pending for the retry.
        state.adopt(SettingsPreferences::default());
        assert_eq!(
            state.preferences().syntax.light.as_deref(),
            Some("builtin:InspiredGitHub")
        );
        assert_eq!(
            state.preferences().syntax.dark.as_deref(),
            Some("builtin:base16-ocean.dark")
        );
    }

    #[test]
    fn early_explicit_choice_overrides_stored_language_without_losing_other_settings() {
        let mut state = SettingsState::default();
        state
            .select(SettingsIntent::Locale(LocalePreference::Explicit(
                SupportedLocale::ZhCn,
            )))
            .unwrap();
        let loaded = SettingsPreferences {
            locale_override: Some("en-US".into()),
            appearance: AppearancePreference::Dark,
            ..Default::default()
        };
        state.adopt(loaded.clone());
        let mut expected = loaded;
        expected.locale_override = Some("zh-CN".into());
        assert_eq!(state.preferences(), &expected);
    }
}
