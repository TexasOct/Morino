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
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemePreset {
    #[default]
    Original,
    Blue,
    Indigo,
    Violet,
    Rose,
    Amber,
    Green,
}

impl ThemePreset {
    pub const ALL: [Self; 7] = [
        Self::Original,
        Self::Blue,
        Self::Indigo,
        Self::Violet,
        Self::Rose,
        Self::Amber,
        Self::Green,
    ];
}

#[cfg(test)]
mod tests {
    use super::{AppearancePreference, ThemePreset};

    #[test]
    fn persisted_appearance_identities_keep_defaults_and_wire_values() {
        assert_eq!(
            AppearancePreference::default(),
            AppearancePreference::System
        );
        assert_eq!(ThemePreset::default(), ThemePreset::Original);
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
            "original", "blue", "indigo", "violet", "rose", "amber", "green",
        ]) {
            let encoded = serde_json::to_value(preset).unwrap();
            assert_eq!(encoded, wire);
            assert_eq!(
                serde_json::from_value::<ThemePreset>(encoded).unwrap(),
                preset
            );
        }
    }
}
