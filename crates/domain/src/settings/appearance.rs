use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppearancePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl AppearancePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemePreset {
    #[default]
    Teal,
    Cyan,
    Blue,
    Indigo,
    Violet,
    Rose,
    Amber,
    Green,
}

impl ThemePreset {
    pub const ALL: [Self; 8] = [
        Self::Teal,
        Self::Cyan,
        Self::Blue,
        Self::Indigo,
        Self::Violet,
        Self::Rose,
        Self::Amber,
        Self::Green,
    ];
}

/// The accent values one [`ThemePreset`] contributes in light and dark.
///
/// Light order is `[primary, hover, active, container, on-container]`; dark order is
/// `[primary, hover, active, on-primary, container, on-container]`. Containers are
/// opaque sRGB mixes of the primary over the Quiet pane (12% light, 17% dark) and
/// foregrounds keep each preset's readable primary identity. The table is embedded,
/// never computed at render time.
/// 一个强调色预设：浅／深色各自的 primary、hover、active、容器色。
#[derive(Clone, Copy)]
pub struct PresetPalette {
    pub label: &'static str,
    pub seed: u32,
    pub light: [&'static str; 5],
    pub dark: [&'static str; 6],
}

// [primary, hover, active, container, on-container] for light and
// [primary, hover, active, on-primary, container, on-container] for dark.
// Containers are opaque sRGB mixes of primary over Quiet pane: 12% in light,
// 17% in dark. Foregrounds retain each preset's readable primary identity.
// The roles are precomputed and embedded; rendering never generates a palette.
pub const PRESET_PALETTES: [PresetPalette; 8] = [
    PresetPalette {
        label: "Teal",
        seed: 0x006A6A,
        light: ["#006A6A", "#005D5D", "#004F50", "#DCEAEA", "#006A6A"],
        dark: [
            "#4FD8D8", "#6EE4E3", "#8AEEED", "#003737", "#233D41", "#4FD8D8",
        ],
    },
    PresetPalette {
        label: "Cyan",
        seed: 0x006781,
        light: ["#006781", "#005A72", "#004D62", "#DCE9ED", "#006781"],
        dark: [
            "#55D6F5", "#73E0FB", "#91E9FF", "#003543", "#243C46", "#55D6F5",
        ],
    },
    PresetPalette {
        label: "Blue",
        seed: 0x405F91,
        light: ["#405F91", "#345481", "#284873", "#E4E8EF", "#405F91"],
        dark: [
            "#AAC7FF", "#BDD3FF", "#D0DEFF", "#0A305F", "#323A48", "#AAC7FF",
        ],
    },
    PresetPalette {
        label: "Indigo",
        seed: 0x505F79,
        light: ["#505F79", "#44536C", "#38475F", "#E6E8EC", "#505F79"],
        dark: [
            "#B9C7E4", "#C8D3EB", "#D6DFF1", "#223147", "#353A43", "#B9C7E4",
        ],
    },
    PresetPalette {
        label: "Violet",
        seed: 0x6750A4,
        light: ["#6750A4", "#5B4597", "#4F378A", "#E8E6F1", "#6750A4"],
        dark: [
            "#CFBCFF", "#DAC9FF", "#E5D6FF", "#381E72", "#393848", "#CFBCFF",
        ],
    },
    PresetPalette {
        label: "Rose",
        seed: 0x8C4A60,
        light: ["#8C4A60", "#7D3F54", "#703448", "#EDE6E9", "#8C4A60"],
        dark: [
            "#FFB0CB", "#FFC1D2", "#FFD0DD", "#541D32", "#41363F", "#FFB0CB",
        ],
    },
    PresetPalette {
        label: "Amber",
        seed: 0x8B5000,
        light: ["#8B5000", "#7B4600", "#693C00", "#EDE6DE", "#8B5000"],
        dark: [
            "#FFB86E", "#FFC685", "#FFD39D", "#4A2800", "#41372F", "#FFB86E",
        ],
    },
    PresetPalette {
        label: "Green",
        seed: 0x386A20,
        light: ["#386A20", "#2E5E17", "#25520F", "#E3EAE2", "#386A20"],
        dark: [
            "#9CD67D", "#ADE18E", "#BEEBA0", "#143800", "#303C31", "#9CD67D",
        ],
    },
];

impl ThemePreset {
    /// The accent values this preset contributes.
    pub fn palette(self) -> &'static PresetPalette {
        &PRESET_PALETTES[self as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::{AppearancePreference, PRESET_PALETTES, ThemePreset};

    #[test]
    fn persisted_appearance_identities_keep_defaults_and_wire_values() {
        assert_eq!(
            AppearancePreference::default(),
            AppearancePreference::System
        );
        assert_eq!(ThemePreset::default(), ThemePreset::Teal);
        for (preference, wire) in AppearancePreference::ALL
            .into_iter()
            .zip(["system", "light", "dark"])
        {
            let encoded = serde_json::to_value(preference).unwrap();
            assert_eq!(encoded, wire);
            assert_eq!(
                serde_json::from_value::<AppearancePreference>(encoded).unwrap(),
                preference
            );
        }
        for (preset, wire) in ThemePreset::ALL.into_iter().zip([
            "teal", "cyan", "blue", "indigo", "violet", "rose", "amber", "green",
        ]) {
            let encoded = serde_json::to_value(preset).unwrap();
            assert_eq!(encoded, wire);
            assert_eq!(
                serde_json::from_value::<ThemePreset>(encoded).unwrap(),
                preset
            );
        }
    }

    #[test]
    fn preset_palettes_cover_every_identity_in_declared_order() {
        assert_eq!(PRESET_PALETTES.len(), ThemePreset::ALL.len());
        let labels: Vec<&str> = PRESET_PALETTES.iter().map(|preset| preset.label).collect();
        assert_eq!(
            labels,
            vec![
                "Teal", "Cyan", "Blue", "Indigo", "Violet", "Rose", "Amber", "Green"
            ]
        );
        for (index, preset) in ThemePreset::ALL.into_iter().enumerate() {
            assert_eq!(preset.palette().label, labels[index]);
        }
    }

    #[test]
    fn every_seed_equals_its_light_primary() {
        for palette in PRESET_PALETTES {
            assert_eq!(
                format!("#{:06X}", palette.seed),
                palette.light[0],
                "{} seed must match its light primary",
                palette.label
            );
        }
    }

    #[test]
    fn preset_accent_values_are_complete_hex_colors() {
        for palette in PRESET_PALETTES {
            for color in palette.light.iter().chain(palette.dark.iter()) {
                assert!(
                    color.starts_with('#'),
                    "{} has a non-hex colour",
                    palette.label
                );
                assert_eq!(
                    color.len(),
                    7,
                    "{} colour {color} is not opaque #RRGGBB",
                    palette.label
                );
                assert!(
                    color[1..].chars().all(|c| c.is_ascii_hexdigit()),
                    "{} colour {color} has non-hex digits",
                    palette.label
                );
            }
            assert_ne!(
                palette.light[0], palette.dark[0],
                "{} needs distinct light/dark primaries",
                palette.label
            );
        }
    }
}
