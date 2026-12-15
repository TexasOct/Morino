//! Lossless composer presentation; action payloads use the command vocabulary.
use octarium_api::snapshots::{
    SettingAction, SettingChoice, SettingConnection, SettingControl, SettingsControls,
};

use crate::{
    error::WireBackendError,
    ids::{WirePath, WireSessionKey},
    session::WireSettingsIntent,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSettingsControls {
    pub agent: Option<WireSettingControl>,
    pub model: Option<WireSettingControl>,
    pub thinking: Option<WireSettingControl>,
    pub options: Option<WireSettingControl>,
    pub connect: Option<WireSettingConnection>,
    pub refresh: Option<WireSettingsIntent>,
    pub retry: Option<WireSettingConnection>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSettingConnection {
    pub action: WireSettingAction,
    pub enabled: bool,
    pub loading: bool,
    pub error: Option<String>,
}
impl TryFrom<&SettingConnection> for WireSettingConnection {
    type Error = WireBackendError;
    fn try_from(value: &SettingConnection) -> Result<Self, Self::Error> {
        Ok(Self {
            action: (&value.action).try_into()?,
            enabled: value.enabled,
            loading: value.loading,
            error: value.error.clone(),
        })
    }
}
impl WireSettingConnection {
    pub fn to_api(&self) -> Result<SettingConnection, WireBackendError> {
        Ok(SettingConnection::new(
            self.action.to_api()?,
            self.enabled,
            self.loading,
            self.error.clone(),
        ))
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSettingControl {
    pub value: String,
    pub description: Option<String>,
    pub enabled: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub choices: Vec<WireSettingChoice>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSettingChoice {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub tooltip: Option<String>,
    pub aria_label: Option<String>,
    pub group: Option<String>,
    pub selected: bool,
    pub enabled: bool,
    pub action: WireSettingAction,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireSettingAction {
    Settings { intent: WireSettingsIntent },
    EnsureRuntime { session: WireSessionKey },
    NewAgentSession { project: WirePath, agent: String },
}
impl TryFrom<&SettingAction> for WireSettingAction {
    type Error = WireBackendError;
    fn try_from(value: &SettingAction) -> Result<Self, Self::Error> {
        Ok(match value {
            SettingAction::Settings(intent) => Self::Settings {
                intent: intent.try_into()?,
            },
            SettingAction::EnsureRuntime { session } => Self::EnsureRuntime {
                session: session.into(),
            },
            SettingAction::NewAgentSession { project, agent } => Self::NewAgentSession {
                project: WirePath::new(project.as_str())?,
                agent: agent.clone(),
            },
            _ => return Err(WireBackendError::invalid("unsupported setting action")),
        })
    }
}
impl WireSettingAction {
    pub fn to_api(&self) -> Result<SettingAction, WireBackendError> {
        Ok(match self {
            Self::Settings { intent } => SettingAction::Settings(intent.clone().try_into()?),
            Self::EnsureRuntime { session } => SettingAction::EnsureRuntime {
                session: session.to_api()?,
            },
            Self::NewAgentSession { project, agent } => SettingAction::NewAgentSession {
                project: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new(project.as_str()),
                )
                .map_err(|error| WireBackendError::invalid(format!("project: {error}")))?,
                agent: agent.clone(),
            },
        })
    }
}
impl TryFrom<&SettingsControls> for WireSettingsControls {
    type Error = WireBackendError;
    fn try_from(value: &SettingsControls) -> Result<Self, Self::Error> {
        Ok(Self {
            agent: value
                .agent
                .as_ref()
                .map(WireSettingControl::try_from)
                .transpose()?,
            model: value
                .model
                .as_ref()
                .map(WireSettingControl::try_from)
                .transpose()?,
            thinking: value
                .thinking
                .as_ref()
                .map(WireSettingControl::try_from)
                .transpose()?,
            options: value
                .options
                .as_ref()
                .map(WireSettingControl::try_from)
                .transpose()?,
            connect: value
                .connect
                .as_ref()
                .map(WireSettingConnection::try_from)
                .transpose()?,
            refresh: value
                .refresh
                .as_ref()
                .map(WireSettingsIntent::try_from)
                .transpose()?,
            retry: value
                .retry
                .as_ref()
                .map(WireSettingConnection::try_from)
                .transpose()?,
        })
    }
}
impl WireSettingsControls {
    pub fn to_api(&self) -> Result<SettingsControls, WireBackendError> {
        let mut value = SettingsControls::default();
        value.agent = self
            .agent
            .as_ref()
            .map(WireSettingControl::to_api)
            .transpose()?;
        value.model = self
            .model
            .as_ref()
            .map(WireSettingControl::to_api)
            .transpose()?;
        value.thinking = self
            .thinking
            .as_ref()
            .map(WireSettingControl::to_api)
            .transpose()?;
        value.options = self
            .options
            .as_ref()
            .map(WireSettingControl::to_api)
            .transpose()?;
        value.connect = self
            .connect
            .as_ref()
            .map(WireSettingConnection::to_api)
            .transpose()?;
        value.refresh = self.refresh.clone().map(TryInto::try_into).transpose()?;
        value.retry = self
            .retry
            .as_ref()
            .map(WireSettingConnection::to_api)
            .transpose()?;
        Ok(value)
    }
}

impl TryFrom<&SettingControl> for WireSettingControl {
    type Error = WireBackendError;
    fn try_from(value: &SettingControl) -> Result<Self, Self::Error> {
        Ok(Self {
            value: value.value.clone(),
            description: value.description.clone(),
            enabled: value.enabled,
            loading: value.loading,
            error: value.error.clone(),
            choices: value
                .choices
                .iter()
                .map(|choice| {
                    Ok(WireSettingChoice {
                        id: choice.id.clone(),
                        label: choice.label.clone(),
                        description: choice.description.clone(),
                        tooltip: choice.tooltip.clone(),
                        aria_label: choice.aria_label.clone(),
                        group: choice.group.clone(),
                        selected: choice.selected,
                        enabled: choice.enabled,
                        action: (&choice.action).try_into()?,
                    })
                })
                .collect::<Result<_, WireBackendError>>()?,
        })
    }
}
impl WireSettingControl {
    pub fn to_api(&self) -> Result<SettingControl, WireBackendError> {
        let mut value = SettingControl::new(
            &self.value,
            self.enabled,
            self.choices
                .iter()
                .map(|choice| {
                    let action = choice.action.to_api()?;
                    let mut result = SettingChoice::new(&choice.id, &choice.label, action);
                    result.description = choice.description.clone();
                    result.group = choice.group.clone();
                    result.tooltip = choice.tooltip.clone();
                    result.aria_label = choice.aria_label.clone();
                    result.selected = choice.selected;
                    result.enabled = choice.enabled;
                    Ok(result)
                })
                .collect::<Result<_, WireBackendError>>()?,
        );
        value.description = self.description.clone();
        value.loading = self.loading;
        value.error = self.error.clone();
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::{
        BackendId, ServiceId, SessionKey, WorkspaceKey,
        commands::{SessionSettingsFence, SettingsChange, SettingsIntent, ThinkingChoice},
        identity::RuntimeLease,
    };
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    #[test]
    fn advertised_controls_round_trip_labels_metadata_and_exact_authority() {
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::parse("controls").unwrap(),
            },
            session: SessionId::new("session"),
        };
        let lease = RuntimeLease {
            service: ServiceId {
                backend: key.workspace.backend.clone(),
                epoch: 7,
            },
            session: key.clone(),
            generation: 2,
        };
        let action = SettingAction::Settings(SettingsIntent::Fenced {
            fence: SessionSettingsFence::new(lease, 91),
            change: SettingsChange::Thinking(ThinkingChoice("opaque-level".into())),
        });
        let mut choice =
            SettingChoice::new("backend-row-id", "Backend label, not the value", action);
        choice.tooltip = Some("Hover-only description".into());
        choice.aria_label = Some("Backend accessible name".into());
        choice.group = Some("Backend group".into());
        choice.selected = true;
        let mut controls = SettingsControls::default();
        controls.thinking = Some(SettingControl::new(
            "Backend label, not the value",
            true,
            vec![choice],
        ));
        controls.connect = Some(SettingConnection::new(
            SettingAction::EnsureRuntime { session: key },
            true,
            false,
            None,
        ));
        controls.refresh = Some(SettingsIntent::Refresh);
        let wire = WireSettingsControls::try_from(&controls).unwrap();
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["thinking"]["choices"][0]["action"]["kind"], "settings");
        assert_eq!(json["connect"]["action"]["kind"], "ensure_runtime");
        let decoded: WireSettingsControls = serde_json::from_value(json).unwrap();
        assert_eq!(decoded.to_api().unwrap(), controls);
    }
}
