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

/// Discrete theme-color tint intensity level (`1..=9`), with `5` matching the baseline palette.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct ThemeIntensity(u8);

impl ThemeIntensity {
    pub const MIN: u8 = 1;
    pub const MAX: u8 = 9;
    pub const DEFAULT_LEVEL: u8 = 5;

    pub const fn new(level: u8) -> Option<Self> {
        if level >= Self::MIN && level <= Self::MAX {
            Some(Self(level))
        } else {
            None
        }
    }

    pub const fn clamped(level: u8) -> Self {
        if level < Self::MIN {
            Self(Self::MIN)
        } else if level > Self::MAX {
            Self(Self::MAX)
        } else {
            Self(level)
        }
    }

    pub const fn level(self) -> u8 {
        self.0
    }

    pub const fn normalized(self) -> f32 {
        (self.0 - Self::MIN) as f32 / (Self::MAX - Self::MIN) as f32
    }
}

impl Default for ThemeIntensity {
    fn default() -> Self {
        Self(Self::DEFAULT_LEVEL)
    }
}

impl TryFrom<u8> for ThemeIntensity {
    type Error = &'static str;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value).ok_or("theme intensity must be between 1 and 9")
    }
}

impl From<ThemeIntensity> for u8 {
    fn from(value: ThemeIntensity) -> Self {
        value.level()
    }
}

#[cfg(test)]
mod tests {
    use super::{AppearancePreference, ThemeIntensity, ThemePreset};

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

    #[test]
    fn theme_intensity_validates_clamps_and_roundtrips() {
        assert_eq!(ThemeIntensity::default().level(), 5);
        assert!((ThemeIntensity::default().normalized() - 0.5).abs() < 1e-6);
        assert_eq!(ThemeIntensity::clamped(0).level(), 1);
        assert_eq!(ThemeIntensity::clamped(99).level(), 9);
        assert_eq!(ThemeIntensity::clamped(3).level(), 3);
        for level in ThemeIntensity::MIN..=ThemeIntensity::MAX {
            let value = ThemeIntensity::new(level).unwrap();
            assert_eq!(u8::from(value), level);
            let encoded = serde_json::to_value(value).unwrap();
            assert_eq!(encoded, level);
            assert_eq!(
                serde_json::from_value::<ThemeIntensity>(encoded).unwrap(),
                value
            );
        }
        for invalid in ["0", "10", "255", "-1", r#""5""#, "null"] {
            assert!(
                serde_json::from_str::<ThemeIntensity>(invalid).is_err(),
                "{invalid}"
            );
        }
    }
}
