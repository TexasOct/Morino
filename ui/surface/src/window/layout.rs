//! Adapter between the stored desktop layout and the resource-neutral Dock tree.
use crate::dock::tiling::{Axis, LeafId, Tiling, Topology};
use octarium_domain::workspace::{DesktopLayout, LayoutAxis, LayoutNode, MAX_LAYOUT_NODES};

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
