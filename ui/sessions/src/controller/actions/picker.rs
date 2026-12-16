//! Session-owned advertisement and retained atomic creation observer. Navigation
//! revokes UI selection eligibility, never the original mutation or its receipt.
use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestId, RequestPoll,
    ServiceId, SessionKey,
    snapshots::{SessionSnapshot, SettingAction, SettingChoice, SettingControl},
};
use octarium_domain::workspace::ProjectId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTarget {
    pub service: ServiceId,
    pub session: SessionKey,
    pub incarnation: u64,
    pub generation: Option<u64>,
    pub revision: u64,
    pub connection: u64,
    pub project: ProjectId,
}
impl AgentTarget {
    /// Stable authority identity for settings. Transcript source revision is a
    /// historical freshness marker for agent switching, never a reason to
    /// invalidate an advertised session setting.
    pub fn same_authority(&self, other: &Self) -> bool {
        self.service == other.service
            && self.session == other.session
            && self.incarnation == other.incarnation
            && self.generation == other.generation
            && self.connection == other.connection
            && self.project == other.project
    }

    pub(super) fn capture(
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        connection: u64,
        project: &ProjectId,
    ) -> Option<Self> {
        let incarnation = snapshot.opening.as_ref()?.incarnation;
        if snapshot.transition_prepared
            || incarnation == 0
            || snapshot.generation == Some(0)
            || service.epoch == 0
            || service.validate_workspace(&snapshot.key.workspace).is_err()
        {
            return None;
        }
        Some(Self {
            service: service.clone(),
            session: snapshot.key.clone(),
            incarnation,
            generation: snapshot.generation,
            revision: snapshot.revision,
            connection,
            project: project.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentIntent {
    pub target: AgentTarget,
    pub choice: SettingChoice,
    pub submission: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedSession {
    pub intent: AgentIntent,
    pub request: RequestId,
    pub session: SessionKey,
}
#[derive(Clone, Default, PartialEq, Eq)]
pub struct AgentView {
    pub target: Option<AgentTarget>,
    pub control: Option<SettingControl>,
    pub enabled: bool,
    pub status: String,
}
struct Original {
    intent: AgentIntent,
    handle: RequestHandle<CommandResult>,
    terminal: bool,
    retryable: bool,
    status: String,
}
#[derive(Default)]
pub(super) struct AgentPicker {
    originals: Vec<Original>,
    created: Vec<CreatedSession>,
}
impl AgentPicker {
    pub fn view(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        connection: u64,
        project: Option<&ProjectId>,
    ) -> AgentView {
        let target = service.zip(project).and_then(|(service, project)| {
            AgentTarget::capture(service, snapshot, connection, project)
        });
        let original = self
            .originals
            .iter()
            .rev()
            .find(|original| original.intent.target.session == snapshot.key);
        AgentView {
            enabled: target.is_some()
                && !snapshot.transition_prepared
                && original.is_none_or(|original| original.retryable),
            target,
            control: snapshot.settings.controls.agent.clone(),
            status: original
                .map(|original| original.status.clone())
                .unwrap_or_default(),
        }
    }
    pub fn submit(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        connection: u64,
        project: &ProjectId,
        intent: AgentIntent,
    ) -> Result<(), String> {
        self.admit(
            snapshot,
            &backend.identity(),
            connection,
            project,
            intent,
            |command| backend.command(command),
        )
    }
    fn admit(
        &mut self,
        snapshot: &SessionSnapshot,
        service: &ServiceId,
        connection: u64,
        project: &ProjectId,
        intent: AgentIntent,
        command: impl FnOnce(
            Command,
        )
            -> Result<RequestHandle<CommandResult>, octarium_api::BackendError>,
    ) -> Result<(), String> {
        let view = self.view(snapshot, Some(service), connection, Some(project));
        if self.originals.len() >= 64
            || !view.enabled
            || view
                .target
                .as_ref()
                .is_none_or(|target| !target.same_authority(&intent.target))
            || !advertised(&view, &intent.choice)
        {
            return Err("New agent session was not submitted: the advertised choice or source authority changed, or an original request still owns creation.".into());
        }
        let SettingAction::NewAgentSession { agent, .. } = &intent.choice.action else {
            unreachable!("validated supported action")
        };
        let handle = command(Command::CreateSessionWithProjectAgent {
            workspace: snapshot.key.workspace.clone(),
            agent: agent.clone(),
        })
        .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))?;
        self.originals.push(Original {
            intent,
            handle,
            terminal: false,
            retryable: false,
            // The picker narrates nothing while it waits; the created session
            // opening is the only receipt the composer shows.
            status: String::new(),
        });
        Ok(())
    }
    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        for original in &mut self.originals {
            if original.terminal {
                continue;
            }
            let result = match original.handle.try_poll() {
                Ok(RequestPoll::Pending) => continue,
                Err(error) if error.code == ErrorCode::Busy => continue,
                Err(error) => {
                    let status = format!(
                        "{} No replay.",
                        crate::controller::error_copy::user_facing_error_summary(&error)
                    );
                    changed |= original.status != status;
                    original.status = status;
                    continue;
                }
                Ok(RequestPoll::Ready(result)) => result,
            };
            changed = true;
            original.terminal = true;
            let request = original.handle.id();
            let correlated = valid_request(request, &original.intent.target.service);
            match result {
                Ok(CommandResult::SessionCreated(session))
                    if correlated
                        && session.workspace == original.intent.target.session.workspace
                        && session != original.intent.target.session =>
                {
                    // The created session opens on screen; narrating the receipt
                    // only pushed another English sentence into the composer.
                    original.status = String::new();
                    self.created.push(CreatedSession {
                        intent: original.intent.clone(),
                        request: request.clone(),
                        session,
                    });
                }
                Err(error)
                    if correlated
                        && matches!(
                            error.code,
                            ErrorCode::Rejected
                                | ErrorCode::Unsupported
                                | ErrorCode::NotFound
                                | ErrorCode::StaleGeneration
                                | ErrorCode::Backpressure
                        ) =>
                {
                    original.retryable = true;
                    original.status = format!(
                        "{} Select a choice to retry.",
                        crate::controller::error_copy::user_facing_error_summary(&error)
                    );
                }
                _ => {
                    original.status =
                        "Original creation outcome is unknown or malformed. No replay.".into()
                }
            }
        }
        changed
    }
    pub fn take_created(&mut self) -> Vec<CreatedSession> {
        std::mem::take(&mut self.created)
    }
    pub fn is_settled(&self) -> bool {
        self.originals.iter().all(|original| original.terminal)
    }
}
fn valid_request(request: &RequestId, service: &ServiceId) -> bool {
    request.service == *service && request.sequence != 0
}

pub fn advertised(view: &AgentView, choice: &SettingChoice) -> bool {
    view.enabled
        && view.control.as_ref().is_some_and(|control| {
            control.enabled
                && !control.loading
                && control
                    .choices
                    .iter()
                    .any(|current| current == choice && current.enabled)
        })
        && matches!((&choice.action, &view.target), (SettingAction::NewAgentSession { project, .. }, Some(target)) if project == &target.project)
}
