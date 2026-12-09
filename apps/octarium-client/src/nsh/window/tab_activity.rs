//! One observer for the window, not one read receipt per mounted header.
use octarium_api::{ServiceId, WorkspaceKey};
use octarium_ui_window::window::{
    resource::ResourceKey,
    tab::activity::{self, ClosedActivity},
};

use super::{pane::item::PaneItem, *};
use octarium_ui_sessions::window::tab::SessionActivityTracker;

#[cfg(test)]
mod tests;

pub(in crate::nsh) use activity::Indicator;
type TabKey = (WorkspaceKey, ResourceKey);
pub(super) type Ledger = activity::Ledger<TabKey, Scope>;

fn group(key: &TabKey) -> &WorkspaceKey {
    &key.0
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    Native(ServiceId, Option<u64>),
    /// One agent run or one program report, owned by the Terminal feature.
    Terminal(octarium_ui_terminal::view::ActivityScope),
}

impl ViewState {
    pub(in crate::nsh) fn observe_tab_foreground(&self) {
        octarium_ui_window::activity::observe_tab_foreground(
            self.tab_foreground,
            self.tab_foreground_revision,
        );
    }

    pub(in crate::nsh) fn tab_indicator(
        &self,
        workspace: &WorkspaceKey,
        item: &PaneItem,
    ) -> Indicator {
        self.tab_activity
            .with(|ledger| ledger.indicator(&(workspace.clone(), item.resource_key())))
    }

    pub(super) fn observe_tab_activity(&self) {
        let state = self.clone();
        let tracker = std::cell::RefCell::new(SessionActivityTracker::default());
        effect(move || {
            let active = state.active();
            let workspace = state.model.with(|m| m.selected.clone());
            let item = if active.primary_surface.get() {
                active.selected.get().map(PaneItem::session)
            } else {
                workspace.as_ref().and_then(|workspace| {
                    state.placements.with(|p| {
                        p.destinations
                            .get(&(workspace.clone(), active.leaf_id()))
                            .and_then(|d| d.selected.clone())
                    })
                })
            };
            let available = state.model.with(|model| {
                model.connected
                    && model.service.is_some()
                    && matches!(model.status, crate::nsh::window::model::Status::Observing)
            });
            let reading = workspace
                .zip(item)
                .map(|(workspace, item)| (workspace, item.resource_key()))
                .filter(|_| available && state.tab_foreground.get());
            let closed: std::collections::HashSet<_> = state
                .closed_tabs
                .get()
                .into_iter()
                .map(|(workspace, item)| (workspace, item.resource_key()))
                .collect();
            let mut observations = Vec::new();
            let mut retired = Vec::new();
            octarium_ui_sessions::store::with_store(&state.stores, |sessions| {
                state.model.with(|model| {
                    tracker.borrow_mut().collect(
                        model.connected,
                        model.request,
                        model.service.as_ref(),
                        model.selected.as_ref(),
                        &sessions.rows,
                        &sessions.session_tabs,
                        |key| reading.as_ref() == Some(key) || closed.contains(key),
                        Scope::Native,
                        |key, observed| observations.push((key, observed)),
                        |key| retired.push(key),
                    );
                });
            });
            let mut released = Vec::new();
            state.terminal_window().collect_activity(
                Scope::Terminal,
                |key, observed| observations.push((key, observed)),
                |key| released.push(key),
            );
            let mut next = state.tab_activity.get_untracked();
            for (key, observed) in observations {
                // A closed logical tab still advances its read watermark, so
                // reopening it cannot replay an old backend unread flag.
                let is_reading = reading.as_ref() == Some(&key) || closed.contains(&key);
                next.observe(key, observed, is_reading);
            }
            for key in released {
                next.release(&key);
            }
            for key in retired {
                next.close(&key);
            }
            for key in closed {
                match super::kinds::closed_activity(&state, &key.1.kind()) {
                    ClosedActivity::Release => next.close(&key),
                    ClosedActivity::Read => next.read(&key),
                }
            }
            let changed = next != state.tab_activity.get_untracked();
            let focused = state.selected_workspace.get_untracked();
            let observing = state.tab_foreground.get_untracked();
            let lights: std::collections::HashMap<_, _> = next
                .groups(group)
                .map(|workspace| {
                    let reading = observing && focused.as_ref() == Some(workspace);
                    (workspace.clone(), next.group(workspace, group, reading))
                })
                .collect();
            if changed {
                state.tab_activity.set(next);
            }
            if lights != state.workspace_status.get_untracked() {
                state.workspace_status.set(lights);
            }
        });
    }
}
