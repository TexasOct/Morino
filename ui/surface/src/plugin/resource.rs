//! Open identity: a resource is a kind name and a key, nothing more.

use std::fmt;

/// The one addressing key of the whole system.
///
/// `kind` is the static provider kind, while `key` is provider-owned identity.
/// The kernel never matches on either; it only stores, compares and projects.
#[derive(Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct ResourceKey {
    pub kind: &'static str,
    pub key: String,
}

impl ResourceKey {
    pub fn new(kind: &'static str, key: impl Into<String>) -> Self {
        Self {
            kind,
            key: key.into(),
        }
    }
}

impl fmt::Display for ResourceKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", self.kind, self.key)
    }
}
