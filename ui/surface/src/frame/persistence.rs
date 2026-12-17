//! Schema V2 layout persistence.
//!
//! The document is business-agnostic: kinds are strings resolved against the
//! installed catalog on restore. A document of another version is refused
//! whole; the client then falls back to its default layout. There is no
//! migration path by design.

use std::collections::BTreeMap;

use crate::{
    frame::state::{FrameState, LeafId, PaneState, SplitAxis, TilingNode},
    plugin::ResourceKey,
};

/// The only schema this kernel reads or writes.
pub const SCHEMA_VERSION: u32 = 2;

/// Maximum opaque feature label bytes persisted per resource.
pub const MAX_PERSISTED_LABEL_BYTES: usize = 2048;

/// One resource in the document; `kind` is resolved to `&'static str` from
/// the registry when the document is read.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PersistedResource {
    pub kind: String,
    pub key: String,
    /// Opaque feature-owned presentation label captured for cold restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl PersistedResource {
    pub fn from_resource(resource: &ResourceKey) -> Self {
        Self {
            kind: resource.kind.to_owned(),
            key: resource.key.clone(),
            label: None,
        }
    }

    pub fn to_resource(&self, kind: &'static str) -> ResourceKey {
        ResourceKey::new(kind, self.key.clone())
    }
}

impl From<&ResourceKey> for PersistedResource {
    fn from(resource: &ResourceKey) -> Self {
        Self::from_resource(resource)
    }
}

/// Serialized tiling tree.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum TilingSnapshot {
    Leaf {
        leaf_id: LeafId,
    },
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<TilingSnapshot>,
        second: Box<TilingSnapshot>,
    },
}

impl TilingSnapshot {
    pub fn from_node(node: &TilingNode) -> Self {
        match node {
            TilingNode::Leaf(leaf_id) => Self::Leaf { leaf_id: *leaf_id },
            TilingNode::Split {
                axis,
                ratio,
                first,
                second,
            } => Self::Split {
                axis: *axis,
                ratio: *ratio,
                first: Box::new(Self::from_node(first)),
                second: Box::new(Self::from_node(second)),
            },
        }
    }

    pub fn to_node(&self) -> TilingNode {
        match self {
            Self::Leaf { leaf_id } => TilingNode::Leaf(*leaf_id),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => TilingNode::Split {
                axis: *axis,
                ratio: if ratio.is_finite() {
                    ratio.clamp(0.1, 0.9)
                } else {
                    0.5
                },
                first: Box::new(first.to_node()),
                second: Box::new(second.to_node()),
            },
        }
    }
}

/// One leaf's persisted tabs.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PaneSnapshot {
    pub leaf_id: LeafId,
    pub items: Vec<PersistedResource>,
    pub selected: Option<PersistedResource>,
}

/// The drawer's persisted state.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DrawerSnapshot {
    pub active_id: Option<String>,
    pub visible: bool,
    pub width: Option<f32>,
}

/// The whole frame layout.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrameLayoutDocument {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope: Option<String>,
    pub tiling: TilingSnapshot,
    pub panes: Vec<PaneSnapshot>,
    pub active_leaf: Option<LeafId>,
    pub drawer: DrawerSnapshot,
    /// The kernel's maximized leaf; older V2 documents default to `None`.
    #[serde(default)]
    pub maximized_leaf: Option<LeafId>,
}

/// Why a document was refused or a layout could not be rebuilt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersistError {
    UnsupportedVersion(u32),
    InvalidTiling,
    DuplicatePane(LeafId),
    MissingPane(LeafId),
    InvalidDocument(&'static str),
}

impl std::fmt::Display for PersistError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported layout schema: {version}")
            }
            Self::InvalidTiling => formatter.write_str("layout tiling tree is invalid"),
            Self::DuplicatePane(leaf) => write!(formatter, "duplicate pane: {leaf}"),
            Self::MissingPane(leaf) => write!(formatter, "missing pane: {leaf}"),
            Self::InvalidDocument(reason) => write!(formatter, "invalid layout document: {reason}"),
        }
    }
}

impl std::error::Error for PersistError {}

impl FrameLayoutDocument {
    /// Read the persistable part of a frame.
    pub fn capture(frame: &FrameState) -> Self {
        let panes = frame
            .panes()
            .iter()
            .map(|(leaf, pane)| {
                let items: Vec<PersistedResource> = pane
                    .items
                    .iter()
                    .filter(|resource| is_persisted(frame, resource))
                    .map(|resource| {
                        let mut persisted = PersistedResource::from(resource);
                        persisted.label = frame
                            .instance_for_resource(resource)
                            .and_then(|instance| instance.instance.persisted_label())
                            .filter(|label| label.len() <= MAX_PERSISTED_LABEL_BYTES);
                        persisted
                    })
                    .collect();
                let selected = pane
                    .selected
                    .as_ref()
                    .filter(|selected| {
                        items
                            .iter()
                            .any(|item| item.kind == selected.kind && item.key == selected.key)
                    })
                    .and_then(|selected| {
                        items
                            .iter()
                            .find(|item| item.kind == selected.kind && item.key == selected.key)
                            .cloned()
                    });
                PaneSnapshot {
                    leaf_id: *leaf,
                    items,
                    selected,
                }
            })
            .collect();
        Self {
            schema_version: SCHEMA_VERSION,
            workspace_scope: frame.snapshot().workspace_id.get_untracked(),
            tiling: TilingSnapshot::from_node(frame.tiling()),
            panes,
            active_leaf: Some(frame.active_leaf()),
            drawer: DrawerSnapshot {
                active_id: frame
                    .drawer()
                    .active
                    .or(frame.drawer().last_active)
                    .map(str::to_owned),
                visible: frame.drawer().is_visible(),
                width: frame.drawer().width,
            },
            maximized_leaf: frame.maximized_leaf(),
        }
    }

    /// Rebuild the persistable part of a frame into an existing one.
    ///
    /// Validation happens before anything is mutated. Resources whose kind
    /// is no longer installed are dropped, not guessed.
    pub fn restore(frame: &mut FrameState, document: &Self) -> Result<(), PersistError> {
        if document.schema_version != SCHEMA_VERSION {
            return Err(PersistError::UnsupportedVersion(document.schema_version));
        }
        let tiling = document.tiling.to_node();
        let leaves = tiling.leaves();
        if leaves.is_empty()
            || leaves.len()
                != leaves
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
        {
            return Err(PersistError::InvalidTiling);
        }

        let mut panes: BTreeMap<LeafId, PaneState> = BTreeMap::new();
        for leaf in &leaves {
            panes.insert(*leaf, PaneState::default());
        }
        let mut resolved = Vec::new();
        let mut emptied_leaves = Vec::new();
        let mut labels = BTreeMap::new();
        let target_scope = frame.snapshot().workspace_id.get_untracked();
        for pane in &document.panes {
            if !panes.contains_key(&pane.leaf_id) {
                return Err(PersistError::MissingPane(pane.leaf_id));
            }
            if resolved
                .iter()
                .any(|entry: &(LeafId, Vec<ResourceKey>, Option<ResourceKey>)| {
                    entry.0 == pane.leaf_id
                })
            {
                return Err(PersistError::DuplicatePane(pane.leaf_id));
            }
            if pane.items.iter().any(|persisted| {
                persisted
                    .label
                    .as_ref()
                    .is_some_and(|label| label.len() > MAX_PERSISTED_LABEL_BYTES)
            }) {
                return Err(PersistError::InvalidDocument("panel label too long"));
            }
            let had_items = !pane.items.is_empty();
            let items: Vec<ResourceKey> = pane
                .items
                .iter()
                .filter_map(|persisted| {
                    let kind = frame.registry().static_kind(&persisted.kind)?;
                    let resource = persisted.to_resource(kind);
                    let provider = frame.registry().provider(kind)?;
                    if !provider.accepts_persisted(
                        &resource,
                        target_scope.as_deref(),
                        persisted.label.as_deref(),
                    ) {
                        return None;
                    }
                    if let Some(label) = persisted.label.clone() {
                        labels.insert(resource.clone(), label);
                    }
                    Some(resource)
                })
                .collect();
            if had_items && items.is_empty() {
                emptied_leaves.push(pane.leaf_id);
            }
            let selected = pane.selected.as_ref().and_then(|persisted| {
                let kind = frame.registry().static_kind(&persisted.kind)?;
                let resource = persisted.to_resource(kind);
                items.contains(&resource).then_some(resource)
            });
            resolved.push((pane.leaf_id, items, selected));
        }
        if resolved.len() != panes.len() {
            return Err(PersistError::InvalidDocument("a leaf has no pane"));
        }

        let active_leaf = document
            .active_leaf
            .filter(|leaf| panes.contains_key(leaf))
            .unwrap_or(leaves[0]);
        let maximized_leaf = document
            .maximized_leaf
            .filter(|leaf| panes.contains_key(leaf) && leaves.len() > 1);

        let sanitized_drawer_width = document
            .drawer
            .width
            .filter(|width| width.is_finite() && *width > 0.0);
        let drawer = {
            let active = document
                .drawer
                .active_id
                .as_deref()
                .and_then(|id| frame.registry().drawer_static_id(id));
            match (document.drawer.visible, active) {
                (true, Some(id)) => crate::frame::state::DrawerState {
                    active: Some(id),
                    last_active: Some(id),
                    docked_open: true,
                    overlay_open: true,
                    closing: false,
                    width: sanitized_drawer_width,
                    reveal: 1.0,
                    close_seq: 0,
                },
                _ => crate::frame::state::DrawerState {
                    last_active: active,
                    width: sanitized_drawer_width,
                    ..crate::frame::state::DrawerState::default()
                },
            }
        };

        frame.reset_layout(tiling, panes, active_leaf, maximized_leaf);
        frame.set_persisted_labels(labels);
        for (leaf, items, selected) in resolved {
            for resource in &items {
                frame
                    .instantiate_at(resource, leaf)
                    .map_err(|_| PersistError::InvalidDocument("unresolvable resource"))?;
            }
            frame.set_pane(leaf, items, selected);
        }
        if frame.panes().len() > 1 {
            for leaf in emptied_leaves {
                if frame.panes().len() <= 1 {
                    break;
                }
                let _ = frame.collapse_leaf(leaf);
            }
        }
        if let Some(id) = drawer.active {
            frame
                .show_drawer(id)
                .map_err(|_| PersistError::InvalidDocument("unresolvable drawer"))?;
        }
        frame.set_drawer_state(drawer);
        frame.sync_facts();
        Ok(())
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Parse a stored document, refusing any other schema version.
    pub fn from_json(json: &str) -> Result<Self, PersistError> {
        let document: Self = serde_json::from_str(json)
            .map_err(|_| PersistError::InvalidDocument("malformed json"))?;
        if document.schema_version != SCHEMA_VERSION {
            return Err(PersistError::UnsupportedVersion(document.schema_version));
        }
        Ok(document)
    }
}

fn is_persisted(frame: &FrameState, resource: &ResourceKey) -> bool {
    let Some(instance) = frame.instance_for_resource(resource) else {
        return false;
    };
    frame
        .registry()
        .descriptor(instance.kind)
        .is_some_and(|descriptor| descriptor.persisted)
}
