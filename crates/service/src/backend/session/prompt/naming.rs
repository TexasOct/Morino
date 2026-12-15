//! Process-local native acceptance custody. No restart-durable ACK journal.
use octarium_agent_protocol::{
    AgentResponse, AgentRuntimeHost as RuntimeAdapter, ResponsePayload, SessionOperation,
};
use octarium_api::{
    BackendError, ErrorCode,
    identity::{RuntimeLease, SessionKey},
};
use octarium_store::persistence::{
    AcceptedWorkspaceUserText, WorkspaceAutoNameOutcome, WorkspaceUserTextCandidate,
    workspace_user_text_candidate,
};

use crate::REQUEST_CAPACITY;
use crate::backend::LocalBackendWorker;
use crate::sessions::resource::RetainedOwner;

pub(in crate::backend) struct PromptNamingCandidate {
    accepted: AcceptedWorkspaceUserText,
    owner: RetainedOwner,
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
            PromptNamingRun::Startup => self.accepted.session == lease.session,
            PromptNamingRun::AutomaticRetirement(_) => false,
            PromptNamingRun::RetiredStartup(retired) => {
                retired.service == lease.service
                    && retired.session == lease.session
                    && retired.generation != lease.generation
            }
        }
    }
}

pub(in crate::backend) struct NativePromptNaming {
    candidate: PromptNamingCandidate,
    lease: RuntimeLease,
    receipt: String,
    // Persistence uncertainty keeps this exact first evidence and blocks later
    // candidates. Never retry a prompt or infer success from a live title.
    blocked: bool,
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(super) fn capture_prompt_naming(
        &mut self,
        key: &SessionKey,
        text: &str,
    ) -> Result<Option<PromptNamingCandidate>, BackendError> {
        self.clean_prompt_naming();
        let native = self
            .state
            .services
            .runtime
            .session_profile(&key.session)
            .is_some_and(|p| p.prompt_acceptance_is_authoritative());
        if !native {
            return Ok(None);
        } // ACP Prompt responses are synthetic.
        let naming = self
            .state
            .services
            .registry
            .workspace_naming(&key.workspace.workspace)?;
        if naming.auto_name_settled
            || naming.provenance != octarium_domain::workspace::WorkspaceNameProvenance::Placeholder
        {
            return Ok(None);
        }
        if self
            .state
            .sessions
            .native_prompt_naming
            .iter()
            .any(|p| p.blocked && p.candidate.accepted.workspace == key.workspace)
        {
            return Ok(None);
        }
        let WorkspaceUserTextCandidate::Name(text) = workspace_user_text_candidate(text) else {
            return Ok(None);
        };
        let reserved = self
            .state
            .sessions
            .prompts
            .values()
            .filter(|slot| slot.naming.is_some())
            .count();
        let replacing = usize::from(
            self.state
                .sessions
                .prompts
                .get(&key.session)
                .is_some_and(|slot| slot.naming.is_some()),
        );
        if self.state.sessions.native_prompt_naming.len() + reserved - replacing >= REQUEST_CAPACITY
        {
            return Err(BackendError::new(
                ErrorCode::QueueFull,
                "native prompt naming custody is full",
            ));
        }
        let authority = self.state.services.registry.capture_current_authority()?;
        let Some(epoch) = authority.session_epochs.get(&key.session).copied() else {
            return Ok(None);
        };
        let Some(resource) = self.state.sessions.get(&key.session) else {
            return Ok(None);
        };
        Ok(Some(PromptNamingCandidate {
            accepted: AcceptedWorkspaceUserText {
                workspace: key.workspace.clone(),
                session: key.clone(),
                membership_epoch: epoch,
                text,
            },
            owner: resource.retained_owner(),
            run: match self.state.services.runtime.lease(&key.session) {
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
            },
        }))
    }

    pub(super) fn retain_prompt_naming(
        &mut self,
        candidate: Option<PromptNamingCandidate>,
        lease: &RuntimeLease,
        receipt: String,
    ) {
        if let Some(candidate) = candidate
            && candidate.accepts_delivery(lease)
            && self.validate_lease(lease).is_ok()
            && self
                .state
                .sessions
                .get(&lease.session.session)
                .is_some_and(|resource| candidate.owner.same_owner(&resource.retained_owner()))
        {
            self.state
                .sessions
                .native_prompt_naming
                .push(NativePromptNaming {
                    candidate,
                    lease: lease.clone(),
                    receipt,
                    blocked: false,
                });
        }
    }

    pub(in crate::backend) fn clean_prompt_naming(&mut self) {
        if self.state.sessions.native_prompt_naming.is_empty() {
            return;
        }
        // Only a persistence blocker needs registry inventory. Cleanup runs on
        // the service pump: contention or read failure must retain its original
        // evidence, never block unrelated admission or infer workspace removal.
        let snapshot = if self
            .state
            .sessions
            .native_prompt_naming
            .iter()
            .any(|p| p.blocked)
        {
            match self.state.services.registry.try_snapshot() {
                Ok(crate::workspaces::RegistryAccess::Ready(snapshot)) => Some(snapshot),
                Ok(crate::workspaces::RegistryAccess::WouldBlock) | Err(_) => None,
            }
        } else {
            None
        };
        let mut pending = std::mem::take(&mut self.state.sessions.native_prompt_naming);
        pending.retain(|p| {
            if p.blocked {
                snapshot.as_ref().is_none_or(|snapshot| {
                    snapshot
                        .workspaces
                        .iter()
                        .any(|w| w.id == p.candidate.accepted.workspace.workspace)
                })
            } else {
                self.validate_lease(&p.lease).is_ok()
                    && self
                        .state
                        .sessions
                        .get(&p.lease.session.session)
                        .is_some_and(|r| {
                            r.runtime_generation() == Some(p.lease.generation)
                                && p.candidate.owner.same_owner(&r.retained_owner())
                        })
            }
        });
        self.state.sessions.native_prompt_naming = pending;
    }

    /// Run before generic receipt consumption; wrong evidence cannot consume custody.
    pub(in crate::backend) fn observe_prompt_naming(
        &mut self,
        id: &crate::domain::SessionId,
        generation: u64,
        request: &str,
        response: &AgentResponse,
    ) -> bool {
        let Some(index) = self
            .state
            .sessions
            .native_prompt_naming
            .iter()
            .position(|p| !p.blocked && p.lease.session.session == *id && p.receipt == request)
        else {
            return true;
        };
        let pending = &self.state.sessions.native_prompt_naming[index];
        if pending.lease.generation != generation
            || response.command != Some(SessionOperation::Prompt)
            || self.validate_lease(&pending.lease).is_err()
            || self.state.sessions.get(id).is_none_or(|r| {
                r.runtime_generation() != Some(generation)
                    || !pending.candidate.owner.same_owner(&r.retained_owner())
            })
        {
            return false;
        }
        if response.success && !matches!(response.payload, ResponsePayload::Prompt { .. }) {
            return false;
        }
        let mut pending = self.state.sessions.native_prompt_naming.remove(index);
        if !response.success {
            return true;
        }
        if self.state.sessions.native_prompt_naming.iter().any(|p| {
            p.blocked && p.candidate.accepted.workspace == pending.candidate.accepted.workspace
        }) {
            return true;
        }
        match self
            .state
            .services
            .registry
            .apply_accepted_workspace_user_text(&pending.candidate.accepted)
        {
            Ok(WorkspaceAutoNameOutcome::Applied { .. }) => {
                if self.publish_registry().is_err() {
                    let _ = self.inner.hub.close();
                }
            }
            Ok(_) => {}
            Err(_) => {
                pending.blocked = true;
                self.state.sessions.native_prompt_naming.push(pending);
            }
        }
        true
    }
}
