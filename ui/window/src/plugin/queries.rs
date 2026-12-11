//! Generic window questions a plugin asks through the event bus.
//!
//! A feature that needs to know which tab is selected, or where a tab is
//! placed, asks one of these instead of depending on a client-specific host
//! trait. The window answers them; no feature type crosses the boundary.

use octarium_api::WorkspaceKey;

use crate::dock::tiling::LeafId;

use super::TabItem;

/// Which tab is selected in `leaf` of `workspace`.
///
/// Answer: `Option<TabItem>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedTab {
    pub workspace: WorkspaceKey,
    pub leaf: LeafId,
}

/// Where `item` is placed.
///
/// Answer: `Option<(WorkspaceKey, LeafId)>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabPlacement {
    pub item: TabItem,
}

/// Whether `item` is the selected tab of its leaf.
///
/// Answer: `bool`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabSelected {
    pub item: TabItem,
}

/// Whether a tab of `kind` is open in `workspace`.
///
/// Answer: `bool`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabOpen {
    pub workspace: WorkspaceKey,
    pub kind: octarium_ui_plugin_wire::KindId,
}

#[cfg(test)]
mod tests {
    use octarium_ui_plugin_wire::KindId;

    use super::*;

    #[test]
    fn queries_are_plain_identity_values() {
        let item = TabItem::bare(super::super::TabKey::new(
            KindId::from_static("demo"),
            "one",
        ));
        assert_eq!(TabSelected { item: item.clone() }, TabSelected { item });
        assert_eq!(
            TabPlacement {
                item: TabItem::bare(super::super::TabKey::new(
                    KindId::from_static("demo"),
                    "one"
                ))
            },
            TabPlacement {
                item: TabItem::bare(super::super::TabKey::new(
                    KindId::from_static("demo"),
                    "one"
                ))
            }
        );
    }
}
