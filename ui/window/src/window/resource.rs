//! Stable resource identity shared by drag, placement and persistence.
//!
//! The surface never interprets the key text: each kind chooses its own
//! canonical encoding, and the kind id travels with it so a lookup can find
//! the registered behavior.

use octarium_ui_plugin_wire::KindId;

/// A comparable identity: kind id plus the kind's canonical key text.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceKey {
    kind: KindId,
    key: String,
}

impl ResourceKey {
    pub fn new(kind: KindId, key: impl Into<String>) -> Self {
        Self {
            kind,
            key: key.into(),
        }
    }

    pub fn kind(&self) -> &KindId {
        &self.kind
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}
