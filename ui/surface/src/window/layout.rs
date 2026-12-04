//! Adapter between the stored desktop layout and the resource-neutral Dock tree.
use crate::dock::tiling::{Axis, LeafId, Tiling, Topology};
use std::collections::HashSet;

use octarium_domain::workspace::{
    DecodedPanelPayload, DesktopLayout, LayoutAxis, LayoutNode, MAX_LAYOUT_NODES,
    PanelSnapshotInfo, WorkspacePanelPayload, WorkspaceTabKey, decode_panel_payload,
};

#[cfg(test)]
mod tests;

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

pub struct DockRestore {
    pub tree: Tiling,
    pub leaves: Vec<SavedLeaf>,
}

pub struct SavedLeaf {
    pub id: LeafId,
    /// Indices refer to the saved leaf, including tabs from newer hosts.
    pub tabs: Vec<(usize, WorkspacePanelPayload)>,
    pub selected: Option<usize>,
}

/// Decode every saved tab before a host creates resources or publishes the Dock.
pub fn restore_for_dock(layout: &DesktopLayout) -> Result<DockRestore, String> {
    let tree = restore(layout)?;
    let mut leaves = Vec::new();
    decode_tabs(&layout.root, &mut HashSet::new(), &mut leaves)?;
    Ok(DockRestore { tree, leaves })
}

fn decode_tabs(
    node: &LayoutNode,
    seen: &mut HashSet<WorkspaceTabKey>,
    leaves: &mut Vec<SavedLeaf>,
) -> Result<(), String> {
    match node {
        LayoutNode::Split { first, second, .. } => {
            decode_tabs(first, seen, leaves)?;
            decode_tabs(second, seen, leaves)?;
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
                let payload = match decode_panel_payload(value).map_err(|e| e.to_string())? {
                    DecodedPanelPayload::Known(payload) => payload,
                    // A newer host may have saved a kind this version cannot mount.
                    DecodedPanelPayload::Unknown { .. } => continue,
                };
                if let WorkspacePanelPayload::ManagedTerminal { restore, .. } = &payload
                    && restore.kind().is_none()
                {
                    return Err(
                        "Saved terminal agent is unsupported; original layout retained".into(),
                    );
                }
                if !seen.insert(payload.key()) {
                    return Err("duplicate saved desktop tab".into());
                }
                leaf.tabs.push((index, payload));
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
