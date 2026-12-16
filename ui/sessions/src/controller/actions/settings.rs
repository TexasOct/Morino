//! Retains exact advertised settings actions and their original request handles.
use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, ServiceId,
    commands::{SettingsChange, SettingsIntent},
    snapshots::{SessionSnapshot, SettingAction, SettingChoice, SettingConnection, SettingControl},
};
use octarium_domain::workspace::ProjectId;

use super::picker::AgentTarget;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSlot {
    Agent,
    Model,
    Thinking,
    Options,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsInput {
    Choice {
        slot: SettingsSlot,
        choice: SettingChoice,
    },
    Connect(SettingConnection),
}
impl SettingsInput {
    pub(crate) fn switches_agent(&self) -> bool {
        matches!(
            self.action(),
            SettingAction::Settings(SettingsIntent::SwitchDraftAgent { .. })
        )
    }

    fn action(&self) -> &SettingAction {
        match self {
            Self::Choice { choice, .. } => &choice.action,
            Self::Connect(connection) => &connection.action,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsSubmission {
    pub target: AgentTarget,
    pub input: SettingsInput,
    pub submission: u64,
}
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SettingsView {
    pub target: Option<AgentTarget>,
    pub agent: Option<SettingControl>,
    pub model: Option<SettingControl>,
    pub thinking: Option<SettingControl>,
    pub options: Option<SettingControl>,
    pub connect: Option<SettingConnection>,
    pub enabled: bool,
    pub agent_switch_pending: bool,
    pub status: String,
}
impl SettingsView {
    pub fn control(&self, slot: SettingsSlot) -> Option<&SettingControl> {
        match slot {
            SettingsSlot::Agent => self.agent.as_ref(),
            SettingsSlot::Model => self.model.as_ref(),
            SettingsSlot::Thinking => self.thinking.as_ref(),
            SettingsSlot::Options => self.options.as_ref(),
        }
    }
    pub fn advertised(&self, input: &SettingsInput) -> bool {
        let Some(target) = self.target.as_ref().filter(|_| self.enabled) else {
            return false;
        };
        match input {
            SettingsInput::Choice { slot, choice } => {
                legal(*slot, &choice.action, target)
                    && self.control(*slot).is_some_and(|control| {
                        control.enabled
                            && !control.loading
                            && control
                                .choices
                                .iter()
                                .any(|current| current == choice && current.enabled)
                    })
            }
            SettingsInput::Connect(connection) => {
                connection.enabled
                    && !connection.loading
                    && self.connect.as_ref() == Some(connection)
                    && match &connection.action {
                        SettingAction::EnsureRuntime { session } => session == &target.session,
                        SettingAction::Settings(SettingsIntent::Retry) => true,
                        _ => false,
                    }
            }
        }
    }
}
fn legal(slot: SettingsSlot, action: &SettingAction, target: &AgentTarget) -> bool {
    match action {
        SettingAction::Settings(SettingsIntent::SwitchDraftAgent { incarnation, .. }) => {
            slot == SettingsSlot::Agent
                && target.incarnation == *incarnation
                && target.generation.is_none()
        }
        SettingAction::Settings(SettingsIntent::Model(_)) => slot == SettingsSlot::Model,
        SettingAction::Settings(SettingsIntent::Thinking(_)) => slot == SettingsSlot::Thinking,
        SettingAction::Settings(SettingsIntent::Option(_)) => slot == SettingsSlot::Options,
        SettingAction::Settings(SettingsIntent::Fenced { change, .. }) => matches!(
            (slot, change),
            (SettingsSlot::Model, SettingsChange::Model(_))
                | (SettingsSlot::Thinking, SettingsChange::Thinking(_))
                | (SettingsSlot::Options, SettingsChange::Option(_))
        ),
        SettingAction::EnsureRuntime { session } => session == &target.session,
        _ => false,
    }
}
struct Original {
    intent: SettingsSubmission,
    handle: RequestHandle<CommandResult>,
    terminal: bool,
    applied: bool,
    refused: bool,
    switch_epoch: Option<u64>,
    switch_refused: bool,
    status: String,
}
#[derive(Default)]
pub(super) struct SessionSettings {
    originals: Vec<Original>,
}
impl SessionSettings {
    pub fn view(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        connection: u64,
        project: Option<&ProjectId>,
    ) -> SettingsView {
        self.project(snapshot, service, connection, project, None)
            .expect("settings projection without a cached view always builds a view")
    }

    /// Return a replacement only when the current facts differ from the row's
    /// cached view. Check borrowed values before cloning controls and status.
    pub(super) fn project(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        connection: u64,
        project: Option<&ProjectId>,
        cached: Option<&SettingsView>,
    ) -> Option<SettingsView> {
        let target = service.zip(project).and_then(|(service, project)| {
            AgentTarget::capture(service, snapshot, connection, project)
        });
        let same_target =
            |left: Option<&AgentTarget>, right: Option<&AgentTarget>| match (left, right) {
                (Some(left), Some(right)) => left.same_authority(right),
                (None, None) => true,
                _ => false,
            };
        let original = self.originals.iter().rev().find(|original| {
            target.as_ref().is_some_and(|target| {
                let source = &original.intent.target;
                source.session == target.session
                    && source.service == target.service
                    && source.incarnation == target.incarnation
                    && source.connection == target.connection
            })
        });
        // A completion may arrive before the snapshot carrying the new owner.
        let agent_switch_pending = original.is_some_and(|original| {
            if !original.intent.input.switches_agent() || original.switch_refused {
                return false;
            }
            original.switch_epoch.is_none_or(|epoch| {
                snapshot.settings.controls.agent.as_ref().is_some_and(|control| {
                    !control.choices.iter().any(|choice| matches!(
                        choice.action,
                        SettingAction::Settings(SettingsIntent::SwitchDraftAgent { membership_epoch, .. })
                            if membership_epoch >= epoch
                    ))
                })
            })
        });
        let enabled = target.is_some()
            && !snapshot.transition_prepared
            && !agent_switch_pending
            && original.is_none_or(|original| {
                original.applied || original.refused || original.switch_refused
            });
        let status = original.map_or("", |original| original.status.as_str());
        let controls = &snapshot.settings.controls;
        if let Some(cached) = cached
            && same_target(cached.target.as_ref(), target.as_ref())
            && cached.enabled == enabled
            && cached.agent_switch_pending == agent_switch_pending
            && cached.status == status
            && cached.agent == controls.agent
            && cached.model == controls.model
            && cached.thinking == controls.thinking
            && cached.options == controls.options
            && cached.connect == controls.connect
        {
            return None;
        }
        Some(SettingsView {
            enabled,
            agent_switch_pending,
            target,
            agent: controls.agent.clone(),
            model: controls.model.clone(),
            thinking: controls.thinking.clone(),
            options: controls.options.clone(),
            connect: controls.connect.clone(),
            status: status.to_owned(),
        })
    }
    pub fn submit(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        connection: u64,
        project: &ProjectId,
        intent: SettingsSubmission,
    ) -> Result<(), String> {
        let view = self.view(
            snapshot,
            Some(&backend.identity()),
            connection,
            Some(project),
        );
        self.originals.retain(|original| {
            original.intent.target.session != snapshot.key
                || !(original.applied || original.refused || original.switch_refused)
                || view.agent_switch_pending
        });
        if self.originals.len() >= 64
            || view
                .target
                .as_ref()
                .is_none_or(|target| !target.same_authority(&intent.target))
            || !view.advertised(&intent.input)
        {
            return Err("Settings not submitted: source or advertised authority changed, or an original request still owns the outcome.".into());
        }
        let command = match intent.input.action() {
            SettingAction::Settings(settings) => Command::Settings {
                session: intent.target.session.clone(),
                intent: settings.clone(),
            },
            SettingAction::EnsureRuntime { session } => Command::EnsureSessionRuntime {
                session: session.clone(),
            },
            _ => return Err("Unsupported settings action".into()),
        };
        // Immediate Busy is pre-admission. Once admitted, the original is never replayed.
        let handle = backend
            .command(command)
            .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))?;
        self.originals.push(Original {
            intent,
            handle,
            terminal: false,
            applied: false,
            refused: false,
            switch_epoch: None,
            switch_refused: false,
            // The advertised rows already carry the pending state; the composer
            // does not narrate its own request in a status line.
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
                        "Could not read settings result: {} No replay.",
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
            let correlated =
                request.service == original.intent.target.service && request.sequence != 0;
            let runtime_attached = correlated
                && matches!(
                    original.intent.input.action(),
                    SettingAction::EnsureRuntime { .. }
                )
                && matches!(&result, Ok(CommandResult::RuntimeAttached { lease })
                    if lease.session == original.intent.target.session
                        && lease.service == original.intent.target.service
                        && lease.generation != 0);
            original.applied = runtime_attached
                || (correlated
                    && matches!(original.intent.input.action(), SettingAction::Settings(_))
                    && matches!(&result, Ok(CommandResult::Applied { .. })));
            if correlated
                && let Err(error) = &result
                && matches!(
                    error.code,
                    ErrorCode::Rejected
                        | ErrorCode::Unsupported
                        | ErrorCode::Conflict
                        | ErrorCode::NotOpen
                        | ErrorCode::Busy
                        | ErrorCode::Starting
                        | ErrorCode::ReadFailed
                )
            {
                original.refused = true;
            }
            if correlated && original.intent.input.switches_agent() {
                match &result {
                    Ok(CommandResult::Applied { revision }) => {
                        original.switch_epoch = Some(*revision)
                    }
                    Err(error)
                        if matches!(
                            error.code,
                            ErrorCode::Rejected
                                | ErrorCode::Unsupported
                                | ErrorCode::Conflict
                                | ErrorCode::NotOpen
                        ) =>
                    {
                        original.switch_refused = true
                    }
                    _ => {}
                }
            }
            original.status = match result {
                // A successful application is not narrated: the observed values are
                // the receipt, and the composer never repeats a request it settled.
                Ok(CommandResult::Applied { .. })
                    if correlated
                        && matches!(original.intent.input.action(), SettingAction::Settings(_)) =>
                {
                    String::new()
                }
                Ok(CommandResult::RuntimeAttached { .. }) if runtime_attached => String::new(),
                Err(error) if correlated => {
                    crate::controller::error_copy::user_facing_error_summary(&error)
                }
                _ => "Could not confirm whether settings changed. Refresh before retrying.".into(),
            };
        }
        changed
    }
    pub fn is_settled(&self) -> bool {
        self.originals.iter().all(|original| original.terminal)
    }
}
