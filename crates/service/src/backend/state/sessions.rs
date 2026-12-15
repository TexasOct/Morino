use std::collections::HashMap;

use crate::backend::{session, subagents};
use crate::domain::SessionId;
use crate::sessions::resource::SessionResource;

/// Live session resources and their in-flight phase facts. All entries are
/// keyed by session; opening, prompts and runtime intents exist only while a
/// session is being opened or is attached.
pub(in crate::backend) struct SessionsState {
    pub(in crate::backend) sessions: HashMap<SessionId, SessionResource>,
    pub(in crate::backend) opening: crate::backend::lifecycle::OpeningState,
    pub(in crate::backend) prompts: HashMap<SessionId, session::PendingPrompt>,
    pub(in crate::backend) native_prompt_naming: Vec<session::NativePromptNaming>,
    pub(in crate::backend) reserved_prompts: Vec<crate::backend::provisioning::Pending>,
    pub(in crate::backend) reserved_starts: Vec<crate::backend::provisioning::Starting>,
    pub(in crate::backend) runtime_intents: HashMap<SessionId, session::PendingRuntimeIntent>,
    pub(in crate::backend) child_history: subagents::ChildHistoryState,
}

impl SessionsState {
    pub(in crate::backend) fn get(&self, id: &SessionId) -> Option<&SessionResource> {
        self.sessions.get(id)
    }

    pub(in crate::backend) fn get_mut(&mut self, id: &SessionId) -> Option<&mut SessionResource> {
        self.sessions.get_mut(id)
    }

    pub(in crate::backend) fn insert(&mut self, id: SessionId, resource: SessionResource) {
        // Revoke before replacing the owner, not after the next publication.
        if let Some(previous) = self.sessions.get_mut(&id) {
            previous.revoke_viewport_custody();
        }
        self.sessions.insert(id, resource);
    }

    pub(in crate::backend) fn remove(&mut self, id: &SessionId) -> Option<SessionResource> {
        self.sessions.get_mut(id)?.revoke_viewport_custody();
        self.sessions.remove(id)
    }

    pub(in crate::backend) fn contains(&self, id: &SessionId) -> bool {
        self.sessions.contains_key(id)
    }

    #[cfg(test)]
    pub(in crate::backend) fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub(in crate::backend) fn ids(&self) -> impl Iterator<Item = &SessionId> {
        self.sessions.keys()
    }
}
