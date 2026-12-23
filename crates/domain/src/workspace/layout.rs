//! Resource-neutral persisted Dock wire values.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{PanelPayloadError, WorkspacePanelPayload};

pub const DOCK_STATE_VERSION: usize = 1;

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct DockSnapshot {
    #[serde(default)]
    pub version: Option<usize>,
    pub center: PanelSnapshot,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_dock: Option<SideDockSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_dock: Option<SideDockSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom_dock: Option<SideDockSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PanelSnapshot {
    pub panel_name: String,
    pub children: Vec<PanelSnapshot>,
    pub info: PanelSnapshotInfo,
}

impl Default for PanelSnapshot {
    fn default() -> Self {
        Self {
            panel_name: String::new(),
            children: Vec::new(),
            info: PanelSnapshotInfo::Panel(Value::Null),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum PanelSnapshotInfo {
    #[serde(rename = "stack")]
    Stack { sizes: Vec<f32>, axis: usize },
    #[serde(rename = "tabs")]
    Tabs { active_index: usize },
    #[serde(rename = "panel")]
    Panel(Value),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SideDockSnapshot {
    pub panel: PanelSnapshot,
    pub placement: DockSidePlacement,
    pub size: f32,
    pub open: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum DockSidePlacement {
    Center,
    Left,
    Bottom,
    Right,
}

/// Encode a tab kind this crate does not model.
///
/// The fields are carried verbatim under a `kind` header, so a newer host can
/// persist its own panels and older hosts decode them as
/// `DecodedPanelPayload::Unknown` instead of rejecting the layout.
pub fn encode_open_panel(
    kind: &str,
    fields: serde_json::Map<String, Value>,
) -> Result<PanelSnapshot, PanelPayloadError> {
    if kind.is_empty() || kind.len() > 64 || kind.chars().any(char::is_control) {
        return Err(PanelPayloadError::MissingKind);
    }
    let mut object = fields;
    object.insert("kind".to_owned(), Value::String(kind.to_owned()));
    Ok(PanelSnapshot {
        panel_name: kind.to_owned(),
        children: Vec::new(),
        info: PanelSnapshotInfo::Panel(Value::Object(object)),
    })
}

/// A saved panel this host does not model.
///
/// The payload is written verbatim, so a plugin's own schema round-trips through
/// a host that never read it. `kind` becomes the panel name, which is what the
/// layout file indexes panels by.
pub fn encode_panel_snapshot_raw(kind: &str, payload: Value) -> PanelSnapshot {
    PanelSnapshot {
        panel_name: kind.to_owned(),
        children: Vec::new(),
        info: PanelSnapshotInfo::Panel(payload),
    }
}

pub fn encode_panel_snapshot(payload: &WorkspacePanelPayload) -> PanelSnapshot {
    PanelSnapshot {
        panel_name: payload.panel_name().to_owned(),
        children: Vec::new(),
        info: PanelSnapshotInfo::Panel(super::encode_panel_payload(payload)),
    }
}
