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

/// Family name of Morino's embedded 1-cell monospace Nerd Font for mobile
/// terminals and code surfaces.
pub const EMBEDDED_NERD_MONO_FAMILY: &str = "Hack Nerd Font Mono";

/// CSS font-family stack pairing the embedded Nerd Font with generic monospace
/// fallback.
pub const EMBEDDED_NERD_MONO_STACK: &str = "\"Hack Nerd Font Mono\", monospace";

/// Embedded Regular and Bold faces for mobile hosts (iOS and Android).
#[cfg(any(target_os = "ios", target_os = "android"))]
pub const EMBEDDED_NERD_MONO_FONTS: [&[u8]; 2] = [
    include_bytes!("../../../assets/fonts/hack-nerd-font-mono/HackNerdFontMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/hack-nerd-font-mono/HackNerdFontMono-Bold.ttf"),
];

/// Registers Morino's embedded Nerd Font faces once per process on mobile.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn register_embedded_mobile_fonts() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    if REGISTERED.swap(true, Ordering::AcqRel) {
        return;
    }
    for face in EMBEDDED_NERD_MONO_FONTS {
        nsh_core::element::spawn(async move {
            let _ = nsh_core::prelude::register_font(face.to_vec()).await;
        });
    }
}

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
    use std::path::Path;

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

    #[test]
    fn bundled_hack_nerd_font_mono_contains_expected_family_and_glyphs() {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/hack-nerd-font-mono");
        for file in ["HackNerdFontMono-Regular.ttf", "HackNerdFontMono-Bold.ttf"] {
            let data = std::fs::read(dir.join(file)).expect("bundled font must exist");
            assert!(data.len() > 1_000_000, "{file} unexpectedly small");
            let sfnt = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
            assert_eq!(sfnt, 0x0001_0000, "{file} must be a TrueType sfnt");
            let num_tables = u16::from_be_bytes([data[4], data[5]]) as usize;
            let mut name_table = None;
            let mut cmap_table = None;
            for i in 0..num_tables {
                let off = 12 + i * 16;
                let tag = &data[off..off + 4];
                let t_off = u32::from_be_bytes([
                    data[off + 8],
                    data[off + 9],
                    data[off + 10],
                    data[off + 11],
                ]) as usize;
                let t_len = u32::from_be_bytes([
                    data[off + 12],
                    data[off + 13],
                    data[off + 14],
                    data[off + 15],
                ]) as usize;
                match tag {
                    b"name" => name_table = Some(&data[t_off..t_off + t_len]),
                    b"cmap" => cmap_table = Some(&data[t_off..t_off + t_len]),
                    _ => {}
                }
            }
            let nt = name_table.expect("name table");
            let count = u16::from_be_bytes([nt[2], nt[3]]) as usize;
            let str_off = u16::from_be_bytes([nt[4], nt[5]]) as usize;
            let mut found_family = false;
            for j in 0..count {
                let r = 6 + j * 12;
                let pid = u16::from_be_bytes([nt[r], nt[r + 1]]);
                let nid = u16::from_be_bytes([nt[r + 6], nt[r + 7]]);
                let len = u16::from_be_bytes([nt[r + 8], nt[r + 9]]) as usize;
                let roff = u16::from_be_bytes([nt[r + 10], nt[r + 11]]) as usize;
                if pid == 3 && nid == 1 {
                    let raw = &nt[str_off + roff..str_off + roff + len];
                    let units: Vec<u16> = raw
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                        .collect();
                    if String::from_utf16_lossy(&units) == EMBEDDED_NERD_MONO_FAMILY {
                        found_family = true;
                        break;
                    }
                }
            }
            assert!(
                found_family,
                "{file} must declare family {EMBEDDED_NERD_MONO_FAMILY}"
            );

            let cmap = cmap_table.expect("cmap table");
            let num_sub = u16::from_be_bytes([cmap[2], cmap[3]]) as usize;
            let contains = |cp: u32| -> bool {
                for i in 0..num_sub {
                    let sub_off = u32::from_be_bytes([
                        cmap[4 + i * 8 + 4],
                        cmap[4 + i * 8 + 5],
                        cmap[4 + i * 8 + 6],
                        cmap[4 + i * 8 + 7],
                    ]) as usize;
                    let fmt = u16::from_be_bytes([cmap[sub_off], cmap[sub_off + 1]]);
                    if fmt == 12 {
                        let n_groups = u32::from_be_bytes([
                            cmap[sub_off + 12],
                            cmap[sub_off + 13],
                            cmap[sub_off + 14],
                            cmap[sub_off + 15],
                        ]) as usize;
                        for g in 0..n_groups {
                            let base = sub_off + 16 + g * 12;
                            let start = u32::from_be_bytes([
                                cmap[base],
                                cmap[base + 1],
                                cmap[base + 2],
                                cmap[base + 3],
                            ]);
                            let end = u32::from_be_bytes([
                                cmap[base + 4],
                                cmap[base + 5],
                                cmap[base + 6],
                                cmap[base + 7],
                            ]);
                            if (start..=end).contains(&cp) {
                                return true;
                            }
                        }
                    } else if fmt == 4 {
                        let seg_count =
                            u16::from_be_bytes([cmap[sub_off + 6], cmap[sub_off + 7]]) as usize / 2;
                        for s in 0..seg_count {
                            let end = u16::from_be_bytes([
                                cmap[sub_off + 14 + s * 2],
                                cmap[sub_off + 14 + s * 2 + 1],
                            ]) as u32;
                            let start = u16::from_be_bytes([
                                cmap[sub_off + 16 + 2 * seg_count + s * 2],
                                cmap[sub_off + 16 + 2 * seg_count + s * 2 + 1],
                            ]) as u32;
                            if start != 0xFFFF && (start..=end).contains(&cp) {
                                return true;
                            }
                        }
                    }
                }
                false
            };
            for cp in [0xE711_u32, 0xE0B0, 0xE0B4, 0xF418, 0xF43A, 0xE7A8] {
                assert!(contains(cp), "{file} missing Nerd Font glyph U+{cp:04X}");
            }
        }
    }
}
