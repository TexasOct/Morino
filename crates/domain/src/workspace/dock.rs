//! Panel identity and payload validation; no recursive layout state lives here.
use std::{error::Error, fmt};

use serde_json::Value;

use super::{
    AgentIdentity, TerminalAgentRestore,
    browser::{BrowserTabId, BrowserUrl},
    identity::{WorkspaceFileId, WorkspaceTabKey, WorkspaceTerminalId},
};
use crate::session::identity::SessionId;

mod payload_wire;
use payload_wire::{FuturePanelFieldsWire, PanelKindWire};
pub use payload_wire::{KnownPanelPayloadWire, PanelPayloadWire};

pub const MAX_LAYOUT_DEPTH: usize = 32;
pub const MAX_LAYOUT_NODES: usize = 2048;
pub const MAX_OPEN_TABS: usize = 256;
pub const MAX_EXPANDED_PATHS: usize = 4096;
pub const MAX_PANEL_PAYLOAD_BYTES: usize = 16 * 1024;
pub const SESSION_PANEL_NAME: &str = "OctariumSessionPanel";
pub const SUBAGENTS_BROWSER_PANEL_NAME: &str = "OctariumSubagentsBrowserPanel";
pub const SUBAGENTS_PANEL_NAME: &str = "OctariumSubagentsPanel";
pub const AGENT_PANEL_NAME: &str = "OctariumAgentPanel";
pub const FILE_PANEL_NAME: &str = "OctariumFilePanel";
pub const GIT_PANEL_NAME: &str = "OctariumGitPanel";
pub const BROWSER_PANEL_NAME: &str = "OctariumBrowserPanel";
pub const TERMINAL_PANEL_NAME: &str = "OctariumTerminalPanel";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspacePanelPayload {
    Session(SessionId),
    Subagents(SessionId),
    /// One browser in the containing workspace, independent of session membership.
    SubagentsBrowser,
    Agent {
        session_id: SessionId,
        identity: AgentIdentity,
    },
    File(WorkspaceFileId),
    Git,
    Browser {
        id: BrowserTabId,
        url: Option<BrowserUrl>,
    },
    Terminal(WorkspaceTerminalId),
    ManagedTerminal {
        id: WorkspaceTerminalId,
        restore: TerminalAgentRestore,
    },
}

impl WorkspacePanelPayload {
    pub fn key(&self) -> WorkspaceTabKey {
        match self {
            Self::Session(session_id) => WorkspaceTabKey::session(session_id.clone()),
            Self::Subagents(session_id) => WorkspaceTabKey::subagents(session_id.clone()),
            Self::SubagentsBrowser => WorkspaceTabKey::SubagentsBrowser,
            Self::Agent {
                session_id,
                identity,
            } => WorkspaceTabKey::agent(session_id.clone(), identity.clone()),
            Self::File(path) => WorkspaceTabKey::file(path.clone()),
            Self::Git => WorkspaceTabKey::Git,
            Self::Browser { id, .. } => WorkspaceTabKey::Browser { id: id.clone() },
            Self::Terminal(id) | Self::ManagedTerminal { id, .. } => {
                WorkspaceTabKey::terminal(id.clone())
            }
        }
    }

    pub fn panel_name(&self) -> &'static str {
        match self {
            Self::Session(_) => SESSION_PANEL_NAME,
            Self::Subagents(_) => SUBAGENTS_PANEL_NAME,
            Self::SubagentsBrowser => SUBAGENTS_BROWSER_PANEL_NAME,
            Self::Agent { .. } => AGENT_PANEL_NAME,
            Self::File(_) => FILE_PANEL_NAME,
            Self::Git => GIT_PANEL_NAME,
            Self::Browser { .. } => BROWSER_PANEL_NAME,
            Self::Terminal(_) | Self::ManagedTerminal { .. } => TERMINAL_PANEL_NAME,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DecodedPanelPayload {
    Known(WorkspacePanelPayload),
    Unknown { kind: String, raw: Value },
}

/// A feature-owned panel envelope: kind, schema and the feature's own payload.
///
/// The host carries it verbatim; only the owning feature interprets `payload`.
pub fn decode_panel_envelope(value: &Value) -> Option<(String, u32, Value)> {
    let object = value.as_object()?;
    let kind = object.get("kind")?.as_str()?.to_owned();
    let schema = u32::try_from(object.get("schema")?.as_u64()?).ok()?;
    let payload = object.get("payload")?.clone();
    Some((kind, schema, payload))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PanelPayloadError {
    TooLarge,
    NotAnObject,
    MissingKind,
    InvalidSessionId,
    InvalidAgentIdentity,
    InvalidBrowser,
    InvalidTerminalId,
    InvalidTerminalRestore,
    InvalidFilePath(String),
    UnexpectedField(String),
    PanelNameMismatch,
}

impl fmt::Display for PanelPayloadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => formatter.write_str("panel payload exceeds the size limit"),
            Self::NotAnObject => formatter.write_str("panel payload is not an object"),
            Self::MissingKind => formatter.write_str("panel payload has no string kind"),
            Self::InvalidSessionId => {
                formatter.write_str("panel payload has an invalid session id")
            }
            Self::InvalidAgentIdentity => {
                formatter.write_str("panel payload has an invalid agent execution identity")
            }
            Self::InvalidBrowser => formatter.write_str("panel payload has invalid browser data"),
            Self::InvalidTerminalId => {
                formatter.write_str("panel payload has an invalid terminal id")
            }
            Self::InvalidTerminalRestore => {
                formatter.write_str("panel payload has invalid terminal agent restore metadata")
            }
            Self::InvalidFilePath(error) => {
                write!(formatter, "panel payload path is invalid: {error}")
            }
            Self::UnexpectedField(field) => {
                write!(formatter, "panel payload contains unexpected field {field}")
            }
            Self::PanelNameMismatch => {
                formatter.write_str("panel name does not match its payload kind")
            }
        }
    }
}

impl Error for PanelPayloadError {}

pub fn encode_panel_payload(payload: &WorkspacePanelPayload) -> Value {
    let wire = match payload {
        WorkspacePanelPayload::SubagentsBrowser => KnownPanelPayloadWire::SubagentsBrowser,
        WorkspacePanelPayload::Session(session_id) => KnownPanelPayloadWire::Session {
            session_id: serde_json::to_value(session_id).expect("session id serializes"),
        },
        WorkspacePanelPayload::Subagents(session_id) => KnownPanelPayloadWire::Subagents {
            session_id: serde_json::to_value(session_id).expect("session id serializes"),
        },
        WorkspacePanelPayload::Agent {
            session_id,
            identity,
        } => KnownPanelPayloadWire::Agent {
            session_id: serde_json::to_value(session_id).expect("session id serializes"),
            identity: serde_json::to_value(identity).expect("agent identity serializes"),
        },
        WorkspacePanelPayload::File(path) => KnownPanelPayloadWire::File {
            path: serde_json::to_value(path).expect("workspace file id serializes"),
        },
        WorkspacePanelPayload::Git => KnownPanelPayloadWire::Git,
        WorkspacePanelPayload::Browser { id, url } => KnownPanelPayloadWire::Browser {
            id: Value::String(id.as_str().to_owned()),
            url: url
                .as_ref()
                .map(|url| Value::String(url.as_str().to_owned())),
        },
        WorkspacePanelPayload::Terminal(id) => KnownPanelPayloadWire::Terminal {
            terminal_id: serde_json::to_value(id).expect("terminal id serializes"),
            managed: None,
        },
        WorkspacePanelPayload::ManagedTerminal { id, restore } => KnownPanelPayloadWire::Terminal {
            terminal_id: serde_json::to_value(id).expect("terminal id serializes"),
            managed: Some(serde_json::to_value(restore).expect("restore serializes")),
        },
    };
    serde_json::to_value(wire).expect("panel payload contains only JSON values")
}

pub fn decode_panel_payload(value: &Value) -> Result<DecodedPanelPayload, PanelPayloadError> {
    if serde_json::to_vec(value).map_or(true, |bytes| bytes.len() > MAX_PANEL_PAYLOAD_BYTES) {
        return Err(PanelPayloadError::TooLarge);
    }
    let object = value.as_object().ok_or(PanelPayloadError::NotAnObject)?;
    let header: PanelKindWire = serde_json::from_value(value.clone())
        .expect("object fields are represented as JSON values");
    let kind = header.kind.as_str().ok_or(PanelPayloadError::MissingKind)?;
    if kind.is_empty() || kind.len() > 64 || kind.chars().any(char::is_control) {
        return Err(PanelPayloadError::MissingKind);
    }
    let wire: PanelPayloadWire = serde_json::from_value(value.clone())
        .expect("unknown panel payloads retain any JSON value");
    match wire {
        PanelPayloadWire::Known(KnownPanelPayloadWire::SubagentsBrowser) => {
            reject_unexpected_fields(object.keys(), &["kind"])?;
            Ok(DecodedPanelPayload::Known(
                WorkspacePanelPayload::SubagentsBrowser,
            ))
        }
        PanelPayloadWire::Known(KnownPanelPayloadWire::Agent {
            session_id,
            identity,
        }) => {
            reject_unexpected_fields(object.keys(), &["kind", "sessionId", "identity"])?;
            let session_id = session_id
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
                .ok_or(PanelPayloadError::InvalidSessionId)?;
            let fields = identity
                .as_object()
                .ok_or(PanelPayloadError::InvalidAgentIdentity)?;
            let allowed = if fields.contains_key("asyncId") {
                vec!["ownerSessionUuid", "asyncId", "childId"]
            } else {
                vec!["ownerSessionUuid", "providerId", "runId", "nodeId"]
            };
            reject_unexpected_fields(fields.keys(), &allowed)?;
            if fields.len() != allowed.len()
                // Legacy owners use the logical session namespace. Observed
                // owners are native UUIDs; only Backend admission can bind
                // those to the logical parent carried by this Dock payload.
                || (fields.contains_key("asyncId")
                    && fields.get("ownerSessionUuid").and_then(Value::as_str) != Some(session_id))
                || fields.values().any(|value| {
                    value.as_str().is_none_or(|value| {
                        value.is_empty()
                            || value.encode_utf16().count() > 256
                            || value.chars().any(char::is_control)
                    })
                })
            {
                return Err(PanelPayloadError::InvalidAgentIdentity);
            }
            let identity: AgentIdentity = serde_json::from_value(identity)
                .map_err(|_| PanelPayloadError::InvalidAgentIdentity)?;
            Ok(DecodedPanelPayload::Known(WorkspacePanelPayload::Agent {
                session_id: SessionId::new(session_id),
                identity,
            }))
        }
        PanelPayloadWire::Known(KnownPanelPayloadWire::Subagents { session_id }) => {
            reject_unexpected_fields(object.keys(), &["kind", "sessionId"])?;
            let session_id = session_id
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
                .ok_or(PanelPayloadError::InvalidSessionId)?;
            Ok(DecodedPanelPayload::Known(
                WorkspacePanelPayload::Subagents(SessionId::new(session_id)),
            ))
        }
        PanelPayloadWire::Known(KnownPanelPayloadWire::Session { session_id }) => {
            reject_unexpected_fields(object.keys(), &["kind", "sessionId"])?;
            let session_id = session_id
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
                .ok_or(PanelPayloadError::InvalidSessionId)?;
            Ok(DecodedPanelPayload::Known(WorkspacePanelPayload::Session(
                SessionId::new(session_id),
            )))
        }
        PanelPayloadWire::Known(KnownPanelPayloadWire::File { path }) => {
            reject_unexpected_fields(object.keys(), &["kind", "path"])?;
            if !path.is_string() {
                return Err(PanelPayloadError::InvalidFilePath(
                    "path is not a string".into(),
                ));
            }
            let path = serde_json::from_value::<WorkspaceFileId>(path)
                .map_err(|error| PanelPayloadError::InvalidFilePath(error.to_string()))?;
            Ok(DecodedPanelPayload::Known(WorkspacePanelPayload::File(
                path,
            )))
        }
        PanelPayloadWire::Known(KnownPanelPayloadWire::Git) => {
            reject_unexpected_fields(object.keys(), &["kind"])?;
            Ok(DecodedPanelPayload::Known(WorkspacePanelPayload::Git))
        }
        PanelPayloadWire::Known(KnownPanelPayloadWire::Browser { id, url }) => {
            reject_unexpected_fields(object.keys(), &["kind", "id", "url"])?;
            let id = serde_json::from_value(id).map_err(|_| PanelPayloadError::InvalidBrowser)?;
            let url = url
                .map(serde_json::from_value)
                .transpose()
                .map_err(|_| PanelPayloadError::InvalidBrowser)?;
            Ok(DecodedPanelPayload::Known(WorkspacePanelPayload::Browser {
                id,
                url,
            }))
        }
        PanelPayloadWire::Known(KnownPanelPayloadWire::Terminal {
            terminal_id,
            managed,
        }) => {
            reject_unexpected_fields(object.keys(), &["kind", "id", "managed"])?;
            let id = terminal_id
                .as_str()
                .ok_or(PanelPayloadError::InvalidTerminalId)?;
            let id =
                WorkspaceTerminalId::parse(id).map_err(|_| PanelPayloadError::InvalidTerminalId)?;
            let payload = match managed {
                Some(value) => {
                    let restore: TerminalAgentRestore = serde_json::from_value(value)
                        .map_err(|_| PanelPayloadError::InvalidTerminalRestore)?;
                    if !restore.valid() {
                        return Err(PanelPayloadError::InvalidTerminalRestore);
                    }
                    WorkspacePanelPayload::ManagedTerminal { id, restore }
                }
                None => WorkspacePanelPayload::Terminal(id),
            };
            Ok(DecodedPanelPayload::Known(payload))
        }
        PanelPayloadWire::Unknown(_) => {
            // A kind this host does not model owns its fields. Keep them
            // verbatim so a writer can round-trip its own schema; only the
            // optional shared identity fields are validated below.
            let fields: FuturePanelFieldsWire = serde_json::from_value(value.clone())
                .expect("object fields are represented as JSON values");
            if object.contains_key("id")
                && !fields.id.as_str().is_some_and(|id| {
                    !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
                })
            {
                return Err(PanelPayloadError::InvalidSessionId);
            }
            if object.contains_key("path") {
                let path = fields.path.as_str().ok_or_else(|| {
                    PanelPayloadError::InvalidFilePath("path is not a string".into())
                })?;
                WorkspaceFileId::new(path)
                    .map_err(|error| PanelPayloadError::InvalidFilePath(error.to_string()))?;
            }
            Ok(DecodedPanelPayload::Unknown {
                kind: kind.to_owned(),
                raw: value.clone(),
            })
        }
    }
}

fn reject_unexpected_fields<'a>(
    fields: impl Iterator<Item = &'a String>,
    expected: &[&str],
) -> Result<(), PanelPayloadError> {
    for field in fields {
        if !expected.contains(&field.as_str()) {
            return Err(PanelPayloadError::UnexpectedField(field.clone()));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UnavailableResourceReason {
    MissingSession,
    MissingFile,
    FileIsNotRegular,
    UnknownPanel { panel_name: String, kind: String },
}

#[cfg(test)]
mod tests;
