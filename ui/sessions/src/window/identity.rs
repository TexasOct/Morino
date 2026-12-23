//! The stable Surface address contains only the session key. A close also
//! captures the authority and observation that admitted the operation.
use octarium_api::{ServiceId, SessionKey};
use octarium_ui_surface::plugin::ResourceKey;

use crate::panel_kind::SESSION_KIND;

/// The exact observation a session resource was admitted from.
#[derive(Clone, Debug, PartialEq, Eq)]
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

pub fn resource(key: &SessionKey) -> ResourceKey {
    ResourceKey::new(SESSION_KIND, key_text(key))
}

pub fn session(resource: &ResourceKey) -> Option<SessionKey> {
    if resource.kind != SESSION_KIND {
        return None;
    }
    serde_json::from_str(&resource.key).ok()
}

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, WorkspaceKey};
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
        assert_eq!(super::session(&resource(&session_key)), Some(session_key));
    }

    #[test]
    fn a_resource_ignores_revision_for_close_ownership() {
        let first = identity("one", 3);
        let later = identity("one", 4);
        let other = identity("two", 3);
        assert_eq!(resource(&first.key), resource(&later.key));
        assert!(first.same_close_owner(&later));
        assert!(!first.same_close_owner(&other));
    }
}
