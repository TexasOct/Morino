//! Client-owned notification delivery preferences persisted in client state.

use serde::{Deserialize, Serialize};

/// User preferences controlling system notification delivery on this device.
///
/// OS authorization status is never persisted here; clients query the native
/// notifier adapter live so Settings always reflects the real OS state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NotificationPreferences {
    #[serde(default = "default_true")]
    pub system_enabled: bool,
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default = "default_true")]
    pub badge_enabled: bool,
    #[serde(default = "default_true")]
    pub notify_on_completion: bool,
    #[serde(default)]
    pub android_background_service: bool,
}

const fn default_true() -> bool {
    true
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            system_enabled: true,
            sound_enabled: true,
            badge_enabled: true,
            notify_on_completion: true,
            android_background_service: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_preferences_defaults_and_roundtrips() {
        let defaults = NotificationPreferences::default();
        assert!(defaults.system_enabled);
        assert!(defaults.sound_enabled);
        assert!(defaults.badge_enabled);
        assert!(defaults.notify_on_completion);
        assert!(!defaults.android_background_service);

        let custom = NotificationPreferences {
            system_enabled: false,
            sound_enabled: false,
            badge_enabled: false,
            notify_on_completion: false,
            android_background_service: true,
        };
        let encoded = serde_json::to_string(&custom).unwrap();
        let decoded: NotificationPreferences = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, custom);

        let partial: NotificationPreferences = serde_json::from_str("{}").unwrap();
        assert_eq!(partial, defaults);
    }
}
