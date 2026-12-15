//! Conversion at the live dock boundary. Only logical identities cross it.
use std::{collections::HashMap, num::NonZeroU64};

use octarium_domain::workspace::{
    DecodedPanelPayload, DesktopLayout, LayoutAxis, LayoutFocus, LayoutNode, PanelSnapshotInfo,
    WorkspacePanelPayload as Payload, WorkspaceTabKey as Key, decode_panel_payload,
    encode_panel_snapshot,
};

use crate::store::{
    LayoutRecord, PaneId, PaneTree, SplitAxis, SplitId, Tab, TabContent, TabId, Versioned,
    WorkspaceLayout,
};

fn pane(id: u32) -> PaneId {
    PaneId(NonZeroU64::new(u64::from(id) + 1).unwrap())
}
fn leaf(id: PaneId) -> Result<u32, String> {
    (id.0.get() - 1)
        .try_into()
        .map_err(|_| "Pane ID exceeds the native range".into())
}
/// A feature-owned envelope: kind, schema and its own payload.
fn envelope(value: &serde_json::Value) -> Option<(String, u32, serde_json::Value)> {
    let object = value.as_object()?;
    let kind = object.get("kind")?.as_str()?.to_owned();
    let schema = object.get("schema")?.as_u64()? as u32;
    let payload = object.get("payload")?.clone();
    Some((kind, schema, payload))
}
fn identity(tab: &TabContent) -> Result<String, String> {
    match tab {
        TabContent::Opaque {
            owner_kind,
            schema,
            payload,
        } => Ok(format!(
            "opaque:{owner_kind}:{schema}:{}",
            serde_json::to_string(payload).map_err(|error| error.to_string())?
        )),
        _ => Ok(serde_json::to_string(&payload(tab)?.key()).map_err(|error| error.to_string())?),
    }
}
fn payload(tab: &TabContent) -> Result<Payload, String> {
    Ok(match tab {
        TabContent::Workspace {
            target: Key::File { path },
        } => Payload::File(path.clone()),
        TabContent::Workspace {
            target: Key::Session { session_id },
        } => Payload::Session(session_id.clone()),
        TabContent::Workspace {
            target: Key::Terminal { terminal_id },
        } => Payload::Terminal(terminal_id.clone()),
        TabContent::Git => Payload::Git,
        TabContent::Browser { id, url } => Payload::Browser {
            id: id.clone(),
            url: url.clone(),
        },
        TabContent::ManagedTerminal { id, restore } => Payload::ManagedTerminal {
            id: id.clone(),
            restore: restore.clone(),
        },
        TabContent::Opaque { .. } => {
            return Err("A plugin tab has no domain payload".into());
        }
        _ => return Err("Content tab has no mounted dock owner".into()),
    })
}
fn project_tree(node: &PaneTree) -> Result<LayoutNode, String> {
    Ok(match node {
        PaneTree::Pane { id, tabs, selected } => LayoutNode::Leaf {
            id: leaf(*id)?,
            selected: selected.and_then(|sel| tabs.iter().position(|t| t.id == sel)),
            tabs: tabs
                .iter()
                .map(|t| match &t.content {
                    TabContent::Opaque {
                        owner_kind,
                        schema,
                        payload,
                    } => Ok(octarium_domain::workspace::encode_panel_snapshot_raw(
                        owner_kind,
                        serde_json::json!({
                            "kind": owner_kind,
                            "schema": schema,
                            "payload": payload,
                        }),
                    )),
                    content => payload(content).map(|p| encode_panel_snapshot(&p)),
                })
                .collect::<Result<_, _>>()?,
        },
        PaneTree::Split {
            axis,
            first_share,
            first,
            second,
            ..
        } => LayoutNode::Split {
            axis: match axis {
                SplitAxis::Horizontal => LayoutAxis::Horizontal,
                SplitAxis::Vertical => LayoutAxis::Vertical,
            },
            ratio: f32::from(*first_share) / 1000.,
            first: Box::new(project_tree(first)?),
            second: Box::new(project_tree(second)?),
        },
    })
}
pub(super) fn desktop(layout: &WorkspaceLayout) -> Result<DesktopLayout, String> {
    layout.validate().map_err(|e| e.to_string())?;
    let active_leaf = leaf(layout.active_pane)?;
    let result = DesktopLayout {
        version: DesktopLayout::VERSION,
        root: project_tree(&layout.panes)?,
        active_leaf,
        focus: layout.content_focus.map(|target| LayoutFocus {
            leaf: active_leaf,
            target,
        }),
        closed_session_tab_ids: layout.closed_sessions.clone(),
        session_tab_labels: layout.session_tab_labels.clone(),
    };
    result.validate()?;
    Ok(result)
}
#[derive(Default)]
struct Ids {
    by_key: HashMap<String, TabId>,
    highest: u64,
    split: u64,
}
impl Ids {
    fn collect(&mut self, node: &PaneTree) -> Result<(), String> {
        match node {
            PaneTree::Pane { tabs, .. } => {
                for t in tabs {
                    let key = identity(&t.content)?;
                    if self.by_key.insert(key, t.id).is_some() {
                        return Err("Ambiguous tab identity".into());
                    }
                    self.highest = self.highest.max(t.id.0.get());
                }
            }
            PaneTree::Split { first, second, .. } => {
                self.collect(first)?;
                self.collect(second)?
            }
        }
        Ok(())
    }
    fn capture(&mut self, node: &LayoutNode) -> Result<PaneTree, String> {
        Ok(match node {
            LayoutNode::Leaf { id, tabs, selected } => {
                let tabs = tabs
                    .iter()
                    .map(|t| {
                        let PanelSnapshotInfo::Panel(value) = &t.info else {
                            return Err("Unsupported panel shape".to_owned());
                        };
                        let content = if let Some((owner_kind, schema, payload)) = envelope(value) {
                            TabContent::Opaque {
                                owner_kind,
                                schema,
                                payload,
                            }
                        } else {
                            let DecodedPanelPayload::Known(p) =
                                decode_panel_payload(value).map_err(|e| e.to_string())?
                            else {
                                return Err("Unknown panel identity".into());
                            };
                            match p {
                                Payload::Git => TabContent::Git,
                                Payload::Browser { id, url } => TabContent::Browser { id, url },
                                Payload::ManagedTerminal { id, restore } => {
                                    TabContent::ManagedTerminal { id, restore }
                                }
                                _ => TabContent::Workspace { target: p.key() },
                            }
                        };
                        let key = identity(&content)?;
                        let id = if let Some(id) = self.by_key.get(&key) {
                            *id
                        } else {
                            self.highest =
                                self.highest.checked_add(1).ok_or("Tab ID exhaustion")?;
                            let id = TabId(NonZeroU64::new(self.highest).unwrap());
                            self.by_key.insert(key, id);
                            id
                        };
                        Ok(Tab { id, content })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                PaneTree::Pane {
                    id: pane(*id),
                    selected: selected.map(|i| tabs[i].id),
                    tabs,
                }
            }
            LayoutNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                self.split += 1;
                PaneTree::Split {
                    id: SplitId(NonZeroU64::new(self.split).unwrap()),
                    axis: match axis {
                        LayoutAxis::Horizontal => SplitAxis::Horizontal,
                        LayoutAxis::Vertical => SplitAxis::Vertical,
                    },
                    first_share: ((ratio * 1000.).round() as u16).clamp(1, 999),
                    first: Box::new(self.capture(first)?),
                    second: Box::new(self.capture(second)?),
                }
            }
        })
    }
}
/// Rebase only over changes that leave the restored Dock and epoch intact.
pub(super) fn admits_checkpoint(
    restored: &Versioned<LayoutRecord>,
    current: &Versioned<LayoutRecord>,
) -> Result<(), String> {
    if (current.revision != restored.revision
        && desktop(&current.value.layout)? != desktop(&restored.value.layout)?)
        || current.value.cleared
        || current.value.epoch != restored.value.epoch
    {
        return Err("Workspace layout has changed; reopen the workspace".into());
    }
    Ok(())
}

pub(super) fn update(
    current: &WorkspaceLayout,
    source: &DesktopLayout,
) -> Result<WorkspaceLayout, String> {
    source.validate()?;
    let mut ids = Ids::default();
    ids.collect(&current.panes)?;
    for tab in &current.parked {
        ids.highest = ids.highest.max(tab.id.0.get())
    }
    let mut layout = current.clone();
    layout.panes = ids.capture(&source.root)?;
    layout.active_pane = pane(source.active_leaf);
    layout.content_focus = source.focus.as_ref().map(|f| f.target);
    layout.closed_sessions = source.closed_session_tab_ids.clone();
    layout.session_tab_labels = source.session_tab_labels.clone();
    layout.validate().map_err(|e| e.to_string())?;
    Ok(layout)
}
