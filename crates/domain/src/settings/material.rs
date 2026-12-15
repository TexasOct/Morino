//! Client-owned exterior shell material choices. Native blur remains platform-owned.
use serde::{Deserialize, Serialize};

/// Shell tint coverage, in whole percentages from 0 (native material) to 100 (solid).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct MaterialIntensity(u8);

impl MaterialIntensity {
    pub const fn new(percent: u8) -> Option<Self> {
        if percent <= 100 {
            Some(Self(percent))
        } else {
            None
        }
    }

    pub const fn percent(self) -> u8 {
        self.0
    }
}

impl Default for MaterialIntensity {
    fn default() -> Self {
        Self(72)
    }
}

impl TryFrom<u8> for MaterialIntensity {
    type Error = &'static str;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value).ok_or("material intensity must be between 0 and 100")
    }
}

impl From<MaterialIntensity> for u8 {
    fn from(value: MaterialIntensity) -> Self {
        value.percent()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialPreferences {
    pub enabled: bool,
    pub intensity: MaterialIntensity,
}

impl Default for MaterialPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            intensity: MaterialIntensity::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_percentages_roundtrip_and_reject_invalid_intensity() {
        for enabled in [false, true] {
            for percent in 0..=100 {
                let intensity = MaterialIntensity::new(percent).unwrap();
                let value = MaterialPreferences { enabled, intensity };
                let json = serde_json::to_value(value).unwrap();
                assert_eq!(json["intensity"], percent);
                assert_eq!(
                    serde_json::from_value::<MaterialPreferences>(json).unwrap(),
                    value
                );
            }
        }
        assert!(MaterialPreferences::default().enabled);
        assert_eq!(MaterialPreferences::default().intensity.percent(), 72);
        assert!(MaterialIntensity::new(101).is_none());
        for invalid in ["101", "255", "256", "-1", "72.5", "null", r#""unknown""#] {
            let json = format!(r#"{{"enabled":true,"intensity":{invalid}}}"#);
            assert!(
                serde_json::from_str::<MaterialPreferences>(&json).is_err(),
                "{json}"
            );
        }
    }
}
