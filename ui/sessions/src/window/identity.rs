//! Sessions' own tab and resource identity.
//!
//! The window only moves [`TabItem`] and [`ResourceId`] values. This module is
//! where Sessions decides what they mean: a tab key is the serialized
//! [`SessionKey`], the payload is the same key for in-process downcasts, and a
//! resource key additionally fences close admission with the observation that
//! produced it.

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_window::plugin::{ResourceId, TabItem, TabKey};
use serde::{Deserialize, Serialize};

/// The stable kind name Sessions contributes.
pub const KIND_ID: KindId = KindId::from_static("session");

/// The exact observation a session resource was admitted from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionIdentity {
    pub key: SessionKey,
    pub authority_request: u64,
    pub service: Option<ServiceId>,
    pub incarnation: Option<u64>,
    pub generation: Option<u64>,
    pub revision: u64,
}

impl SessionIdentity {
    /// Two identities share a close owner when everything but the transcript
    /// revision matches: a revision is an observation receipt, not a native
    /// host identity.
    pub fn same_close_owner(&self, other: &Self) -> bool {
        self.key == other.key
            && self.authority_request == other.authority_request
            && self.service == other.service
            && self.incarnation == other.incarnation
            && self.generation == other.generation
    }
}

/// The canonical tab key text for one session.
pub fn key_text(key: &SessionKey) -> String {
    serde_json::to_string(key).expect("session identity is serializable")
}

/// The tab the window places for one session.
pub fn item(key: &SessionKey) -> TabItem {
    TabItem::new(TabKey::new(KIND_ID, key_text(key)), key.clone())
}

/// The session a tab stands for, when it is Sessions' tab.
pub fn key(item: &TabItem) -> Option<&SessionKey> {
    if item.key.kind != KIND_ID {
        return None;
    }
    item.payload::<SessionKey>()
}

/// The workspace a tab belongs to.
pub fn workspace(item: &TabItem) -> Option<&WorkspaceKey> {
    key(item).map(|key| &key.workspace)
}

/// The resource identity for one admitted observation.
pub fn resource(identity: &SessionIdentity) -> ResourceId {
    ResourceId::new(
        KIND_ID,
        serde_json::to_string(identity).expect("session resource identity is serializable"),
    )
}

/// Read back a resource this feature created.
pub fn decode_resource(resource: &ResourceId) -> Option<SessionIdentity> {
    if resource.kind != KIND_ID {
        return None;
    }
    serde_json::from_str(&resource.key).ok()
}

/// The session key a resource stands for.
pub fn resource_key(resource: &ResourceId) -> Option<SessionKey> {
    decode_resource(resource).map(|identity| identity.key)
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    fn session(name: &str) -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("backend").unwrap(),
                workspace: WorkspaceId::parse("project").unwrap(),
            },
            session: SessionId::new(name),
        }
    }

    fn identity(name: &str, revision: u64) -> SessionIdentity {
        SessionIdentity {
            key: session(name),
            authority_request: 7,
            service: None,
            incarnation: Some(1),
            generation: Some(2),
            revision,
        }
    }

    #[test]
    fn a_tab_round_trips_its_session_key() {
        let session_key = session("one");
        let item = item(&session_key);
        assert_eq!(key(&item), Some(&session_key));
        assert_eq!(workspace(&item), Some(&session_key.workspace));
    }

    #[test]
    fn a_resource_round_trips_and_ignores_revision_for_close_ownership() {
        let first = identity("one", 3);
        let later = identity("one", 4);
        let other = identity("two", 3);
        assert_eq!(decode_resource(&resource(&first)), Some(first.clone()));
        assert!(first.same_close_owner(&later));
        assert!(!first.same_close_owner(&other));
    }
}
