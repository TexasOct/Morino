//! Daemon-owned PTY byte streams. Cursors are byte offsets, never VT snapshots.
//! A reader behind `first` must reset its parser explicitly; lost bytes are not
//! silently presented as a contiguous terminal stream.
use std::fmt::{Debug, Formatter};

use morino_domain::workspace::{TerminalAgentKind, WorkspaceTerminalId};
use serde::{Deserialize, Serialize};

use crate::{
    error::WireBackendError,
    ids::{WirePath, WireServiceId, WireTerminalAgentSnapshot, WireWorkspaceKey},
};

pub const OPERATION_PTY_OPEN: &str = "pty.open";
pub const OPERATION_PTY_RESUME: &str = "pty.resume";
pub const OPERATION_PTY_MAPPING: &str = "pty.mapping";
/// Resolve a saved logical identity without launch authority.
pub const OPERATION_PTY_LOOKUP: &str = "pty.lookup";
pub const OPERATION_PTY_READ: &str = "pty.read";
pub const OPERATION_PTY_WRITE: &str = "pty.write";
pub const OPERATION_PTY_RESIZE: &str = "pty.resize";
pub const OPERATION_PTY_FOCUS: &str = "pty.focus";
pub const OPERATION_PTY_CLOSE: &str = "pty.close";
pub const OPERATION_PTY_LIST: &str = "pty.list.v1";
pub const OPERATION_PTY_STAGE_IMAGE: &str = "pty.stage_image.v1";
pub const MAX_PTY_STAGED_IMAGE_BYTES: usize = 8 << 20;
pub const OPERATION_PTY_OUTPUT_ATTACH: &str = "pty.output.attach";
pub const OPERATION_PTY_OUTPUT_ATTACH_WITH_STATUS: &str = "pty.output.attach_with_status";
pub const FEATURE_PTY_BINARY_OUTPUT: &str = "pty.binary_output.v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePtyListRequest {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePtySummary {
    pub terminal: u64,
    pub identity: Option<String>,
    pub agent: Option<WirePtyAgentKind>,
    pub first: u64,
    pub next: u64,
    pub status: WirePtyStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePtyListReply {
    pub schema: u32,
    pub terminals: Vec<WirePtySummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePtyStageImage {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub mime_type: String,
    pub bytes_base64: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePtyStagedImage {
    pub schema: u32,
    pub path: WirePath,
}

/// Serialized by each control origin; failed/lost results require a new sequence.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePtyOutputAttach {
    pub target: WirePtyTarget,
    pub service: WireServiceId,
    pub cursor: u64,
    pub attach_seq: u64,
}

/// Transient secret: never retained in the operation ledger or diagnostics.
#[derive(Clone, Serialize, Deserialize)]
pub struct WirePtyOutputGrant {
    pub schema: u32,
    pub grant: [u8; 32],
    /// Additive capability: absent on older daemons, never inferred from Ready.
    #[serde(default)]
    pub binary_input: bool,
}
impl Debug for WirePtyOutputGrant {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str("WirePtyOutputGrant([REDACTED])")
    }
}

fn default_focus_owned() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePtyOutputMetadata {
    pub schema: u32,
    pub status: WirePtyStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_status: Option<WireProgramStatus>,
    pub agent: Option<WireTerminalAgentSnapshot>,
    #[serde(default = "default_focus_owned")]
    pub focus_owned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<WirePtySize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePtySize {
    pub rows: u16,
    pub columns: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WirePtyOpen {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub size: WirePtySize,
    /// Stable client terminal identity. Reopening the same identity attaches to
    /// the original process in this daemon epoch; it never spawns a duplicate.
    #[serde(default)]
    pub terminal: Option<String>,
    #[serde(default)]
    pub agent: Option<WirePtyAgent>,
}

/// Attach-only recovery: a missing live process is NotFound, never a fresh run.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePtyLookup {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub terminal: String,
    pub agent: Option<WirePtyAgentKind>,
}

/// A daemon-known adapter choice, never peer-supplied executable or flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WirePtyAgentKind {
    ClaudeCode,
    OpenCode,
    Codex,
    Pi,
    Antigravity,
    Kilo,
    Cursor,
    Copilot,
    Droid,
}
impl From<TerminalAgentKind> for WirePtyAgentKind {
    fn from(value: TerminalAgentKind) -> Self {
        match value {
            TerminalAgentKind::ClaudeCode => Self::ClaudeCode,
            TerminalAgentKind::OpenCode => Self::OpenCode,
            TerminalAgentKind::Codex => Self::Codex,
            TerminalAgentKind::Pi => Self::Pi,
            TerminalAgentKind::Antigravity => Self::Antigravity,
            TerminalAgentKind::Kilo => Self::Kilo,
            TerminalAgentKind::Cursor => Self::Cursor,
            TerminalAgentKind::Copilot => Self::Copilot,
            TerminalAgentKind::Droid => Self::Droid,
        }
    }
}
impl From<WirePtyAgentKind> for TerminalAgentKind {
    fn from(value: WirePtyAgentKind) -> Self {
        match value {
            WirePtyAgentKind::ClaudeCode => Self::ClaudeCode,
            WirePtyAgentKind::OpenCode => Self::OpenCode,
            WirePtyAgentKind::Codex => Self::Codex,
            WirePtyAgentKind::Pi => Self::Pi,
            WirePtyAgentKind::Antigravity => Self::Antigravity,
            WirePtyAgentKind::Kilo => Self::Kilo,
            WirePtyAgentKind::Cursor => Self::Cursor,
            WirePtyAgentKind::Copilot => Self::Copilot,
            WirePtyAgentKind::Droid => Self::Droid,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePtyAgent {
    pub terminal: String,
    pub kind: WirePtyAgentKind,
    /// An exact opaque native locator. Omission means a fresh run, never Last.
    pub restore: Option<String>,
}
impl WirePtyAgent {
    pub fn validate(&self) -> Result<(), WireBackendError> {
        WorkspaceTerminalId::parse(&self.terminal)
            .map_err(|e| WireBackendError::invalid(e.to_string()))?;
        if self
            .restore
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.len() > 8192 || s.chars().any(char::is_control))
        {
            return Err(WireBackendError::invalid("invalid terminal resume locator"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WirePtyTarget {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub terminal: u64,
}
/// Client-facing mapping for one daemon-owned terminal.
///
/// `first` is the oldest byte still retained by the daemon and is the safe
/// cursor for a new observer. `next` is the producer head at mapping time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePtyMapping {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub terminal: u64,
    pub first: u64,
    pub next: u64,
    #[serde(default = "default_focus_owned")]
    pub focus_owned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<WirePtySize>,
}
impl WirePtyMapping {
    pub fn target(&self) -> WirePtyTarget {
        WirePtyTarget {
            schema: self.schema,
            workspace: self.workspace.clone(),
            terminal: self.terminal,
        }
    }
    pub fn validate(&self) -> Result<(), WireBackendError> {
        if self.first > self.next {
            return Err(WireBackendError::invalid(
                "PTY mapping cursor range is reversed",
            ));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use std::path::Path;

    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::workspace::WorkspaceId;

    use super::*;
    use crate::{
        error::{WireBackendError, WireErrorCode},
        ids::WirePath,
    };

    #[test]
    fn terminal_profiles_roundtrip_with_the_same_keys_across_wire_and_restore() {
        use morino_domain::workspace::{TerminalAgentKind, TerminalAgentRestore};

        use crate::{ids, workspace::provisioning::WireTerminalAgentKind};

        for &kind in TerminalAgentKind::ALL {
            let key = ids::terminal_kind(&kind).unwrap();
            assert_eq!(ids::terminal_kind_from_wire(&key).unwrap(), kind);
            let encoded = serde_json::json!(key);
            let pty = WirePtyAgentKind::from(kind);
            assert_eq!(serde_json::to_value(pty).unwrap(), encoded);
            let pty: WirePtyAgentKind = serde_json::from_value(encoded.clone()).unwrap();
            assert_eq!(TerminalAgentKind::from(pty), kind);
            let draft = WireTerminalAgentKind::from(kind);
            assert_eq!(serde_json::to_value(draft).unwrap(), encoded);
            let draft: WireTerminalAgentKind = serde_json::from_value(encoded.clone()).unwrap();
            assert_eq!(TerminalAgentKind::from(draft), kind);
            let saved = serde_json::to_value(TerminalAgentRestore::new(kind)).unwrap();
            assert_eq!(saved["agent"], encoded);
            let restored: TerminalAgentRestore = serde_json::from_value(saved).unwrap();
            assert_eq!(restored.kind(), Some(kind));
            assert!(restored.locator().is_none());
        }
    }

    #[test]
    fn output_prelude_is_additive_and_roundtrips_separately_from_cursors() {
        let mut output: WirePtyOutput = serde_json::from_value(serde_json::json!({
            "schema": crate::WIRE_SCHEMA_VERSION,
            "first": 32, "next": 33, "gap": false,
            "bytes": [120], "status": { "state": "running" }
        }))
        .unwrap();
        assert!(output.replay_prelude.is_empty());
        output.replay_prelude = b"\x1b[?1002h\x1b[?1006h".to_vec();
        let encoded = serde_json::to_vec(&output).unwrap();
        let decoded: WirePtyOutput = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.replay_prelude, output.replay_prelude);
        assert_eq!((decoded.first, decoded.next), (32, 33));
        assert_eq!(decoded.bytes, [b'x']);
    }

    #[test]
    fn transient_output_grant_roundtrips_without_debug_disclosure() {
        let grant = WirePtyOutputGrant {
            schema: crate::WIRE_SCHEMA_VERSION,
            grant: [173; 32],
            binary_input: true,
        };
        assert_eq!(format!("{grant:?}"), "WirePtyOutputGrant([REDACTED])");
        let decoded: WirePtyOutputGrant =
            serde_json::from_slice(&serde_json::to_vec(&grant).unwrap()).unwrap();
        assert_eq!(decoded.schema, crate::WIRE_SCHEMA_VERSION);
        assert_eq!(decoded.grant, grant.grant);
    }

    #[test]
    fn transient_outcome_and_error_roundtrip_without_fabricating_a_command() {
        let retained = crate::lifecycle::WireRetainedOutcome::TransientCompleted;
        let decoded: crate::lifecycle::WireRetainedOutcome =
            serde_json::from_slice(&serde_json::to_vec(&retained).unwrap()).unwrap();
        assert!(matches!(
            decoded,
            crate::lifecycle::WireRetainedOutcome::TransientCompleted
        ));
        assert!(matches!(
            decoded.to_api().unwrap(),
            morino_api::requests::RetainedOutcome::TransientCompleted
        ));
        let error = WireBackendError::new(
            WireErrorCode::ResultNotRetained,
            "no retained secret result",
        );
        assert_eq!(
            serde_json::to_string(&error.code).unwrap(),
            "\"result_not_retained\""
        );
        assert_eq!(error.to_api().code, morino_api::ErrorCode::Unsupported);
    }

    #[test]
    fn mapping_roundtrips_with_its_retained_cursor_range() {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("mapping-backend").unwrap(),
            workspace: WorkspaceId::parse("mapping-workspace").unwrap(),
        };
        let mapping = WirePtyMapping {
            schema: crate::WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(&workspace),
            terminal: 7,
            first: 32,
            next: 96,
            focus_owned: false,
            size: Some(WirePtySize {
                rows: 40,
                columns: 120,
                pixel_width: 960,
                pixel_height: 640,
            }),
        };
        let encoded = serde_json::to_string(&mapping).unwrap();
        let decoded: WirePtyMapping = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, mapping);
        assert_eq!(decoded.target().terminal, 7);
        assert!(!decoded.focus_owned);
        assert_eq!(decoded.size.map(|s| (s.rows, s.columns)), Some((40, 120)));

        let legacy: WirePtyMapping = serde_json::from_value(serde_json::json!({
            "schema": crate::WIRE_SCHEMA_VERSION,
            "workspace": WireWorkspaceKey::from(&workspace),
            "terminal": 7,
            "first": 32,
            "next": 96
        }))
        .unwrap();
        assert!(legacy.focus_owned);
        assert_eq!(legacy.size, None);

        let focus = WirePtyFocus {
            target: mapping.target(),
            size: Some(WirePtySize {
                rows: 40,
                columns: 120,
                pixel_width: 960,
                pixel_height: 640,
            }),
        };
        let encoded_focus = serde_json::to_string(&focus).unwrap();
        let decoded_focus: WirePtyFocus = serde_json::from_str(&encoded_focus).unwrap();
        assert_eq!(decoded_focus.target.terminal, 7);
        assert_eq!(
            decoded_focus.size.map(|s| (s.rows, s.columns)),
            Some((40, 120))
        );

        let metadata: WirePtyOutputMetadata = serde_json::from_value(serde_json::json!({
            "schema": crate::WIRE_SCHEMA_VERSION,
            "status": { "state": "running" },
            "agent": null
        }))
        .unwrap();
        assert!(metadata.focus_owned);
        assert_eq!(metadata.size, None);

        let output: WirePtyOutput = serde_json::from_value(serde_json::json!({
            "schema": crate::WIRE_SCHEMA_VERSION,
            "first": 0,
            "next": 1,
            "gap": false,
            "bytes": [65],
            "status": { "state": "running" },
            "size": {
                "rows": 36,
                "columns": 110,
                "pixel_width": 880,
                "pixel_height": 648
            }
        }))
        .unwrap();
        assert_eq!(
            output.size,
            Some(WirePtySize {
                rows: 36,
                columns: 110,
                pixel_width: 880,
                pixel_height: 648,
            })
        );
    }

    #[test]
    fn stage_image_request_and_reply_round_trip() {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("img-backend").unwrap(),
            workspace: WorkspaceId::parse("img-workspace").unwrap(),
        };
        let request = WirePtyStageImage {
            schema: crate::WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(&workspace),
            mime_type: "image/png".into(),
            bytes_base64: "cG5n".into(),
        };
        let encoded = serde_json::to_string(&request).unwrap();
        let decoded: WirePtyStageImage = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, request);

        let reply = WirePtyStagedImage {
            schema: crate::WIRE_SCHEMA_VERSION,
            path: WirePath::from_path(Path::new("/tmp/paste.png")).unwrap(),
        };
        let encoded = serde_json::to_string(&reply).unwrap();
        let decoded: WirePtyStagedImage = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, reply);
    }

    #[test]
    fn list_request_and_reply_round_trip() {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("list-backend").unwrap(),
            workspace: WorkspaceId::parse("list-workspace").unwrap(),
        };
        let request = WirePtyListRequest {
            schema: crate::WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(&workspace),
        };
        let encoded = serde_json::to_string(&request).unwrap();
        let decoded: WirePtyListRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, request);

        let reply = WirePtyListReply {
            schema: crate::WIRE_SCHEMA_VERSION,
            terminals: vec![WirePtySummary {
                terminal: 3,
                identity: Some("term-3".into()),
                agent: Some(WirePtyAgentKind::Codex),
                first: 10,
                next: 42,
                status: WirePtyStatus::Running,
            }],
        };
        let encoded = serde_json::to_string(&reply).unwrap();
        let decoded: WirePtyListReply = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, reply);
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WirePtyRead {
    pub target: WirePtyTarget,
    pub cursor: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WirePtyWrite {
    pub target: WirePtyTarget,
    pub bytes: Vec<u8>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WirePtyResize {
    pub target: WirePtyTarget,
    pub size: WirePtySize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WirePtyFocus {
    pub target: WirePtyTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<WirePtySize>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WirePtyStatus {
    Starting,
    Running,
    Exited { code: u32 },
    Failed { detail: String },
}
/// Maximum synthetic VT protocol prefix, independent of stream cursor bytes.
pub const PTY_REPLAY_PRELUDE_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireProgramState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireProgramBlock {
    Permission,
    Question,
    Auth,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireProgramStatus {
    pub id: String,
    pub state: WireProgramState,
    pub app: Option<String>,
    pub kind: Option<WireProgramBlock>,
    pub progress: Option<u8>,
    pub title: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WirePtyOutput {
    pub schema: u32,
    /// First retained byte. `gap` requires an explicit client parser reset.
    pub first: u64,
    pub next: u64,
    pub gap: bool,
    /// Protocol state at `first`, only when reading at/before that boundary.
    /// A fresh/reset parser consumes this before `bytes`; existing parsers do not.
    /// It is not PTY output and must not advance `next`.
    #[serde(default)]
    pub replay_prelude: Vec<u8>,
    pub bytes: Vec<u8>,
    pub status: WirePtyStatus,
    /// Highest-priority live program report, independent of adapter evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_status: Option<WireProgramStatus>,
    /// Semantic adapter evidence; ANSI output never supplies these states.
    #[serde(default)]
    pub agent: Option<WireTerminalAgentSnapshot>,
    /// Whether this observing connection owns explicit terminal focus and resize custody.
    #[serde(default = "default_focus_owned")]
    pub focus_owned: bool,
    /// Authoritative current daemon PTY size, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<WirePtySize>,
}
