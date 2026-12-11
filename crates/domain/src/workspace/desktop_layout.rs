//! Device-local desktop layout values. No native handles or runtime epochs.
use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::{
    DecodedPanelPayload, MAX_LAYOUT_DEPTH, MAX_LAYOUT_NODES, MAX_OPEN_TABS, PanelSnapshot,
    PanelSnapshotInfo, TerminalAgentKind, WorkspacePanelPayload, decode_panel_payload,
};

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
    pub closed_session_tab_ids: Vec<crate::SessionId>,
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
mod tests;
