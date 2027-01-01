//! Non-blocking process-local session naming custody.
//!
//! Prompt admission captures a candidate without failing or waiting on locks.
//! Delivery receipt dispatches an asynchronous HostAgent request (or immediate
//! `FirstUserText` fallback), and worker pumps settle completed replies via
//! non-blocking registry writes so naming never blocks or deadlocks operations.
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
};

use morino_agent_protocol::AgentRuntimeHost;
use morino_api::identity::{RuntimeLease, SessionKey};
use morino_domain::{
    SessionId,
    session::{SessionAutoName, SessionAutoNameProvenance},
};
use morino_sessions::resource::RetainedOwner;
use morino_store::persistence::{
    SessionAutoNameOutcome, WorkspaceUserTextCandidate, workspace_user_text_candidate,
};

use crate::{backend::LocalBackendWorker, workspaces::RegistryAccess};

const NAMING_INBOX_CAPACITY: usize = 256;
const MAX_NAMING_PROMPT_BYTES: usize = 2000;

/// Reply returned asynchronously by a [`SessionNamingService`].
pub struct SessionNamingReply {
    pub name: String,
    pub provenance: SessionAutoNameProvenance,
}

/// Request handed to a [`SessionNamingService`] after prompt delivery.
pub struct SessionNamingRequest {
    pub session: SessionKey,
    pub session_agent: Option<String>,
    pub workspace_root: PathBuf,
    pub prompt_text: String,
    pub fallback_name: String,
    pub cancel: Arc<AtomicBool>,
    pub respond: Box<dyn FnOnce(SessionNamingReply) + Send + 'static>,
}

/// Asynchronous, non-blocking backend-owned session naming provider.
pub trait SessionNamingService: Send + Sync {
    fn request(&self, request: SessionNamingRequest);
}

/// Optional observer notified when a session's authoritative title changes.
pub type SessionTitleObserver = Arc<dyn Fn(&SessionKey, &str) + Send + Sync>;

pub(in crate::backend) struct CompletedSessionNaming {
    session: SessionId,
    job_id: u64,
    reply: SessionNamingReply,
}

pub(in crate::backend) type NamingSender = SyncSender<CompletedSessionNaming>;
pub(in crate::backend) type NamingInbox = Receiver<CompletedSessionNaming>;

pub(in crate::backend) fn channel() -> (NamingSender, NamingInbox) {
    mpsc::sync_channel(NAMING_INBOX_CAPACITY)
}

pub(in crate::backend) struct PromptNamingCandidate {
    key: SessionKey,
    membership_epoch: u64,
    owner: RetainedOwner,
    workspace_root: PathBuf,
    prompt_text: String,
    fallback_name: String,
    run: PromptNamingRun,
}

// A still-attached lease is not the continuation lease when admission captures
// an automatic stop. Only that exact stop's successful, detached handoff may
// authorize the pending prompt's guarded startup to bind its delivered lease.
enum PromptNamingRun {
    Bound(RuntimeLease),
    Startup,
    AutomaticRetirement(RuntimeLease),
    RetiredStartup(RuntimeLease),
}

impl PromptNamingCandidate {
    pub(super) fn complete_automatic_retirement(&mut self, generation: u64) {
        if let PromptNamingRun::AutomaticRetirement(lease) = &self.run
            && lease.generation == generation
        {
            self.run = PromptNamingRun::RetiredStartup(lease.clone());
        }
    }

    fn accepts_delivery(&self, lease: &RuntimeLease) -> bool {
        match &self.run {
            PromptNamingRun::Bound(admitted) => admitted == lease,
            PromptNamingRun::Startup => self.key == lease.session,
            PromptNamingRun::AutomaticRetirement(_) => false,
            PromptNamingRun::RetiredStartup(retired) => {
                retired.service == lease.service
                    && retired.session == lease.session
                    && retired.generation != lease.generation
            }
        }
    }
}

pub(in crate::backend) struct PendingSessionNaming {
    job_id: u64,
    key: SessionKey,
    membership_epoch: u64,
    owner: RetainedOwner,
    generation: u64,
    opening_incarnation: Option<u64>,
    cancel: Arc<AtomicBool>,
    ready_reply: Option<SessionNamingReply>,
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    /// Capture the first eligible user prompt text without blocking or failing
    /// prompt admission. Works uniformly for native and ACP agents.
    pub(super) fn capture_prompt_naming(
        &mut self,
        key: &SessionKey,
        text: &str,
    ) -> Option<PromptNamingCandidate> {
        self.clean_session_naming();
        if self
            .state
            .sessions
            .session_naming
            .contains_key(&key.session)
        {
            return None;
        }
        let resource = self.state.sessions.get(&key.session)?;
        if resource.has_user_title() || resource.auto_name().is_some() {
            return None;
        }
        let WorkspaceUserTextCandidate::Name(fallback_name) = workspace_user_text_candidate(text)
        else {
            return None;
        };
        let membership_epoch = self
            .state
            .services
            .registry
            .committed_session_epoch(&key.session)
            .ok()
            .flatten()?;
        if membership_epoch == 0 {
            return None;
        }
        let run = match self.state.services.runtime.lease(&key.session) {
            Some(lease)
                if self
                    .state
                    .services
                    .runtime
                    .pending_automatic_retirement(&key.session)
                    == Some(lease.generation) =>
            {
                PromptNamingRun::AutomaticRetirement(lease)
            }
            Some(lease) => PromptNamingRun::Bound(lease),
            None => PromptNamingRun::Startup,
        };
        Some(PromptNamingCandidate {
            key: key.clone(),
            membership_epoch,
            owner: resource.retained_owner(),
            workspace_root: resource.summary().workspace_root.clone(),
            prompt_text: truncate_utf8_bytes(text.trim(), MAX_NAMING_PROMPT_BYTES),
            fallback_name,
            run,
        })
    }

    /// Hand a delivered prompt's naming candidate to the configured async
    /// naming service, or queue immediate `FirstUserText` fallback.
    pub(super) fn retain_prompt_naming(
        &mut self,
        candidate: Option<PromptNamingCandidate>,
        lease: &RuntimeLease,
    ) {
        let Some(candidate) = candidate else {
            return;
        };
        if !candidate.accepts_delivery(lease) || self.validate_lease(lease).is_err() {
            return;
        }
        let session_id = &lease.session.session;
        if self.state.sessions.session_naming.contains_key(session_id) {
            return;
        }
        let opening_incarnation = self
            .state
            .sessions
            .opening
            .open_epochs
            .get(session_id)
            .copied();
        let Some(resource) = self.state.sessions.get(session_id) else {
            return;
        };
        if !candidate.owner.same_owner(&resource.retained_owner())
            || resource.has_user_title()
            || resource.auto_name().is_some()
        {
            return;
        }
        let job_id = self.state.sessions.next_naming_job;
        self.state.sessions.next_naming_job = self.state.sessions.next_naming_job.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let naming_service = self.state.services.naming_service.clone();
        let ready_reply = naming_service.is_none().then(|| SessionNamingReply {
            name: candidate.fallback_name.clone(),
            provenance: SessionAutoNameProvenance::FirstUserText,
        });
        self.state.sessions.session_naming.insert(
            session_id.clone(),
            PendingSessionNaming {
                job_id,
                key: lease.session.clone(),
                membership_epoch: candidate.membership_epoch,
                owner: candidate.owner,
                generation: lease.generation,
                opening_incarnation,
                cancel: Arc::clone(&cancel),
                ready_reply,
            },
        );
        if let Some(service) = naming_service {
            let session_agent = self
                .state
                .services
                .registry
                .committed_session_agent(session_id)
                .ok()
                .flatten()
                .or_else(|| {
                    self.state
                        .services
                        .runtime
                        .session_profile(session_id)
                        .map(|profile| profile.identity().key.as_str().to_owned())
                });
            let tx = self.naming_tx.clone();
            let wake = self.worker_wake.clone();
            let reply_session = session_id.clone();
            service.request(SessionNamingRequest {
                session: lease.session.clone(),
                session_agent,
                workspace_root: candidate.workspace_root,
                prompt_text: candidate.prompt_text,
                fallback_name: candidate.fallback_name,
                cancel,
                respond: Box::new(move |reply| {
                    let _ = tx.try_send(CompletedSessionNaming {
                        session: reply_session,
                        job_id,
                        reply,
                    });
                    if let Some(wake) = wake {
                        wake();
                    }
                }),
            });
        }
    }

    pub(in crate::backend) fn has_ready_session_naming(&self) -> bool {
        self.state
            .sessions
            .session_naming
            .values()
            .any(|pending| pending.ready_reply.is_some())
    }

    pub(in crate::backend) fn cancel_session_naming(&mut self, id: &SessionId) {
        if let Some(pending) = self.state.sessions.session_naming.remove(id) {
            pending.cancel.store(true, Ordering::Release);
        }
    }

    pub(in crate::backend) fn cancel_all_session_naming(&mut self) {
        for (_, pending) in self.state.sessions.session_naming.drain() {
            pending.cancel.store(true, Ordering::Release);
        }
    }

    /// Pure in-memory fence check; cancelled/stale entries are dropped and
    /// signalled in O(1) without waiting on any background task or lock.
    pub(in crate::backend) fn clean_session_naming(&mut self) {
        if self.state.sessions.session_naming.is_empty() {
            return;
        }
        let sessions = &self.state.sessions.sessions;
        let open_epochs = &self.state.sessions.opening.open_epochs;
        let runtime = &self.state.services.runtime;
        self.state.sessions.session_naming.retain(|id, pending| {
            let valid = sessions.get(id).is_some_and(|resource| {
                pending.owner.same_owner(&resource.retained_owner())
                    && runtime.generation(id) == Some(pending.generation)
                    && open_epochs.get(id).copied() == pending.opening_incarnation
                    && !resource.has_user_title()
                    && resource.auto_name().is_none()
            });
            if !valid {
                pending.cancel.store(true, Ordering::Release);
            }
            valid
        });
    }

    /// Drain completed async replies and settle them using non-blocking store
    /// writes. Lock contention defers settlement to a later pump tick.
    pub(in crate::backend) fn drain_session_naming(&mut self) {
        while let Ok(completed) = self.naming_rx.try_recv() {
            if let Some(pending) = self
                .state
                .sessions
                .session_naming
                .get_mut(&completed.session)
                && pending.job_id == completed.job_id
                && !pending.cancel.load(Ordering::Acquire)
                && pending.ready_reply.is_none()
            {
                pending.ready_reply = Some(completed.reply);
            }
        }
        self.clean_session_naming();
        let ready_ids: Vec<SessionId> = self
            .state
            .sessions
            .session_naming
            .iter()
            .filter_map(|(id, pending)| pending.ready_reply.is_some().then(|| id.clone()))
            .collect();
        for id in ready_ids {
            let Some((key, epoch, name, provenance)) =
                self.state.sessions.session_naming.get(&id).and_then(|p| {
                    p.ready_reply.as_ref().map(|reply| {
                        (
                            p.key.clone(),
                            p.membership_epoch,
                            reply.name.clone(),
                            reply.provenance,
                        )
                    })
                })
            else {
                continue;
            };
            match self
                .state
                .services
                .registry
                .try_settle_session_auto_name(&key, epoch, name, provenance)
            {
                Ok(RegistryAccess::WouldBlock) => {}
                Ok(RegistryAccess::Ready(SessionAutoNameOutcome::Applied {
                    session_name,
                    workspace_inherited,
                })) => {
                    self.state.sessions.session_naming.remove(&id);
                    let mut summary = None;
                    if let Some(resource) = self.state.sessions.sessions.get_mut(&id) {
                        resource.set_auto_name(Some(SessionAutoName {
                            name: session_name.clone(),
                            provenance,
                        }));
                        summary = Some(resource.summary().clone());
                    }
                    if let Some(summary) = summary
                        && let Some(existing) = self.state.services.catalog.sessions.get_mut(&id)
                    {
                        *existing = summary;
                    }
                    if self.publish_session(&id).is_err() {
                        let _ = self.inner.hub.close();
                    }
                    if let Some(observer) = &self.state.services.session_title_observer {
                        observer(&key, &session_name);
                    }
                    if workspace_inherited && self.publish_registry().is_err() {
                        let _ = self.inner.hub.close();
                    }
                }
                Ok(RegistryAccess::Ready(
                    SessionAutoNameOutcome::SkippedStaleMembership
                    | SessionAutoNameOutcome::SkippedUserTitle
                    | SessionAutoNameOutcome::SkippedAlreadySettled
                    | SessionAutoNameOutcome::InvalidName,
                ))
                | Err(_) => {
                    self.state.sessions.session_naming.remove(&id);
                }
            }
        }
    }
}
