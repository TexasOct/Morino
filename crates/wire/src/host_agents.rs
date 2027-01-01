//! Daemon-owned session Agent, preset, and terminal Agent management contracts.
use serde::{Deserialize, Serialize};

use crate::ids::WireServiceId;

pub const FEATURE_HOST_AGENTS_SYNC: &str = "host.agents_sync.v1";
pub const FEATURE_HOST_NAMING: &str = "host.naming.v1";
pub const OPERATION_HOST_AGENTS_OBSERVE: &str = "host.agents_observe";
pub const OPERATION_HOST_AGENTS_GET: &str = "host.agents_get";
pub const OPERATION_HOST_SESSION_AGENT_UPSERT: &str = "host.session_agent_upsert";
pub const OPERATION_HOST_SESSION_AGENT_REMOVE: &str = "host.session_agent_remove";
pub const OPERATION_HOST_SESSION_AGENT_PROBE: &str = "host.session_agent_probe";
pub const OPERATION_HOST_AGENT_PRESET_UPSERT: &str = "host.agent_preset_upsert";
pub const OPERATION_HOST_AGENT_PRESET_REMOVE: &str = "host.agent_preset_remove";
pub const OPERATION_HOST_TERMINAL_AGENT_UPSERT: &str = "host.terminal_agent_upsert";
pub const OPERATION_HOST_TERMINAL_AGENT_REMOVE: &str = "host.terminal_agent_remove";
pub const OPERATION_HOST_TERMINAL_AGENT_REORDER: &str = "host.terminal_agent_reorder";
pub const OPERATION_HOST_TERMINAL_AGENT_PROBE: &str = "host.terminal_agent_probe";
pub const OPERATION_HOST_NAMING_UPDATE: &str = "host.naming_update";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireEnvEntry {
    pub key: String,
    pub value: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireAgentProbeStatus {
    #[default]
    Unknown,
    Ready,
    Unavailable,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireAgentProbe {
    #[serde(default)]
    pub status: WireAgentProbeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSessionAgentKind {
    Builtin,
    CustomAcp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionAgentConfig {
    pub id: String,
    pub label: String,
    pub kind: WireSessionAgentKind,
    pub protocol: String,
    pub enabled: bool,
    pub executable: String,
    pub args: Vec<String>,
    pub env: Vec<WireEnvEntry>,
    pub supports_system_prompt: bool,
    pub default_bin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
    #[serde(default)]
    pub probe: WireAgentProbe,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireAgentPreset {
    pub id: String,
    pub name: String,
    pub agent: String,
    pub model: String,
    pub thinking: String,
    pub mode: String,
    pub system_prompt: String,
    pub when_to_use: String,
    pub is_default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireAgentEntryKind {
    Builtin,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTerminalAgentConfig {
    pub id: String,
    pub label: String,
    pub kind: WireAgentEntryKind,
    pub enabled: bool,
    pub executable: String,
    pub args: Vec<String>,
    pub env: Vec<WireEnvEntry>,
    pub default_bin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
    pub exact_resume: bool,
    pub order: u32,
    #[serde(default)]
    pub probe: WireAgentProbe,
}

/// Source used to generate automatic session names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireNamingSource {
    #[default]
    SessionAgent,
    Agent {
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking: Option<String>,
    },
    Preset {
        preset: String,
    },
}

/// Live availability overlay computed by the daemon; never persisted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireNamingStatus {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Daemon-owned automatic session naming configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireNamingConfig {
    pub enabled: bool,
    #[serde(default)]
    pub source: WireNamingSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WireNamingStatus>,
}

impl WireNamingConfig {
    /// Default configuration for freshly initialized hosts.
    pub fn default_enabled() -> Self {
        Self {
            enabled: true,
            source: WireNamingSource::SessionAgent,
            status: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHostAgentsSnapshot {
    pub schema: u32,
    pub session_agents: Vec<WireSessionAgentConfig>,
    pub presets: Vec<WireAgentPreset>,
    pub terminal_agents: Vec<WireTerminalAgentConfig>,
    #[serde(default)]
    pub naming: WireNamingConfig,
}

/// Request payload for `host.naming_update`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostNamingUpdateRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub enabled: bool,
    pub source: WireNamingSource,
}

/// Request payload for `host.agents_get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostAgentsServiceRequest {
    pub schema: u32,
    pub service: WireServiceId,
}

/// Request payload for `host.agents_observe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostAgentsObserveRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub subscription: u64,
}

/// Request payload for removing or probing an Agent by id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostAgentIdRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub id: String,
}

/// Request payload for `host.session_agent_upsert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostSessionAgentUpsertRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub agent: WireSessionAgentConfig,
}

/// Request payload for `host.agent_preset_upsert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostAgentPresetUpsertRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub preset: WireAgentPreset,
}

/// Request payload for `host.terminal_agent_upsert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostTerminalAgentUpsertRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub agent: WireTerminalAgentConfig,
}

/// Request payload for `host.terminal_agent_reorder`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostTerminalAgentReorderRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub ids: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        WIRE_SCHEMA_VERSION,
        ids::{WireBackendId, WireServiceId},
    };

    fn service() -> WireServiceId {
        WireServiceId {
            backend: WireBackendId {
                value: "backend".into(),
            },
            epoch: 7,
        }
    }

    fn snapshot() -> WireHostAgentsSnapshot {
        WireHostAgentsSnapshot {
            schema: WIRE_SCHEMA_VERSION,
            session_agents: vec![WireSessionAgentConfig {
                id: "claude".into(),
                label: "Claude Code".into(),
                kind: WireSessionAgentKind::Builtin,
                protocol: "custom".into(),
                enabled: true,
                executable: String::new(),
                args: vec!["--flag".into()],
                env: vec![WireEnvEntry {
                    key: "KEY".into(),
                    value: "VALUE".into(),
                }],
                supports_system_prompt: true,
                default_bin: "claude".into(),
                env_var: Some("MORINO_CLAUDE_PATH".into()),
                probe: WireAgentProbe {
                    status: WireAgentProbeStatus::Ready,
                    version: Some("1.2.3".into()),
                    resolved_path: Some("/usr/local/bin/claude".into()),
                    error: None,
                },
            }],
            presets: vec![WireAgentPreset {
                id: "ap_1".into(),
                name: "Default".into(),
                agent: "claude".into(),
                model: "sonnet".into(),
                thinking: "high".into(),
                mode: "auto".into(),
                system_prompt: "Be concise".into(),
                when_to_use: "Coding".into(),
                is_default: true,
            }],
            terminal_agents: vec![WireTerminalAgentConfig {
                id: "Claude Code".into(),
                label: "Claude Code".into(),
                kind: WireAgentEntryKind::Builtin,
                enabled: true,
                executable: String::new(),
                args: vec![],
                env: vec![],
                default_bin: "claude".into(),
                env_var: Some("MORINO_CLAUDE_BIN".into()),
                exact_resume: true,
                order: 0,
                probe: WireAgentProbe::default(),
            }],
            naming: WireNamingConfig {
                enabled: true,
                source: WireNamingSource::Agent {
                    agent: "claude".into(),
                    model: Some("sonnet".into()),
                    thinking: Some("high".into()),
                },
                status: Some(WireNamingStatus {
                    available: true,
                    reason: None,
                }),
            },
        }
    }

    #[test]
    fn snapshot_roundtrips_and_uses_snake_case_enums() {
        let value = snapshot();
        let encoded = serde_json::to_value(&value).unwrap();
        assert_eq!(encoded["session_agents"][0]["kind"], "builtin");
        assert_eq!(encoded["session_agents"][0]["probe"]["status"], "ready");
        assert_eq!(encoded["terminal_agents"][0]["kind"], "builtin");
        assert_eq!(encoded["naming"]["source"]["kind"], "agent");
        let decoded: WireHostAgentsSnapshot = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(decoded, value);

        let mut legacy = encoded;
        legacy.as_object_mut().unwrap().remove("naming");
        let legacy_decoded: WireHostAgentsSnapshot = serde_json::from_value(legacy).unwrap();
        assert!(!legacy_decoded.naming.enabled);
        assert_eq!(legacy_decoded.naming.source, WireNamingSource::SessionAgent);
        assert_eq!(legacy_decoded.naming.status, None);
    }

    #[test]
    fn requests_roundtrip_and_reject_unknown_fields() {
        let snapshot_request = WireHostAgentsServiceRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
        };
        let encoded = serde_json::to_value(&snapshot_request).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostAgentsServiceRequest>(encoded).unwrap(),
            snapshot_request
        );

        let id_request = WireHostAgentIdRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            id: "claude".into(),
        };
        let encoded = serde_json::to_value(&id_request).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostAgentIdRequest>(encoded).unwrap(),
            id_request
        );

        let upsert = WireHostSessionAgentUpsertRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            agent: snapshot().session_agents.remove(0),
        };
        let encoded = serde_json::to_value(&upsert).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostSessionAgentUpsertRequest>(encoded).unwrap(),
            upsert
        );

        let preset = WireHostAgentPresetUpsertRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            preset: snapshot().presets.remove(0),
        };
        let encoded = serde_json::to_value(&preset).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostAgentPresetUpsertRequest>(encoded).unwrap(),
            preset
        );

        let terminal = WireHostTerminalAgentUpsertRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            agent: snapshot().terminal_agents.remove(0),
        };
        let encoded = serde_json::to_value(&terminal).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostTerminalAgentUpsertRequest>(encoded).unwrap(),
            terminal
        );

        let reorder = WireHostTerminalAgentReorderRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            ids: vec!["Claude Code".into(), "Codex".into()],
        };
        let encoded = serde_json::to_value(&reorder).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostTerminalAgentReorderRequest>(encoded).unwrap(),
            reorder
        );

        let mut unknown = serde_json::to_value(&id_request).unwrap();
        unknown["extra"] = serde_json::json!(true);
        assert!(serde_json::from_value::<WireHostAgentIdRequest>(unknown).is_err());

        let observe = WireHostAgentsObserveRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            subscription: 42,
        };
        let encoded = serde_json::to_value(&observe).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostAgentsObserveRequest>(encoded).unwrap(),
            observe
        );
        let mut unknown_observe = serde_json::to_value(&observe).unwrap();
        unknown_observe["extra"] = serde_json::json!(true);
        assert!(serde_json::from_value::<WireHostAgentsObserveRequest>(unknown_observe).is_err());

        let event = crate::lifecycle::WireSubscriptionEvent {
            subscription: 42,
            revision: 3,
            event: crate::lifecycle::WireSubscriptionEventBody::HostAgentsChanged {
                agents: Box::new(snapshot()),
            },
        };
        let encoded = serde_json::to_value(&event).unwrap();
        assert_eq!(
            serde_json::from_value::<crate::lifecycle::WireSubscriptionEvent>(encoded).unwrap(),
            event
        );

        let naming_update = WireHostNamingUpdateRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            enabled: true,
            source: WireNamingSource::Preset {
                preset: "ap_1".into(),
            },
        };
        let encoded = serde_json::to_value(&naming_update).unwrap();
        assert_eq!(encoded["source"]["kind"], "preset");
        assert_eq!(
            serde_json::from_value::<WireHostNamingUpdateRequest>(encoded.clone()).unwrap(),
            naming_update
        );
        let mut unknown_naming = encoded;
        unknown_naming["extra"] = serde_json::json!(true);
        assert!(serde_json::from_value::<WireHostNamingUpdateRequest>(unknown_naming).is_err());
    }
}
