//! The tiling stage: one pane card per visible leaf, with a tab strip and
//! the inline body only when the selected instance is `MountMode::Inline`.

use crate::{
    frame::state::{FrameState, LeafId},
    plugin::ResourceKey,
    plugin::{MountMode, SurfaceSlot},
};

/// One tab as the strip draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct TabModel {
    pub resource: ResourceKey,
    pub title: String,
    pub dirty: bool,
    pub selected: bool,
}

/// One leaf's card.
#[derive(Clone, Debug, PartialEq)]
pub struct PaneCardModel {
    pub leaf: LeafId,
    pub rect: [f32; 4],
    pub active: bool,
    /// Hidden while this single-tab leaf is lifted out during live drag preview.
    pub hidden: bool,
    pub tabs: Vec<TabModel>,
    /// The body rendered inline under the tab strip, when the selected
    /// instance is an inline panel. Retained instances are absent here.
    pub inline: Option<ResourceKey>,
}

/// Project every visible leaf into a card model.
pub fn pane_cards(frame: &FrameState) -> Vec<PaneCardModel> {
    let mut rects = frame.projected_leaf_rects();
    let hidden_leaf = frame.drag_hidden_leaf();
    if let Some(hidden) = hidden_leaf {
        rects
            .entry(hidden)
            .or_insert_with(|| frame.leaf_rect(hidden).unwrap_or_default());
    }
    let mut cards = Vec::new();
    for (leaf, rect) in rects {
        let Some(pane) = frame.pane(leaf) else {
            continue;
        };
        let tabs = pane
            .items
            .iter()
            .map(|resource| {
                let presentation = frame
                    .instance_for_resource(resource)
                    .and_then(|instance| instance.instance.tab_presentation());
                TabModel {
                    resource: resource.clone(),
                    title: presentation
                        .as_ref()
                        .map(|presentation| presentation.title.get())
                        .unwrap_or_else(|| resource.key.clone()),
                    dirty: presentation
                        .as_ref()
                        .map(|presentation| presentation.dirty.get())
                        .unwrap_or(false),
                    selected: pane.selected.as_ref() == Some(resource),
                }
            })
            .collect();
        let inline = pane.selected.as_ref().and_then(|selected| {
            let instance = frame.instance_for_resource(selected)?;
            let descriptor = frame.registry().descriptor(instance.kind)?;
            (descriptor.slot == SurfaceSlot::Tiling && descriptor.mount_mode == MountMode::Inline)
                .then(|| selected.clone())
        });
        cards.push(PaneCardModel {
            leaf,
            rect,
            active: frame.active_leaf() == leaf,
            hidden: hidden_leaf == Some(leaf),
            tabs,
            inline,
        });
    }
    cards
}
