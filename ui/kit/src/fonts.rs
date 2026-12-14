//! Toolkit-independent font facts and the reading-family compatibility rule.
//!
//! Persistence, validation and per-target resolution live in
//! [`octarium_domain::settings::fonts`]. What survives here is the measured
//! constraint the retired GPUI renderer discovered: on macOS the system UI font
//! exposes a *virtual* family (`.SystemUIFont`) whose contextual CoreText runs a
//! per-character wrapper undermeasures, so editing and Markdown text substitute
//! a concrete installed family. A renderer adapter applies preferences itself;
//! this module only answers which family text must be laid out in.

/// The virtual system-UI family name, not an installed font.
pub const SYSTEM_UI_DEFAULT: &str = ".SystemUIFont";

/// Installed family substituted for [`SYSTEM_UI_DEFAULT`] where editing and
/// Markdown text must share one family for wrapping and paint.
pub const MACOS_READING_FAMILY: &str = "Helvetica Neue";

/// The family reading/editing text must use for an already resolved preference.
/// Only the virtual system default is substituted; explicit choices are kept.
pub fn reading_family_for(family: &str) -> &str {
    if cfg!(target_os = "macos") && family == SYSTEM_UI_DEFAULT {
        MACOS_READING_FAMILY
    } else {
        family
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::settings::fonts::{FontPreferences, FontTarget};

    use super::*;

    #[test]
    fn only_the_virtual_system_default_is_substituted() {
        for explicit in ["Menlo", ".SF NS Text", "JetBrains Mono"] {
            assert_eq!(
                reading_family_for(explicit),
                explicit,
                "explicit families must be kept"
            );
        }
        if cfg!(target_os = "macos") {
            assert_eq!(reading_family_for(SYSTEM_UI_DEFAULT), MACOS_READING_FAMILY);
        } else {
            assert_eq!(reading_family_for(SYSTEM_UI_DEFAULT), SYSTEM_UI_DEFAULT);
        }
    }

    #[test]
    fn substitutions_name_installed_families_not_paths() {
        assert_eq!(SYSTEM_UI_DEFAULT, ".SystemUIFont");
        assert_eq!(MACOS_READING_FAMILY, "Helvetica Neue");
        assert!(!MACOS_READING_FAMILY.starts_with('.'));
    }

    #[test]
    fn domain_preferences_stay_the_single_resolution_owner() {
        let mut preferences = FontPreferences::default();
        preferences.set(FontTarget::Ui, Some("Inter".to_owned()));
        assert_eq!(preferences.resolve(FontTarget::Ui), Some("Inter"));
        assert_eq!(reading_family_for("Inter"), "Inter");
    }
}
