//! Canonical pane resource identity. View rendering and selection stay in the
//! dock; window state owns the exact identity used by placement and persistence.

use std::{
    any::Any,
    fmt,
    hash::{Hash, Hasher},
    sync::Arc,
};

use crate::window::resource::ResourceKey;
use octarium_api::SessionKey;
use octarium_domain::workspace::{BrowserTabId, WorkspaceFileId};
use octarium_ui_plugin_wire::KindId;

pub trait PanePayload: fmt::Debug + Send + Sync + 'static {
    fn kind(&self) -> KindId;
    fn resource_key(&self) -> ResourceKey;
    fn as_any(&self) -> &dyn Any;
    fn dyn_eq(&self, other: &dyn PanePayload) -> bool;
    fn dyn_hash(&self, state: &mut dyn Hasher);
}

pub fn hash_payload<T: Hash>(value: &T, state: &mut dyn Hasher) {
    struct DynHasher<'a>(&'a mut dyn Hasher);

    impl Hasher for DynHasher<'_> {
        fn finish(&self) -> u64 {
            self.0.finish()
        }

        fn write(&mut self, bytes: &[u8]) {
            self.0.write(bytes);
        }
    }

    value.hash(&mut DynHasher(state));
}

#[derive(Clone)]
pub struct PaneItem(Payload);

impl fmt::Debug for PaneItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}", self.0)
    }
}

/// The kind-owned payload; never exposed outside this module.
///
/// This is a deliberately closed set of built-in kinds (session, file,
/// terminal, browser). A feature that adds a window kind uses `Custom` with a
/// `PanePayload`; it must not add a variant here.
#[derive(Clone, Debug)]
enum Payload {
    Session(SessionKey),
    File(WorkspaceFileId),
    Terminal(u64),
    Browser(BrowserTabId),
    Custom(Arc<dyn PanePayload>),
}

impl PartialEq for Payload {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Session(a), Self::Session(b)) => a == b,
            (Self::File(a), Self::File(b)) => a == b,
            (Self::Terminal(a), Self::Terminal(b)) => a == b,
            (Self::Browser(a), Self::Browser(b)) => a == b,
            (Self::Custom(a), Self::Custom(b)) => a.kind() == b.kind() && a.dyn_eq(&**b),
            _ => false,
        }
    }
}

impl Eq for Payload {}

impl Hash for Payload {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Session(key) => key.hash(state),
            Self::File(file) => file.hash(state),
            Self::Terminal(request) => request.hash(state),
            Self::Browser(id) => id.hash(state),
            Self::Custom(payload) => {
                payload.kind().hash(state);
                payload.dyn_hash(state);
            }
        }
    }
}

impl PartialEq for PaneItem {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for PaneItem {}

impl Hash for PaneItem {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl PaneItem {
    pub fn session(key: SessionKey) -> Self {
        Self(Payload::Session(key))
    }

    pub fn file(file: WorkspaceFileId) -> Self {
        Self(Payload::File(file))
    }

    pub fn terminal(request: u64) -> Self {
        Self(Payload::Terminal(request))
    }

    pub fn browser(id: BrowserTabId) -> Self {
        Self(Payload::Browser(id))
    }

    pub fn custom<P: PanePayload>(payload: P) -> Self {
        Self(Payload::Custom(Arc::new(payload)))
    }

    pub fn downcast<P: 'static>(&self) -> Option<&P> {
        match &self.0 {
            Payload::Custom(payload) => payload.as_any().downcast_ref::<P>(),
            _ => None,
        }
    }

    pub fn as_browser(&self) -> Option<&BrowserTabId> {
        match &self.0 {
            Payload::Browser(id) => Some(id),
            _ => None,
        }
    }

    pub fn is_session(&self) -> bool {
        matches!(self.0, Payload::Session(_))
    }

    /// The registered kind id for this identity.
    pub fn kind(&self) -> KindId {
        match &self.0 {
            Payload::Session(_) => KindId::from_static("session"),
            Payload::File(_) => KindId::from_static("file"),
            Payload::Terminal(_) => KindId::from_static("terminal"),
            Payload::Browser(_) => KindId::from_static("browser"),
            Payload::Custom(payload) => payload.kind(),
        }
    }

    /// The session payload, when this is a session item.
    pub fn as_session(&self) -> Option<&SessionKey> {
        match &self.0 {
            Payload::Session(key) => Some(key),
            _ => None,
        }
    }

    /// The file payload, when this is a file item.
    pub fn as_file(&self) -> Option<&WorkspaceFileId> {
        match &self.0 {
            Payload::File(file) => Some(file),
            _ => None,
        }
    }

    /// The terminal payload, when this is a terminal item.
    pub fn as_terminal(&self) -> Option<u64> {
        match self.0 {
            Payload::Terminal(request) => Some(request),
            _ => None,
        }
    }

    /// The kind-specific identity, opaque to registries.
    pub fn resource_key(&self) -> ResourceKey {
        match &self.0 {
            Payload::Session(key) => ResourceKey::new(
                KindId::from_static("session"),
                serde_json::to_string(key).expect("session identity is serializable"),
            ),
            Payload::File(file) => ResourceKey::new(
                KindId::from_static("file"),
                file.as_path().to_string_lossy(),
            ),
            Payload::Terminal(request) => {
                ResourceKey::new(KindId::from_static("terminal"), request.to_string())
            }
            Payload::Browser(id) => ResourceKey::new(KindId::from_static("browser"), id.as_str()),
            Payload::Custom(payload) => payload.resource_key(),
        }
    }

    /// The kind-specific identity, opaque to registries.
    pub fn identity(&self) -> &dyn Any {
        match &self.0 {
            Payload::Session(key) => key,
            Payload::File(file) => file,
            Payload::Terminal(request) => request,
            Payload::Browser(id) => id,
            Payload::Custom(payload) => payload.as_any(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use octarium_domain::workspace::WorkspaceFileId;

    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct CustomTab(&'static str);

    impl PanePayload for CustomTab {
        fn kind(&self) -> KindId {
            KindId::from_static("custom")
        }

        fn resource_key(&self) -> ResourceKey {
            ResourceKey::new(KindId::from_static("custom"), self.0)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn dyn_eq(&self, other: &dyn PanePayload) -> bool {
            other
                .as_any()
                .downcast_ref::<Self>()
                .is_some_and(|rhs| self == rhs)
        }

        fn dyn_hash(&self, state: &mut dyn Hasher) {
            hash_payload(self, state);
        }
    }

    #[test]
    fn resource_keys_are_kind_tagged_and_stable() {
        let first = PaneItem::file(WorkspaceFileId::new("src/a.rs").unwrap());
        let second = PaneItem::file(WorkspaceFileId::new("src/b.rs").unwrap());
        assert_eq!(first.resource_key(), first.resource_key());
        assert_ne!(first.resource_key(), second.resource_key());
        assert_eq!(first.resource_key().kind(), "file");
        assert_eq!(PaneItem::terminal(7).resource_key().kind(), "terminal");
        assert_ne!(
            PaneItem::terminal(7).resource_key().key(),
            PaneItem::terminal(8).resource_key().key()
        );
    }

    #[test]
    fn custom_payload_supports_equality_hashing_and_downcast() {
        let a = PaneItem::custom(CustomTab("one"));
        let a_dup = PaneItem::custom(CustomTab("one"));
        let b = PaneItem::custom(CustomTab("two"));

        assert_eq!(a, a_dup);
        assert_ne!(a, b);
        assert_eq!(a.kind(), "custom");
        assert_eq!(a.downcast::<CustomTab>(), Some(&CustomTab("one")));
        assert_eq!(
            a.identity().downcast_ref::<CustomTab>(),
            Some(&CustomTab("one"))
        );

        let mut set = HashSet::new();
        set.insert(a.clone());
        assert!(set.contains(&a_dup));
        assert!(!set.contains(&b));
    }
}
