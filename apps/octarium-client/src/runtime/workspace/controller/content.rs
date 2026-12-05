//! Commit the settled content tree against the version the window actually restored.
//! This module never sends an editor, terminal, or session command.
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::DesktopLayout;

use octarium_client_store::{
    ClientStore, LayoutRecord, Patch, Selector, Versioned, WorkspaceLayout,
};

use super::{
    Refusal, WorkspaceController,
    layout::{LayoutEffect, LayoutFence, LayoutIntent, LayoutPlan},
};
mod projection;

#[derive(Clone)]
pub(crate) struct ContentLayout {
    key: WorkspaceKey,
    record: Versioned<LayoutRecord>,
}
impl ContentLayout {
    pub(crate) fn read(store: &ClientStore, key: &WorkspaceKey) -> Self {
        Self {
            key: key.clone(),
            record: store.read(&Selector::layout(key.clone())),
        }
    }
    pub(crate) fn first_plain_terminal(
        &self,
    ) -> Option<octarium_domain::workspace::WorkspaceTerminalId> {
        use octarium_client_store::{PaneTree, TabContent};
        fn pick(tree: &PaneTree) -> Option<octarium_domain::workspace::WorkspaceTerminalId> {
            match tree {
                PaneTree::Split { first, second, .. } => pick(first).or_else(|| pick(second)),
                PaneTree::Pane { tabs, .. } => tabs.iter().find_map(|tab| match &tab.content {
                    TabContent::Workspace {
                        target:
                            octarium_domain::workspace::WorkspaceTabKey::Terminal { terminal_id },
                    } => Some(terminal_id.clone()),
                    _ => None,
                }),
            }
        }
        pick(&self.record.value.layout.panes)
    }
    pub(crate) fn selected_sessions(&self) -> Vec<octarium_api::SessionKey> {
        self.restored_sessions(true)
    }

    /// Every session the workspace kept open, not only the selected tab of each
    /// pane. A restored tab is restored content: its row must be prepared, or
    /// the pane shows a session it can never open.
    pub(crate) fn open_sessions(&self) -> Vec<octarium_api::SessionKey> {
        self.restored_sessions(false)
    }

    fn restored_sessions(&self, selected_only: bool) -> Vec<octarium_api::SessionKey> {
        use octarium_client_store::{PaneTree, TabContent};
        fn collect(
            workspace: &WorkspaceKey,
            tree: &PaneTree,
            selected_only: bool,
            out: &mut Vec<octarium_api::SessionKey>,
        ) {
            match tree {
                PaneTree::Split { first, second, .. } => {
                    collect(workspace, first, selected_only, out);
                    collect(workspace, second, selected_only, out);
                }
                PaneTree::Pane { tabs, selected, .. } => {
                    for tab in tabs {
                        if selected_only && selected.is_none_or(|id| id != tab.id) {
                            continue;
                        }
                        let TabContent::Workspace {
                            target:
                                octarium_domain::workspace::WorkspaceTabKey::Session { session_id },
                        } = &tab.content
                        else {
                            continue;
                        };
                        let key = octarium_api::SessionKey {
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
        let mut out = Vec::new();
        if !self.record.value.cleared {
            let layout = &self.record.value.layout;
            collect(&self.key, &layout.panes, selected_only, &mut out);
            out.retain(|key| !layout.closed_sessions.contains(&key.session));
        }
        out
    }

    /// The window auto-selects the first open session it places in an empty
    /// dock. Prepare that same row when there is no selected tab to restore.
    pub(crate) fn first_session_in_empty_dock<'a>(
        &self,
        sessions: impl Iterator<Item = &'a octarium_api::SessionKey>,
    ) -> Option<&'a octarium_api::SessionKey> {
        use octarium_client_store::PaneTree;
        let layout = &self.record.value.layout;
        if !self.record.value.cleared
            && matches!(&layout.panes, PaneTree::Pane { tabs, .. } if tabs.is_empty())
        {
            sessions.into_iter().find(|key| {
                key.workspace == self.key && !layout.closed_sessions.contains(&key.session)
            })
        } else {
            None
        }
    }

    pub(crate) fn desktop(&self) -> Result<DesktopLayout, String> {
        projection::desktop(&self.record.value.layout)
    }
    pub(crate) fn commit(
        &mut self,
        controller: &mut WorkspaceController,
        store: &ClientStore,
        desktop: &DesktopLayout,
    ) -> Result<(), String> {
        let selector = Selector::layout(self.key.clone());
        let current = store.read(&selector);
        // Auxiliary decisions update independent fields on the same record; rebase only if
        // the dock this window restored has not changed.
        if (current.revision != self.record.revision
            && projection::desktop(&current.value.layout)?
                != projection::desktop(&self.record.value.layout)?)
            || current.value.cleared
            || current.value.epoch != self.record.value.epoch
        {
            return Err("Workspace layout has changed; reopen the workspace".into());
        }
        let tabs = controller
            .tab_fence(&self.key)
            .map_err(|e| format!("Workspace layout: {e:?}"))?;
        let fence = LayoutFence {
            workspace: self.key.clone(),
            revision: current.revision.0,
            tabs,
        };
        let layout = projection::update(&current.value.layout, desktop)?;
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

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use octarium_api::{BackendId, SessionKey};
    use octarium_client_store::{
        LayoutEpoch, LayoutRecord, PaneId, PaneTree, Revision, SplitAxis, SplitId, Tab, TabContent,
        TabId, WorkspaceLayout,
    };
    use octarium_domain::{
        SessionId,
        workspace::{WorkspaceId, WorkspaceTabKey},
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
