//! Identity the window moves without understanding.
//!
//! A tab is a [`TabKey`] plus an optional feature-owned payload; a backend
//! resource is a [`ResourceId`]; a saved tab is an opaque [`SavedTab`] envelope.
//! The window compares and hashes the key only, so a feature may change its
//! payload without changing where the tab lives.

use std::{any::Any, fmt, hash::Hash, sync::Arc};

use octarium_ui_plugin_wire::KindId;

/// A feature's own tab data, stored beside the key and never inspected by the
/// window.
///
/// The window only moves the value. A feature downcasts it back in its own
/// crate, which is why the trait carries no identity operations.
pub trait TabPayload: Any + fmt::Debug + Send + Sync {}

impl<T: Any + fmt::Debug + Send + Sync> TabPayload for T {}

/// One tab's placement identity and merge key.
///
/// Two tabs with the same key are the same tab: `kind` names the feature and
/// `key` is the identity that feature chose, usually a serialized domain key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabKey {
    pub kind: KindId,
    pub key: String,
}

impl TabKey {
    pub fn new(kind: KindId, key: impl Into<String>) -> Self {
        Self {
            kind,
            key: key.into(),
        }
    }

    /// The backend resource this placement stands for.
    pub fn resource(&self) -> ResourceId {
        ResourceId::new(self.kind.clone(), self.key.clone())
    }
}

/// A tab the window transports between leaves.
///
/// Equality, hashing and ordering read [`TabKey`] only; `payload` is feature
/// data and never participates in placement.
#[derive(Clone)]
pub struct TabItem {
    pub key: TabKey,
    pub payload: Option<Arc<dyn TabPayload>>,
}

impl TabItem {
    /// A tab with no payload, for features that keep their state elsewhere.
    pub fn bare(key: TabKey) -> Self {
        Self { key, payload: None }
    }

    /// A tab carrying the feature's own data.
    pub fn new(key: TabKey, payload: impl TabPayload) -> Self {
        Self {
            key,
            payload: Some(Arc::new(payload)),
        }
    }

    pub fn key(&self) -> &TabKey {
        &self.key
    }

    /// The kind this tab belongs to.
    pub fn kind(&self) -> KindId {
        self.key.kind.clone()
    }

    /// The feature's payload, if this tab carries one of type `P`.
    pub fn payload<P: 'static>(&self) -> Option<&P> {
        let payload: &dyn Any = self.payload.as_deref()?;
        payload.downcast_ref::<P>()
    }
}

impl fmt::Debug for TabItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TabItem")
            .field("key", &self.key)
            .field("payload", &self.payload.is_some())
            .finish()
    }
}

impl PartialEq for TabItem {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for TabItem {}

impl Hash for TabItem {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key.hash(state);
    }
}

impl PartialOrd for TabItem {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TabItem {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key.cmp(&other.key)
    }
}

/// One backend resource, independent of where it happens to be placed.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId {
    pub kind: KindId,
    pub key: String,
}

impl ResourceId {
    pub fn new(kind: KindId, key: impl Into<String>) -> Self {
        Self {
            kind,
            key: key.into(),
        }
    }
}

/// A tab written to a saved layout.
///
/// The window stores the envelope without reading `payload`; `schema` lets the
/// owning feature migrate its own data.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedTab {
    pub kind: KindId,
    pub schema: u32,
    pub payload: serde_json::Value,
}

impl SavedTab {
    pub fn new(kind: KindId, schema: u32, payload: serde_json::Value) -> Self {
        Self {
            kind,
            schema,
            payload,
        }
    }
}

/// Stable identity of one installed plugin.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PluginId(std::borrow::Cow<'static, str>);

impl PluginId {
    pub fn new(id: impl Into<std::borrow::Cow<'static, str>>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl From<&'static str> for PluginId {
    fn from(id: &'static str) -> Self {
        Self::new(id)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeSet, HashSet},
        hash::{Hash, Hasher},
    };

    use super::*;

    #[derive(Debug, PartialEq)]
    struct Demo(&'static str);

    fn key(kind: &'static str, key: &str) -> TabKey {
        TabKey::new(KindId::from_static(kind), key)
    }

    fn hash(value: &impl Hash) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn tabs_compare_hash_and_order_by_key_only() {
        let first = TabItem::new(key("demo", "one"), Demo("a"));
        let same_key = TabItem::new(key("demo", "one"), Demo("b"));
        let other = TabItem::bare(key("demo", "two"));
        assert_eq!(first, same_key);
        assert_eq!(hash(&first), hash(&same_key));
        assert_ne!(first, other);
        assert!(first < other);
        let set: HashSet<_> = [first.clone(), same_key, other].into_iter().collect();
        assert_eq!(set.len(), 2);
        let ordered: BTreeSet<_> = set.into_iter().collect();
        assert_eq!(ordered.len(), 2);
    }

    #[test]
    fn a_payload_is_downcast_by_its_own_feature() {
        let item = TabItem::new(key("demo", "one"), Demo("a"));
        assert_eq!(item.payload::<Demo>(), Some(&Demo("a")));
        assert_eq!(item.payload::<u32>(), None);
        assert_eq!(TabItem::bare(key("demo", "one")).payload::<Demo>(), None);
    }

    #[test]
    fn a_key_projects_the_resource_it_owns() {
        let key = key("demo", "7");
        assert_eq!(
            key.resource(),
            ResourceId::new(KindId::from_static("demo"), "7")
        );
    }

    #[test]
    fn a_saved_tab_keeps_its_kind_schema_and_payload() {
        let saved = SavedTab::new(
            KindId::from_static("other"),
            2,
            serde_json::json!({ "workspace": "w" }),
        );
        assert_eq!(saved.kind, "other");
        assert_eq!(saved.schema, 2);
        assert_eq!(saved.payload["workspace"], "w");
    }
}
