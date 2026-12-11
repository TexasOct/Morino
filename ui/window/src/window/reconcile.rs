//! Staging observed rows into Dock placements.
//!
//! A kind answers which of its rows the window now observes. This module owns
//! what one observation means for the open dock: a present row keeps or gains
//! its tab and resource slot, a retired row loses both.
use std::borrow::Cow;

use octarium_api::WorkspaceKey;

use crate::{
    dock::tiling::LeafId,
    placement::{Placements, ResourcePlacementId},
    plugin::{ResourceId, TabItem},
};

/// One observed row's effect on the open dock.
#[derive(Clone, Debug)]
pub struct Observed {
    pub item: TabItem,
    pub resource: ResourceId,
    /// The row retired: drop its tab and resource slot.
    pub retire: bool,
    /// Remember a retired tab as explicitly closed so it does not reopen.
    pub remember_closed: bool,
}

impl Observed {
    /// The row is present: its tab stays open and its resource stays placed.
    pub fn present(item: TabItem, resource: ResourceId) -> Self {
        Self {
            item,
            resource,
            retire: false,
            remember_closed: false,
        }
    }

    /// The row retired. `remember_closed` also records it in the window's
    /// explicit-close memory.
    pub fn retire(item: TabItem, resource: ResourceId, remember_closed: bool) -> Self {
        Self {
            item,
            resource,
            retire: true,
            remember_closed,
        }
    }
}

/// Stage observations onto a copy-on-write placement map and report whether
/// anything changed. `select_default` lets the first observed row select an
/// empty destination leaf.
pub fn stage<'a>(
    placements: &mut Cow<'a, Placements>,
    workspace: &WorkspaceKey,
    active: LeafId,
    leaves: &[LeafId],
    select_default: bool,
    observed: impl IntoIterator<Item = Observed>,
    mut remember_closed: impl FnMut(TabItem),
) -> bool {
    let mut changed = false;
    for entry in observed {
        let is = |item: &TabItem| item == &entry.item;
        if entry.retire {
            let target = ResourcePlacementId {
                workspace: workspace.clone(),
                resource: entry.resource,
            };
            let has_tab = placements.destinations.iter().any(|((key, _), tabs)| {
                key == workspace
                    && (tabs.items.iter().any(is) || tabs.selected.as_ref().is_some_and(is))
            });
            let has_resource = placements
                .resources
                .keys()
                .any(|known| placements.replaces(&target, known));
            if has_tab || has_resource {
                let next = placements.to_mut();
                for ((key, _), tabs) in &mut next.destinations {
                    if key != workspace {
                        continue;
                    }
                    let before = tabs.items.len();
                    tabs.items.retain(|known| !is(known));
                    changed |= before != tabs.items.len();
                    if tabs.selected.as_ref().is_some_and(is) {
                        tabs.selected = tabs.items.first().cloned();
                    }
                }
                let retired: Vec<_> = next
                    .resources
                    .keys()
                    .filter(|known| next.replaces(&target, known))
                    .cloned()
                    .collect();
                for known in retired {
                    next.resources.remove(&known);
                }
            }
            if entry.remember_closed {
                remember_closed(entry.item);
            }
            continue;
        }
        let located = placements
            .destinations
            .iter()
            .find_map(|((key, leaf), tabs)| {
                (key == workspace && leaves.contains(leaf) && tabs.items.iter().any(is))
                    .then_some((*leaf, tabs.selected.is_none()))
            });
        let leaf = located.map_or(active, |(leaf, _)| leaf);
        if located.is_none() || (select_default && located.is_some_and(|(_, empty)| empty)) {
            let tabs = placements
                .to_mut()
                .destinations
                .entry((workspace.clone(), leaf))
                .or_default();
            if !tabs.items.iter().any(is) {
                tabs.items.push(entry.item.clone());
                changed = true;
            }
            if select_default && tabs.selected.is_none() {
                tabs.selected = Some(entry.item.clone());
                changed = true;
            }
        }
        let resource = ResourcePlacementId {
            workspace: workspace.clone(),
            resource: entry.resource,
        };
        if placements.resources.get(&resource) != Some(&leaf) {
            placements.to_mut().place_resource(resource, leaf);
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;

    fn workspace() -> WorkspaceKey {
        WorkspaceKey {
            backend: BackendId::parse("backend").expect("backend"),
            workspace: WorkspaceId::parse("project").expect("workspace"),
        }
    }

    fn resource(key: &str) -> ResourceId {
        ResourceId::new(octarium_ui_plugin_wire::KindId::from_static("demo"), key)
    }

    fn item(key: &str) -> TabItem {
        TabItem::bare(crate::plugin::TabKey::new(
            octarium_ui_plugin_wire::KindId::from_static("demo"),
            key,
        ))
    }

    #[test]
    fn a_present_row_gains_one_tab_and_resource_slot() {
        let mut placements = Cow::Owned(Placements::default());
        let changed = stage(
            &mut placements,
            &workspace(),
            LeafId(0),
            &[LeafId(0)],
            true,
            [Observed::present(item("one"), resource("one"))],
            |_| {},
        );
        assert!(changed);
        let tabs = placements
            .destinations
            .get(&(workspace(), LeafId(0)))
            .expect("destination");
        assert_eq!(tabs.items, vec![item("one")]);
        assert_eq!(tabs.selected, Some(item("one")));
        assert_eq!(placements.resources.len(), 1);
    }

    /// The app installs a kind-owned logical identity; a session owner is the
    /// session id, so a later incarnation replaces the earlier slot.
    fn logical(resource: &ResourceId) -> Option<crate::plugin::ResourceId> {
        Some(crate::plugin::ResourceId::new(
            octarium_ui_plugin_wire::KindId::from_static("demo"),
            resource.key.clone(),
        ))
    }

    #[test]
    fn a_retired_row_drops_its_tab_and_every_incarnation_of_its_slot() {
        let mut placements = Cow::Owned(Placements::default().with_logical(logical));
        stage(
            &mut placements,
            &workspace(),
            LeafId(0),
            &[LeafId(0)],
            true,
            [Observed::present(item("one"), resource("one"))],
            |_| {},
        );
        let mut remembered = Vec::new();
        let changed = stage(
            &mut placements,
            &workspace(),
            LeafId(0),
            &[LeafId(0)],
            true,
            [Observed::retire(item("one"), resource("one"), true)],
            |item| remembered.push(item),
        );
        assert!(changed);
        assert!(
            placements.destinations[&(workspace(), LeafId(0))]
                .items
                .is_empty()
        );
        assert!(placements.resources.is_empty());
        assert_eq!(remembered, vec![item("one")]);
    }
}
