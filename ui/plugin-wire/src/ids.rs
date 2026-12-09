//! Runtime identity for a tab kind.
//!
//! A built-in kind names itself with a `'static` string, so the borrowed branch
//! costs a pointer copy; an external plugin registers an owned id. Both compare,
//! hash and serialize the same way.

use std::{borrow::Cow, fmt};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A tab kind's runtime identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KindId(Cow<'static, str>);

impl KindId {
    /// A built-in kind's id: no allocation, and usable in a `const`.
    pub const fn from_static(kind: &'static str) -> Self {
        Self(Cow::Borrowed(kind))
    }

    /// An id supplied at run time, which is how an external plugin registers.
    pub fn from_plugin(kind: impl Into<String>) -> Self {
        Self(Cow::Owned(kind.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the id came from a compiled-in kind.
    pub fn is_builtin(&self) -> bool {
        matches!(self.0, Cow::Borrowed(_))
    }
}

impl fmt::Display for KindId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl AsRef<str> for KindId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq<str> for KindId {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for KindId {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<KindId> for str {
    fn eq(&self, other: &KindId) -> bool {
        self == other.as_str()
    }
}

impl PartialEq<KindId> for &str {
    fn eq(&self, other: &KindId) -> bool {
        *self == other.as_str()
    }
}

impl From<&'static str> for KindId {
    fn from(kind: &'static str) -> Self {
        Self::from_static(kind)
    }
}

impl From<String> for KindId {
    fn from(kind: String) -> Self {
        Self::from_plugin(kind)
    }
}

impl Serialize for KindId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for KindId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // A peer-supplied id cannot borrow the caller's buffer, so it lands owned.
        String::deserialize(deserializer).map(Self::from_plugin)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    const BUILTIN: KindId = KindId::from_static("terminal");

    #[test]
    fn a_static_id_stays_allocation_free_and_comparable() {
        assert!(BUILTIN.is_builtin());
        assert_eq!(BUILTIN, KindId::from_static("terminal"));
        assert_eq!(BUILTIN, "terminal");
        assert_eq!(BUILTIN.to_string(), "terminal");
        assert!(BUILTIN < KindId::from_static("zzz"), "ids order by value");
    }

    #[test]
    fn a_runtime_id_matches_the_same_static_spelling() {
        let plugin = KindId::from_plugin("terminal".to_owned());
        assert!(!plugin.is_builtin());
        assert_eq!(plugin, BUILTIN);
        assert_eq!(plugin.as_str(), "terminal");
    }

    #[test]
    fn ids_key_a_map_and_round_trip_through_json() {
        let mut map = HashMap::new();
        map.insert(BUILTIN, 1);
        map.insert(KindId::from_plugin("external.kind"), 2);
        assert_eq!(map.get(&KindId::from_static("terminal")), Some(&1));

        let encoded = serde_json::to_string(&BUILTIN).unwrap();
        assert_eq!(encoded, "\"terminal\"");
        let decoded: KindId = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, BUILTIN);
        assert!(
            serde_json::from_str::<KindId>("\"\"").is_ok(),
            "empty id still decodes"
        );
    }
}
