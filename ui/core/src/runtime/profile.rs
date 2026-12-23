//! Validated host-profile identifiers shared across client configuration and snapshots.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvalidProfileId(pub &'static str);

impl fmt::Display for InvalidProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvalidProfileId {}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize)]
#[serde(transparent)]
pub struct ProfileId(String);

impl ProfileId {
    pub fn parse(value: impl Into<String>) -> Result<Self, InvalidProfileId> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 64
            || !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            return Err(InvalidProfileId(
                "profile id must be 1..64 ASCII letters, digits, '-' or '_'",
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for ProfileId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_profile_ids() {
        assert_eq!(ProfileId::parse("local").unwrap().as_str(), "local");
        assert_eq!(ProfileId::parse("host-1_a").unwrap().as_str(), "host-1_a");
        assert_eq!(
            ProfileId::parse("a".repeat(64)).unwrap().as_str(),
            "a".repeat(64)
        );
    }

    #[test]
    fn rejects_invalid_profile_ids() {
        assert!(ProfileId::parse("").is_err());
        assert!(ProfileId::parse("../bad").is_err());
        assert!(ProfileId::parse("bad\n").is_err());
        assert!(ProfileId::parse("a".repeat(65)).is_err());
    }
}
