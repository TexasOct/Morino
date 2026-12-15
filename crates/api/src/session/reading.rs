//! Server-persisted session read positions projected to clients.

use octarium_domain::session::identity::SessionId;
use serde::{Deserialize, Serialize};

use crate::identity::SessionKey;

/// Upper bound on native entry IDs carried by read cursors and page anchors.
/// Accommodates composite adapter tuples (such as Codex and ACP) as well as
/// single-token native IDs.
pub const MAX_ENTRY_ID_UTF16: usize = 4096;

/// Returns whether `entry_id` fits the shared read-cursor and anchor bound.
pub fn is_valid_entry_id(entry_id: &str) -> bool {
    !entry_id.is_empty() && entry_id.encode_utf16().count() <= MAX_ENTRY_ID_UTF16
}

/// Exact confirmed native-transcript identity of one session entry.
///
/// `source_epoch` is the durable membership epoch that was live when the entry
/// was observed; it is not a service epoch or an opening source revision.
/// `native_session` is the immutable native binding for this local session.
/// `entry_id` is the native transcript entry ID, never a producer response ID,
/// raw JSON value, timestamp or file offset.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct MessageKey {
    pub session: SessionKey,
    pub source_epoch: u64,
    pub native_session: SessionId,
    pub entry_id: String,
}

/// Observed unread amount. An unknown count is not zero.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum UnreadCount {
    #[default]
    Unknown,
    Count(u32),
    AtLeast(u32),
}

/// Server-persisted read position for one session, projected to clients.
///
/// Clients must not treat this projection as native transcript authority.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionReadState {
    pub read_through: Option<MessageKey>,
    pub unread: UnreadCount,
    pub latest: Option<MessageKey>,
}

#[cfg(test)]
mod tests {
    use std::{
        collections::hash_map::DefaultHasher,
        hash::{Hash, Hasher},
    };

    use octarium_domain::workspace::WorkspaceId;

    use super::*;
    use crate::identity::{BackendId, WorkspaceKey};

    fn key(entry_id: &str) -> MessageKey {
        MessageKey {
            session: SessionKey {
                workspace: WorkspaceKey {
                    backend: BackendId::parse("local").unwrap(),
                    workspace: WorkspaceId::new(),
                },
                session: SessionId::new("session"),
            },
            source_epoch: 7,
            native_session: SessionId::new("native"),
            entry_id: entry_id.into(),
        }
    }

    #[test]
    fn read_state_defaults_are_empty_and_unknown() {
        let state = SessionReadState::default();
        assert_eq!(state.read_through, None);
        assert_eq!(state.unread, UnreadCount::Unknown);
        assert_eq!(state.latest, None);
    }

    #[test]
    fn message_key_identity_is_exact_and_epoch_scoped() {
        let first = key("entry");
        let same = first.clone();
        assert_eq!(first, same);
        let mut hasher = DefaultHasher::new();
        first.hash(&mut hasher);
        let mut same_hasher = DefaultHasher::new();
        same.hash(&mut same_hasher);
        assert_eq!(hasher.finish(), same_hasher.finish());

        let mut later = same;
        later.source_epoch += 1;
        assert_ne!(first, later);
        assert_eq!(UnreadCount::Count(0), UnreadCount::Count(0));
        assert_ne!(UnreadCount::Count(0), UnreadCount::Unknown);
        assert_ne!(UnreadCount::AtLeast(1), UnreadCount::Count(1));
    }
}
