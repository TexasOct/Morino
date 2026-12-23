//! Device-local desktop layout values. No native handles or runtime epochs.
use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::{
    dock::{
        DecodedPanelPayload, MAX_LAYOUT_DEPTH, MAX_LAYOUT_NODES, MAX_OPEN_TABS,
        WorkspacePanelPayload, decode_panel_payload,
    },
    layout::{PanelSnapshot, PanelSnapshotInfo},
    terminal::TerminalAgentKind,
};
use crate::session::identity::SessionId;

/// Separate from the legacy dock wire format; adapters rebuild live UI owners.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopLayout {
    pub version: u32,
    pub root: LayoutNode,
    pub active_leaf: u32,
    pub focus: Option<LayoutFocus>,
    /// Closed history remains discoverable, but is not automatically reopened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed_session_tab_ids: Vec<SessionId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub session_tab_labels: SessionTabLabels,
}

/// Workspace-relative session IDs and last observed labels. Display only:
/// these do not authorize opening a session or identify a live incarnation.
pub type SessionTabLabels = BTreeMap<String, SessionTabLabel>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionTabLabel {
    pub title: String,
    pub agent: Option<TerminalAgentKind>,
}

impl SessionTabLabel {
    pub const MAX_TITLE_BYTES: usize = 256;

    pub fn new(title: &str, agent: Option<TerminalAgentKind>) -> Option<Self> {
        let title = title.trim();
        let title = if title == "Untitled session" {
            ""
        } else {
            title
        };
        let title = &title[..title.floor_char_boundary(Self::MAX_TITLE_BYTES)];
        (!title.is_empty() || agent.is_some()).then(|| Self {
            title: title.to_owned(),
            agent,
        })
    }
}

pub fn valid_session_tab_labels(labels: &SessionTabLabels) -> bool {
    labels.len() <= MAX_OPEN_TABS
        && labels
            .values()
            .all(|label| label.title.len() <= SessionTabLabel::MAX_TITLE_BYTES)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum LayoutNode {
    Leaf {
        id: u32,
        tabs: Vec<PanelSnapshot>,
        selected: Option<usize>,
    },
    Split {
        axis: LayoutAxis,
        ratio: f32,
        first: Box<LayoutNode>,
        second: Box<LayoutNode>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayoutAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayoutFocus {
    pub leaf: u32,
    pub target: FocusTarget,
}

/// Intent only: native focus requires a mounted, identity-validated host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FocusTarget {
    Pane,
    Composer,
    Editor,
    Terminal,
    Reading,
}

impl DesktopLayout {
    pub const VERSION: u32 = 1;

    /// Bound work before a frontend allocates live panes. Panel payload validation
    /// remains owned by the existing workspace snapshot adapter.
    pub fn validate(&self) -> Result<(), String> {
        if self.version != Self::VERSION {
            return Err("unsupported desktop layout version".into());
        }
        if self.closed_session_tab_ids.len() > MAX_OPEN_TABS
            || self
                .closed_session_tab_ids
                .iter()
                .collect::<HashSet<_>>()
                .len()
                != self.closed_session_tab_ids.len()
        {
            return Err("invalid closed desktop session tabs".into());
        }
        if !valid_session_tab_labels(&self.session_tab_labels) {
            return Err("invalid desktop session tab labels".into());
        }
        let mut ids = HashSet::new();
        let mut nodes = 0;
        let mut tabs = 0;
        self.root.validate(0, &mut nodes, &mut tabs, &mut ids)?;
        if !ids.contains(&self.active_leaf)
            || self
                .focus
                .as_ref()
                .is_some_and(|focus| focus.leaf != self.active_leaf || !ids.contains(&focus.leaf))
        {
            return Err("desktop layout focus references an inactive or missing leaf".into());
        }
        Ok(())
    }
}

impl LayoutNode {
    fn validate(
        &self,
        depth: usize,
        nodes: &mut usize,
        tabs: &mut usize,
        ids: &mut HashSet<u32>,
    ) -> Result<(), String> {
        *nodes += 1;
        if depth > MAX_LAYOUT_DEPTH || *nodes > MAX_LAYOUT_NODES {
            return Err("desktop layout exceeds structural limits".into());
        }
        match self {
            Self::Leaf {
                id,
                tabs: items,
                selected,
            } => {
                if !ids.insert(*id)
                    || selected.is_some_and(|index| index >= items.len())
                    || (!items.is_empty() && selected.is_none())
                {
                    return Err("invalid desktop layout leaf".into());
                }
                // A tab is a single resource, not another layout subtree.
                for item in items {
                    if !item.children.is_empty() {
                        return Err("desktop layout tab contains nested panels".into());
                    }
                    let PanelSnapshotInfo::Panel(payload) = &item.info else {
                        return Err("desktop layout tab is not a resource panel".into());
                    };
                    // A feature-owned envelope is opaque to this host.
                    if super::dock::decode_panel_envelope(payload).is_some() {
                        *tabs += 1;
                        if *tabs > MAX_OPEN_TABS {
                            return Err("invalid desktop layout leaf".into());
                        }
                        continue;
                    }
                    let decoded =
                        decode_panel_payload(payload).map_err(|error| error.to_string())?;
                    if !matches!(
                        &decoded,
                        DecodedPanelPayload::Known(
                            WorkspacePanelPayload::Terminal(_)
                                | WorkspacePanelPayload::ManagedTerminal { .. }
                        )
                    ) {
                        *tabs += 1;
                        if *tabs > MAX_OPEN_TABS {
                            return Err("invalid desktop layout leaf".into());
                        }
                    }
                    if let DecodedPanelPayload::Known(known) = decoded
                        && known.panel_name() != item.panel_name
                    {
                        return Err("desktop layout panel name mismatch".into());
                    }
                }
            }
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                if !ratio.is_finite() || !(0.0..=1.0).contains(ratio) {
                    return Err("invalid desktop split ratio".into());
                }
                first.validate(depth + 1, nodes, tabs, ids)?;
                second.validate(depth + 1, nodes, tabs, ids)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::identity::SessionId;

    fn leaf(id: u32) -> LayoutNode {
        LayoutNode::Leaf {
            id,
            tabs: vec![],
            selected: None,
        }
    }
    fn layout() -> DesktopLayout {
        DesktopLayout {
            version: DesktopLayout::VERSION,
            root: LayoutNode::Split {
                axis: LayoutAxis::Horizontal,
                ratio: 0.4,
                first: Box::new(leaf(0)),
                second: Box::new(leaf(1)),
            },
            closed_session_tab_ids: Vec::new(),
            session_tab_labels: Default::default(),
            active_leaf: 1,
            focus: Some(LayoutFocus {
                leaf: 1,
                target: FocusTarget::Composer,
            }),
        }
    }
    #[test]
    fn terminal_tabs_do_not_consume_the_non_terminal_tab_budget() {
        use crate::workspace::{
            dock::{WorkspacePanelPayload, encode_panel_payload},
            identity::{WorkspaceFileId, WorkspaceTerminalId},
            layout::{PanelSnapshot, PanelSnapshotInfo},
            terminal::{TerminalAgentKind, TerminalAgentRestore},
        };
        let mut source = layout();
        let tabs = (0..MAX_OPEN_TABS + 1)
            .map(|i| {
                let payload = if i % 2 == 0 {
                    WorkspacePanelPayload::Terminal(WorkspaceTerminalId::new())
                } else {
                    WorkspacePanelPayload::ManagedTerminal {
                        id: WorkspaceTerminalId::new(),
                        restore: TerminalAgentRestore::new(TerminalAgentKind::Pi),
                    }
                };
                PanelSnapshot {
                    panel_name: payload.panel_name().into(),
                    children: vec![],
                    info: PanelSnapshotInfo::Panel(encode_panel_payload(&payload)),
                }
            })
            .collect();
        source.root = LayoutNode::Leaf {
            id: 1,
            tabs,
            selected: Some(0),
        };
        source.validate().unwrap();
        if let LayoutNode::Leaf { tabs, .. } = &mut source.root {
            *tabs = (0..MAX_OPEN_TABS + 1)
                .map(|i| {
                    let payload = WorkspacePanelPayload::File(
                        WorkspaceFileId::new(format!("{i}.rs")).unwrap(),
                    );
                    PanelSnapshot {
                        panel_name: payload.panel_name().into(),
                        children: vec![],
                        info: PanelSnapshotInfo::Panel(encode_panel_payload(&payload)),
                    }
                })
                .collect();
        }
        assert!(source.validate().is_err());
    }

    #[test]
    fn roundtrip_preserves_tree_and_focus_intent() {
        let source = layout();
        source.validate().unwrap();
        let encoded = serde_json::to_vec(&source).unwrap();
        let restored: DesktopLayout = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(source, restored);
        restored.validate().unwrap();
    }
    #[test]
    fn rejects_duplicate_ids_missing_focus_and_invalid_ratios() {
        let mut source = layout();
        source.active_leaf = 99;
        assert!(source.validate().is_err());
        source = layout();
        source.focus.as_mut().unwrap().leaf = 0;
        assert!(source.validate().is_err());
        for ratio in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
            source = layout();
            if let LayoutNode::Split { ratio: value, .. } = &mut source.root {
                *value = ratio;
            }
            assert!(source.validate().is_err());
        }
        source = layout();
        if let LayoutNode::Split { second, .. } = &mut source.root {
            **second = leaf(0);
        }
        assert!(source.validate().is_err());
    }
    #[test]
    fn closed_history_is_optional_roundtrips_and_rejects_duplicates() {
        let mut source = layout();
        let old = serde_json::to_value(&source).unwrap();
        assert!(old.get("closedSessionTabIds").is_none());
        assert!(
            serde_json::from_value::<DesktopLayout>(old)
                .unwrap()
                .closed_session_tab_ids
                .is_empty()
        );
        source
            .closed_session_tab_ids
            .push(SessionId("closed".into()));
        source.validate().unwrap();
        let restored: DesktopLayout =
            serde_json::from_slice(&serde_json::to_vec(&source).unwrap()).unwrap();
        assert_eq!(restored, source);
        source
            .closed_session_tab_ids
            .push(SessionId("closed".into()));
        assert!(source.validate().is_err());
    }

    #[test]
    fn rejects_bad_selection_and_excessive_depth() {
        let mut source = layout();
        source.root = LayoutNode::Leaf {
            id: 1,
            tabs: vec![],
            selected: Some(0),
        };
        assert!(source.validate().is_err());
        source = layout();
        for id in 2..40 {
            source.root = LayoutNode::Split {
                axis: LayoutAxis::Vertical,
                ratio: 0.5,
                first: Box::new(source.root),
                second: Box::new(leaf(id)),
            };
        }
        assert!(source.validate().is_err());
    }
}
