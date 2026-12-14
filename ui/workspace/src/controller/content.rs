//! Commit the settled content tree against the version the window actually restored.
//! This module never sends an editor, terminal, or session command.
use octarium_api::{SessionKey, WorkspaceKey};
use octarium_domain::workspace::{DesktopLayout, WorkspaceTabKey};
use octarium_ui_core::store::{
    ClientStore, LayoutRecord, PaneTree, Patch, Selector, TabContent, Versioned, WorkspaceLayout,
};

use super::{
    Refusal, WorkspaceController,
    layout::{LayoutEffect, LayoutFence, LayoutIntent, LayoutPlan},
};

#[derive(Clone)]
pub struct ContentLayout {
    key: WorkspaceKey,
    record: Versioned<LayoutRecord>,
}

impl ContentLayout {
    pub fn read(store: &ClientStore, key: &WorkspaceKey) -> Self {
        Self {
            key: key.clone(),
            record: store.read(&Selector::layout(key.clone())),
        }
    }

    pub fn panes(&self) -> &PaneTree {
        &self.record.value.layout.panes
    }

    pub fn selected_sessions(&self) -> Vec<SessionKey> {
        saved_sessions(&self.key, &self.record.value, true)
    }

    pub fn open_sessions(&self) -> Vec<SessionKey> {
        saved_sessions(&self.key, &self.record.value, false)
    }

    pub fn first_session_in_empty_dock<'a>(
        &self,
        sessions: impl Iterator<Item = &'a SessionKey>,
    ) -> Option<&'a SessionKey> {
        first_saved_in_empty_dock(&self.key, &self.record.value, sessions)
    }

    pub fn desktop(&self) -> Result<DesktopLayout, String> {
        self.record.value.layout.desktop()
    }

    pub fn commit(
        &mut self,
        controller: &mut WorkspaceController,
        store: &ClientStore,
        desktop: &DesktopLayout,
    ) -> Result<(), String> {
        let selector = Selector::layout(self.key.clone());
        let current = store.read(&selector);
        LayoutRecord::admits_checkpoint(&self.record, &current)?;
        let tabs = controller
            .tab_fence(&self.key)
            .map_err(|e| format!("Workspace layout: {e:?}"))?;
        let fence = LayoutFence {
            workspace: self.key.clone(),
            revision: current.revision.0,
            tabs,
        };
        let layout = current.value.layout.with_desktop(desktop)?;
        if layout == current.value.layout {
            return Ok(());
        }
        let LayoutEffect::Apply(effect) = controller
            .layout(
                LayoutIntent {
                    expected: fence.clone(),
                    change: layout,
                },
                &fence,
                |layout: WorkspaceLayout| Ok::<_, Refusal>(LayoutPlan::<_, ()>::Local(layout)),
            )
            .map_err(|e| format!("Workspace layout: {e:?}"))?
        else {
            unreachable!()
        };
        let result = store.submit(Patch::Layout {
            workspace: self.key.clone(),
            expected: current.revision,
            epoch: current.value.epoch,
            layout: effect.patch.clone(),
        });
        controller.layout_apply_finished(&effect.operation);
        let ticket = result.map_err(|e| e.to_string())?;
        self.record.value.layout = effect.patch;
        self.record.revision = ticket.accepted_revision();
        Ok(())
    }
}

fn saved_sessions(
    workspace: &WorkspaceKey,
    record: &LayoutRecord,
    selected_only: bool,
) -> Vec<SessionKey> {
    let mut sessions = Vec::new();
    if !record.cleared {
        collect_saved_sessions(
            workspace,
            &record.layout.panes,
            selected_only,
            &mut sessions,
        );
        sessions.retain(|key| !record.layout.closed_sessions.contains(&key.session));
    }
    sessions
}

fn collect_saved_sessions(
    workspace: &WorkspaceKey,
    tree: &PaneTree,
    selected_only: bool,
    out: &mut Vec<SessionKey>,
) {
    match tree {
        PaneTree::Split { first, second, .. } => {
            collect_saved_sessions(workspace, first, selected_only, out);
            collect_saved_sessions(workspace, second, selected_only, out);
        }
        PaneTree::Pane { tabs, selected, .. } => {
            for tab in tabs {
                if selected_only && selected.is_none_or(|id| id != tab.id) {
                    continue;
                }
                let TabContent::Workspace {
                    target: WorkspaceTabKey::Session { session_id },
                } = &tab.content
                else {
                    continue;
                };
                let key = SessionKey {
                    workspace: workspace.clone(),
                    session: session_id.clone(),
                };
                if !out.contains(&key) {
                    out.push(key);
                }
            }
        }
    }
}

fn first_saved_in_empty_dock<'a>(
    workspace: &WorkspaceKey,
    record: &LayoutRecord,
    mut sessions: impl Iterator<Item = &'a SessionKey>,
) -> Option<&'a SessionKey> {
    let layout = &record.layout;
    if record.cleared || !matches!(&layout.panes, PaneTree::Pane { tabs, .. } if tabs.is_empty()) {
        return None;
    }
    sessions
        .find(|key| &key.workspace == workspace && !layout.closed_sessions.contains(&key.session))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use octarium_api::{BackendId, SessionKey};
    use octarium_domain::{
        SessionId,
        workspace::{WorkspaceId, WorkspaceTabKey},
    };
    use octarium_ui_core::store::{
        LayoutEpoch, LayoutRecord, PaneId, PaneTree, Revision, SplitAxis, SplitId, Tab, TabContent,
        TabId, WorkspaceLayout,
    };

    use super::*;

    #[test]
    fn selected_sessions_extracts_selected_session_from_each_pane() {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("test").unwrap(),
            workspace: WorkspaceId::parse("ws").unwrap(),
        };
        let session_a = SessionId::new("a");
        let session_b = SessionId::new("b");
        let layout = ContentLayout {
            key: workspace.clone(),
            record: Versioned {
                revision: Revision(1),
                value: LayoutRecord {
                    epoch: LayoutEpoch(1),
                    cleared: false,
                    layout: WorkspaceLayout {
                        active_pane: PaneId(NonZeroU64::new(1).unwrap()),
                        content_focus: None,
                        closed_sessions: Vec::new(),
                        session_tab_labels: Default::default(),
                        panes: PaneTree::Split {
                            id: SplitId(NonZeroU64::new(1).unwrap()),
                            axis: SplitAxis::Horizontal,
                            first_share: 500,
                            first: Box::new(PaneTree::Pane {
                                id: PaneId(NonZeroU64::new(1).unwrap()),
                                selected: Some(TabId(NonZeroU64::new(2).unwrap())),
                                tabs: vec![
                                    Tab {
                                        id: TabId(NonZeroU64::new(1).unwrap()),
                                        content: TabContent::Workspace {
                                            target: WorkspaceTabKey::Session {
                                                session_id: SessionId::new("unselected"),
                                            },
                                        },
                                    },
                                    Tab {
                                        id: TabId(NonZeroU64::new(2).unwrap()),
                                        content: TabContent::Workspace {
                                            target: WorkspaceTabKey::Session {
                                                session_id: session_a.clone(),
                                            },
                                        },
                                    },
                                ],
                            }),
                            second: Box::new(PaneTree::Pane {
                                id: PaneId(NonZeroU64::new(2).unwrap()),
                                selected: Some(TabId(NonZeroU64::new(3).unwrap())),
                                tabs: vec![Tab {
                                    id: TabId(NonZeroU64::new(3).unwrap()),
                                    content: TabContent::Workspace {
                                        target: WorkspaceTabKey::Session {
                                            session_id: session_b.clone(),
                                        },
                                    },
                                }],
                            }),
                        },
                        ..WorkspaceLayout::default()
                    },
                },
            },
        };
        assert_eq!(
            layout.selected_sessions(),
            vec![
                SessionKey {
                    workspace: workspace.clone(),
                    session: session_a.clone(),
                },
                SessionKey {
                    workspace: workspace.clone(),
                    session: session_b.clone(),
                },
            ]
        );
        // A restored tab that is not selected is still restored content: its row
        // has to be prepared, or the pane can only show a load that never ends.
        assert_eq!(
            layout.open_sessions(),
            vec![
                SessionKey {
                    workspace: workspace.clone(),
                    session: SessionId::new("unselected"),
                },
                SessionKey {
                    workspace: workspace.clone(),
                    session: session_a,
                },
                SessionKey {
                    workspace,
                    session: session_b,
                },
            ]
        );
    }
}
