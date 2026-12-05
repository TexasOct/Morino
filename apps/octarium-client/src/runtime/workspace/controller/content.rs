//! Commit the settled content tree against the version the window actually restored.
//! This module never sends an editor, terminal, or session command.
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::DesktopLayout;

use octarium_client_store::{
    ClientStore, LayoutRecord, Patch, Selector, Versioned, WorkspaceLayout, dock,
};

use super::{
    Refusal, WorkspaceController,
    layout::{LayoutEffect, LayoutFence, LayoutIntent, LayoutPlan},
};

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
    pub(crate) fn panes(&self) -> &octarium_client_store::PaneTree {
        &self.record.value.layout.panes
    }
    pub(crate) fn selected_sessions(&self) -> Vec<octarium_api::SessionKey> {
        octarium_ui_sessions::tab::saved::readers(&self.key, &self.record.value, true)
    }

    pub(crate) fn open_sessions(&self) -> Vec<octarium_api::SessionKey> {
        octarium_ui_sessions::tab::saved::readers(&self.key, &self.record.value, false)
    }

    pub(crate) fn first_session_in_empty_dock<'a>(
        &self,
        sessions: impl Iterator<Item = &'a octarium_api::SessionKey>,
    ) -> Option<&'a octarium_api::SessionKey> {
        octarium_ui_sessions::tab::saved::first_in_empty_dock(
            &self.key,
            &self.record.value,
            sessions,
        )
    }

    pub(crate) fn desktop(&self) -> Result<DesktopLayout, String> {
        dock::desktop(&self.record.value.layout)
    }
    pub(crate) fn commit(
        &mut self,
        controller: &mut WorkspaceController,
        store: &ClientStore,
        desktop: &DesktopLayout,
    ) -> Result<(), String> {
        let selector = Selector::layout(self.key.clone());
        let current = store.read(&selector);
        dock::admits_checkpoint(&self.record, &current)?;
        let tabs = controller
            .tab_fence(&self.key)
            .map_err(|e| format!("Workspace layout: {e:?}"))?;
        let fence = LayoutFence {
            workspace: self.key.clone(),
            revision: current.revision.0,
            tabs,
        };
        let layout = dock::update(&current.value.layout, desktop)?;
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
