//! Schema V2 layout persistence.
//!
//! The document is business-agnostic: kinds are strings resolved against the
//! installed catalog on restore. A document of another version is refused
//! whole; the client then falls back to its default layout. There is no
//! migration path by design.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    frame::{
        stage::{StageId, StageState},
        state::{FrameState, LeafId, PaneState, SplitAxis, TilingNode},
    },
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

/// One serialized stage (a standalone tab or split group).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StageSnapshot {
    pub stage_id: StageId,
    pub tiling: TilingSnapshot,
    pub panes: Vec<PaneSnapshot>,
    pub active_leaf: Option<LeafId>,
    #[serde(default)]
    pub maximized_leaf: Option<LeafId>,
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
    /// Ordered top-level workspace stages; older V2 documents leave this empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<StageSnapshot>,
    /// Active top-level stage id; older V2 documents default to `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_stage: Option<StageId>,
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
    fn capture_panes(frame: &FrameState, panes: &BTreeMap<LeafId, PaneState>) -> Vec<PaneSnapshot> {
        panes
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
            .collect()
    }

    /// Read the persistable part of a frame.
    pub fn capture(frame: &FrameState) -> Self {
        let panes = Self::capture_panes(frame, frame.panes());
        let stages = frame
            .stages()
            .iter()
            .map(|stage| StageSnapshot {
                stage_id: stage.id,
                tiling: TilingSnapshot::from_node(&stage.tiling),
                panes: Self::capture_panes(frame, &stage.panes),
                active_leaf: Some(stage.active_leaf),
                maximized_leaf: stage.maximized_leaf,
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
            stages,
            active_stage: Some(frame.active_stage()),
        }
    }

    fn resolve_stage(
        frame: &FrameState,
        target_scope: Option<&str>,
        stage_id: StageId,
        tiling_snapshot: &TilingSnapshot,
        pane_snapshots: &[PaneSnapshot],
        active_leaf: Option<LeafId>,
        maximized_leaf: Option<LeafId>,
        seen_leaves: &mut BTreeSet<LeafId>,
        labels: &mut BTreeMap<ResourceKey, String>,
    ) -> Result<(StageState, Vec<(LeafId, Vec<ResourceKey>, Option<ResourceKey>)>, Vec<LeafId>), PersistError> {
        let tiling = tiling_snapshot.to_node();
        let leaves = tiling.leaves();
        if leaves.is_empty()
            || leaves.len() != leaves.iter().collect::<BTreeSet<_>>().len()
        {
            return Err(PersistError::InvalidTiling);
        }
        for leaf in &leaves {
            if !seen_leaves.insert(*leaf) {
                return Err(PersistError::DuplicatePane(*leaf));
            }
        }

        let mut panes: BTreeMap<LeafId, PaneState> = BTreeMap::new();
        for leaf in &leaves {
            panes.insert(*leaf, PaneState::default());
        }
        let mut resolved = Vec::new();
        let mut emptied_leaves = Vec::new();
        for pane in pane_snapshots {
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
                        target_scope,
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

        let active_leaf = active_leaf
            .filter(|leaf| panes.contains_key(leaf))
            .unwrap_or(leaves[0]);
        let maximized_leaf = maximized_leaf
            .filter(|leaf| panes.contains_key(leaf) && leaves.len() > 1);

        Ok((
            StageState {
                id: stage_id,
                tiling,
                panes,
                active_leaf,
                maximized_leaf,
            },
            resolved,
            emptied_leaves,
        ))
    }

    /// Rebuild the persistable part of a frame into an existing one.
    ///
    /// Validation happens before anything is mutated. Resources whose kind
    /// is no longer installed are dropped, not guessed.
    pub fn restore(frame: &mut FrameState, document: &Self) -> Result<(), PersistError> {
        if document.schema_version != SCHEMA_VERSION {
            return Err(PersistError::UnsupportedVersion(document.schema_version));
        }
        if document.panes.iter().any(|pane| {
            pane.items.iter().any(|persisted| {
                persisted
                    .label
                    .as_ref()
                    .is_some_and(|label| label.len() > MAX_PERSISTED_LABEL_BYTES)
            })
        }) {
            return Err(PersistError::InvalidDocument("panel label too long"));
        }

        let target_scope = frame.snapshot().workspace_id.get_untracked();
        let mut seen_leaves = BTreeSet::new();
        let mut labels = BTreeMap::new();
        let mut stages = Vec::new();
        let mut all_resolved = Vec::new();
        let mut all_emptied_leaves = Vec::new();

        if document.stages.is_empty() {
            let (stage, resolved, emptied) = Self::resolve_stage(
                frame,
                target_scope.as_deref(),
                0,
                &document.tiling,
                &document.panes,
                document.active_leaf,
                document.maximized_leaf,
                &mut seen_leaves,
                &mut labels,
            )?;
            stages.push(stage);
            let mut next_stage_id: StageId = 1;
            let mut next_leaf_id: LeafId =
                seen_leaves.iter().copied().max().unwrap_or(0) + 1;
            for (leaf, mut items, selected) in resolved {
                if items.len() <= 1 {
                    all_resolved.push((leaf, items, selected));
                    continue;
                }
                let primary = selected
                    .clone()
                    .filter(|sel| items.contains(sel))
                    .unwrap_or_else(|| items[0].clone());
                let extras: Vec<ResourceKey> =
                    items.drain(..).filter(|item| *item != primary).collect();
                all_resolved.push((leaf, vec![primary.clone()], Some(primary)));
                for extra in extras {
                    let stage_id = next_stage_id;
                    next_stage_id += 1;
                    let fresh_leaf = next_leaf_id;
                    next_leaf_id += 1;
                    stages.push(StageState::single(stage_id, fresh_leaf));
                    all_resolved.push((fresh_leaf, vec![extra.clone()], Some(extra)));
                }
            }
            all_emptied_leaves.extend(emptied);
        } else {
            let mut seen_stages = BTreeSet::new();
            for stage_snap in &document.stages {
                if !seen_stages.insert(stage_snap.stage_id) {
                    return Err(PersistError::InvalidDocument("duplicate stage id"));
                }
                let (stage, resolved, emptied) = Self::resolve_stage(
                    frame,
                    target_scope.as_deref(),
                    stage_snap.stage_id,
                    &stage_snap.tiling,
                    &stage_snap.panes,
                    stage_snap.active_leaf,
                    stage_snap.maximized_leaf,
                    &mut seen_leaves,
                    &mut labels,
                )?;
                stages.push(stage);
                all_resolved.extend(resolved);
                all_emptied_leaves.extend(emptied);
            }
        }

        let active_stage = document
            .active_stage
            .filter(|id| stages.iter().any(|s| s.id == *id))
            .unwrap_or(stages[0].id);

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

        frame.reset_stages(stages, active_stage);
        frame.set_persisted_labels(labels);
        for (leaf, items, selected) in all_resolved {
            for resource in &items {
                frame
                    .instantiate_at(resource, leaf)
                    .map_err(|_| PersistError::InvalidDocument("unresolvable resource"))?;
            }
            frame.set_pane(leaf, items, selected);
        }
        for leaf in all_emptied_leaves {
            if frame.stages().len() <= 1 && frame.panes().len() <= 1 {
                break;
            }
            let _ = frame.collapse_leaf(leaf);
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
        if document.panes.iter().any(|pane| {
            pane.items.iter().any(|persisted| {
                persisted
                    .label
                    .as_ref()
                    .is_some_and(|label| label.len() > MAX_PERSISTED_LABEL_BYTES)
            })
        }) {
            return Err(PersistError::InvalidDocument("panel label too long"));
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
