//! Service-persisted session read state: cache, projection and mark-read.
//!
//! The registry index is refreshed on the worker tick and kept in memory so
//! publishing a snapshot never performs durable IO. A failed refresh retains
//! the last durable facts instead of manufacturing `Unknown` or zero.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use octarium_api::{
    BackendError, CommandResult, ErrorCode, MessageKey, ServiceId, SessionReadState, UnreadCount,
};
use octarium_domain::{ConversationSnapshot, SessionId};
use octarium_sessions::resource::RetainedOwner;
use octarium_store::workspaces::{SessionReadRegistry, SessionReadSource};

use crate::backend::LocalBackendWorker;

pub(in crate::backend) const READ_REFRESH_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(in crate::backend) struct ReadingState {
    pub(in crate::backend) registry: SessionReadRegistry,
    pub(in crate::backend) last_refresh: Option<Instant>,
    pub(in crate::backend) residents: HashMap<SessionId, ResidentReadSource>,
}

pub(in crate::backend) struct ResidentReadSource {
    pub(in crate::backend) owner: RetainedOwner,
    pub(in crate::backend) membership_epoch: Option<u64>,
}

impl<A: octarium_agent_protocol::AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    /// Choose an exclusive boundary a few canonical messages *after* the
    /// bookmark. Native adapters already support exclusive reads; strict
    /// callers also require the target in the returned page (never EOF fallback).
    pub(in crate::backend) fn bookmark_boundary(
        &self,
        target: &MessageKey,
    ) -> Result<Option<String>, BackendError> {
        self.validate_session(&target.session)?;
        let id = &target.session.session;
        let changed =
            || BackendError::new(ErrorCode::HistoryResetRequired, "bookmark source changed");
        let missing = || BackendError::new(ErrorCode::NotFound, "bookmark not in proven branch");
        let source = self
            .state
            .services
            .reading
            .registry
            .sessions
            .get(id)
            .ok_or_else(changed)?;
        if source.source_epoch != target.source_epoch
            || source.native_session != target.native_session
            || !self.resident_read_source_matches(id, source)
        {
            return Err(changed());
        }
        if let Some(cold) = self.cold_history(id) {
            // The page worker checks the file stamp; this is branch evidence
            // from that same pinned revision, not from the projected suffix.
            let index = cold
                .messages
                .iter()
                .position(|id| id == &target.entry_id)
                .ok_or_else(missing)?;
            return Ok(cold.messages.get(index + 8).cloned().or_else(|| {
                (index + 1 < cold.messages.len())
                    .then(|| cold.messages.last().expect("later message").clone())
            }));
        }
        let body = self
            .state
            .sessions
            .get(id)
            .ok_or_else(missing)?
            .conversation();
        if body.history_entries.len() > 32_768
            || body.pending_history_ids().take(32_769).count() > 32_768
        {
            return Err(BackendError::new(
                ErrorCode::Oversized,
                "bookmark ancestry exceeds lookup budget",
            ));
        }
        let mut parents = HashMap::new();
        for meta in &body.history_entries {
            if let Some(id) = meta.id.as_deref()
                && parents.insert(id, meta).is_some()
            {
                return Err(missing());
            }
        }
        let pending: std::collections::HashSet<_> = body.pending_history_ids().collect();
        let mut newer = std::collections::VecDeque::new();
        let mut cursor = body.leaf_id.as_deref();
        let mut visited = std::collections::HashSet::new();
        while let Some(id) = cursor {
            if pending.contains(id) || !visited.insert(id) {
                return Err(missing());
            }
            let meta = parents.get(id).ok_or_else(missing)?;
            use octarium_domain::session::history::CanonicalEntryKind as Kind;
            if meta.canonical_kind == Kind::Unknown {
                return Err(missing());
            }
            if meta.canonical_kind == Kind::Message {
                if id == target.entry_id {
                    return Ok(newer.front().map(|id: &&str| (*id).to_owned()));
                }
                newer.push_back(id);
                if newer.len() > 8 {
                    newer.pop_front();
                }
            }
            cursor = meta.parent_id.as_deref();
        }
        Err(missing())
    }

    /// A registry re-admission cannot give a retained old branch a new source.
    fn resident_read_source_matches(&self, id: &SessionId, source: &SessionReadSource) -> bool {
        let Some(resource) = self.state.sessions.get(id) else {
            return false;
        };
        let Some(resident) = self.state.services.reading.residents.get(id) else {
            return false;
        };
        resident.owner.same_owner(&resource.retained_owner())
            && resident.membership_epoch == Some(source.source_epoch)
            && resource.native_session_id() == Some(&source.native_session)
            && source.session.workspace == self.state.services.workspace
    }

    /// Refreshes the complete durable read index at most once per interval.
    /// Only sessions whose index entry changed are republished.
    pub(in crate::backend) fn invalidate_read_registry_cache(&mut self) {
        self.state.services.reading.last_refresh = None;
    }

    pub(in crate::backend) fn refresh_session_read_registry(&mut self, now: Instant) {
        if self
            .state
            .services
            .reading
            .last_refresh
            .is_some_and(|last| now.saturating_duration_since(last) < READ_REFRESH_INTERVAL)
        {
            return;
        }
        self.state.services.reading.last_refresh = Some(now);
        let Some(index) = self
            .state
            .services
            .registry
            .try_refresh_session_read_registry()
        else {
            return;
        };
        let previous = &self.state.services.reading.registry;
        if previous.revision == index.revision && previous.sessions == index.sessions {
            return;
        }
        let changed: Vec<SessionId> = self
            .state
            .sessions
            .ids()
            .filter(|id| previous.sessions.get(*id) != index.sessions.get(*id))
            .cloned()
            .collect();
        self.state.services.reading.registry = index;
        for id in changed {
            let _ = self.publish_session(&id);
        }
    }

    /// Projects the cached read state for one resident conversation. An
    /// incomplete branch proves neither a latest message nor a count, while a
    /// persisted read-through cursor is retained as a fact.
    pub(in crate::backend) fn session_read_state(
        &self,
        id: &SessionId,
        conversation: &ConversationSnapshot,
    ) -> SessionReadState {
        let Some(source) = self.state.services.reading.registry.sessions.get(id) else {
            return SessionReadState::default();
        };
        if !self.resident_read_source_matches(id, source) {
            return SessionReadState {
                read_through: source.read_through.clone(),
                ..SessionReadState::default()
            };
        }
        let owned;
        let branch = if let Some(cold) = self.cold_history(id) {
            Some(cold.messages.as_slice())
        } else {
            owned = conversation.canonical_branch_messages();
            owned.as_deref()
        };
        let latest = branch.and_then(|entries| {
            entries
                .last()
                .filter(|entry_id| octarium_api::is_valid_entry_id(entry_id))
                .map(|entry_id| MessageKey {
                    session: source.session.clone(),
                    source_epoch: source.source_epoch,
                    native_session: source.native_session.clone(),
                    entry_id: entry_id.clone(),
                })
        });
        let read_through = source.read_through.clone();
        let unread = match (&branch, &read_through) {
            (None, _) => UnreadCount::Unknown,
            (Some(entries), None) => count(entries.len()),
            (Some(entries), Some(cursor)) => {
                let same_scope = cursor.session == source.session
                    && cursor.source_epoch == source.source_epoch
                    && cursor.native_session == source.native_session;
                match entries
                    .iter()
                    .position(|entry_id| same_scope && entry_id == &cursor.entry_id)
                {
                    Some(index) => count(entries.len() - index - 1),
                    None => UnreadCount::Unknown,
                }
            }
        };
        SessionReadState {
            read_through,
            unread,
            latest,
        }
    }

    /// Persists one read position after proving its exact confirmed source and
    /// canonical branch location. Cache and publication move only after the
    /// durable compare-and-set succeeds.
    pub(in crate::backend) fn mark_read(
        &mut self,
        service: ServiceId,
        through: MessageKey,
    ) -> Result<CommandResult, BackendError> {
        service.validate_service(&self.inner.identity.service)?;
        self.validate_session(&through.session)?;
        if through.entry_id.is_empty() {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "read target entry id is empty",
            ));
        }
        let index = self.state.services.registry.session_read_registry()?;
        let source = index
            .sessions
            .get(&through.session.session)
            .cloned()
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Rejected,
                    "session has no confirmed durable read source",
                )
            })?;
        if source.session != through.session
            || source.source_epoch != through.source_epoch
            || source.native_session != through.native_session
        {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "read target does not match the confirmed session source",
            ));
        }
        if !self.resident_read_source_matches(&through.session.session, &source) {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "resident conversation does not match the admitted read source",
            ));
        }
        let owned;
        let branch = if let Some(cold) = self.cold_history(&through.session.session) {
            // A durable CAS must not advance using evidence from a replaced
            // or appended source. No body is read here.
            cold.pin.validate()?;
            Some(cold.messages.as_slice())
        } else {
            let resource = self
                .state
                .sessions
                .get(&through.session.session)
                .ok_or_else(|| BackendError::new(ErrorCode::NotOpen, "session is not open"))?;
            let conversation: ConversationSnapshot = resource.conversation().into();
            owned = conversation.canonical_branch_messages();
            owned.as_deref()
        };
        let Some(branch) = branch else {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "session history does not prove the canonical branch",
            ));
        };
        let Some(target) = branch
            .iter()
            .position(|entry_id| entry_id == &through.entry_id)
        else {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "read target is not a canonical branch message",
            ));
        };
        let at_latest = target + 1 == branch.len();
        if let Some(old) = &source.read_through {
            let same_scope = old.session == source.session
                && old.source_epoch == source.source_epoch
                && old.native_session == source.native_session;
            if !same_scope {
                return Err(BackendError::new(
                    ErrorCode::Conflict,
                    "persisted read target belongs to another session source",
                ));
            }
            let Some(old_index) = branch.iter().position(|entry_id| entry_id == &old.entry_id)
            else {
                return Err(BackendError::new(
                    ErrorCode::Conflict,
                    "persisted read target is not on the current branch",
                ));
            };
            if target < old_index {
                return Err(BackendError::new(
                    ErrorCode::Conflict,
                    "read target precedes the persisted read target",
                ));
            }
        }
        let expected = source.read_through.as_ref();
        let session = through.session.session.clone();
        let result = self
            .state
            .services
            .registry
            .compare_and_set_session_read_cursor(&session, expected, through.clone())?;
        if let CommandResult::Applied { .. } = &result {
            let mut committed = source;
            committed.read_through = Some(through);
            self.state
                .services
                .reading
                .registry
                .sessions
                .insert(session.clone(), committed);
            if at_latest
                && let Some(resource) = self.state.sessions.get_mut(&session)
            {
                resource.clear_unread_activity();
            }
        }
        self.publish_session(&session)?;
        Ok(result)
    }
}

fn count(len: usize) -> UnreadCount {
    match u32::try_from(len) {
        Ok(value) => UnreadCount::Count(value),
        Err(_) => UnreadCount::AtLeast(u32::MAX),
    }
}
