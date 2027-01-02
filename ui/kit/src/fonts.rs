//! Toolkit-independent font facts, bundled font stacks, and the reading-family
//! compatibility rule.
//!
//! Persistence, validation and per-target resolution live in
//! [`morino_domain::settings::fonts`]. Morino fetches and verifies its nine
//! bundled fonts at compile time from `ui/kit/fonts.json` via `ui/kit/build.rs`
//! and registers them through NSH's `Registry::assets` pipeline before frame 1
//! on all platforms.

include!(concat!(env!("OUT_DIR"), "/bundled_fonts.rs"));

/// The virtual system-UI family name, not an installed font.
pub const SYSTEM_UI_DEFAULT: &str = ".SystemUIFont";

/// Family name of Morino's bundled UI Latin variable fonts (`InterVariable.woff2` and `InterVariable-Italic.woff2`).
pub const BUNDLED_UI_LATIN_FAMILY: &str = "Inter Variable";

/// Family name of Morino's bundled UI and CJK fallback variable font (`NotoSansSC-VF.ttf`).
pub const BUNDLED_UI_CJK_FAMILY: &str = "Noto Sans SC";

/// Family name of Morino's bundled default monospace variable fonts (`MapleMonoNL-VF.ttf` and `MapleMonoNL-Italic-VF.ttf`).
pub const BUNDLED_MONO_FAMILY: &str = "Maple Mono NL";

/// Family name of Morino's bundled 2:1 CJK monospace fallback fonts (`MapleMonoNL-CN-{Regular,Bold}.ttf`).
pub const BUNDLED_MONO_CJK_FAMILY: &str = "Maple Mono NL CN";

/// Family name of Morino's bundled 1-cell monospace Nerd Font (`HackNerdFontMono-{Regular,Bold}.ttf`).
pub const EMBEDDED_NERD_MONO_FAMILY: &str = "Hack Nerd Font Mono";

/// Default cross-platform CSS UI font-family stack.
pub const DEFAULT_UI_FONT_STACK: &str =
    "\"Inter Variable\", \"Noto Sans SC\", system-ui, sans-serif";

/// Default cross-platform CSS monospace font-family stack pairing Maple Mono NL
/// (variable upright + true italic) with Maple Mono NL CN CJK, Hack Nerd Font Mono
/// icons, and Noto Sans SC fallback.
pub const DEFAULT_MONO_FONT_STACK: &str =
    "\"Maple Mono NL\", \"Maple Mono NL CN\", \"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace";

/// CSS font-family stack pairing bundled monospace faces with Nerd Font icons.
pub const EMBEDDED_NERD_MONO_STACK: &str = DEFAULT_MONO_FONT_STACK;

/// Installed family substituted for [`SYSTEM_UI_DEFAULT`] where editing and
/// Markdown text must share one family for wrapping and paint.
pub const MACOS_READING_FAMILY: &str = "Helvetica Neue";

/// Builds a CSS UI font-family stack preserving explicit multi-family overrides
/// while ensuring bundled CJK and generic fallbacks remain appended without duplicates.
pub fn ui_font_stack(custom: Option<&str>) -> String {
    let Some(raw) = custom.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_UI_FONT_STACK.to_owned();
    };
    if raw.eq_ignore_ascii_case("system-ui") {
        return DEFAULT_UI_FONT_STACK.to_owned();
    }
    build_stack(raw, &[BUNDLED_UI_CJK_FAMILY], &["system-ui", "sans-serif"])
}

/// Builds a CSS monospace font-family stack preserving explicit multi-family overrides
/// while ensuring bundled Nerd Font icon, CJK, and generic fallbacks remain appended
/// before any generic family keyword.
pub fn mono_font_stack(custom: Option<&str>) -> String {
    let Some(raw) = custom.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_MONO_FONT_STACK.to_owned();
    };
    if raw.eq_ignore_ascii_case("monospace")
        || strip_outer_quotes(raw)
            .trim()
            .eq_ignore_ascii_case(BUNDLED_MONO_FAMILY)
    {
        return DEFAULT_MONO_FONT_STACK.to_owned();
    }
    build_stack(
        raw,
        &[EMBEDDED_NERD_MONO_FAMILY, BUNDLED_UI_CJK_FAMILY],
        &["monospace"],
    )
}

fn is_generic_family(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "system-ui"
            | "sans-serif"
            | "serif"
            | "monospace"
            | "cursive"
            | "fantasy"
            | "ui-sans-serif"
            | "ui-serif"
            | "ui-monospace"
            | "ui-rounded"
            | "emoji"
            | "math"
            | "fangsong"
    )
}

fn strip_outer_quotes(token: &str) -> &str {
    let bytes = token.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &token[1..token.len() - 1]
    } else {
        token
    }
}

fn format_family(name: &str) -> String {
    if is_generic_family(name)
        || name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        name.to_owned()
    } else {
        format!("\"{name}\"")
    }
}

fn build_stack(raw: &str, bundled_fallbacks: &[&str], generic_fallbacks: &[&str]) -> String {
    let mut concrete: Vec<String> = Vec::new();
    let mut generics: Vec<String> = Vec::new();
    let push_unique = |list: &mut Vec<String>, candidate: &str| {
        if !candidate.is_empty()
            && !list
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(candidate))
        {
            list.push(candidate.to_owned());
        }
    };
    for part in raw.split(',') {
        let name = strip_outer_quotes(part.trim()).trim();
        if name.is_empty() {
            continue;
        }
        if is_generic_family(name) {
            push_unique(&mut generics, name);
        } else {
            push_unique(&mut concrete, name);
        }
    }
    if concrete.is_empty() {
        for fallback in bundled_fallbacks {
            push_unique(&mut concrete, fallback);
        }
    } else {
        for fallback in bundled_fallbacks {
            push_unique(&mut concrete, fallback);
        }
    }
    for generic in generic_fallbacks {
        push_unique(&mut generics, generic);
    }
    concrete
        .into_iter()
        .chain(generics)
        .map(|name| format_family(&name))
        .collect::<Vec<_>>()
        .join(", ")
}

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
    use std::path::Path;

    use morino_domain::settings::fonts::{FontPreferences, FontTarget};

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

    #[test]
    fn stack_builders_preserve_custom_lists_and_append_fallbacks_before_generics() {
        assert_eq!(ui_font_stack(None), DEFAULT_UI_FONT_STACK);
        assert_eq!(ui_font_stack(Some("")), DEFAULT_UI_FONT_STACK);
        assert_eq!(ui_font_stack(Some("system-ui")), DEFAULT_UI_FONT_STACK);
        assert_eq!(
            ui_font_stack(Some("Inter, system-ui")),
            "Inter, \"Noto Sans SC\", system-ui, sans-serif"
        );
        assert_eq!(
            ui_font_stack(Some("\"Inter Variable\", \"Noto Sans SC\"")),
            DEFAULT_UI_FONT_STACK
        );

        assert_eq!(mono_font_stack(None), DEFAULT_MONO_FONT_STACK);
        assert_eq!(mono_font_stack(Some("   ")), DEFAULT_MONO_FONT_STACK);
        assert_eq!(mono_font_stack(Some("monospace")), DEFAULT_MONO_FONT_STACK);
        assert_eq!(
            mono_font_stack(Some("Maple Mono NL")),
            DEFAULT_MONO_FONT_STACK
        );
        assert_eq!(
            mono_font_stack(Some("\"Maple Mono NL\"")),
            DEFAULT_MONO_FONT_STACK
        );
        assert_eq!(
            mono_font_stack(Some("Fira Code, Menlo, monospace")),
            "\"Fira Code\", Menlo, \"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace"
        );
        assert_eq!(
            mono_font_stack(Some("\"Hack Nerd Font Mono\", monospace")),
            "\"Hack Nerd Font Mono\", \"Noto Sans SC\", monospace"
        );
    }

    #[test]
    fn bundled_fonts_decode_to_expected_families() {
        assert_eq!(BUNDLED_FONT_FILES.len(), 9);
        assert_eq!(BUNDLED_FONT_ASSETS.len(), 9);
        let expected_families = [
            BUNDLED_UI_LATIN_FAMILY,
            BUNDLED_UI_LATIN_FAMILY,
            BUNDLED_UI_CJK_FAMILY,
            BUNDLED_MONO_FAMILY,
            BUNDLED_MONO_FAMILY,
            BUNDLED_MONO_CJK_FAMILY,
            BUNDLED_MONO_CJK_FAMILY,
            EMBEDDED_NERD_MONO_FAMILY,
            EMBEDDED_NERD_MONO_FAMILY,
        ];
        for ((file, family, path), expected_family) in
            BUNDLED_FONT_FILES.iter().zip(expected_families)
        {
            assert_eq!(*family, expected_family, "{file} manifest family mismatch");
            let data = std::fs::read(Path::new(path))
                .unwrap_or_else(|e| panic!("cached font {file} at {path} must exist: {e}"));
            assert_eq!(
                nsh_core::font_family(&data).as_deref(),
                Ok(*family),
                "{file} must decode to family {family}"
            );
        }
    }
}
