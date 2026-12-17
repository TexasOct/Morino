//! Local shell presentation persistence.
//!
//! Stores the left navigation drawer geometry and visibility in the app's
//! local NSH storage. The same storage keeps the main window placement, so
//! both the shell and window restore together on the next launch.

use nsh_core::storage::Storage;
use serde::{Deserialize, Serialize};

pub(crate) const STORAGE_KEY: &str = "octarium.shell.preferences";
pub(crate) const SCHEMA_VERSION: u32 = 1;
const MAX_DIMENSION: f32 = 10_000.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShellPreferences {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nav_width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_visible: Option<bool>,
}

impl Default for ShellPreferences {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            nav_width: None,
            sessions_height: None,
            sidebar_visible: None,
        }
    }
}

impl ShellPreferences {
    pub(crate) fn current(
        nav_width: Option<f32>,
        sessions_height: Option<f32>,
        sidebar_visible: bool,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            nav_width,
            sessions_height,
            sidebar_visible: Some(sidebar_visible),
        }
        .sanitized()
    }

    fn sanitized(mut self) -> Self {
        self.schema_version = SCHEMA_VERSION;
        self.nav_width = valid_dimension(self.nav_width);
        self.sessions_height = valid_dimension(self.sessions_height);
        self
    }

    pub(crate) fn decode(raw: &str) -> Option<Self> {
        let preferences: Self = serde_json::from_str(raw).ok()?;
        (preferences.schema_version == SCHEMA_VERSION).then(|| preferences.sanitized())
    }

    pub(crate) fn encode(&self) -> Option<String> {
        serde_json::to_string(&self.clone().sanitized()).ok()
    }

    pub(crate) fn load() -> Self {
        Storage::get_item(STORAGE_KEY)
            .as_deref()
            .and_then(Self::decode)
            .unwrap_or_default()
    }

    pub(crate) fn save(&self) {
        let Some(raw) = self.encode() else {
            return;
        };
        if let Err(error) = Storage::set_item(STORAGE_KEY, raw) {
            eprintln!("shell preferences were not saved: {error}");
        }
    }
}

fn valid_dimension(value: Option<f32>) -> Option<f32> {
    value.filter(|value| value.is_finite() && *value > 0.0 && *value <= MAX_DIMENSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_drawer_geometry_and_visibility() {
        let preferences = ShellPreferences::current(Some(280.0), Some(320.0), false);
        let raw = preferences.encode().unwrap();
        let decoded = ShellPreferences::decode(&raw).unwrap();
        assert_eq!(decoded, preferences);
        assert_eq!(decoded.nav_width, Some(280.0));
        assert_eq!(decoded.sessions_height, Some(320.0));
        assert_eq!(decoded.sidebar_visible, Some(false));
    }

    #[test]
    fn ignores_corrupt_stale_and_out_of_range_values() {
        assert!(ShellPreferences::decode("{").is_none());
        assert!(ShellPreferences::decode("{}").is_none());
        assert!(ShellPreferences::decode(r#"{"schema_version":2}"#).is_none());
        assert!(ShellPreferences::decode(r#"{"schema_version":1,"unknown":true}"#).is_none());
        let decoded = ShellPreferences::decode(
            r#"{"schema_version":1,"nav_width":-4,"sessions_height":0,"sidebar_visible":true}"#,
        )
        .unwrap();
        assert_eq!(decoded.nav_width, None);
        assert_eq!(decoded.sessions_height, None);
        assert_eq!(decoded.sidebar_visible, Some(true));
        let too_large =
            ShellPreferences::decode(r#"{"schema_version":1,"nav_width":1e9}"#).unwrap();
        assert_eq!(too_large.nav_width, None);
    }
}
