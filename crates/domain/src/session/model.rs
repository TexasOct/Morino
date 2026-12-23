//! Pure session model value types shared across client, store, and agent layers.

use std::fmt::{Display, Formatter};

use serde::{Deserialize, Serialize, Serializer, de::Deserializer};

/// Reasoning effort. Unknown values round-trip so a newer agent keeps working
/// with an older UI.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Unknown(String),
}

impl ThinkingLevel {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
            Self::Unknown(value) => value,
        }
    }

    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }
}

impl From<&str> for ThinkingLevel {
    fn from(value: &str) -> Self {
        match value {
            "off" => Self::Off,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::Xhigh,
            "max" => Self::Max,
            other => Self::Unknown(other.to_owned()),
        }
    }
}

impl From<String> for ThinkingLevel {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<ThinkingLevel> for String {
    fn from(value: ThinkingLevel) -> Self {
        value.as_str().to_owned()
    }
}

impl Display for ThinkingLevel {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ThinkingLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ThinkingLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from(String::deserialize(deserializer)?))
    }
}
