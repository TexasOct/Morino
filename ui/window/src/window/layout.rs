//! Adapter between the stored desktop layout and the resource-neutral Dock tree.
use crate::dock::tiling::{Axis, LeafId, Tiling, Topology};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use octarium_ui_plugin_wire::ExternalPayload;

use octarium_domain::workspace::{
    DecodedPanelPayload, DesktopLayout, FocusTarget, LayoutAxis, LayoutFocus, LayoutNode,
    MAX_LAYOUT_NODES, PanelSnapshotInfo, WorkspacePanelPayload, WorkspaceTabKey,
    decode_panel_payload,
};

use super::drag::TabOrder;

#[cfg(test)]
mod tests;

/// Tracks a stable Dock snapshot for the debounced writer. The host supplies
/// the current snapshot and commits it against its restored layout revision.
#[derive(Default)]
pub struct LayoutSaveSchedule {
    saved: Option<DesktopLayout>,
    pending: Option<(DesktopLayout, Instant)>,
}

impl LayoutSaveSchedule {
    pub fn restored(&mut self, layout: DesktopLayout) {
        self.saved = Some(layout);
        self.discard_pending();
    }

    pub fn discard_pending(&mut self) {
        self.pending = None;
    }

    pub fn checkpoint(&mut self, layout: DesktopLayout, now: Instant) {
        self.pending = Some((layout, now));
    }

    pub fn observe(&mut self, layout: DesktopLayout, now: Instant) -> bool {
        if self.saved.as_ref() == Some(&layout) {
            self.discard_pending();
        } else if let Some((pending, since)) = &self.pending
            && pending == &layout
        {
            return now.saturating_duration_since(*since) >= Duration::from_millis(300);
        } else {
            self.checkpoint(layout, now);
        }
        false
    }

    pub fn commit<E>(
        &mut self,
        write: impl FnOnce(&DesktopLayout) -> Result<(), E>,
    ) -> Result<(), E> {
        if let Some((layout, _)) = self.pending.as_ref() {
            write(layout)?;
            self.saved = self.pending.take().map(|(layout, _)| layout);
        }
        Ok(())
    }
}

/// Publication fence and pending presentation effects of an applied layout.
pub struct RestorePublication<W> {
    active: Option<(W, u64)>,
    navigation_pending: Option<W>,
    focus_pending: Option<LayoutFocus>,
}

impl<W> Default for RestorePublication<W> {
    fn default() -> Self {
        Self {
            active: None,
            navigation_pending: None,
            focus_pending: None,
        }
    }
}

impl<W: Clone + PartialEq> RestorePublication<W> {
    pub fn workspace(&self) -> Option<&W> {
        self.active.as_ref().map(|(workspace, _)| workspace)
    }

    pub fn matches(&self, workspace: &W, request: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|(known, authority)| known == workspace && *authority == request)
    }

    pub fn applied(&mut self, workspace: &W, request: u64, layout: &DesktopLayout) {
        self.active = Some((workspace.clone(), request));
        self.navigation_pending = Some(workspace.clone());
        self.focus_pending = Some(layout.focus.clone().unwrap_or(LayoutFocus {
            leaf: layout.active_leaf,
            target: FocusTarget::Pane,
        }));
    }

    pub fn save_navigation<E>(&mut self, save: impl FnOnce(&W) -> Result<(), E>) -> Result<(), E> {
        if let Some(workspace) = self.navigation_pending.as_ref() {
            save(workspace)?;
            self.navigation_pending = None;
        }
        Ok(())
    }

    pub fn restore_focus(
        &mut self,
        active_leaf: u32,
        content_focused: bool,
        restore: impl FnOnce(&LayoutFocus) -> bool,
    ) {
        if let Some(focus) = &self.focus_pending
            && (active_leaf != focus.leaf || content_focused || restore(focus))
        {
            self.focus_pending = None;
        }
    }

    pub fn preserve_focus(&self, layout: &mut DesktopLayout, content_focused: bool) {
        if let Some(focus) = &self.focus_pending
            && focus.leaf == layout.active_leaf
            && !content_focused
        {
            layout.focus = Some(focus.clone());
        }
    }
}

pub fn snapshot(tree: &Tiling) -> DesktopLayout {
    fn encode(node: Topology) -> LayoutNode {
        match node {
            Topology::Leaf(id) => LayoutNode::Leaf {
                id: id.0 as u32,
                tabs: Vec::new(),
                selected: None,
            },
            Topology::Split {
                axis,
                ratio,
                first,
                second,
            } => LayoutNode::Split {
                axis: match axis {
                    Axis::Horizontal => LayoutAxis::Horizontal,
                    Axis::Vertical => LayoutAxis::Vertical,
                },
                ratio,
                first: Box::new(encode(*first)),
                second: Box::new(encode(*second)),
            },
        }
    }
    DesktopLayout {
        version: DesktopLayout::VERSION,
        root: encode(tree.topology()),
        active_leaf: tree.active().0 as u32,
        focus: None,
        closed_session_tab_ids: Vec::new(),
        session_tab_labels: Default::default(),
    }
}

pub struct DockRestore<T> {
    pub tree: Tiling,
    pub leaves: Vec<(LeafId, TabOrder<T>)>,
}

/// One saved tab's payload: a kind this host models, or an envelope a plugin
/// outside the process owns.
#[derive(Clone, Debug, PartialEq)]
pub enum SavedPanel {
    Known(WorkspacePanelPayload),
    External(ExternalPayload),
}

struct SavedLeaf {
    id: LeafId,
    /// Indices refer to the saved leaf, including tabs from newer hosts.
    tabs: Vec<(usize, SavedPanel)>,
    selected: Option<usize>,
}

/// Validate the saved layout before binding tabs. Resolve selection against the
/// original indices and reject duplicate bound tabs before publication.
pub fn restore_for_dock<T: Clone + Eq + std::hash::Hash>(
    layout: &DesktopLayout,
    mut bind_tab: impl FnMut(SavedPanel) -> Result<T, String>,
) -> Result<DockRestore<T>, String> {
    let tree = restore(layout)?;
    let mut saved = Vec::new();
    decode_tabs(
        &layout.root,
        &mut HashSet::new(),
        &mut HashSet::new(),
        &mut saved,
    )?;
    let mut seen = HashSet::new();
    let mut leaves = Vec::with_capacity(saved.len());
    for leaf in saved {
        let mut tabs = TabOrder::default();
        for (index, payload) in leaf.tabs {
            let item = bind_tab(payload)?;
            if !seen.insert(item.clone()) {
                return Err("duplicate saved desktop tab".into());
            }
            if leaf.selected == Some(index) {
                tabs.selected = Some(item.clone());
            }
            tabs.items.push(item);
        }
        leaves.push((leaf.id, tabs));
    }
    Ok(DockRestore { tree, leaves })
}

fn decode_tabs(
    node: &LayoutNode,
    seen: &mut HashSet<WorkspaceTabKey>,
    external_seen: &mut HashSet<(String, String)>,
    leaves: &mut Vec<SavedLeaf>,
) -> Result<(), String> {
    match node {
        LayoutNode::Split { first, second, .. } => {
            decode_tabs(first, seen, external_seen, leaves)?;
            decode_tabs(second, seen, external_seen, leaves)?;
        }
        LayoutNode::Leaf { id, tabs, selected } => {
            let mut leaf = SavedLeaf {
                id: LeafId(*id as usize),
                tabs: Vec::with_capacity(tabs.len()),
                selected: *selected,
            };
            for (index, tab) in tabs.iter().enumerate() {
                let PanelSnapshotInfo::Panel(value) = &tab.info else {
                    return Err("unsupported desktop tab".into());
                };
                let panel = match decode_panel_payload(value).map_err(|e| e.to_string())? {
                    DecodedPanelPayload::Known(payload) => SavedPanel::Known(payload),
                    // A kind this host does not model is a plugin's, so it is
                    // kept when it is a well-formed envelope. Anything else is
                    // a newer host's tab and stays dropped.
                    DecodedPanelPayload::Unknown { raw, .. } => {
                        let Ok(payload) = serde_json::from_value::<ExternalPayload>(raw) else {
                            continue;
                        };
                        if payload.validate().is_err() {
                            continue;
                        }
                        SavedPanel::External(payload)
                    }
                };
                let duplicate = match &panel {
                    SavedPanel::Known(payload) => {
                        if let WorkspacePanelPayload::ManagedTerminal { restore, .. } = payload
                            && restore.kind().is_none()
                        {
                            return Err(
                                "Saved terminal agent is unsupported; original layout retained"
                                    .into(),
                            );
                        }
                        !seen.insert(payload.key())
                    }
                    SavedPanel::External(payload) => !external_seen
                        .insert((payload.kind.as_str().to_owned(), payload.key.clone())),
                };
                if duplicate {
                    return Err("duplicate saved desktop tab".into());
                }
                leaf.tabs.push((index, panel));
            }
            leaves.push(leaf);
        }
    }
    Ok(())
}

pub fn restore(layout: &DesktopLayout) -> Result<Tiling, String> {
    fn decode(node: &LayoutNode) -> Result<Topology, String> {
        Ok(match node {
            LayoutNode::Leaf { id, .. } => {
                let index = usize::try_from(*id).map_err(|_| "desktop leaf id overflow")?;
                // Live leaves index a bounded registry. Reject sparse disk IDs
                // before the window allocates any native slots.
                if index >= MAX_LAYOUT_NODES {
                    return Err("desktop leaf id exceeds native registry limit".into());
                }
                Topology::Leaf(LeafId(index))
            }
            LayoutNode::Split {
                axis,
                ratio,
                first,
                second,
            } => Topology::Split {
                axis: match axis {
                    LayoutAxis::Horizontal => Axis::Horizontal,
                    LayoutAxis::Vertical => Axis::Vertical,
                },
                ratio: *ratio,
                first: Box::new(decode(first)?),
                second: Box::new(decode(second)?),
            },
        })
    }
    layout.validate()?;
    let active = LeafId(layout.active_leaf as usize);
    Tiling::from_topology(decode(&layout.root)?, active)
        .ok_or_else(|| "invalid desktop dock topology".into())
}
