use std::{collections::HashSet, num::NonZeroU64};

use octarium_api::BackendError;
use octarium_domain::workspace::{
    FocusTarget, SessionTabLabels, WorkspaceFileId, WorkspaceTabKey, valid_session_tab_labels,
};
use serde::{Deserialize, Serialize};

use super::document::invalid;

macro_rules! layout_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub NonZeroU64);
    };
}

layout_id!(PaneId);
layout_id!(SplitId);
layout_id!(TabId);

/// Client-local fence for a layout's lifetime, not a daemon generation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LayoutEpoch(pub u64);

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayoutRecord {
    pub epoch: LayoutEpoch,
    /// True after local reference clearance, until the controller reopens writes.
    pub cleared: bool,
    pub layout: WorkspaceLayout,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceLayout {
    pub panes: PaneTree,
    /// Restoration intent, never a native responder handle.
    pub active_pane: PaneId,
    pub content_focus: Option<FocusTarget>,
    pub closed_sessions: Vec<octarium_domain::SessionId>,
    #[serde(default, skip_serializing_if = "SessionTabLabels::is_empty")]
    pub session_tab_labels: SessionTabLabels,
    pub parked: Vec<Tab>,
    /// Order among regions on the same edge. Content itself always fills the center.
    pub regions: Vec<Region>,
    pub inspector_page: InspectorPage,
    pub expanded_directories: Vec<WorkspaceFileId>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PaneTree {
    Pane {
        id: PaneId,
        tabs: Vec<Tab>,
        selected: Option<TabId>,
    },
    Split {
        id: SplitId,
        axis: SplitAxis,
        /// Share of the available size for `first`, in thousandths (1..=999).
        first_share: u16,
        first: Box<PaneTree>,
        second: Box<PaneTree>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SplitAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tab {
    pub id: TabId,
    pub content: TabContent,
}

/// References are relative to the layout's WorkspaceKey; none grants access.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum TabContent {
    Workspace {
        target: WorkspaceTabKey,
    },
    Preview {
        file: WorkspaceFileId,
    },
    GitDiff {
        file: WorkspaceFileId,
    },
    Git,
    Browser {
        id: octarium_domain::workspace::BrowserTabId,
        url: Option<octarium_domain::workspace::BrowserUrl>,
    },
    ManagedTerminal {
        id: octarium_domain::workspace::WorkspaceTerminalId,
        restore: octarium_domain::workspace::TerminalAgentRestore,
    },
    /// A plugin-owned tab; the store keeps its envelope verbatim.
    Opaque {
        owner_kind: String,
        schema: u32,
        payload: serde_json::Value,
    },
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RegionId {
    Inspector,
    Files,
    Git,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DockEdge {
    Left,
    Right,
    Bottom,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Region {
    pub id: RegionId,
    pub edge: DockEdge,
    pub visible: bool,
    /// Preferred size on this edge in logical px, never a responsive measurement.
    pub preferred_extent: u16,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InspectorPage {
    #[default]
    Overview,
    Files,
    Git,
    Subagents,
}

impl Default for WorkspaceLayout {
    fn default() -> Self {
        Self {
            panes: PaneTree::Pane {
                id: PaneId(NonZeroU64::MIN),
                tabs: Vec::new(),
                selected: None,
            },
            active_pane: PaneId(NonZeroU64::MIN),
            content_focus: None,
            closed_sessions: Vec::new(),
            session_tab_labels: SessionTabLabels::new(),
            parked: Vec::new(),
            regions: vec![
                Region {
                    id: RegionId::Files,
                    edge: DockEdge::Left,
                    visible: true,
                    preferred_extent: 240,
                },
                Region {
                    id: RegionId::Git,
                    edge: DockEdge::Left,
                    visible: false,
                    preferred_extent: 240,
                },
                Region {
                    id: RegionId::Inspector,
                    edge: DockEdge::Right,
                    visible: true,
                    preferred_extent: 320,
                },
            ],
            inspector_page: InspectorPage::default(),
            expanded_directories: Vec::new(),
        }
    }
}

mod dock;

impl WorkspaceLayout {
    pub fn desktop(&self) -> Result<octarium_domain::workspace::DesktopLayout, String> {
        dock::desktop(self)
    }

    pub fn with_desktop(
        &self,
        desktop: &octarium_domain::workspace::DesktopLayout,
    ) -> Result<Self, String> {
        dock::update(self, desktop)
    }

    pub fn validate(&self) -> Result<(), BackendError> {
        validate(self, false)
    }
}

impl LayoutRecord {
    pub fn admits_checkpoint(
        restored: &crate::store::Versioned<Self>,
        current: &crate::store::Versioned<Self>,
    ) -> Result<(), String> {
        dock::admits_checkpoint(restored, current)
    }

    pub(super) fn validate(&self) -> Result<(), BackendError> {
        if self.cleared && self.epoch == LayoutEpoch::default() {
            return Err(invalid("cleared layout is missing its write fence"));
        }
        validate(&self.layout, self.cleared)
    }

    pub(super) fn clear_tabs(&mut self) {
        fn clear(tree: &mut PaneTree) {
            match tree {
                PaneTree::Pane { tabs, selected, .. } => {
                    tabs.clear();
                    *selected = None;
                }
                PaneTree::Split { first, second, .. } => {
                    clear(first);
                    clear(second);
                }
            }
        }
        clear(&mut self.layout.panes);
        self.layout.parked.clear();
        self.layout.content_focus = None;
        self.layout.closed_sessions.clear();
        self.layout.session_tab_labels.clear();
    }
}

fn validate(layout: &WorkspaceLayout, cleared: bool) -> Result<(), BackendError> {
    let mut regions = HashSet::new();
    if layout.regions.len() != 3
        || layout.regions.iter().any(|region| {
            !regions.insert(region.id) || !(1..=16_384).contains(&region.preferred_extent)
        })
    {
        return Err(invalid("invalid content regions"));
    }
    let mut directories = HashSet::new();
    if layout
        .expanded_directories
        .iter()
        .any(|dir| !directories.insert(dir))
    {
        return Err(invalid("duplicate expanded directory"));
    }
    let mut panes = HashSet::new();
    let mut splits = HashSet::new();
    let mut tabs = HashSet::new();
    let mut stack = vec![(&layout.panes, 0)];
    while let Some((tree, depth)) = stack.pop() {
        if depth > 16 {
            return Err(invalid("content split tree is too deep"));
        }
        match tree {
            PaneTree::Pane {
                id,
                tabs: pane_tabs,
                selected,
            } => {
                if !panes.insert(*id)
                    || (cleared && !pane_tabs.is_empty())
                    || match selected {
                        Some(id) => !pane_tabs.iter().any(|tab| tab.id == *id),
                        None => !pane_tabs.is_empty(),
                    }
                    || pane_tabs.iter().any(|tab| !tabs.insert(tab.id))
                {
                    return Err(invalid("invalid pane identity, tab identity or selection"));
                }
            }
            PaneTree::Split {
                id,
                first_share,
                first,
                second,
                ..
            } => {
                if !splits.insert(*id) || !(1..=999).contains(first_share) {
                    return Err(invalid("invalid split identity or share"));
                }
                stack.push((first, depth + 1));
                stack.push((second, depth + 1));
            }
        }
    }
    if !panes.contains(&layout.active_pane)
        || layout.closed_sessions.len() > octarium_domain::workspace::MAX_OPEN_TABS
        || layout.closed_sessions.iter().collect::<HashSet<_>>().len()
            != layout.closed_sessions.len()
        || (cleared && (!layout.closed_sessions.is_empty() || layout.content_focus.is_some()))
    {
        return Err(invalid("invalid layout focus or closed session inventory"));
    }
    if !valid_session_tab_labels(&layout.session_tab_labels)
        || (cleared && !layout.session_tab_labels.is_empty())
    {
        return Err(invalid("invalid session tab labels"));
    }
    if (cleared && !layout.parked.is_empty())
        || layout.parked.iter().any(|tab| !tabs.insert(tab.id))
    {
        return Err(invalid("invalid parked tabs"));
    }
    Ok(())
}
