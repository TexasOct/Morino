//! The agent can change only before a newly created session acquires runtime work.
use octarium_api::{
    BackendError, ErrorCode, SessionKey,
    commands::{CommandResult, SettingsIntent},
    snapshots::{SettingAction, SettingChoice, SettingControl, SettingsSnapshot},
};
use octarium_domain::SessionId;

use crate::backend::LocalBackendWorker;
use crate::sessions::SettingsFailureKind;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn lock_draft_agent(&mut self, key: &SessionKey) {
        if let Some(opening) = self.state.sessions.opening.sessions.get_mut(&key.session)
            && std::mem::take(&mut opening.draft_agent_editable)
        {
            // This must be visible even if startup is waiting for offline reads.
            let _ = self.publish_session(&key.session);
        }
    }

    fn draft_agent_fence(&self, id: &SessionId) -> Option<(u64, u64)> {
        let opening = self.state.sessions.opening.sessions.get(id)?;
        if !opening.draft_agent_editable
            || self.state.services.runtime.is_starting(id)
            || self.state.services.runtime.generation(id).is_some()
        {
            return None;
        }
        let epoch = self
            .state
            .services
            .reading
            .residents
            .get(id)?
            .membership_epoch?;
        Some((opening.incarnation, epoch))
    }

    pub(in crate::backend) fn draft_agent_control(
        &self,
        key: &SessionKey,
        settings: &SettingsSnapshot,
    ) -> Option<SettingControl> {
        let (incarnation, membership_epoch) = self.draft_agent_fence(&key.session)?;
        let current = settings.agent.as_ref()?;
        let value = settings
            .agents
            .iter()
            .find(|agent| &agent.key == current)
            .map_or_else(|| current.clone(), |agent| agent.name.clone());
        let choices = settings
            .agents
            .iter()
            .map(|agent| {
                let mut choice = SettingChoice::new(
                    format!("session-agent-option-{}", agent.key),
                    &agent.name,
                    SettingAction::Settings(SettingsIntent::SwitchDraftAgent {
                        incarnation,
                        membership_epoch,
                        agent: agent.key.clone(),
                    }),
                );
                choice.selected = &agent.key == current;
                choice.enabled = agent.available && !choice.selected;
                choice.description.clone_from(&agent.unavailable_reason);
                choice
            })
            .collect();
        Some(SettingControl::new(
            value,
            !self.prompt_prepared(key),
            choices,
        ))
    }

    pub(super) fn switch_draft_agent(
        &mut self,
        key: &SessionKey,
        incarnation: u64,
        membership_epoch: u64,
        agent: &str,
    ) -> Result<CommandResult, BackendError> {
        self.ensure_opening_workspace(&key.workspace)?;
        if self.prompt_prepared(key)
            || self.draft_agent_fence(&key.session) != Some((incarnation, membership_epoch))
        {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "Agent selection changed or the session already started",
            ));
        }
        let directory = self
            .state
            .services
            .runtime
            .agent_directory()
            .ok_or_else(|| {
                BackendError::new(ErrorCode::Unsupported, "Agent selection is unavailable")
            })?;
        if !directory
            .descriptors()
            .iter()
            .any(|option| option.key == agent && option.available)
        {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "Agent is unavailable",
            ));
        }
        if directory.key(&key.session)?.as_str() == agent {
            return Ok(CommandResult::Applied {
                revision: membership_epoch,
            });
        }
        let revision = self.state.services.registry.switch_draft_session_agent(
            &key.workspace.workspace,
            &key.session,
            membership_epoch,
            agent,
        )?;
        // The same pristine resource remains resident; only its routing changed.
        self.state
            .services
            .reading
            .residents
            .get_mut(&key.session)
            .expect("validated resident")
            .membership_epoch = Some(revision);
        let resource = self
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .expect("validated resident");
        resource.settings = Default::default();
        if let Err(error) = self.start_opening_catalog(key) {
            // The owner change has committed. Report the catalog failure on the
            // new agent instead of treating the switch as a refused operation.
            let resource = self
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .expect("validated resident");
            resource.settings.catalog_error = Some(error.detail.clone());
            resource
                .settings
                .fail(SettingsFailureKind::Read, error.detail);
            self.publish_session(&key.session)?;
        }
        self.publish_registry()?;
        Ok(CommandResult::Applied { revision })
    }
}
